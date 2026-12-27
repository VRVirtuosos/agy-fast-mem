# agy-fast-mem

**Unified single-binary Rust MCP, hooks, and CLI engine for Google Antigravity** (Windows, macOS, Linux) — combining **in-process `ripgrep` code acceleration**, **first-class Second Life LSL & SLua/Luau + 18-language outlining**, **atomic CRLF-safe editing**, and **plain-Markdown cross-session AI memory** in one self-contained binary with **zero Node.js or Python dependencies**.

> Want **memory only** without code MCP tools? See the standalone companion [`VRVirtuosos/agy-mem`](https://github.com/VRVirtuosos/agy-mem) (100% identical `~/.gemini/memory/` and `.agents/memory/` Markdown store format). See [CHANGELOG.md](CHANGELOG.md) for full plain-English release notes.

---

## Why One Unified Rust Binary?

| Capability | Separate Plugins (Node Code MCP + Memory) | `agy-fast-mem` (Unified Rust) |
| :--- | :---: | :---: |
| **Runtime Dependencies** | Node.js 20+ + external `rg` binary | **None** — 1 binary (~3 MB, ~6–10 MB RAM) |
| **`SessionStart` Hook** *(every chat & subagent)* | 2 spawns (~150–210 ms combined) | **1 parallel Rust spawn (~15–25 ms)** |
| **Cold `/swarm` Worker `--cli`** | ~140–200 ms Node startup | **~4–8 ms native Rust (20–30× faster)** |
| **Windows `batch_search`** | Spawns up to `N` `rg.exe` processes | **In-process `ripgrep` crates (`0` spawns) + BM25 memory in 1 call** |
| **Memory Writes & Stats (`lesson`, `handoff`, `savings`)** | `run_command` + PowerShell (~450 ms) | **Warm `memory_ops` MCP (~3 ms, zero PowerShell, batched)** |
| **Single Small Memory Reads** | Built-in `read_file` (Tier-1: 6.7 ms) | **Stays on built-in `read_file` (Tier-1: 6.7 ms)** |
| **Always-On Prompt Budget** *(rules + schemas)* | ~3,200–4,850 est. tokens | **~1,800 est. tokens total** (~530 rules + `<= 5.5 KB` schemas + `0`-tok skill) |
| **Second Life LSL & SLua/Luau Outlining** | Not supported | **First-class LSL `state.event` / Mono KB + SLua/Luau** |

---

## Quick Install

### Windows (1-Line PowerShell — SHA-256 Verified, No Git/Node/Rust Needed)
```powershell
irm https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.ps1 | iex
```

To safely back up existing `agy-fast` / `agy-mem` plugins into `~/.gemini/cache/agy-fast-mem/rollback/` (preventing duplicate hooks/rules while keeping instant 2-second rollback):
```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.ps1))) -ReplaceLegacy
```

### Download Binary (Windows, macOS arm64, Linux x64)
Grab your OS binary from [**GitHub Releases**](https://github.com/VRVirtuosos/agy-fast-mem/releases/latest) and run:
```powershell
.\agy-fast-mem-windows-x64.exe install                  # Side-by-side install
.\agy-fast-mem-windows-x64.exe install --replace-legacy # Backs up old plugins + drops agy-mem.cmd forwarder
.\agy-fast-mem-windows-x64.exe install --lazy           # Optional: load MCP tools lazily
.\agy-fast-mem-windows-x64.exe install --tools batch_search,quick_outline,read_slices,run_checks,memory_ops
```

### Build From Source (Rust 1.80+)
```powershell
git clone https://github.com/VRVirtuosos/agy-fast-mem.git
cd agy-fast-mem
cargo build --release
.\target\release\agy-fast-mem.exe install
```

### Instant 2-Second Rollback & Uninstall
```powershell
agy-fast-mem rollback   # Removes agy-fast-mem and restores backed-up legacy plugins
agy-fast-mem uninstall  # Removes only the plugin folder (all Markdown memories stay intact!)
```

---

## Just Ask Antigravity in Plain English

`agy-fast-mem install` automatically installs both a lean `rules/AGENTS.md` (~530 est. tokens) and an on-demand bundled skill (`skills/agy-fast-mem/SKILL.md`, **0 always-on tokens**). Ask naturally:

- *"Show my unified token savings and live stats"* → calls `memory_ops(action:"savings")`
- *"Outline my `.lsl` scripts and extract `default.http_response`"* → calls `quick_outline` + `read_slices`
- *"Search both the codebase and project memory for deployment steps"* → 1 cross-domain `batch_search` call
- *"Find importers, tests, or LSL sibling scripts related to `scripts/demo_door.lsl`"* → `batch_search(type:"related")`
- *"Save a lesson about ..."* / *"Update my hand-off"* / *"Mark memory idle"* → warm `memory_ops` (zero PowerShell)
- *"Preview archiving old memory entries"* → `memory_ops(action:"archive", dryRun:true)`
- *"Benchmark `agy-fast-mem` on this workspace"* → read-only `agy-fast-mem bench`

---

## First-Class Language & Infra Outliners (18+ Formats)

- **Second Life LSL (`.lsl`):** Character-level comment/string/brace state machine supporting K&R and Allman braces. Extracts `// @version`, globals, user functions, `default` and named `state <name>` blocks, and state-scoped events (`default.state_entry`, `default.http_response`, `locked.timer`), plus a **Mono-hygiene header** showing script size in KB (vs. 64 KiB Mono cap) and duplicate-handler or unbalanced-brace warnings.
- **Second Life SLua / Luau / Lua (`.slua`, `.luau`, `.lua`):** Extracts `type`/`export type`, `local function`/`function M:bar`, and `LLEvents:on(...)` / `LLTimers:every/once(...)` callbacks.
- **Web, Backend & SQL:** TypeScript & JavaScript (**including Express/Fastify/REST `router.get/post/put/patch/delete/use` endpoint maps**), SQL (`CREATE/ALTER TABLE`, `INDEX`, `VIEW`, `FUNCTION` with `$$` blocks, `TRIGGER`, PostgreSQL RLS `POLICY`), HTML/Vue/Svelte landmarks (`<section id>`, `<div data-tab>`, `<template>`, `<style>`, `<script>`), CSS/SCSS.
- **Systems, Scripting & Ops/Infra:** Rust, Go, C/C++, Python, Shell/Bash, PowerShell, fenced-code-block-safe Markdown, JSON, YAML, TOML, Dockerfile, Makefile, **Caddyfile** site/handle blocks, and systemd `.service`/`.ini`/`.cfg`/`.conf` sections.

---

## Unified Stats & Live Benchmark (`stats` / `bench`)

Run `agy-fast-mem stats .` (or `savings`) to see:
1. **Startup Recall Compression** (Full Memory Dump vs. v1.0 Raw Markdown vs. Compact Wire vs. Unified Snapshot + Memory).
2. **Always-On Prompt Overhead** (Separate plugins vs. Unified `agy-fast-mem` rules + exact measured MCP schema bytes).
3. **Workspace Lookup Potential** (avg full file vs. avg memory section & code/LSL skeleton).
4. **Live Cumulative Ledger** (`~/.gemini/cache/agy-fast-mem/stats.jsonl` — append-only local cache, never inside git repos, `SessionStart` stays 100% read-only): exact measured bytes/tokens saved (with dedicated **LSL/SLua** counter), **Tier-2 cloud safety reviews avoided**, cross-domain `code + memory` batches, `rg.exe` & PowerShell spawns avoided, spill overflow kept out of chat, estimated time saved, and secrets blocked.
5. **10 / 50 / 100-Session Projections.**

Run `agy-fast-mem bench .` anytime for a read-only live latency & token benchmark directly on your workspace.

---

## CLI & Configuration Reference

```powershell
# Diagnostics, Stats & Benchmarks
agy-fast-mem doctor .             # Live cmd /c hooks + MCP stdio + agy validate --strict + savings
agy-fast-mem stats . [--json] [--reset]
agy-fast-mem bench .              # Read-only workspace speed & token benchmark
agy-fast-mem swarm-brief          # 1-line CLI brief for /swarm workers

# Cold --cli Bridge (~5 ms for /swarm workers & scripts)
agy-fast-mem --cli search  '{"queries":[{"type":"text","pattern":"llHTTPRequest","fileType":"lsl","enclosing":true}]}' .
agy-fast-mem --cli outline '{"paths":["scripts/demo_door.lsl"],"mode":"skeleton"}' .
agy-fast-mem --cli slice   '{"symbols":["scripts/demo_door.lsl::default.http_response"],"padLines":1}' .
agy-fast-mem --cli memory  '{"ops":[{"action":"savings"}]}' .

# Full agy-mem v1.1 CLI Compatibility
agy-fast-mem init .
agy-fast-mem outline infra.md .
agy-fast-mem read infra.md --section "Deploy" .
agy-fast-mem search "connection pool" . [--include-archive]
agy-fast-mem context "deployment" . --max-chars 1200
agy-fast-mem lesson "Symptom" "Root cause" "Permanent fix" .
agy-fast-mem handoff . --status active --goal "Ship v1" --next "Run tests"
agy-fast-mem archive --all . --older-than 90d --dry-run
agy-fast-mem check .
```

### Optional Global Config (`~/.gemini/memory/config.toml`)
```toml
inject_format = "compact"        # "compact" (default) or "markdown"
max_inject_chars = 3500          # Total SessionStart cap (500..16000)
snapshot_max_chars = 700         # Independent cap for workspace snapshot (200..2000)
inject_active = true             # Include non-IDLE ACTIVE.md at SessionStart
stale_topic_days = 45            # Days before stale topic warnings
stale_active_days = 7            # Days before [STALE HAND-OFF] tag
default_context_max_chars = 1200 # Cap on memory context top-match expansion
max_output_bytes = 8800          # Inline UTF-8 byte cap before spilling to cache
enable_spill = true              # Auto-spill >8.8 KB outputs (24h lazy cleanup)
stats_tracking = true            # Append live deltas to ~/.gemini/cache/agy-fast-mem/stats.jsonl
```

### Optional Per-Workspace Ignore Globs (`<workspace>/.agents/agy-fast-mem.toml`)
```toml
ignore_globs = ["generated/**", "frozen/**"]
```

---

## Security, File Integrity & Hygiene
- **Zero Git Noise:** Never modifies your repository files or `GEMINI.md` unless explicitly requested via `apply_edits`.
- **Two-Phase Atomic Edits:** Preserves CRLF/LF line endings & UTF-8 BOM, refuses binary files (NUL-byte check), blocks `../` & symlink escapes outside `cwd`, runs in-process `RegexSet` secret guarding on memory paths, and performs `<1 ms` post-edit JSON syntax & brace-balance checks.
- **Windows-Hardened:** Lock-safe self-upgrades (renames running `.exe` → `.old` before replacing) and zombie-free `run_checks` timeout cleanup (`taskkill /F /T /PID`).
- **Tier-1 Fast-Path Hygiene:** Keeps single small memory reads on built-in `read_file` (`6.7 ms` local allowlist) while batching multi-op searches, edits, checks, and warm memory ops through MCP.

---

## License

MIT — see [LICENSE](LICENSE).
