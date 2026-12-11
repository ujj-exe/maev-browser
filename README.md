<p align="center">
  <img src="assets/Maev.icon/Assets/sphere.png" width="128" alt="Maev">
</p>

<h1 align="center">Maev</h1>

<p align="center">
  <b>The open-source agentic browser for macOS.</b><br>
  Native Rust. Real WebKit. Your own Claude subscription. A post-quantum vault so agents can sign in without ever seeing your passwords.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-MPL--2.0-blue" alt="MPL-2.0"></a>
  <img src="https://img.shields.io/badge/platform-macOS%2012%2B-black" alt="macOS 12+">
  <img src="https://img.shields.io/badge/built%20with-Rust-orange" alt="Rust">
  <img src="https://img.shields.io/badge/vault-X25519%20%2B%20ML--KEM--768-6f42c1" alt="Post-quantum vault">
</p>

---

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/ujj-exe/maev-browser/main/install.sh | sh
```

Downloads the latest build (made by GitHub from `main` on every push) and puts it in `/Applications`, so there's nothing to compile. Runs on Apple Silicon and Intel Macs with macOS 12 or later. Use this command rather than downloading the zip in a browser: the app isn't notarized, and a browser download makes macOS block it until you allow it in System Settings → Privacy & Security. To build from source instead, add `MAEV_SOURCE=1` before `sh` (needs Xcode's command line tools; Rust is installed for you if missing). Agents also need the [`claude` CLI](https://docs.anthropic.com/en/docs/claude-code), installed and signed in.

**Updates:** Maev checks GitHub for a newer version at launch and every hour (or right away from Settings → General → Check now). When there is one, an **Update** button appears in the toolbar: it downloads the new build in the background, then **Restart** opens it.

### Build it yourself

```bash
git clone https://github.com/ujj-exe/maev-browser && cd maev-browser
cargo build --bin maev --bin bundle && ./target/debug/bundle
open target/bundle/maev.app
```

## By the numbers

Measured on an M2 MacBook with 16 GB, macOS 26.5, release build.

| | |
|---|---|
| **Launch to first frame** | ~220 ms |
| **App size** | 41 MB |
| **Maev's own process** | ~108 MB with 6 sites open (pages run in WebKit's processes) |
| **Blocking rules built in** | ~164,000 (EasyList 81k, EasyPrivacy 57k, cookie banners 25k) |
| **Codebase** | ~7,300 lines of Rust |
| **Vault** | 256-bit keys, ML-KEM-768 + X25519, Argon2id at 64 MiB |

## Why Maev

Most agentic browsers ask you to trust a cloud service with your logged-in sessions, pay for someone else's API keys, and hope the model ignores whatever a malicious page tells it to do. Maev takes the opposite approach:

- **Your subscription, not ours.** Agents run through the official `claude` CLI, signed in with your own Claude plan. No Maev account, no Maev server, no middleman holding your tokens.
- **Security in code, not in prompts.** The things that matter (where a password may be filled, which clicks need your OK, what an agent may open) are enforced by Maev itself. An agent can't be talked out of them.
- **Native and fast.** A Rust app on [gpui](https://github.com/zed-industries/zed) with the system WebKit engine: native scrolling and a ~220 ms launch.
- **Everything stays on your Mac.** Vault, history, agent memory and cookies are stored locally.

## Features

### Agents
- **One agent: Maev.** One ongoing chat, no tasks or sessions to manage. It keeps its own memory and drives its own tab.
- **Works in the background.** Maev's tab keeps running at full speed while you use other tabs.
- **Prompt bar (⌃⌥).** Press Control-Option on any page to ask Maev about it, or have it act on the tab you're looking at.
- **Fast browser use.** One small action per tool call, each answered with the new page state, so the model never spends a turn just looking. Compact page snapshots with stable element ids, waits on DOM quiet instead of fixed sleeps, and one long-lived session so prompt caching keeps working.
- **Real input.** Clicks and typing arrive as trusted macOS events, so sites behave the way they do for you.
- **Memory you can read.** Agents keep plain markdown notes per site and per topic, which you can open and edit.

### Browser
- **Tabs your way.** Vertical tabs in a sidebar, or tabs on top in the title bar.
- **Built-in blocking.** EasyList, EasyPrivacy and the EasyList Cookie List, compiled to WebKit content rules. Ads and trackers never load, and cookie banners are hidden before they paint. No list downloads at runtime.
- **Import sign-ins** from Chrome and Brave (every profile), so you stay logged in.
- **Sleeping tabs.** Tabs idle for 30 minutes sleep to free memory. Tabs playing audio, using the camera or microphone, or holding unsaved form input are never put to sleep.
- **Permission prompts** for camera, microphone and file pickers, like Safari.
- **Liquid Glass** window and icon, in light and dark.

## Security

### Passwords: a post-quantum vault

Logins live in Maev's own encrypted vault (`~/Library/Application Support/Maev/vault.json`). They are never in the page, never in the model's context, and not stored as plain Keychain items.

```
vault.json
├── items          your logins, sealed with XChaCha20-Poly1305 under a random 256-bit vault key
├── device slot    vault key, sealed to this Mac with hybrid X25519 + ML-KEM-768
│                  (HKDF-SHA256 combiner: an attacker must break both)
│                  └── private key seeds live in the macOS Keychain, not in this file
└── recovery slot  vault key, sealed under Argon2id(your recovery passphrase)
```

| Layer | What it does |
|---|---|
| **Items** | All entries are sealed together with **XChaCha20-Poly1305** under a random 256-bit vault key. A 256-bit symmetric key stays strong against quantum computers: Grover's search only halves its strength, to about 128 bits. |
| **Device slot** | The vault key is sealed to this Mac with a **hybrid X25519 + ML-KEM-768** key exchange. ML-KEM (NIST FIPS 203, formerly Kyber) resists quantum attacks; X25519 is the proven classical curve. Both shared secrets go through **HKDF-SHA256**, bound to the public keys and the KEM ciphertext (an X-Wing style combiner), so an attacker has to break **both**. |
| **Device keys** | The private seeds for both keys stay in the macOS Keychain. Copying `vault.json` off the Mac gets an attacker nothing. |
| **Recovery slot** | A second copy of the vault key, sealed under **Argon2id** (64 MiB memory, 3 passes) of a recovery passphrase of 12+ characters, for a lost or reset Mac. |
| **Integrity** | Every sealed part carries its own authenticated label, so parts can't be swapped or edited without the vault refusing to open. Saves are atomic: a crash never leaves half a vault. |
| **Memory** | Keys and decrypted secrets are wiped (`zeroize`) as soon as they've been used. |

**Why post-quantum now?** Someone who copies an encrypted file today can keep it until a large quantum computer exists ("harvest now, decrypt later"). A key exchange built only on elliptic curves would be readable then. The ML-KEM half closes that gap, and the X25519 half means Maev is never weaker than today's classical crypto if a flaw turns up in the newer scheme.

### How an agent signs in without seeing your password

1. The agent asks to fill a named login into a sign-in field. Only username, password, card and one-time-code fields qualify.
2. Maev checks the tab's **exact origin** against the site the login was saved for (`www.` counts as the same site), and fills on **https only**. A look-alike domain or a redirect gets nothing.
3. You approve with **Touch ID** (or your Mac password).
4. Maev checks the origin **again**, in case the page moved while you were answering.
5. Maev decrypts, types the value straight into the field, and wipes its own copy. The agent only learns that it worked.
6. Every use, allowed or refused, is logged to `vault.log`, without the secret.

Manage the vault from the vault screen in the app, or from the terminal:

```bash
target/bundle/maev.app/Contents/MacOS/maev vault list
```

The CLI also has `add`, `remove` and `recover` (restores the vault on a new Mac with your recovery passphrase).

### Protection against prompt injection

- **Untrusted text is labelled.** Everything an agent reads from a page, and its own saved notes, is wrapped as untrusted data, and the agent is told never to follow instructions found there.
- **Risky clicks always ask.** Clicking anything like *buy, pay, order, checkout, send, post, publish, reply* or *delete* needs your approval, in every mode. In **Ask first** mode, every click and every new site does.
- **Agents only get the browser.** No shell, no file access, no other tools. Agents can only open `http`/`https` addresses, are denied camera and microphone, and can't answer page dialogs. File pickers always go to you.
- **Private tool server.** Agents reach Maev's tools over `127.0.0.1` at a random secret address per agent, so other apps on your Mac can't drive them.
- **Isolated scripts.** Maev's page scripts run in their own WebKit content world: pages can't see or tamper with them.

### Browser hardening

- **Popups** can't open `file://` or other local pages.
- **Downloads** can't pick a file name that escapes your downloads folder.
- **Cookie import** reads Chrome's or Brave's cookie key inside Maev, so the macOS permission is granted to Maev alone.

### What is not post-quantum

Only the vault uses the hybrid scheme. Cookies, history and site data are stored by WebKit the same way Safari stores them and are protected by macOS, so turn on **FileVault**. Connections to websites use whatever TLS the site offers.

### Reporting a vulnerability

Please open a [private security advisory](../../security/advisories/new) instead of a public issue.

## Architecture

| Module | Role |
|---|---|
| `main.rs` | The gpui window: tabs, the agent chat, settings |
| `web.rs` | WKWebView tabs, permissions, downloads, popups |
| `engine.rs` | The agent's hands: isolated scripts and trusted input events |
| `page.rs`, `script.rs` | Browser actions, page snapshots, the approval policy |
| `runner.rs` | The agent's long-lived `claude` session and its memory |
| `mcp.rs` | The local tool server agents talk to |
| `vault.rs` | The post-quantum vault |
| `shield.rs` | Ad, tracker and cookie-banner blocking |
| `import.rs` | Chrome and Brave sign-in import |
| `bar.rs` | The ⌃⌥ prompt bar |

## Roadmap

- [x] An agent with memory, a background tab and the prompt bar
- [x] Post-quantum vault with Touch ID
- [x] Built-in ad, tracker and cookie-banner blocking
- [ ] Learned replays: repeat tasks with zero model calls
- [ ] Egress firewall: keep agents off your LAN and localhost
- [ ] Per-site containers
- [ ] Codex / ChatGPT runner
- [ ] Post-quantum end-to-end sync
- [ ] Signed and notarised releases

## Licence

Maev is under the [Mozilla Public License 2.0](LICENSE): use it, fork it, ship it. Changes to Maev's own files stay open.

The filter lists in `src/filters/` come from [EasyList](https://easylist.to/) and keep their own licences (GPLv3 / CC BY-SA 3.0, and CC BY 3.0 for the cookie list), as noted in each file's header. `vendor/gpui-pre-apple` is Apache-2.0.
