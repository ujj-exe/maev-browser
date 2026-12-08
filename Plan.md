# Maev: Plan

An open-source agentic browser, built in Rust, that runs on your own Claude or ChatGPT subscription, with security as the main point.

Goal: an open alternative to aside.com that is faster at browser use and safer for both the agent and the human.

---

## Principles

1. **Your subscription, not our API keys.** Run the official CLIs (`claude -p`, `codex exec`). They sign in with the user's own plan.
2. **Fastest browser use.** Cut model round trips and tokens, not just browser milliseconds.
3. **Security in code, not in prompts.** Rules the agent can't talk its way around.
4. **Protect the human too.** Network, identity and secrets protection applies to everyone using the browser.
5. **Minimal first.** Ship a small working core, then grow.

---

## Architecture

```
┌──────────────── Maev (Rust) ────────────────┐
│ Shell: window, tabs, sidebar UI             │
│ Engine: CEF (Chromium) via `cef` crate      │
│ Browser control: CDP (DevTools protocol)    │
│ MCP server (loopback + session token)       │
│ Policy: Ask first, hard blocks, firewall    │
│ Vault: local encrypted, Touch ID            │
└───────┬─────────────────────────────────────┘
        │ spawns, reads JSON events
┌───────▼──────────┐   ┌───────────────────┐
│ claude -p        │   │ codex exec --json │
│ --tools ""       │   │ (v0.3)            │
│ only mcp__maev__*│   │                   │
└──────────────────┘   └───────────────────┘
```

- The agent CLI gets **only** Maev's browser tools: no shell, no files, no web fetch, no other MCP servers (`--tools ""`, `--strict-mcp-config`).
- The MCP server listens on 127.0.0.1 only and needs a random token that changes every session.

---

## Engine decision

| Option | Site compatibility | Disk | RAM | Agent control | Effort |
|---|---|---|---|---|---|
| System WebKit (wry) | Safari-level | ~5 MB | Low | Slow (JS round trips) | Low |
| **CEF (Chromium)** | Chrome | ~150 MB | **Chrome-like** | Fast (CDP) | Medium |
| Drive installed Chrome | Chrome | tiny | Chrome | Fast | Low, but not our browser |
| Servo | Breaks many sites | ~50 MB | Low-medium | Fast | High |
| Chromium fork | Perfect | Large | Chrome | Fast | Months |

**Leaning towards CEF**, pending the RAM concern below.

### RAM: does CEF eat memory?

Yes, about as much as Chrome, because it *is* Chromium's process model:
- Base cost (browser, GPU and network processes): roughly 150–300 MB.
- Each site/tab renderer: roughly 50–200 MB+, depending on the site.
- WebKit on macOS is lighter, because it shares system frameworks already loaded by the OS.

It costs a bit less than Chrome itself (no sync, no extension services, no Chrome UI). Ways to keep it down:
- Cap renderer processes (`--renderer-process-limit`) and share processes across same-site tabs.
- Unload background tabs after N minutes, and restore them on click.
- Turn off features we don't use (spellcheck service, translate, media router, component updates).
- Agent tabs that the user isn't watching render offscreen and are closed when the task ends.
- Show RAM per tab in the UI so users can see the cost.

**Open decision:** CEF (compatibility + fast agent) vs WebKit (light). A hybrid with both engines doubles the work, so it's not planned.

---

## How Aside does it (reference)

- Their own lightweight Chromium fork, with Blink patched so background agent tabs keep a 1440×900 viewport and never take focus.
- The agent runs on pi-mono/core with 2 tools: a REPL and bash. It writes Playwright-style JS ("Asidewright") to drive pages, so one model turn performs many actions.
- A customised accessibility tree instead of raw CDP calls. Screenshot + click-at-coordinates as a fallback.
- Credentials autofilled without the model seeing them. Local embedding memory.

## Decision: Rust core + code mode

Everything we own is Rust: shell, CDP client, script sandbox, policy, vault, agent runner. The page engine is Chromium (C++), as with every real browser.

**Code mode (taken from Aside, made safer):**
- The agent has **one tool: `run_script(code)`**. It writes JS against a small Playwright-like `page` API (`goto`, `snapshot`, `click`, `fill`, `press`, `text`, `scroll`, `back`, `wait`).
- The script runs in **an embedded QuickJS sandbox inside the Rust process**. Its only access to the outside world is `page.*`, implemented in Rust over CDP: no bash, no file system, no network, no page-world `evaluate`.
- Every `page.*` call goes through the policy (Ask first, hard blocks) before reaching the browser.
- Unlike Aside, **no bash tool**. That's our security edge.

**Build order:**
1. **Step 1 (now):** the Rust agent core driving Chromium over CDP: a CLI `maev "task"` that launches an isolated Chrome profile. This is engine-agnostic, because CEF exposes the same CDP.
2. **Step 2:** a CEF shell (window, tabs, sidebar) on top of the same core, plus offscreen 1440×900 agent tabs.

## Decision: CEF + Rust (2026-12-07)

CEF gives our own window/UI, engine-level hooks (requests, cookies, vault fill) and in-process DevTools access, with prebuilt binaries and no patches to maintain. Fork Chromium only if we must patch Blink.

## UI

Layout like Aside's (our own look, name and icon; no copied branding):

- **Sidebar (left):** pinned sites row, Agents, Tasks (live spinner on running ones, View all), open tabs at the bottom. Collapsible.
- **Toolbar:** back, forward, reload, the address bar ("Search or type a URL"), vault key, extensions/menu.
- **New tab page:** centred prompt box ("Give Maev a task or ask anything, @ for context") with a Search / Ask toggle. Below it: + (attach), Project, Ask first toggle, model picker (Claude / ChatGPT models from your subscription) + effort.
- **Tasks / Routines:** cards with live status ("Working for 1m 48s"), the last 3 steps, and a live thumbnail of the agent's tab.

Our additions (security pitch, visible):
- A **shield** in the toolbar: blocked trackers/requests for this site, container, Tor on/off.
- The **vault key**: saved logins for this site, with Touch ID to fill.
- An **approval card** in the task when Ask first needs a yes/no.

How it's built (decided 2026-12-07): **native Rust UI with gpui** (+ `gpui-component` for shadcn-style components). Every page, user and agent, is rendered by **CEF offscreen**; frames arrive in Rust as GPU textures (IOSurface) that gpui draws.
- Lighter: no Chromium process for the UI (~50–100 MB less), instant start. Pages cost the same.
- Cleaner: one language, UI calls the core directly, no privileged internal web pages to attack.
- Fast computer use: agent screenshots come from frames we already hold (near-free vs 50–200 ms via CDP); agent tabs render offscreen at 1440×900 and never take focus.
- Costs: we forward input (IME, gestures, drag-and-drop, selection) and must bridge the accessibility tree to VoiceOver ourselves.
- First spike: one gpui window drawing a live CEF offscreen page; measure scroll smoothness and screenshot time.

**Spike result (2026-12-07): hybrid.**
- Offscreen for the visible tab felt laggy even with zero-copy GPU frames: no trackpad scroll phases, Chromium's own ~60 fps clock out of step with the display, ~12–17 ms scroll-to-paint. Vsync-driven frames (`external_begin_frame_enabled`) produced no frames with CEF 158 + shared textures.
- **Visible tab = native windowed CEF view** placed inside gpui's NSView (src/native.rs). Smooth like Chrome; IME and VoiceOver come for free. Needs gpui's NSApp to get Chromium's CrAppControlProtocol methods at runtime.
- **Agent tabs = offscreen** (zero-copy IOSurface → GPU copy ring → gpui `surface()`, src/gpu.rs + patched vendor/gpui-pre-apple). Screenshots come from those frames. `MAEV_OSR=1` shows the offscreen path in the window.

## Agent core: Kyno-style (decided 2026-12-07)

Taken from Kyno (`~/loom/agents/plan.md`):
- **An agent is a folder of markdown:** `job.md`, `prompt.md`, `anti-jobs.md`, `tools.md`, `model.md`, `memory/*.md`, `skills/*.md`, `routines/*.md`, plus Maev's own `sites/<domain>.md` (selectors, login flow, traps learned on that site).
- **Memory is markdown files in git, searched with grep**, with no vector database. Before a task, the agent greps `sites/` and `memory/` for the domain.
- **One long-lived session per agent:** a `claude -p --input-format stream-json --output-format stream-json` process driven from Rust, resumed by session id after a restart. No Node or Agent SDK layer.
- **Scripts first (Kyno D17):** a task that worked is saved as a script in `skills/` and replayed over CDP with no model. The model runs only to decide, write text, or repair a failed script.
- **Tools:** `run_script`, `remember`/`forget`, `fill_secret`. No bash, no files, no web fetch.
- **Context:** compaction between turns, plus a per-turn index line (`conversation/index.jsonl`), so no full conversation is ever sent to a model.

## Fastest browser use

The bottleneck is model round trips, so, in order of impact:

0. **Zero model turns on repeat tasks:** replay saved scripts (see Agent core). The model only steps in when a replay breaks.
1. **Code mode:** one model turn = a whole script of actions.
2. **Every script returns the new page state.** No separate read call after each step.
3. **Diffs, not full pages.** After the first snapshot, send only what changed (later).
4. **Compact DOM/accessibility snapshots** with stable element refs. Screenshots only on request.
5. **Real input through CDP** plus smart waits (network idle, DOM settle), never fixed sleeps.
6. **A long-lived CLI session per task.** No respawn per step, and prompt caching keeps working.
7. **Learned replays.** A successful run on a site is saved and replayed without the model next time.
8. **Parallel tabs** for independent subtasks.
9. **Fast model runs the steps, strong model repairs:** Haiku/Sonnet by default, Opus only when a script fails (the effort picker sets the default).
10. **In-process CDP, screenshots from frames we already hold, trackers blocked** (the firewall also makes pages load faster).

Measure: time to complete a fixed set of tasks, model calls per task, and tokens per task. Check with Ujjwal before running benchmarks (credit cost).

---

## Security

### Agent
- Least privilege: browser tools only.
- **Ask first** is a toggle on the prompt bar, chosen by the user per task:
  - On: clicks, typing and visits to a new domain need approval in the sidebar.
  - Off: only destructive or invasive actions need approval (send, post, pay, buy, delete, submit a form as the user), as in Kyno D14. An action the policy can't classify needs approval.
  - Either way, hard blocks always apply.
- Hard blocks: never type into password or card fields (except through the vault), and no `file:`, `javascript:`, `chrome:` or other non-web URLs.
- Prompt-injection defence: page text is labelled as untrusted data, and pages never reach the app's internal message channel.
- An audit log of every agent action.

### Network (user + agent)
- Per-site egress firewall (CEF request interception): trackers and unneeded third-party hosts blocked by default.
- Websites can't reach `localhost` or private LAN ranges (stops attacks on local devices).
- No WebRTC IP leak.
- Built-in Tor via `arti` (Rust), per tab or per site (v0.4).

### Identity
- Per-site containers: separate cookies and storage, so sites can't track you across each other.
- Fingerprint protection with small random noise, Brave-style (v0.4).
- Email aliases through an alias service (later; needs a service or server).

### Vault (humans + agents)
- **The agent never sees a secret.** It asks for a credential by name, and the vault fills it inside the browser process.
- Fills only on the exact matching site (also stops phishing for humans).
- Touch ID approval for each use, by a human or an agent.
- Secrets wiped from memory after use (`zeroize`), and every use logged.

### Crypto
- Local vault: Argon2id + XChaCha20-Poly1305, key held by the Secure Enclave or Keychain. AES-256-class symmetric encryption is already quantum-safe.
- Post-quantum only matters for **sync and sharing between devices** (record traffic now, decrypt later): a combined X25519 + ML-KEM-768 exchange, using RustCrypto crates. Needs a sync server (v0.4+).

---

## Roadmap

### v0.1: core agent browser
- [ ] Step 1: Rust CDP client + `page` API + QuickJS sandbox + `run_script` MCP tool
- [ ] Step 1: `claude -p` runner, Ask first (terminal prompt), hard blocks, audit log
- [ ] Step 1: isolated Chrome profile
- [ ] Step 2: CEF shell, one window, sidebar + page, offscreen agent tabs
- [ ] Snapshot diffs

### v0.2: protect the human
- [x] Vault (local, Touch ID, agent fills without seeing secrets; hybrid X25519 + ML-KEM-768 key wrap, `maev vault add|list|remove|recover`)
- [ ] Egress firewall + block LAN/localhost + WebRTC leak fix
- [ ] Per-site containers
- [ ] Memory controls (tab unloading, process cap, RAM per tab)

### v0.3: speed + choice
- [ ] Codex / ChatGPT runner
- [ ] Learned replays
- [ ] Multiple tabs + parallel subtasks

### v0.4: privacy
- [ ] Tor via `arti`
- [ ] Fingerprint protection
- [ ] Post-quantum E2E sync (needs a server)

---

## Open questions
1. Engine: CEF (Chrome compatibility, Chrome-like RAM) or WebKit (light, slower agent control)?
2. Should the vault move into v0.1 because security is the pitch?
3. License: MPL-2.0 or Apache-2.0?
4. ~~Platform~~ Decided: macOS only to start (2026-12-07).
6. Engine: "like Aside" = Chromium fork. Proposed path: stock Chromium + flags first, fork with a small patch set once a patch is truly needed.
5. Codex CLI isn't installed; install it now or wait until v0.3?

## Decision: WebKit replaces CEF (2026-12-08)

Spike (`src/bin/wk_spike.rs`, hidden 1440×900 WKWebView, macOS 26.5):
- Works: window ordered in at alpha 0 + private switches `_setWindowOcclusionDetectionEnabled:NO`, `_setHiddenPageDOMTimerThrottlingEnabled:NO`, `_setPageVisibilityBasedProcessSuppressionEnabled:NO` → page `visible`, timers ~83/s, rAF 60/s.
- Input: NSEvents sent straight to the web view's `mouseDown:`/`keyDown:` arrive as `isTrusted: true`. Routing through `NSWindow.sendEvent` does nothing when the window isn't key. Key events are async: await each before the next action.
- JS: `callAsyncJavaScript` in a named `WKContentWorld` is isolated from page globals both ways, ~3 ms round trip.
- Snapshot: `takeSnapshot` 20–40 ms, full page renders while hidden.
- Without the private switches, or with the window not ordered in: page `hidden`, timers 1/s, rAF 0, no input.
- Cost: private SPI (fine outside the App Store; recheck each macOS release).

Done (2026-12-08): CEF, the helper app, gpu.rs and the gpui IOSurface patch are gone (vendor/gpui-pre-apple is unused, left on disk).
- `src/web.rs`: WKWebView tabs, one delegate (popups → tabs, downloads, load tracking), user scripts in the `maev` world (favicon, audio, key counter), shield as WebKit content rule lists compiled from EasyList/EasyPrivacy/cookie list (cached by WebKit), ⌘ key routing, cookie import, data clearing. The agent's tab parks in an invisible window and moves into Maev's window when you look at it.
- `src/engine.rs` replaces CDP: JS in the isolated `maev` world (page helper preinstalled as a user script on the agent's tab), trusted NSEvent clicks acked by `_doAfterProcessingAllPendingMouseEvents:`, keys acked by a key-up counter, `insertText:` for fills, `takeSnapshot` JPEGs at 1280 px.
- Waits: an action that starts a page load (seen in `decidePolicyForNavigationAction`, before the input ack) waits for that page's commit, then DOM quiet. Measured: link click 0.56 s, Wikipedia search + Enter 2.0 s (was 7.6 s waiting for full load), fill 0.02–0.05 s, screenshot 0.07 s.
- Dropped: per-request firewall hooks (content rules are static), third-party cookie toggle (WebKit always blocks them).
