//! The vault: secrets the agent can use but never see. The agent asks to fill a field; this process checks the
//! site's exact origin, asks the human (Touch ID), decrypts, types the secret into the page, wipes it and logs the use.
//!
//! Lock (post-quantum ready), file `~/Library/Application Support/Maev/vault.json`, format v1:
//! - items: one XChaCha20-Poly1305 blob under a random 256-bit vault key (symmetric 256-bit is already quantum safe).
//! - device slot: the vault key sealed to this Mac's keypair with hybrid X25519 + ML-KEM-768, combined with
//!   HKDF-SHA256; an attacker must break both. The private seeds live in the Keychain. Sync/sharing adds more slots.
//! - recovery slot: the vault key sealed under Argon2id(passphrase), for a lost or reset Mac.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use ml_kem::kem::{Decapsulate, Encapsulate};
use ml_kem::{B32, Ciphertext, KemCore, MlKem768};
use rand_core::{OsRng, RngCore};
use serde_json::{Value, json};
use sha2::Sha256;
use std::path::PathBuf;
use x25519_dalek::{EphemeralSecret, PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

type Key = Zeroizing<[u8; 32]>;
type Ek = <MlKem768 as KemCore>::EncapsulationKey;
type Dk = <MlKem768 as KemCore>::DecapsulationKey;

const SUITE: &str = "X25519+ML-KEM-768/HKDF-SHA256/XChaCha20-Poly1305; recovery Argon2id";
const KEYCHAIN: (&str, &str) = ("Maev Vault", "device");

// MAEV_VAULT_DIR: tests only, so a test vault never touches the real one. The Keychain stays the user's own.
fn dir() -> PathBuf {
    std::env::var_os("MAEV_VAULT_DIR").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support/Maev"))
}
fn path() -> PathBuf { dir().join("vault.json") }

// ---------- primitives ----------

fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
fn unhex(s: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    if s.len() % 2 != 0 { return Err("vault file is damaged".into()); }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16)).collect::<Result<Vec<u8>, _>>()
        .map(Zeroizing::new).map_err(|_| "vault file is damaged".into())
}
fn field(v: &Value, k: &str) -> Result<Zeroizing<Vec<u8>>, String> { unhex(v[k].as_str().ok_or("vault file is damaged")?) }

fn random<const N: usize>() -> Zeroizing<[u8; N]> { let mut b = Zeroizing::new([0u8; N]); OsRng.fill_bytes(&mut *b); b }

fn seal(key: &[u8; 32], aad: &[u8], msg: &[u8]) -> Value {
    let nonce = random::<24>();
    let ct = XChaCha20Poly1305::new(key.into()).encrypt(XNonce::from_slice(&*nonce), Payload { msg, aad }).expect("encrypt");
    json!({ "nonce": hex(&*nonce), "ct": hex(&ct) })
}
fn open(key: &[u8; 32], aad: &[u8], v: &Value) -> Result<Zeroizing<Vec<u8>>, String> {
    let (nonce, ct) = (field(v, "nonce")?, field(v, "ct")?);
    if nonce.len() != 24 { return Err("vault file is damaged".into()); }
    XChaCha20Poly1305::new(key.into()).decrypt(XNonce::from_slice(&nonce), Payload { msg: &ct, aad })
        .map(Zeroizing::new).map_err(|_| "the vault could not be opened (wrong key or damaged file)".into())
}
fn key32(b: &[u8]) -> Result<Key, String> { b.try_into().map(Zeroizing::new).map_err(|_| "vault file is damaged".into()) }

// ---------- device keys: X25519 + ML-KEM-768 ----------

/// 96 bytes of seeds: X25519 secret, then ML-KEM d and z. Small enough to keep whole in the Keychain.
struct Device { seeds: Zeroizing<[u8; 96]> }

impl Device {
    fn new() -> Self { Device { seeds: random::<96>() } }
    fn x(&self) -> StaticSecret { StaticSecret::from(<[u8; 32]>::try_from(&self.seeds[..32]).unwrap()) }
    fn kem(&self) -> (Dk, Ek) {
        let (d, z) = (B32::try_from(&self.seeds[32..64]).unwrap(), B32::try_from(&self.seeds[64..]).unwrap());
        MlKem768::generate_deterministic(&d, &z)
    }
    fn load() -> Result<Self, String> {
        let mut b = security_framework::passwords::get_generic_password(KEYCHAIN.0, KEYCHAIN.1)
            .map_err(|_| "This Mac's vault key is not in the Keychain. Run `maev vault recover` with the recovery passphrase.".to_string())?;
        let d = <[u8; 96]>::try_from(&b[..]).map(|s| Device { seeds: Zeroizing::new(s) }).map_err(|_| "the vault key in the Keychain is damaged".to_string());
        b.zeroize();
        d
    }
    fn store(&self) -> Result<(), String> {
        security_framework::passwords::set_generic_password(KEYCHAIN.0, KEYCHAIN.1, &*self.seeds).map_err(|e| format!("Keychain: {e}"))
    }
}

/// HKDF over both shared secrets, bound to the exact keys and ciphertext (a KEM combiner in the X-Wing style).
fn combine(ss_x: &[u8], ss_k: &[u8], eph: &[u8], recipient: &[u8], kem_ct: &[u8]) -> Key {
    let mut ikm = Zeroizing::new([ss_x, ss_k].concat());
    let info = [b"maev-vault-v1 x25519+mlkem768".as_slice(), eph, recipient, kem_ct].concat();
    let mut out = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, &ikm).expand(&info, &mut *out).expect("hkdf");
    ikm.zeroize();
    out
}

fn wrap_for(dev_x: &PublicKey, ek: &Ek, vk: &[u8; 32]) -> Value {
    let eph = EphemeralSecret::random_from_rng(OsRng);
    let eph_pub = PublicKey::from(&eph);
    let ss_x = eph.diffie_hellman(dev_x);
    let (ct, ss_k) = ek.encapsulate(&mut OsRng).expect("ml-kem encapsulate");
    let kek = combine(ss_x.as_bytes(), &ss_k, eph_pub.as_bytes(), dev_x.as_bytes(), &ct);
    let mut v = seal(&kek, b"maev-vault-v1/device", vk);
    v["eph"] = hex(eph_pub.as_bytes()).into();
    v["kem"] = hex(&ct).into();
    v
}

fn unwrap_with(dev: &Device, v: &Value) -> Result<Key, String> {
    let eph: [u8; 32] = (&field(v, "eph")?[..]).try_into().map_err(|_| "vault file is damaged")?;
    let ct = Ciphertext::<MlKem768>::try_from(&field(v, "kem")?[..]).map_err(|_| "vault file is damaged")?;
    let x = dev.x();
    let ss_x = x.diffie_hellman(&PublicKey::from(eph));
    let ss_k = dev.kem().0.decapsulate(&ct).map_err(|_| "vault file is damaged")?;
    let kek = combine(ss_x.as_bytes(), &ss_k, &eph, PublicKey::from(&x).as_bytes(), &ct);
    key32(&open(&kek, b"maev-vault-v1/device", v)?)
}

// ---------- recovery: Argon2id(passphrase) ----------

fn pass_key(pass: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Result<Key, String> {
    let mut out = Zeroizing::new([0u8; 32]);
    let params = Params::new(m, t, p, Some(32)).map_err(|e| e.to_string())?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(pass.as_bytes(), salt, &mut *out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn wrap_recovery(pass: &str, vk: &[u8; 32]) -> Result<Value, String> {
    let (salt, m, t, p) = (random::<16>(), 65536, 3, 1); // 64 MiB, OWASP's Argon2id floor is 19 MiB
    let mut v = seal(&*pass_key(pass, &*salt, m, t, p)?, b"maev-vault-v1/recovery", vk);
    v["salt"] = hex(&*salt).into();
    (v["m"], v["t"], v["p"]) = (m.into(), t.into(), p.into());
    Ok(v)
}

fn unwrap_recovery(pass: &str, v: &Value) -> Result<Key, String> {
    let n = |k: &str| v[k].as_u64().map(|x| x as u32).ok_or("vault file is damaged");
    let k = pass_key(pass, &field(v, "salt")?, n("m")?, n("t")?, n("p")?)?;
    key32(&open(&k, b"maev-vault-v1/recovery", v).map_err(|_| "Wrong recovery passphrase.".to_string())?)
}

// ---------- items: "name\torigin\thex(user)\thex(secret)" lines, so the plaintext stays in one wipeable buffer ----------

pub struct Item { pub name: String, pub origin: String, pub user: String, pub secret: Zeroizing<String> }

fn parse(plain: &[u8]) -> Result<Vec<Item>, String> {
    let text = std::str::from_utf8(plain).map_err(|_| "vault file is damaged")?;
    text.lines().filter(|l| !l.is_empty()).map(|l| {
        let mut f = l.split('\t');
        let (n, o, u, s) = (f.next(), f.next(), f.next(), f.next());
        let (Some(n), Some(o), Some(u), Some(s)) = (n, o, u, s) else { return Err("vault file is damaged".to_string()) };
        let text = |h: &str| unhex(h).and_then(|b| String::from_utf8(b.to_vec()).map(Zeroizing::new).map_err(|_| "vault file is damaged".to_string()));
        Ok(Item { name: n.into(), origin: o.into(), user: text(u)?.to_string(), secret: text(s)? })
    }).collect()
}

fn encode(items: &[Item]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::new());
    for i in items { out.extend_from_slice(format!("{}\t{}\t{}\t", i.name, i.origin, hex(i.user.as_bytes())).as_bytes()); out.extend_from_slice(hex(i.secret.as_bytes()).as_bytes()); out.push(b'\n'); }
    out
}

// ---------- the vault file ----------

struct Open { file: Value, vk: Key, items: Vec<Item> }

fn load_file() -> Result<Value, String> {
    let s = std::fs::read_to_string(path()).map_err(|_| "The vault is empty. Add a secret with `maev vault add <name> <site>`.".to_string())?;
    let v: Value = serde_json::from_str(&s).map_err(|_| "vault file is damaged")?;
    if v["v"] != 1 { return Err("This vault was made by a newer Maev.".into()); }
    Ok(v)
}

fn unlock() -> Result<Open, String> {
    let file = load_file()?;
    let vk = unwrap_with(&Device::load()?, &file["device"])?;
    let items = parse(&open(&vk, b"maev-vault-v1/items", &file["items"])?)?;
    Ok(Open { file, vk, items })
}

fn save(o: &Open) -> Result<(), String> {
    let mut f = o.file.clone();
    f["items"] = seal(&o.vk, b"maev-vault-v1/items", &encode(&o.items));
    let _ = std::fs::create_dir_all(dir());
    let tmp = path().with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&f).unwrap()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path()).map_err(|e| e.to_string()) // atomic: a crash never leaves half a vault
}

fn new_file(dev: &Device, vk: &[u8; 32], pass: &str) -> Result<Value, String> {
    Ok(json!({ "v": 1, "suite": SUITE, "device": wrap_for(&PublicKey::from(&dev.x()), &dev.kem().1, vk), "recovery": wrap_recovery(pass, vk)? }))
}

/// `https://Bank.com:443/login?x` → `https://bank.com`. Only https (and http on localhost, for testing) can hold secrets.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme = scheme.to_lowercase();
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?.to_lowercase();
    let host = host.strip_suffix(":443").filter(|_| scheme == "https").unwrap_or(&host).to_string();
    let local = ["localhost", "127.0.0.1"].iter().any(|h| host == *h || host.starts_with(&format!("{h}:")));
    if host.is_empty() || !(scheme == "https" || (scheme == "http" && local)) { return None; }
    Some(format!("{scheme}://{host}"))
}

/// Same site for the vault: the exact origin, or the same one with or without "www." (one owner).
/// Other subdomains don't match: they can belong to someone else (user pages, hosted shops).
pub fn same_site(saved: &str, here: &str) -> bool {
    let bare = |o: &str| o.replacen("://www.", "://", 1);
    saved == here || bare(saved) == bare(here)
}

/// The secret for this site (see same_site). With no name, the only one saved for the site.
pub fn find(origin: &str, name: Option<&str>) -> Result<Item, String> {
    let mut o = unlock()?;
    let i = match name.filter(|n| !n.is_empty()) {
        Some(n) => {
            let i = o.items.iter().position(|i| i.name == n).ok_or(format!("The vault has nothing named \"{n}\". Ask the user to add it."))?;
            if !same_site(&o.items[i].origin, origin) { return Err(format!("\"{n}\" is saved for another site, not {origin}. Not filled.")); }
            i
        }
        None => {
            let here: Vec<usize> = (0..o.items.len()).filter(|&i| same_site(&o.items[i].origin, origin)).collect();
            match here[..] {
                [i] => i,
                [] => return Err(format!("The vault has nothing for {origin}. Ask the user to sign in or add it to the vault.")),
                _ => return Err(format!("Several secrets for {origin}: {}. Give name.", here.iter().map(|&i| o.items[i].name.as_str()).collect::<Vec<_>>().join(", "))),
            }
        }
    };
    Ok(o.items.swap_remove(i))
}

/// Asks the human: Touch ID, or the Mac's password where there is no Touch ID. Blocks until they answer.
/// Err carries macOS's own reason (canceled, not enrolled, ...).
pub fn touch_id(reason: &str) -> Result<(), String> {
    use objc2_local_authentication::{LAContext, LAPolicy};
    let (tx, rx) = std::sync::mpsc::channel();
    let reply = block2::RcBlock::new(move |ok: objc2::runtime::Bool, e: *mut objc2_foundation::NSError| {
        let why = if ok.as_bool() || e.is_null() { String::new() } else { unsafe { (*e).localizedDescription().to_string() } };
        let _ = tx.send(if ok.as_bool() { Ok(()) } else { Err(if why.is_empty() { "Not approved.".into() } else { why }) });
    });
    let ctx = unsafe { LAContext::new() };
    unsafe { ctx.evaluatePolicy_localizedReason_reply(LAPolicy::DeviceOwnerAuthentication, &objc2_foundation::NSString::from_str(reason), &reply) };
    let r = rx.recv().unwrap_or(Err("Touch ID did not answer.".into()));
    drop(ctx);
    r
}

/// Every use, allowed or not, one JSON line. Never the secret.
pub fn log(by: &str, name: &str, origin: &str, outcome: &str) {
    use std::io::Write;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let _ = std::fs::create_dir_all(dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir().join("vault.log")) {
        let _ = writeln!(f, "{}", json!({ "t": t, "by": by, "name": name, "origin": origin, "outcome": outcome }));
    }
}

/// Every login saved for this site (see same_site), for the browser's own sign-in prompt.
pub fn for_site(origin: &str) -> Result<Vec<Item>, String> {
    if !exists() { return Ok(vec![]); }
    Ok(unlock()?.items.into_iter().filter(|i| same_site(&i.origin, origin)).collect())
}

// ---------- used by the Vault screen and the CLI ----------

pub fn exists() -> bool { path().exists() }

/// Name, site and username of every entry. Never the secrets.
pub fn entries() -> Result<Vec<(String, String, String)>, String> {
    if !exists() { return Ok(vec![]); }
    Ok(unlock()?.items.into_iter().map(|i| (i.name, i.origin, i.user)).collect())
}

/// Adds or replaces an entry. A new vault needs `new_pass`, its recovery passphrase.
pub fn put(name: &str, site: &str, user: &str, secret: Zeroizing<String>, new_pass: Option<&str>, by: &str) -> Result<String, String> {
    let origin = origin_of(site).ok_or("The site must be an https address, like https://bank.com.")?;
    if name.trim().is_empty() || name.contains(['\t', '\n']) || user.contains(['\t', '\n']) { return Err("Give a one-line name and username.".into()); }
    if secret.is_empty() { return Err("Enter the password.".into()); }
    let mut o = if exists() { unlock()? } else {
        let pass = new_pass.ok_or("Set a recovery passphrase first.")?;
        if pass.chars().count() < 12 { return Err("Use at least 12 characters for the recovery passphrase.".into()); }
        let (dev, vk) = (Device::new(), random::<32>());
        let file = new_file(&dev, &vk, pass)?;
        dev.store()?;
        Open { file, vk, items: vec![] }
    };
    o.items.retain(|i| i.name != name);
    o.items.push(Item { name: name.trim().into(), origin: origin.clone(), user: user.trim().into(), secret });
    save(&o)?;
    log(by, name, &origin, "added");
    Ok(format!("Saved {} for {origin}.", name.trim()))
}

pub fn remove(name: &str, by: &str) -> Result<String, String> {
    let mut o = unlock()?;
    let n = o.items.len();
    o.items.retain(|i| i.name != name);
    if o.items.len() == n { return Err(format!("Nothing named {name}.")); }
    save(&o)?;
    log(by, name, "", "removed");
    Ok(format!("Removed {name}."))
}

// ---------- `maev vault ...` ----------

fn ask(prompt: &str) -> Zeroizing<String> {
    use std::process::{Command, Stdio};
    eprint!("{prompt}");
    let _ = Command::new("stty").arg("-echo").stdin(Stdio::inherit()).stderr(Stdio::null()).status();
    let mut s = Zeroizing::new(String::new());
    let _ = std::io::stdin().read_line(&mut s);
    let _ = Command::new("stty").arg("echo").stdin(Stdio::inherit()).stderr(Stdio::null()).status();
    eprintln!();
    let n = s.trim_end_matches(['\n', '\r']).len();
    s.truncate(n);
    s
}

fn new_pass() -> Result<Zeroizing<String>, String> {
    let p = ask("New recovery passphrase (12+ characters; the only way back if this Mac's key is lost): ");
    if p.chars().count() < 12 { return Err("Use at least 12 characters.".into()); }
    if *ask("Again: ") != *p { return Err("The passphrases differ.".into()); }
    Ok(p)
}

fn run(args: &[String]) -> Result<String, String> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["add", name, site] => {
            origin_of(site).ok_or("The site must be an https address, like https://bank.com.")?;
            let pass = if exists() { None } else { Some(new_pass()?) };
            eprint!("Username or email (Enter for none): ");
            let mut user = String::new();
            let _ = std::io::stdin().read_line(&mut user);
            let secret = ask(&format!("Password, card number or code for {name} (hidden): "));
            put(name, site, &user, secret, pass.as_deref().map(|p| p.as_str()), "cli")
        }
        ["list"] => { load_file()?; Ok(entries()?.iter().map(|(n, o, u)| format!("{n}\t{o}\t{u}")).collect::<Vec<_>>().join("\n")) }
        ["remove", name] => remove(name, "cli"),
        ["recover"] => {
            let file = load_file()?;
            let vk = unwrap_recovery(&ask("Recovery passphrase: "), &file["recovery"])?;
            let items = parse(&open(&vk, b"maev-vault-v1/items", &file["items"])?)?;
            let dev = Device::new();
            let mut file = file;
            file["device"] = wrap_for(&PublicKey::from(&dev.x()), &dev.kem().1, &vk);
            save(&Open { file, vk, items })?;
            dev.store()?;
            log("cli", "", "", "recovered");
            Ok("Recovered: this Mac has a new vault key.".into())
        }
        _ => Err("Usage: maev vault add <name> <https://site> | list | remove <name> | recover".into()),
    }
}

/// `maev vault ...`: the human's way to manage secrets. There is no command that prints a secret.
pub fn cli(args: &[String]) -> i32 {
    match run(args) { Ok(s) => { println!("{s}"); 0 } Err(e) => { eprintln!("{e}"); 1 } }
}

#[test]
fn lock_round_trip() {
    let (dev, vk) = (Device::new(), random::<32>());
    let file = new_file(&dev, &vk, "correct horse battery").unwrap();
    assert_eq!(*unwrap_with(&dev, &file["device"]).unwrap(), *vk);
    assert!(unwrap_with(&Device::new(), &file["device"]).is_err(), "another device's keys must not open it");
    assert_eq!(*unwrap_recovery("correct horse battery", &file["recovery"]).unwrap(), *vk);
    assert!(unwrap_recovery("wrong", &file["recovery"]).is_err());
    let mut tampered = file["device"].clone();
    tampered["eph"] = hex(PublicKey::from(&StaticSecret::random_from_rng(OsRng)).as_bytes()).into();
    assert!(unwrap_with(&dev, &tampered).is_err(), "a swapped X25519 half must fail");

    let items = vec![Item { name: "bank".into(), origin: "https://bank.com".into(), user: "me@x.com".into(), secret: Zeroizing::new("p\tä\nss".into()) }];
    let blob = seal(&vk, b"maev-vault-v1/items", &encode(&items));
    let back = parse(&open(&vk, b"maev-vault-v1/items", &blob).unwrap()).unwrap();
    assert_eq!((back[0].name.as_str(), back[0].origin.as_str(), back[0].user.as_str(), back[0].secret.as_str()), ("bank", "https://bank.com", "me@x.com", "p\tä\nss"));
    assert!(open(&vk, b"maev-vault-v1/device", &blob).is_err(), "a blob moved to another slot must fail");
}

#[test]
fn origins() {
    assert_eq!(origin_of("https://Bank.com:443/login?x").as_deref(), Some("https://bank.com"));
    assert_eq!(origin_of("https://user@bank.com:8443/").as_deref(), Some("https://bank.com:8443"));
    assert_eq!(origin_of("http://bank.com"), None);
    assert_eq!(origin_of("http://localhost:3000/a").as_deref(), Some("http://localhost:3000"));
    assert_eq!(origin_of("javascript:alert(1)"), None);
    assert_ne!(origin_of("https://bank.com.evil.io"), origin_of("https://bank.com"));
    assert!(same_site("https://linkedin.com", "https://www.linkedin.com"));
    assert!(same_site("https://www.linkedin.com", "https://linkedin.com"));
    assert!(!same_site("https://linkedin.com", "https://evil.linkedin.com"));
    assert!(!same_site("https://linkedin.com", "http://www.linkedin.com"));
    assert!(!same_site("https://bank.com", "https://www.bank.com.evil.io"));
}
