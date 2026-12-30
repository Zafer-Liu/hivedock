<div align="center">

<img src="./Logo/Banner.png" alt="HiveDock — One shared brain & loadout for all your AI coding agents" width="100%" />

# HiveDock

**One shared brain & loadout for all your AI coding agents.**
Sync **Memory**, **Skills**, and **MCP** across Claude Code, Codex, DeepSeek, Kimi, Copilot, Gemini CLI & 10+ clients — locally, in one native desktop app.

[![Version](https://img.shields.io/github/v/release/Zafer-Liu/hivedock?label=Version&color=blue)](./CHANGELOG.md)
[![Website](https://img.shields.io/badge/Website-HiveDock-F5A623?style=flat-square)](https://easysi.si)
[![Help Docs](https://img.shields.io/badge/Help%20Docs-15%20Guides-D97706?style=flat-square)](https://easysi.si/docs)
[![Discord](https://img.shields.io/badge/Discord-Community-5865F2?style=flat-square&logo=discord&logoColor=white)](https://discord.gg/37qjgNskwm)
[![License](https://img.shields.io/badge/License-Apache%202.0-yellow.svg)](LICENSE)
[![Stars](https://img.shields.io/github/stars/Zafer-Liu/hivedock?style=flat-square)](https://github.com/Zafer-Liu/hivedock/stargazers)
[![CI](https://img.shields.io/github/actions/workflow/status/Zafer-Liu/hivedock/ci.yml?style=flat-square&label=CI)](https://github.com/Zafer-Liu/hivedock/actions)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-blue?style=flat-square)](#install)
[![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?style=flat-square&logo=tauri)](https://tauri.app)
[![React](https://img.shields.io/badge/React-19-61DAFB?style=flat-square&logo=react)](https://react.dev)
[![Rust](https://img.shields.io/badge/Rust-stable-CE422B?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![Sponsor 88API](https://img.shields.io/badge/Sponsor-88API-FF6B35?style=flat-square&logo=OpenAI&logoColor=white)](https://88api.net/sign-up?aff=VNNV)

<a href="https://trendshift.io/repositories/49930?utm_source=trendshift-badge&amp;utm_medium=badge&amp;utm_campaign=badge-trendshift-49930" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/49930/daily?language=Rust" alt="Zafer-Liu%2Fhivedock | Trendshift" width="250" height="55"/></a>

[🌐 Website](https://easysi.si) · [📖 Help Docs](https://easysi.si/docs) · [💬 Discord](https://discord.gg/37qjgNskwm) · [📝 Changelog](./CHANGELOG.md) · [💌 Special Event](#special-event) · [🎬 Demo](#demo) · [✨ Highlights](#highlights) · [🧠 Memory Center](#memory) · [📚 Skills](#skills) · [🔌 MCP Center](#mcp) · [⚙️ Install](#install) · [🚀 Quick Start](#quickstart) · [❓ FAQ](#faq)

**[简体中文](./README_ZH.md)** | English

</div>

---

<a id="special-event"></a>

## 💌 Special Event: 2026 Annual Letter

> **Special in v2.3.0** — How many days, late nights, and milestones did you and your AI coding agents share this year? Update to **v2.3.0** and open **Memory Center → Annual Letter** in HiveDock to generate your personalized 2026 letter and export a shareable poster.

<p align="center">
  <a href="https://youtu.be/SCza0GuPKL0">
    <img src="./Images/en/annual-letter-2026-cover.jpg" alt="HiveDock Special Event: 2026 Annual Letter (Watch English version on YouTube)" width="100%" />
  </a>
</p>

<p align="center">
  <a href="https://youtu.be/SCza0GuPKL0"><img src="https://img.shields.io/badge/YouTube-Watch%20in%20HD-FF0000?style=for-the-badge&logo=youtube&logoColor=white" alt="Watch in HD (English) on YouTube" /></a>
  &nbsp;
  <a href="https://www.bilibili.com/video/BV1SvSszFEUA/"><img src="https://img.shields.io/badge/Bilibili-观看中文高清版-00A1D6?style=for-the-badge&logo=bilibili&logoColor=white" alt="Watch Chinese Version on Bilibili" /></a>
</p>

---

<a id="demo"></a>

## 🎬 Demo

https://github.com/user-attachments/assets/36484416-8366-49db-ab9a-96eec78c5020

---

## ✨ Highlights

**HiveDock** is a local-first **Tauri 2 + React 19 + Rust** desktop dock built for developers running multiple AI coding agents side by side:

- **🧬 Shared Memory (L0 → L3), Dreaming & Live Hive Topology**: capture conversations across 11+ agents, distill retrievable facts, working memory, and a human-gated long-term Profile, consolidate memories in the background with opt-in **Memory Dreaming** (per-day budgets, retry backoff, and full-automatic or review modes), visualize live capture & injection events with an event-driven bee hive topology and Memory Hive graph, and inject context back into every connected client via hooks and the built-in `hivedock-memory` MCP server.
- **📚 Shared Skill Library & Hive Plaza**: scan, diff, publish, and equip `SKILL.md` skills across agents with content-hash drift detection, one-click rollback, a curated marketplace, and **Hive Plaza** for discovering, acquiring, and publishing community & official Skill cards with topic-based installation and client-scoped sync.
- **🔌 Unified MCP Center**: define MCP servers once, fan out native configs to 10+ clients, discover tools, and observe calls and errors locally without prompts ever leaving your machine.
- **🧰 Developer Utilities**: real token usage analytics, port killer, live network & proxy speed tester, visual Windows environment variable editor, backups, and AES-256-GCM encrypted cloud memory sync with self-hostable **Cloud Remote MCP** ([Deploy Guide](./vault/DEPLOY_GUIDE.md)). Chinese/English with HiveDock (`hive-light` / `hive-dark`) and Fluent (`light` / `dark`) themes.
- **📖 Standalone Website & Help Docs**: interactive architecture demos and all 15 bilingual Memory & MCP help guides live at **[easysi.si](https://easysi.si)** ([/docs](https://easysi.si/docs)).

---

## 🎬 How It Works

Three systems, one goal: give every agent the same memory, skills, and tools without copying config or losing track of who said what.

| System | The problem it solves | Watch it work |
|--------|----------------------|---------------|
| **🧬 Memory** | Injecting full history blows up context; injecting nothing loses continuity | [Live hive topology](#hive-topology) · [L0→L3 pipeline](#memory-deep-dive) |
| **📚 Skills** | Copying SKILL.md files between agents; version drift you can't see | [Shared library](#skill-deep-dive) |
| **🔌 MCP** | Each agent wants its own config format; debugging calls across 10 clients is hell | [Unified management](#mcp-deep-dive) |

---

<a id="sponsors"></a>

## 💖 Sponsors

Thanks to **[88API](https://88api.net/sign-up?aff=VNNV)** for sponsoring this project! 88API is a one-stop multi-model API platform operated by a Hong Kong company, built for developers, creators, and AI app users. It exposes a unified interface to text, image, voice, and video models — covering AI programming, smart translation, content creation, dubbing, image generation, and video generation in common workflows. You can add and switch providers directly inside HiveDock, with international payment methods, invoices, and enterprise-grade reliability. **[Sign up via this link](https://88api.net/sign-up?aff=VNNV)** to get an exclusive bonus credit!

<p align="center">
  <a href="https://88api.net/sign-up?aff=VNNV"><img src="frontend/public/88api-banner.jpg" alt="88API — One API for text, image, voice, video" width="600"></a>
</p>

---

## 📑 Table of Contents

- [💌 Special Event: 2026 Annual Letter](#special-event)
- [How It Works](#how-it-works)
- [Memory Center](#memory)
  - [Live Client Capture & Distribution Topology](#hive-topology)
  - [Memory deep dive: L0–L3](#memory-deep-dive)
  - [Cloud Memory Vault & Remote MCP](#cloud-mcp) ([Deploy Guide](./vault/DEPLOY_GUIDE.md))
- [Skill Management](#skills)
  - [Skill deep dive: scan → publish → equip](#skill-deep-dive)
- [MCP Server Center](#mcp)
  - [MCP deep dive: one config, ten clients](#mcp-deep-dive)
- [Usage Analytics & System Toolkit](#system)
- [Install](#install)
- [Quick Start](#quickstart)
- [Model configuration](#llm-config)
- [Data Storage](#data-paths)
- [Telemetry and hooks](#telemetry)
- [What's New](#whats-new) ([CHANGELOG.md](./CHANGELOG.md))
- [FAQ](#faq)
- [Contributing](#contributing)
- [License](#license)

---

<a id="memory"></a>

## 🧬 Memory Center — One Brain for All Agents

Every coding Agent you use remembers your preferences, decisions, and current work — and every other Agent benefits from it.

<a id="hive-topology"></a>

### 🐝 Live Client Capture & Distribution Topology

![HiveDock Live Client Capture & Distribution Topology](Images/animations/hive-swarm.gif)

Memory Center includes a collapsible **Client Capture & Memory Distribution** hive topology driven by real client configuration and live telemetry:

- **Event-driven bee flights**: amber worker bees fly from client → Hive while sessions are actively running or emitting capture events; emerald worker bees fly from Hive → client on real Hook injections or `hivedock-memory` MCP recalls. When idle, the hive stays still with zero background animation overhead.
- **Interactive client inspection**: click any client node to inspect its capture (Hook / local scan / bridge) and distribution (Hook injection / `hivedock-memory` MCP) channels, click again to deselect, or use **Preview** for a single test flight.
- **Streamlined actions**: model readiness status, one-click conversation organization (with cancel support), and folder import live together in a compact bottom bar.

<a id="memory-deep-dive"></a>

### 🎬 How memory flows: L0 → L3

![How memory flows: L0 to L3](Images/animations/memory-system.gif)

Every conversation an agent completes becomes raw events (L0). An LLM extracts 1–3 typed records per session (L1). Every 30 days of L1 evidence consolidates into working memory (L2). A human-reviewed draft of L2 publishes as the long-term profile (L3) that every connected agent receives at session start. The split keeps context budgets small while preserving an audit trail back to the original conversation.

**Why it matters**: durable memory without the "paste 500K tokens of history" cost; a human gate prevents model mistakes from polluting long-term preferences.

### The L0–L3 memory model

| Layer | Name | Source | Role |
|-------|------|--------|------|
| L0 | Event ledger | Hook events / local transcript scans | Audit source; never injected as a whole |
| L1 | Retrievable memories | 1–3 facts / decisions / constraints / preferences extracted at session end | Semantic + keyword recall on demand |
| L2 | 30-day working memory | Map-reduce compression of recent L1 evidence | Injected at session start |
| L3 | Long-term Profile | Drafted from L2, gated by review before publishing | Injected every turn — stable preferences and constraints |

### 📥 Automatic capture (Agents → memory)

- Supports **Codex, Claude Code, Qoder, WorkBuddy, MiniMax Code, Kimi, GitHub Copilot, ZCode, DeepSeek Harness, Gemini CLI, and Antigravity** — every source except DeepSeek Harness installs capture/injection hooks in one click (Kimi via a managed plugin, GitHub Copilot via a personal hook file), DeepSeek Harness uses its bridge plugin, and all of them also support local transcript scanning (ZCode sessions are read from its SQLite store, DeepSeek Harness zstd-compressed sessions are decoded in place)
- Sessions land in a local SQLite ledger first, extraction runs async — nothing is lost when offline or before a model is configured; failed sessions can be re-run manually
- **Pending Memories** and **Organized Conversations** panels show full conversations, extraction progress, and failure reasons
- **Manual cleanup** reviews local BGE candidates and model proposals separately from **Dreaming**, the opt-in background consolidator.
- For connection failures, timeouts, rate limits and temporary service errors, manual cleanup and Dreaming wait **1, 5, 15, then 30 minutes** after each failure. A longer provider delay takes precedence. You can pause while waiting. Only unfinished reviews are retried, never committed memory changes. An error appears after all four retries fail. Credentials, settings, permissions and daily budget limits are handled separately.
- Dreaming screens up to 256 L1 items per page. As soon as independent groups are ready, it reviews them while preparing the next page and publishes proposals as they arrive. It prefetches at most one page, sends one review request at a time, alternates stages under CPU or memory pressure, and gives the reviewer more turns as the queue grows.
- Local screening can continue while the model is throttled, unavailable or over budget. Cross-page timelines wait for the scan to finish. Early automatic changes wait for conflict checks and are revalidated before writing. Large labels resume at context page boundaries. Incomplete vector coverage is revisited, and edits made during a run are picked up on the next pass.
- Only one instance runs a dream per local database. Dreaming saves progress after each page and review group without stopping. There is no fixed time or call limit per run. Automatic runs start when idle and yield to foreground work. Manual pauses persist across restarts until you select **Resume**. Every model attempt rechecks policy, including retries. An unreadable policy blocks automatic writes.
- Review results count only changes made by the current operation. Switching conflict sources keeps edited drafts. Source excerpts are read from available L0 records rather than retained in dream journals.
- Open **Dreaming** from the sidebar or Memory Center summary. In **Full automatic**, AI handles proposals and conflicts without a manual inbox. **Processed** shows the changes and the originals kept when a change did not qualify. Changing modes does not apply proposals from past completed runs.
- Review-only and safe automatic runs keep manual review. Filter by proposal type, apply or skip up to 200 selections across pages, resolve conflicts individually and undo your decisions under **Processed**.
- **Retries** lists groups that could not be processed and explains why. **Retry group** retries only that group. **Resume** continues the entire run.
- **Dreaming → Settings → Daily budget** has no daily limits on calls, tokens or estimated cost by default. Set each limit separately and choose **Save budget**. Enter 0 to remove a limit. Existing saved limits are preserved. Usage is tracked per local day even without limits, including Start now and retries but excluding manual cleanup. Restarting or clearing history does not reset usage.
- Requests reserve input bytes plus maximum output, then settle against reported usage. Missing receipts retain the estimate. Costs use catalog or custom USD rates per million tokens, not provider invoices. A cost cap pauses requests if pricing is unknown. Budget pauses preserve progress until limits change or the day rolls over; automatic resumes still require idle conditions.
- Automatic changes and manually accepted proposals have separate undo controls. Full-auto cleanup can permanently remove expired L1 records and unreferenced L0 transcripts; these deletions cannot be undone.
- **Local rules** check exact duplicates from the same source, session and event with matching text, labels, type, retention and event time. They also cover specific summary retention errors and expired closing templates. Mixed clusters still go to the model. Version, protection and open-conflict checks still apply.
- **Conflicts**: Full automatic makes a separate metered AI check for conflicts with matching labels, type and retention and a unique latest event. It uses the latest source text only if AI confirms supersession and quotes that source. Recency alone is not enough. Otherwise it keeps all versions. Replacement links stay local, and automatic replacements can be undone without deleting transcripts. Evidence from multiple sessions or agents prevents automatic cold-session cleanup.
- **Skip** affects only the current proposal. **Don’t suggest again** stops proposals and automatic changes of the same type for the same unchanged sources. Manual cleanup is unaffected. Clearing history keeps these preferences. Reset them in **Settings** after the run ends.
- During screening, Overview shows how many related memories the current batch has compared and when progress last changed. Matches do not count toward the scanned total. After 45 seconds without progress, the screening trails stop and the elapsed time remains visible. This does not pause the run. The orbiting star and animated dots indicate ongoing review or final checks, not a percentage. Text and progress remain available with reduced motion enabled.
- **Results** shows the selected run’s scan and review progress immediately, then fills in screening, merge, decision, undo and cost figures. The library backlog is counted separately, so switching runs does not wait on a recount. L0 bytes refer to removed text, not free disk space. Retrieval compares equal windows before and after a run within 14 days of local trace retention. No queries are replayed. Nonempty results do not measure accuracy. Missing prices and unavailable historical metrics appear as a dash.
- **Import from a folder**: point the app at any transcript folder and extract memories from it directly

### 🔎 Search, ranking & paginated browse

- **Semantic search & paginated browse**: hybrid semantic + keyword retrieval across L1 memories plus SQLite v10 paginated browsing and the **Memory Hive** domain honeycomb graph
- **Importance ranking**: every memory gets a score with its evidence (supporting sessions, Agents, recall count); pin what matters
- Inline edit / delete of any memory, plus manually added entries
- Reset-all-for-re-extraction when you want a clean rebuild of L1

### ⏱️ Scheduled L2/L3 refresh

The published L2 working memory and L3 Profile no longer depend on clicking buttons:

- Checks every 30 minutes while the app runs; rebuilds **L2** when new memories arrived and the configured interval (default **7 days**) elapsed
- Rebuilds and **auto-publishes L3** when L2 changed and its interval (default **30 days**) elapsed
- Intervals and the on/off switch live in **Settings → Scheduled memory refresh**; changes apply immediately
- Every background run is logged on the Memory Injection page; manual consolidation still works anytime

### 💉 Memory injection (memory → Agents, dual channel)

| Channel | Mechanism | Best for |
|---------|-----------|----------|
| Automatic delivery (Hook) | Sends long-term preferences and working memory at session start. Later prompts skip unchanged preferences already sent in that session. | Working context at start, durable preferences throughout |
| Shared-memory MCP (`hivedock-memory`) | Agents call `recall_memory` for semantic search on demand | Task-specific recall without bloating context |

**One-click setup**: install / uninstall the shared-memory MCP into **Claude Code, Claude Desktop, Codex CLI, Codex Desktop, Qoder, WorkBuddy, MiniMax Code, Kimi, ZCode, DeepSeek Harness, Gemini CLI, Antigravity**, and manage capture/injection hooks for all hook-capable Agents. Per-device data directory overrides are supported. Client bindings use the stable launcher; after a database schema upgrade, HiveDock retires memory sessions that cannot prove support for the new schema so clients reconnect to the published runtime. Same-schema sessions are left running. For detailed hook, key storage, and relay rules, see the [online Help Documentation](https://easysi.si/docs).

### 🔗 DeepSeek Harness bridge plugin

[dsh-vibe-assistant-bridge](https://github.com/Zafer-Liu/dsh-vibe-assistant-bridge) is the official bridge plugin that turns DeepSeek Harness into a first-class HiveDock citizen — one bundle, six capabilities:

| Capability | What it does |
|------------|--------------|
| **Memory injection** | L2/L3 shared memory folded into every session start (offline snapshot fallback) |
| **MCP observation** | Tool call boundaries reported to the local ledger (no arguments, no content) |
| **Token usage** | Per-message usage reported in real time, deduplicated against transcript scans |
| **Collection trigger** | Session end signals immediate L0→L1 extraction (no waiting for the scan cycle) |
| **Recall tools** | `recall_memory` / `get_user_profile` as native dsh tools |
| **Skill tools** | `list_shared_skills` / `read_shared_skill` as native dsh tools |

**Install**: click **One-click setup** in HiveDock's MCP library, or in the dsh desktop app go to **Plugins → Add plugin** and paste `dsh-vibe-assistant-bridge`. Requires HiveDock running locally (loopback HTTP on port 9420). HiveDock also recognizes `dsh-hivedock-bridge`; one-click installation keeps the old package as the default until a compatible release of the new package is pinned.

**Source & development**: [Zafer-Liu/dsh-vibe-assistant-bridge](https://github.com/Zafer-Liu/dsh-vibe-assistant-bridge) (MIT). Also discoverable in the community plugin directory via the `dsh-plugin` topic.

### ✍️ Custom memories

Hand-written entries under the working-memory or long-term cards — only you can edit or delete them, automatic cleaning never touches them, and they are always injected.

<a id="cloud-mcp"></a>

### ☁️ Cloud Memory Vault & Remote MCP (optional)

Sync published L2/L3 documents (with their source provenance), custom memories, and usage stats across machines — and connect mobile or remote AI clients (Google Gemini, Cherry Studio, RikkaHub, OpenWebUI, iOS Shortcuts) even when your desktop is powered off. On WebDAV, S3 and Baidu Netdisk targets, **all extracted L1 memories — including session-scoped ones — sync as per-device read-only mirrors**: each machine writes only its own aggregate, deletions and re-organization propagate along, receiver-side retagging and pin/recall decisions merge back across devices, and the original scope labels are preserved.

- **Remote Streamable HTTP MCP (`/mcp`) & REST endpoints**: exposes `get_session_context`, `get_user_profile`, `list_memory_domains`, `recall_memory`, `save_memory`, and `forget_memory`, plus `/memory/context`, `/memory/profile`, `/memory/domains`, `/memory/recall`, `/memory/save`, and `/memory/forget`. Supports single-user **OAuth 2.1** (RFC 9728 / RFC 8414 / DCR / PKCE `S256` and static confidential client ID/secret) as well as **Bearer PAT** auth (OAuth tokens are scoped strictly away from `/objects*`, `/tombstones`, and `/vault/upstream/sync`).
- **Dual-mode compatibility**: choose **Mode 1 (`server`)** for direct per-object CAS sync to `agent-manager-vault`, or **Mode 2 (`baidu` / `webdav` / `s3` + upstream envelope bridge)** to keep syncing the encrypted `vault.amv` (`AMVAULT1`) envelope while a cloud/edge vault bidsirectionally bridges it (`VAULT_UPSTREAM_KIND=webdav|file`, ETag skip, `If-Match` conditional writes, 1s debounced push-back, optional desktop external Cloud MCP linking & post-push sync nudge).
- **Hybrid semantic search, orthogonal filtering & priority tiering**: optional OpenAI-compatible embedding with **SQLite-persisted vector cache**, cooperative background pre-warming, and bounded per-query budget (`VAULT_EMBEDDING_QUERY_BUDGET`); `recall_memory` supports orthogonal `domains` × `memory_types`, inclusive `date_from`/`date_to` filtering, and empty-query chronological browsing (`recent_browse` / `date_only_browse`). User-written and pinned memories always rank above auto-extracted summaries (`constraint`/`preference` default to `l3` + `pinned=true` on `save_memory`).
- **Live desktop status & diagnostics**: top contextbar Cloud Vault & Cloud MCP status pill with 3-step connectivity / auth / MCP handshake diagnostics and one-click endpoint copy boxes (lightweight 60s visible-tab polling in `server` mode; on-demand probes in bridge mode to avoid drive rate limits).
- **AES-256-GCM end-to-end encryption**: keys derived from your sync password, never stored; blind ciphertext storage by default, optional server-side `VAULT_SYNC_PASSWORD` for keyless mobile access.
- **Baidu Netdisk** is available alongside the self-hosted, WebDAV and S3 targets. In Settings → Cloud Memory Vault, select Baidu Netdisk, authorize it, paste the refresh token and choose **Deploy in one click**. Select a private tools folder for OpenList, then save settings. Authorize the same account on each device (use a separate refresh token per device since OpenList rotates tokens on renewal) and sync them in turn using the same sync password. Existing deployments keep `/VibeAssistant/agent-manager/vault.amv`. Unpaired devices also recognize an existing `/HiveDock/vault.amv` if it is the only vault found; when both files are present, sync stops instead of picking one.
- **Documentation & deployment**:
  - **[📖 Cloud MCP Deployment Guide (`vault/DEPLOY_GUIDE.md`)](./vault/DEPLOY_GUIDE.md)** — step-by-step setup for Linux VPS (Docker + Caddy / Nginx / `systemd`), Railway, Render, Fly.io, Google Cloud Run, Orange Pi / Raspberry Pi (shared Caddy, single-NPU vector tuning, persistent logs outside `tmpfs` `/var/log`), Tailscale / Cloudflare Tunnel, dual-mode switching, and troubleshooting.
  - **[Server API & Architecture (`vault/README.md`)](./vault/README.md)** — endpoint contract, environment variables, and tests.

---

<a id="skills"></a>

## 📚 Skill Management — Shared Library & Marketplace

<a id="skill-deep-dive"></a>

### 🎬 How skills flow: scan → publish → equip

![How skills flow: scan, publish, equip](Images/animations/skill-system.gif)

Every agent's `SKILL.md` files scan into one shared library, keyed by content hash. Before any sync you preview exactly what will be added (green), updated (yellow), or conflicted (red). "Publish + equip" writes approved skills back to every agent's directory in one step. Version drift is visible per agent; one click rolls back the latest publish or adopts a local edit as the new shared version. The marketplace installs curated skills from official OpenAI and Anthropic repositories with size bounds and path validation.

**Why it matters**: no more "which agent has the latest version of this skill"; conflicts are explicit choices, not silent overwrites; marketplace skills are audited before they touch disk.

- **Skill library**: scans each Agent's `SKILL.md` files into a shared library; content-hash previews of adds / updates / conflicts before you confirm a sync; "publish + equip" in one step, with bulk operations, per-Agent version drift detection, one-click rollback of the latest publish, and "adopt local" to take an Agent's local edit as the new shared version
- **Marketplace**: browse and install curated skills from the official **OpenAI** and **Anthropic** skill repositories — downloads are size-bounded, every relative path validated, and downloaded scripts are never executed
- **Hive Plaza**: sign in to browse the **Discover**, **Acquired**, and **Publish** tabs for community and official Skill cards — interact with likes and comments, assign at least one topic on install, preserve bundled skill scripts, and sync installed cards only to their assigned clients

---

<a id="mcp"></a>

## 🔌 MCP Server Center

A single catalog for MCP servers on your machine — manage them once, distribute everywhere.

<a id="mcp-deep-dive"></a>

### 🎬 How MCP flows: one config → ten clients

![How MCP flows: one config to ten clients](Images/animations/mcp-system.gif)

One catalog defines your MCP servers; HiveDock writes each client's native config format (Claude JSON, Codex TOML, dsh YAML, and seven others). A stdio relay sits between agent and server to observe call boundaries (server, tool, success, latency — never arguments or content) and reports to a local telemetry ledger. Config changes hot-reload into running clients without restarts.

**Why it matters**: stop hand-editing ten config files; debug "which tool failed and when" across every agent in one place; your prompts and tool outputs never leave your machine.

**Local server management**

- **Local scan**: auto-detects npm-global MCP packages
- **Smart parsing**: paste any text (docs, install instructions) and AI extracts the config
- **Manual entry**: stdio / SSE configurations

**Catalog & distribution**

- Keep frequently used MCP servers as catalog entries
- One-click install into Claude Code, Claude Desktop, Codex CLI, Codex Desktop, Qoder, WorkBuddy, MiniMax Code, Kimi, ZCode, and more
- Import from Agents' existing configs; per-host install status shown live (installed / config drift)

---

<a id="system"></a>

## 🧰 Usage Analytics & System Toolkit

### 📊 Token usage analytics

![Token usage, cache hits and duplicate deliveries avoided](Images/animations/usage-system.gif)

Aggregates real input / output / cache usage from local transcripts across Agents — coverage includes Codex, Claude Code, Qoder, WorkBuddy, MiniMax Code, Kimi, GitHub Copilot, Gemini CLI, OpenCode, OpenClaw, and more — aligned with how providers bill:

- Summary dashboard plus per-session usage records and live session activity
- Injection summary: automatic deliveries, share of prompts that avoided duplicate delivery, and estimated tokens per client. The interface shows outcomes; internal checks remain in the logs.

<a id="ports"></a>

### Port Manager

- Every listening port with protocol, PID, and process name
- Kill the process occupying a port in one click — the fastest way to diagnose "port already in use" startup failures

<a id="network"></a>

### Network Manager

- **Live throughput** per network interface, with a rolling download/upload chart
- **Interface list** with IPv4 / IPv6 addresses, MAC, and MTU
- **Public IP** for both direct and proxy egress (detects your proxy automatically)
- **Bandwidth speed test** — latency, download, and upload over both direct and proxy paths

<a id="env"></a>

### Environment Variables

The equivalent of Windows' "Edit environment variables" dialog, without opening the registry editor:

- **User and system** scopes in separate tabs (system changes need an administrator-run app)
- **PATH-style variables are edited one entry per line** — add, remove, and reorder paths visually instead of fighting a semicolon blob
- Values containing `%REFERENCES%` are stored as `REG_EXPAND_SZ` with an expanded-value preview
- Changes are broadcast (`WM_SETTINGCHANGE`) so newly started processes pick them up immediately
- Critical variables (PATH, PATHEXT, WINDIR, …) are protected from accidental deletion

---

<a id="install"></a>

## ⚙️ Install

### Download a prebuilt package (recommended)

Grab the latest from [Releases](https://github.com/Zafer-Liu/hivedock/releases):

| Platform | Package |
|----------|---------|
| Windows x64 | `-x64-setup.exe` (NSIS installer) |
| macOS Apple Silicon | `-aarch64.dmg` |
| macOS Intel | `-x64.dmg` |
| Linux x64 | `-amd64.AppImage` / `-amd64.deb` |

### Build from source

**Prerequisites**: [Node.js](https://nodejs.org) ≥ 18, [Rust](https://rustup.rs) stable, and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) (VS C++ Build Tools on Windows).

```bash
git clone https://github.com/Zafer-Liu/hivedock.git
cd hivedock

# install dependencies
npm install
cd frontend && npm install && cd ..

# development
npm run dev

# production build
npm run build
```

Bundles land in `src-tauri/target/release/bundle/`.

On Windows, `npm run dev` sets the Cargo build directory to Medium integrity so executables do not inherit a sandbox checkout's Low label and fail to write AppData with a SQLite read-only error. This preflight only adjusts build output, preserving database and checkout permissions.

---

<a id="quickstart"></a>

## 🚀 Quick Start

1. Read the Memory, Skill, and MCP introduction on first launch, or reopen it from Settings. Memory Center is the default page.
2. Add a project detail or preference manually. For automatic extraction, configure and verify a memory model in Settings, then check capture and injection.
3. Read a local Skill and publish it to selected clients. Review deployment and differences in Published.
4. Import or add an MCP service, check its command or URL, select clients, and inspect tools and call records.

No CLI import or process launch is required.

---

<a id="llm-config"></a>

## 🤖 LLM Configuration

MCP parsing and memory extraction need an LLM. Add one under **Settings → Memory Extraction**:

| Field | Meaning | Example |
|-------|---------|---------|
| Name | Anything you like | DeepSeek |
| Base URL | Any OpenAI-compatible API | `https://api.deepseek.com/v1` |
| API Key | Provider API key | `sk-xxx` |
| Model | Model name | `deepseek-chat` |

Hit **Test Connection** — green means good.

**Built-in presets**: DeepSeek (`deepseek-chat`), OpenAI (`gpt-4o-mini`), or any custom OpenAI-compatible endpoint. Keys are encrypted at rest (AES-256-GCM, machine-bound).

**Local models (Ollama)**: the settings page has a built-in Ollama module — connect, list pulled models with size / quantization, and promote one to a custom provider or the memory-extraction model in one click.

---

<a id="data-paths"></a>

## 📁 Data Storage Paths

| Data | Windows | macOS / Linux |
|------|---------|---------------|
| Legacy runtime configs (preserved, unused) | `%APPDATA%\hivedock\agents.json` | `~/Library/Application Support/hivedock/` (macOS); `~/.local/share/hivedock/` for data and `~/.config/hivedock/` for config (Linux) |
| LLM providers | `%APPDATA%\hivedock\llm_config.json` | data directory |
| Memory & telemetry DB | `%APPDATA%\hivedock\telemetry.sqlite3` | config directory |
| Agent source overrides | `%APPDATA%\hivedock\agent_source_paths.json` | config directory |
| Historical Caddyfile (unused) | `%APPDATA%\hivedock\Caddyfile` | — |
| Claude Desktop MCP config | `%APPDATA%\Claude\claude_desktop_config.json` | `~/Library/Application Support/Claude/claude_desktop_config.json` |

These are the defaults for new installations. Upgrades keep reading an existing `agent-manager` data directory until it is moved; on Windows see [offline migration and upgrade checks](src-tauri/installer/README.md). The Settings page also offers **export / import** for backup and disaster recovery.

---

<a id="telemetry"></a>

## 🔌 Telemetry & External Access (experimental)

The memory pipeline uses local SQLite as its event ledger: hook events are persisted first and extracted asynchronously, so an offline model never loses captured sessions.

- **Codex, Claude Code, Qoder**: per-Agent hooks install/uninstall from the Memory Center; port and auth follow the external-trigger settings
- **WorkBuddy**: never writes to its Claude Code config (no double capture); can submit aggregated session / usage data via the standard telemetry endpoint
- **Token accounting**: Codex, Claude, and WorkBuddy read real usage from local transcripts; sources without complete provider usage show clearly-marked local estimates. Stray hook events are audit-only and never double-counted; adapters can overwrite estimates with real final numbers via `session_usage`

Standard endpoint: `POST http://127.0.0.1:<hook-port>/telemetry/events/{codex|workbuddy|claude|qoder}`

```json
{
  "session_id": "stable-session-id",
  "event": "session_usage",
  "cwd": "D:/Github-repo/example",
  "usage": { "input_tokens": 120, "output_tokens": 48, "cached_tokens": 60 },
  "usage_scope": "session"
}
```

`input_tokens` must be the session's full input total; `cached_tokens` is display-only detail (do not add it into totals). Re-submissions for the same `source + session_id` overwrite instead of accumulate.

<a id="whats-new"></a>

## 🗺️ What's New

> **Current version `v2.6.3`** — see the full release history in **[CHANGELOG.md](./CHANGELOG.md)** and **[Releases](https://github.com/Zafer-Liu/hivedock/releases/latest)**

**v2.1 – v2.2 Highlights**

- ✅ **Background Memory Dreaming (`v2.2.0`)** — opt-in background L1 consolidator with per-day call/token/cost budgets, incremental page/group checkpointing, foreground-yielding scheduling, persistent pause/resume, automatic retry backoff (1/5/15/30 min), and a redesigned Dreaming UI
- ✅ **Hive Plaza (`v2.1.0` – `v2.1.3`)** — discover, acquire, and publish community & official Skill cards after sign-in, with topic-required installation, preserved skill scripts, and sync scoped strictly to assigned clients
- ✅ **Refinement, Automation & Website (`v2.0.1` – `v2.2.0`)** — improved memory refinement grouping, budgets, pause/resume UI, and transcript size limits; automated Semantic Release changelog & multi-platform publishing; and official homepage live at **[easysi.si](https://easysi.si)**

**v2.0.0 Highlights**

- ✅ **Full Rebrand to HiveDock** (`Zafer-Liu/hivedock`) — new app icons, Hive Light / Hive Dark themes, live event-driven client capture & distribution topology, showcase animations, and `hivedock-memory` built-in MCP server (with backward compatibility for legacy configs and data paths)
- ✅ **History Detail Archival & Safe Compaction (SQLite v11)** — compress cold `PostToolUse` payloads and MCP injection details into monthly local Zstd shards with transparent reads, SHA-256 verification, full restore, disk-budget-guarded manual `VACUUM`, opt-in foreground-yielding background scheduling, plus ingestion-side `PostToolUse` compaction so memory extraction stays focused on user dialogue and agent replies
- ✅ **Paginated Memory Browse & Architecture Cleanup (SQLite v10)** — covering-index pagination, pin-only rank refresh, separated 2s/10s/120s polling, modularized Rust/React code, removal of legacy MindMemOS sidecar and unused dependencies, and tightened UI copy without internal layer jargon
- ✅ **Official Homepage & Dedicated Help Docs** ([Website](https://easysi.si) · [Help Docs](https://easysi.si/docs)) — 15 searchable bilingual Memory & MCP guides with interactive walkthroughs
- ✅ **Reliability Fixes** — improved Windows tray registration & HiDPI handling, `BEGIN IMMEDIATE` retry for transient SQLite lock contention during interactive semantic recall, and MCP tab/filter isolation

📖 [Help Docs](https://easysi.si/docs) · [Full Changelog (CHANGELOG.md)](./CHANGELOG.md) · [Releases](https://github.com/Zafer-Liu/hivedock/releases)

---

<a id="faq"></a>

## ❓ FAQ

<details>
<summary><b>🧬 Memory Center</b></summary>

<details>
<summary><b>A session never became a memory?</b></summary>

Check in order:

1. Memory extraction needs an LLM: confirm at least one provider passes **Test Connection** in **Settings → Memory Extraction** (or an Ollama model is attached)
2. Open **Memory Center → Pending Memories** — is the session queued? What is the failure reason? (Failures quote the model's raw output for diagnosis.)
3. Confirm the Agent's capture hook is installed, or its transcript directory is configured correctly
4. Failed sessions can be re-run from the panel

</details>

<details>
<summary><b>Edits to the L3 Profile don't take effect?</b></summary>

L3 uses a draft → publish gate: a draft must be **published** before it is injected. Published profiles can be edited directly — changes apply immediately. If retrieval via MCP returns stale content, confirm the host's shared-memory MCP is connected.

</details>

<details>
<summary><b>How often are L2 / L3 refreshed?</b></summary>

On schedule, without any clicks: every 30 minutes the app checks whether new memories arrived and whether the configured interval (default L2 7 days, L3 30 days) elapsed. Adjust or disable under **Settings → Scheduled memory refresh**. Every run is logged on the Memory Injection page.

</details>

<details>
<summary><b>Cloud Vault sync conflict?</b></summary>

Local SQLite is always authoritative; a unreachable vault never blocks injection. On conflict the app asks which side to keep. The server only stores AES-256-GCM ciphertext and cannot read or alter content.

</details>

</details>





<details>
<summary><b>⚙️ Install & Runtime</b></summary>

<details>
<summary><b>Windows: "Unknown publisher" warning?</b></summary>

Click **More info → Run anyway** — the installer is not Microsoft code-signed.

</details>

<details>
<summary><b>macOS: "can't be opened because it is from an unidentified developer"?</b></summary>

```bash
xattr -d com.apple.quarantine /Applications/HiveDock.app
```

Or right-click the app → **Open** → **Open** again.

</details>

<details>
<summary><b>npm run dev says the port is in use?</b></summary>

The dev server uses port **1420**. Find and kill the holder:

```powershell
netstat -ano | findstr :1420
taskkill /PID <PID> /F
```

</details>

<details>
<summary><b>I renamed/updated the app and the shared-memory MCP stopped working?</b></summary>

A renamed install changes the executable path recorded in Agents' MCP configs. Open **Memory Center → Memory Injection** and reconnect the affected hosts once — after that, regular in-place updates keep working.

</details>

</details>

---

<a id="contributing"></a>

## 🤝 Contributing

PRs and issues are welcome (see full guidelines in [CONTRIBUTING.md](./CONTRIBUTING.md)):

1. **Fork** the repository
2. Create a feature branch (`git checkout -b feature/amazing-feature`)
3. Commit (`git commit -m 'feat: add amazing feature'`)
4. Push (`git push origin feature/amazing-feature`)
5. Open a **Pull Request**

**Commit & PR Title Convention (effective on push/merge to `main` via Semantic Release):**

- `fix: ...` / `perf: ...` / `revert: ...` → automatically releases a **Patch** version (`x.y.Z`)
- `feat: ...` → automatically releases a **Minor** version (`x.Y.0`)
- `feat!: ...` or body containing `BREAKING CHANGE:` → automatically releases a **Major** version (`X.0.0`)
- `chore:` / `docs:` / `ci:` / `refactor:` / `style:` / `test:` / `build:` → **does not trigger a release**

> Please follow this convention for both commit messages and PR titles (used on Squash Merge), and do not manually edit version numbers or `CHANGELOG.md`.

Bugs and ideas: [Issues](https://github.com/Zafer-Liu/hivedock/issues) · Community & discussion: [Discord](https://discord.gg/37qjgNskwm). For a dev setup see [Build from source](#install).

---

<a id="license"></a>

## 📄 License

[Apache 2.0](LICENSE)

---

<div align="center">

## ⭐ The Goal

**One shared brain and loadout for every AI coding agent on your machine.**

</div>
