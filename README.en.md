<div align="center">

<img src="assets/readme/logo.svg" alt="Looklook" width="88" height="88">

# Looklook

**Run Claude Code, Codex, Antigravity or any CLI agent on your own machine. Check on it from your phone.**

Persistent sessions powered by `looklook-termd`. Close the tab and the work keeps going. No VPN, no port forwarding — use any phone browser, or install the Android app to remotely control your computers with fast multipath reconnection.

[![GitHub stars](https://img.shields.io/github/stars/aidever/looklook-oss?style=flat&logo=github&color=6366f1)](https://github.com/aidever/looklook-oss/stargazers)
[![Release](https://img.shields.io/github/v/release/aidever/looklook-oss?label=release&color=0ea5e9)](https://github.com/aidever/looklook-oss/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/aidever/looklook-oss/total?color=10b981)](https://github.com/aidever/looklook-oss/releases)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue)](LICENSE)
[![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows%20%7C%20Android-lightgrey)](#platforms)

[Website](https://looklook.dev) · [Download](https://looklook.dev/download) · [Docs](https://looklook.dev/docs) · [Roadmap](https://looklook.dev/roadmap) · [Releases](https://github.com/aidever/looklook-oss/releases)

[简体中文](README.md) · **English**

[![Watch Looklook in 36 seconds](assets/readme/hero.png)](https://looklook.dev/media/looklook-promo-en.webm)

<sub>▶ Click to watch the 36-second demo</sub>

</div>

## Why Looklook

You start a long Claude Code, Codex or Antigravity task, then you have to leave the desk. The agent stops to ask a question or wait for approval, and nobody answers until you're back.

Looklook puts every AI session, persistent terminal, file browser, Git view and built-in browser workspace on your laptop, Linux server or homelab behind one personal address. Open it in any phone browser, read what the agent did, tap to approve, type a reply or paste a screenshot, and walk away again. The session keeps running on your machine.

## Quick start

```bash
curl -fsSL https://looklook.dev/install.sh | sh   # Linux / macOS: installs a background service, verifies SHA-256
looklook login                                    # optional: turn on remote access, approve from your phone
```

It works right away, no account needed: open `http://127.0.0.1:1234` on that machine, or turn on LAN access to reach it from phones on the same Wi‑Fi. To use it from anywhere, run `looklook login` to turn on remote access; your personal address is shown after you sign in. On Windows and macOS you can use the [desktop installer](https://looklook.dev/download) instead; on Android you can also install the [Android remote-control app](https://github.com/aidever/looklook-oss/releases/tag/android-v0.1.0) to control your computers' AI agents and terminals on the go.

## Free and Remote

|  | Free | Remote |
| --- | --- | --- |
| Price | Free, no account | Free for your first year, then tentatively $7.77/month (¥9.99 in China) |
| Persistent `looklook-termd` terminals that survive closed tabs & restarts | ✓ | ✓ |
| Claude Code, Codex, Antigravity, OpenCode or any CLI | ✓ | ✓ |
| Native chat view, task board, built-in assistant & multi-agent workbench | ✓ | ✓ |
| Files & Office/PDF preview, Git-backed Markdown docs, Git, SSH hosts & Facet browser workspaces | ✓ | ✓ |
| Multi-account quota tracking, Claude Translator, MCP tools, Resource Guardian & 30-day host monitor | ✓ | ✓ |
| Notifications (Feishu / Lark interactive cards, WeCom, DingTalk, Bark, ntfy) | ✓ | ✓ |
| Open it from phones on the same Wi‑Fi | ✓ | ✓ |
| Open it from anywhere in any browser (personal https address, end-to-end encrypted) | — | ✓ |
| WebRTC peer-to-peer first, encrypted relay fallback, plus optional direct HTTPS | — | ✓ |
| Up to 7 machines on one page, shared PCs via access code & live view-only share links | — | ✓ |
| Settings synced between machines | — | ✓ |

Prices are tentative and may go up or down with server costs when paid plans open; payment isn't open yet.

## What it does

- **Native chat for top CLIs + any shell.** Built-in chat UIs for **Claude Code, Codex and Antigravity** (command cards, diff review, tap-to-approve, image attachments, per-account usage & output speed stats, cross-session references and handoff). Gemini CLI, OpenCode, Kimi, Qwen Code, htop and vim run in the terminal as is — with subscriptions, API keys, Bedrock, Vertex or your own gateway.
- **Custom persistent terminal daemon.** Our cross-platform Rust daemon `looklook-termd` replaces manual tmux setup, with zstd streaming compression, a phone key bar (Esc, Tab, arrows, Ctrl combos) and OSC 52 clipboard. Closed tabs, dropped connections and zero-restart hotpatches never kill your session.
- **Built-in AI assistant & multi-agent workbench.** A persistent assistant with hybrid memory recall, scheduled jobs and cross-session search, plus a visual multi-agent orchestration workbench with live node inspection for complex workflows.
- **Claude Translator (egress-IP aligned).** Automatically aligns prompt language with your current egress IP region (with leak guard) and translates Claude replies, plans, todos, subagents, tool notes and thinking blocks back, with a one-tap translated / bilingual / original toggle.
- **Multi-machine & shared collaboration.** Sign in on up to 7 machines per account; the same repo across machines merges into one project and sessions group into "needs you / working / just finished". Connect directly to shared PCs with an access code, or share read-only live viewing links (`/s/chat/<token>`).
- **Files, Docs, Git, SSH & browser workspaces.** Browse and preview files (PDF, Word, Excel and Git-backed project Markdown docs), drag-and-drop folders with batch progress/retry (`rz`/`sz` and `trzsz` work too), stage and commit Git changes, manage encrypted SSH hosts, and open built-in **Facet browser workspaces** for live page viewing and scoped AI control.
- **Built for headless servers & Resource Guardian.** Runs as a systemd user service or launchd agent with zero-restart hotpatches. Includes a 30-day SQLite host monitor (CPU, memory, swap, disk, network), **Resource Guardian** tiered alerts & cleanup (with assistant troubleshooting), plus per-device egress IP monitoring and AI network diagnostics.
- **Notifications & safety net.** Feishu / Lark interactive cards (approve, deny, reply or keep chatting), WeCom, DingTalk, Bark and ntfy with quiet hours, batching and stuck reminders. Dangerous commands pause for confirmation, and every turn saves a checkpoint you can roll back to.

## How it compares

|  | Looklook | Claude Code Remote Control | Codex remote | Happy | SSH + VPN + tmux |
| --- | --- | --- | --- | --- | --- |
| Install on the phone | Nothing, any browser | Claude app | ChatGPT app | Happy app | SSH app + VPN app |
| Agents | Native Claude Code / Codex / Antigravity + any CLI | Claude Code only | Codex only | Claude Code, Codex | Any CLI |
| Sign-ins that work | Subscriptions, API keys, Bedrock, Vertex, multi-account switching | claude.ai subscription only | ChatGPT account | Whatever your CLI uses | Whatever your CLI uses |
| What you see | Native chat + persistent terminal + files / Git / browser workspace | Chat | Chat | Chat | Full terminal |
| Network setup | None (WebRTC P2P / encrypted relay / optional direct HTTPS) | None | None | None | VPN on every device |
| Sessions survive a closed tab | Yes, `looklook-termd` persistent daemon | Yes | Yes | Yes | If you set up tmux |
| Several machines on one page | Up to 7 + shared PCs via access code | — | — | Yes | One at a time |
| Phone keyboard for Esc / Ctrl / arrows | Yes | Not a terminal | Not a terminal | Not a terminal | Depends on the app |

## How it works

```
phone / any browser ◀══ WebRTC E2E encrypted (P2P first / relay fallback) ══▶ Looklook client ──▶ looklook-termd
                                   ▲                                                 │
                                   └── platform: accounts, signaling, short tokens   └── optional: direct HTTPS (Let's Encrypt IP cert)
```

- Remote console and terminal traffic travels over an end-to-end encrypted WebRTC channel ([`src/rtc/`](client/src/rtc)) directly between your browser and your machine, peer-to-peer when possible and through an encrypted relay otherwise. The client connects outbound, so no inbound ports are needed.
- Servers with a public IP can also enable direct HTTPS ([`src/direct_tls.rs`](client/src/direct_tls.rs)), automatically issuing a Let's Encrypt IP certificate so your browser connects straight to the machine without a relay.
- Each remote request carries a short-lived token signed by the platform. **This app verifies it** before anything reaches a terminal or API ([`src/gateway/`](client/src/gateway)). `looklook-termd` communicates only over a local Unix socket / Windows Named Pipe.
- The local console listens on `0.0.0.0:1234` but only allows this machine by default. LAN access and an IP allowlist are opt-in, and an access code is optional ([`src/gateway/access.rs`](client/src/gateway/access.rs)).
- Running in Docker? The host's browser reaches the container through a gateway (e.g. `172.17.0.1`), not `127.0.0.1`. Start with `--local-from 172.17.0.1` (or `LOOKLOOK_LOCAL_FROM`, comma-separated IPs or ranges) to treat it as this machine, so local-only settings such as the MCP token can be changed there.

## Security, plainly

- **End-to-end encrypted all the way:** remote console, chat, file and terminal traffic goes over an encrypted WebRTC channel ([`src/rtc/`](client/src/rtc)); relays only forward ciphertext and cannot read or store your content. Both sides' key fingerprints are vouched for by platform-issued credentials and the machine's device key.
- **Your data stays local.** Sessions, project files and SSH credentials (encrypted locally with ChaCha20-Poly1305) live on your own machine.
- **We never touch your AI tokens.** Looklook starts the official `claude`, `codex` and `agy` CLIs on your machine — it never reads, stores or forwards your subscription tokens and doesn't impersonate an official client.
- **Releases are built here.** The `client-linux`, `client-windows` and `client-macos` workflows in this repo each build one platform into a beta pre-release, and `client-release` promotes it to stable once all three are in. Every package is published with `SHA256SUMS`. The installer and the in-app updater verify the checksum. Signed update manifests and code-signed or notarized installers are next on the roadmap. Today, Windows SmartScreen and macOS Gatekeeper will warn on first run.

Found a vulnerability? See [SECURITY.md](SECURITY.md).

## Usage statistics

Usage statistics are enabled by default, including when signed out. Update checks to the configured HTTPS server include one extra field, a random installation ID. The server estimates country and region from the public IP and stores only a hash of the ID, approximate region and last report time. Administrators see 30-day counts by region. Statistics are independent of accounts and exclude hostnames, commands, files and chats.

Turn it off under **Settings → About Looklook → Usage statistics**, or set `LOOKLOOK_TELEMETRY=0` or `DO_NOT_TRACK=1` before startup. This stops future reports. Daily cleanup removes records older than 30 days.

## What's open and what's hosted

This repository is the **desktop app / client** (`client/`) and the **client ↔ server protocol** (`protocol/`). The client is under AGPL-3.0-or-later and the protocol under MIT (see [License](#license)). The client works fully on your machine and LAN without signing in. Remote access goes through the hosted Looklook service (accounts, relays, personal addresses) and needs a Looklook account: free for your first year; see [Free and Remote](#free-and-remote) for pricing after that.

## Platforms

| Platform | Package | Notes |
| --- | --- | --- |
| Linux x86_64 / arm64 | `.tar.gz` + `install.sh` (systemd user service) | Works headless |
| macOS (Apple silicon) | `.dmg` desktop app, or `.tar.gz` + `install.sh` | Not notarized yet |
| Windows x86_64 | `-setup.exe` desktop app, or `.zip` | **Beta**; not code-signed yet |

## FAQ

**Does it work with my Claude / ChatGPT subscription?** Yes. Looklook doesn't touch your agent's login. Whatever works in your terminal (subscription, API key, Bedrock, Vertex, a custom gateway) works through Looklook.

**Will my Claude or ChatGPT account get flagged for using a third-party tool?** Looklook just starts the official `claude`, `codex` and `agy` CLIs, the same as typing them in a terminal; they handle sign-in and store their own tokens. Looklook never reads, stores or forwards your subscription tokens and doesn't impersonate an official client. Extra Claude Code accounts are separate config directories started with the official `CLAUDE_CONFIG_DIR` ([`src/claude_profiles.rs`](client/src/claude_profiles.rs)).

**Do I need a public IP or to open a port?** No. The app connects out to a relay and attempts WebRTC peer-to-peer, so it works behind NAT, CGNAT and home routers. If you do have a public IP, optional direct HTTPS is also supported.

**What happens if my phone's connection drops?** Nothing on your machine. The session is kept alive by `looklook-termd`; reopen the page and you're back where you were.

**Can I use it without the hosted service?** The local console on port 1234 works on your machine and, if you allow it, on your LAN. Access from outside goes through the hosted signaling and relays.

## Roadmap

Next up: signed updates and code-signed/notarized installers, more notification channels (Slack, Telegram, email…), cloud agents, cloud team collaboration, and more relay regions. See the [full roadmap](https://looklook.dev/roadmap). Feature requests and 👍 votes in [Issues](https://github.com/aidever/looklook-oss/issues) shape the order.

## Support the project

If Looklook saves you a trip back to your desk, **[give it a ⭐ star](https://github.com/aidever/looklook-oss/stargazers)**. It's the main way other developers find it. Telling a friend who runs agents all day helps too.

[![Star History Chart](https://api.star-history.com/svg?repos=aidever/looklook-oss&type=Date)](https://star-history.com/#aidever/looklook-oss&Date)

## Build

Requires Rust, Node.js 20+, and python3 + fontTools (fonts).

```bash
cd client
npm ci && npm run build                        # web console → static/
scripts/fetch-vendor.sh fonts linux-x86_64     # fonts & bundled tools → vendor/ (SHA-256 checked)
cargo build --release                          # → target/release/looklook and looklook-termd
```

Checks: `cargo test`, `cargo clippy --all-targets`, `npm run check:locales`. See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

| Directory | Contents |
| --- | --- |
| `client/` | The client: Rust service, persistent terminal daemon (`crates/termd`, `crates/term-core`, `crates/term-gpu`) and React console (`src-ui/`) |
| `protocol/` | Client ↔ server protocol: request signing, gateway tokens, DTOs, error codes |

## License

The client (`client/`) is licensed under the [GNU Affero General Public License v3.0 or later](LICENSE). If you run a modified version that people use over a network, you must offer them its source (AGPL section 13). The app's Settings page links to this repository.

The protocol crate (`protocol/`) stays under [MIT](protocol/LICENSE) because the hosted service uses it too.

Client releases up to and including 1.34.0 were published under MIT and stay available under MIT. All copyright holders agreed to the change.

The chat view adapts parts of CloudCLI UI (https://github.com/siteboon/claudecodeui); see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Bundled third-party components are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). The license covers the code only; the Looklook / 看看 name and logo are not licensed for use by forks.
