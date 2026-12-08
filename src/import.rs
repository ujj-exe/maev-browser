//! Import sign-ins (cookies) from Chrome and Brave on this Mac, every profile.
//!
//! Their cookie stores are SQLite files; values are encrypted with AES-128-CBC under a key derived from a
//! password in the macOS Keychain ("Chrome Safe Storage" / "Brave Safe Storage"). Reading that password makes
//! macOS ask the user once. Uses the system's sqlite3 and CommonCrypto: no new dependencies.

use std::path::PathBuf;
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Browser { Chrome, Brave }

impl Browser {
    pub fn name(self) -> &'static str { match self { Browser::Chrome => "Chrome", Browser::Brave => "Brave" } }
    fn dir(self) -> PathBuf {
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join("Library/Application Support");
        match self { Browser::Chrome => home.join("Google/Chrome"), Browser::Brave => home.join("BraveSoftware/Brave-Browser") }
    }
    fn keychain(self) -> (&'static str, &'static str) {
        match self { Browser::Chrome => ("Chrome Safe Storage", "Chrome"), Browser::Brave => ("Brave Safe Storage", "Brave") }
    }
    pub fn installed(self) -> bool { self.dir().join("Local State").exists() }
}

/// One cookie, decrypted, in Chromium's own terms (times: microseconds since 1601).
pub struct Cookie { pub host: String, pub name: String, pub value: String, pub path: String,
    pub expires: i64, pub secure: bool, pub http_only: bool, pub same_site: i64 }

#[link(name = "System")]
unsafe extern "C" {
    fn CCKeyDerivationPBKDF(alg: u32, pw: *const u8, pw_len: usize, salt: *const u8, salt_len: usize,
                            prf: u32, rounds: u32, key: *mut u8, key_len: usize) -> i32;
    fn CCCrypt(op: u32, alg: u32, options: u32, key: *const u8, key_len: usize, iv: *const u8,
               data_in: *const u8, in_len: usize, data_out: *mut u8, out_avail: usize, out_moved: *mut usize) -> i32;
}

/// Chromium's macOS key: PBKDF2-HMAC-SHA1(password, "saltysalt", 1003 rounds), 16 bytes.
fn derive(password: &[u8]) -> [u8; 16] {
    let mut key = [0u8; 16];
    // kCCPBKDF2 = 2, kCCPRFHmacAlgSHA1 = 1
    unsafe { CCKeyDerivationPBKDF(2, password.as_ptr(), password.len(), b"saltysalt".as_ptr(), 9, 1, 1003, key.as_mut_ptr(), 16) };
    key
}

/// "v10" + AES-128-CBC (IV of 16 spaces, PKCS7). Stores from schema 24 on put SHA-256(host) before the value.
fn decrypt(key: &[u8; 16], blob: &[u8], hashed: bool) -> Option<String> {
    let data = blob.strip_prefix(b"v10")?;
    let mut out = vec![0u8; data.len() + 16];
    let mut n = 0usize;
    // kCCDecrypt = 1, kCCAlgorithmAES = 0, kCCOptionPKCS7Padding = 1
    let ok = unsafe { CCCrypt(1, 0, 1, key.as_ptr(), 16, [b' '; 16].as_ptr(), data.as_ptr(), data.len(), out.as_mut_ptr(), out.len(), &mut n) };
    if ok != 0 { return None; }
    out.truncate(n);
    let plain = if hashed && out.len() >= 32 { &out[32..] } else { &out[..] };
    String::from_utf8(plain.to_vec()).ok()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect()
}

/// Every cookie in every profile of `b`. Asks the Keychain (macOS shows its prompt) for the key.
pub fn read(b: Browser) -> Result<Vec<Cookie>, String> {
    if !b.installed() { return Err(format!("{} isn't installed", b.name())); }
    let (service, account) = b.keychain();
    // Read in this process, not via /usr/bin/security: an "Always Allow" then trusts Maev alone. Granted to the
    // security tool, it would let any local program read this browser's cookie key without a prompt.
    let mut pw = security_framework::passwords::get_generic_password(service, account)
        .map_err(|_| format!("Maev wasn't allowed to read {}'s key", b.name()))?;
    let key = derive(String::from_utf8_lossy(&pw).trim().as_bytes());
    zeroize::Zeroize::zeroize(&mut pw);
    let mut all = Vec::new();
    let profiles = std::fs::read_dir(b.dir()).map_err(|e| e.to_string())?.flatten().map(|e| e.path())
        .filter(|p| p.join("Cookies").exists());
    for p in profiles {
        // immutable=1: read the file as is, even while the browser has it open.
        let uri = format!("file:{}?immutable=1", p.join("Cookies").display());
        let q = "select (select value from meta where key='version'), host_key, name, path, expires_utc, is_secure, is_httponly, samesite, hex(encrypted_value), hex(value) from cookies";
        let out = Command::new("/usr/bin/sqlite3").args(["-separator", "\u{1f}", &uri, q]).output().map_err(|e| e.to_string())?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let f: Vec<&str> = line.split('\u{1f}').collect();
            let [ver, host, name, path, exp, sec, http, ss, enc, plain] = f[..] else { continue };
            let hashed = ver.parse::<u32>().unwrap_or(0) >= 24;
            let value = if enc.is_empty() { String::from_utf8(unhex(plain)).ok() } else { decrypt(&key, &unhex(enc), hashed) };
            let Some(value) = value else { continue };
            all.push(Cookie { host: host.into(), name: name.into(), value, path: path.into(), expires: exp.parse().unwrap_or(0),
                secure: sec == "1", http_only: http == "1", same_site: ss.parse().unwrap_or(-1) });
        }
    }
    Ok(all)
}

/// Most-visited pages of every profile of `b`, as (unix seconds, url, title). History isn't encrypted: no prompt.
pub fn read_history(b: Browser) -> Result<Vec<(u64, String, String)>, String> {
    if !b.installed() { return Err(format!("{} isn't installed", b.name())); }
    let mut all = Vec::new();
    let profiles = std::fs::read_dir(b.dir()).map_err(|e| e.to_string())?.flatten().map(|e| e.path())
        .filter(|p| p.join("History").exists());
    for p in profiles {
        let uri = format!("file:{}?immutable=1", p.join("History").display());
        let q = "select last_visit_time, url, title from urls where hidden = 0 and url like 'http%' order by visit_count desc limit 3000";
        let out = Command::new("/usr/bin/sqlite3").args(["-separator", "\u{1f}", &uri, q]).output().map_err(|e| e.to_string())?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut f = line.splitn(3, '\u{1f}');
            let (Some(t), Some(url), title) = (f.next(), f.next(), f.next().unwrap_or("")) else { continue };
            // Chromium time: microseconds since 1601.
            let secs = (t.parse::<u64>().unwrap_or(0) / 1_000_000).saturating_sub(11_644_473_600);
            all.push((secs, url.to_string(), title.to_string()));
        }
    }
    Ok(all)
}

#[test]
fn chromium_crypto() {
    // Encrypt with the same primitives, then decrypt through `decrypt` (with and without the host hash).
    let key = derive(b"peanuts");
    let enc = |plain: &[u8]| {
        let mut out = vec![0u8; plain.len() + 32];
        let mut n = 0usize;
        unsafe { CCCrypt(0, 0, 1, key.as_ptr(), 16, [b' '; 16].as_ptr(), plain.as_ptr(), plain.len(), out.as_mut_ptr(), out.len(), &mut n) };
        out.truncate(n);
        [b"v10".to_vec(), out].concat()
    };
    assert_eq!(decrypt(&key, &enc(b"session=abc"), false).as_deref(), Some("session=abc"));
    assert_eq!(decrypt(&key, &enc(&[[7u8; 32].to_vec(), b"tok".to_vec()].concat()), true).as_deref(), Some("tok"));
    assert_eq!(unhex("4d61"), b"Ma");
}
