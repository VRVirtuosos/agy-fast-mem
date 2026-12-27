# agy-fast-mem

**Unified single-binary Rust MCP, hooks, and CLI engine for Google Antigravity** (Windows, macOS, Linux) — a **ground-up Rust rewrite of the excellent [`INK-Q/agy-fast`](https://github.com/INK-Q/agy-fast)** project combined with **our own plain-Markdown cross-session AI memory layer** in one self-contained ~2.1 MB binary with **zero Node.js, Python, or external `rg` dependencies**.

> **Built on the shoulders of [`INK-Q/agy-fast`](https://github.com/INK-Q/agy-fast):** Credit and huge appreciation to [inkwhite](https://github.com/INK-Q) and the original MIT-licensed **`agy-fast`** project for pioneering Antigravity batched MCP code tooling (`batch_search`, `quick_outline`, `read_slices`, `apply_edits`, `run_checks`) and fast `SessionStart` snapshots. **`agy-fast-mem`** recodes those code-acceleration concepts natively in Rust for dramatically lower latency, zero runtime dependencies, and Windows-first stability — and fuses them with a complete cross-session AI memory layer (also available standalone without code tools in [`VRVirtuosos/agy-mem`](https://github.com/VRVirtuosos/agy-mem)). See [CHANGELOG.md](CHANGELOG.md) for full plain-English release notes.

> [!IMPORTANT]
> **Platform Testing Note (Linux & macOS Feedback Welcome!):** **Windows x64 has been thoroughly tested live inside Google Antigravity**, and Linux (`x86_64`) and macOS (`arm64`) binaries are compiled and integration-tested automatically via GitHub Actions — **however, the Linux and macOS builds have NOT yet been hands-on tested on live Linux/macOS Antigravity workstations.** If you run `agy-fast-mem` on Linux or macOS, **please let us know whether everything works as expected or report any issues/bugs via [GitHub Issues](https://github.com/VRVirtuosos/agy-fast-mem/issues)!**

---

## Detailed Gains & New Features Over Original `INK-Q/agy-fast`

### 1. Head-to-Head Comparison: Original `agy-fast` (Node.js) vs. `agy-fast-mem` (Rust + Memory Layer)

| Dimension | Original `INK-Q/agy-fast` *(Node.js)* | `agy-fast-mem` *(Unified Rust + Memory)* | Measured Gain / Advantage |
| :--- | :--- | :--- | :--- |
| **Runtime & Footprint** | Requires **Node.js ≥ 20** (~50–80 MB V8 RAM) + optional external `rg` binary | **1 self-contained Rust binary** (~2.1 MB on disk, ~6–10 MB idle RAM, zero external binaries) | **Zero runtime dependencies** & ~6–8× lower idle memory |
| **Cold CLI / `/swarm` Startup** | ~140–200 ms Node.js ESM boot per invocation | **~4–7 ms native Rust** *(measured **6.9 ms P50** on Windows)* | **20–30× faster** subagent & `/swarm` CLI calls |
| **`batch_search` Engine** | Spawns external `rg` subprocesses (or falls back to JS walker); code-only | **In-process `ripgrep` crates** (`ignore` + `grep-searcher` + `grep-regex`), shared `WalkCache`, minified-blob shield, match-centered clipping, `rayon` parallelism + **cross-domain `related` memory backlinks & BM25 memory** | **0 `rg.exe` spawns**, **~50–100× faster** on repos with nested build trees, **−40% to −70%** search tokens on long lines, plus **code + memory impact** in 1 call |
| **`SessionStart` Hook** *(every chat & subagent)* | Workspace snapshot only (~100–160 ms Node spawn; requires a 2nd hook if using a memory plugin) | **1 parallel Rust spawn** running workspace snapshot (`<= 700 chars`, `CONTEXT.md` detection) + compact Global & Project memory recall with zero-latency git-dirty `*` topic hints *(**~49–57 ms P50** on Windows)* | **1 spawn instead of 2** (~3× faster than dual plugins) while loading git/stack state, `CONTEXT.md` pointers, **and** cross-session memory |
| **Always-On Prompt Budget** *(rules + eager MCP schemas)* | ~3,243–4,856 est. tokens when paired with a separate memory plugin | **~1,378 est. tokens total** (~542 rules + **3,341 B / ~836 tok** self-documenting 6-tool schemas + **0-tok** bundled on-demand skill) | Saves **~1,865–3,478 tokens per turn/session (−57.5% to −71.6%)** even *after* adding full memory tooling |
| **Cross-Session AI Memory** | Not included *(requires a separate plugin & shell calls)* | **Built-in Global + Project Markdown memory**, compact wire recall (**−88.0%** vs. full dump), warm **`memory_ops`** MCP tool (1–10 batched ops, **0 PowerShell spawns**), and `PreToolUse` `RegexSet` secret guard | Eliminates repeated re-explaining across chats & `/compact` resets while keeping single small reads on Tier-1 built-in `read_file` (6.7 ms) |
| **Language & Infra Outliners** | General code languages (JS/TS/Py/Go/Rust/etc.) | **24+ formats**, adding **first-class Second Life LSL** (Mono 64 KiB cap, multi-line strings/headers, `state.event`, compact global grouping -> **−88% to −93% tokens**) & **SLua/Luau**, **C# / Java / Kotlin / PHP / Ruby / Protobuf**, **Express/Fastify REST routes**, `$$`-safe **SQL DDL/RLS**, **HTML landmarks**, **Caddyfile**, **systemd/INI**, **Docker/Make** | **−94.7%** avg tokens on multi-stack codebases & **−88.3% to −93.4%** on LSL/SLua scripts |
| **Post-Edit Safety (`apply_edits`)** | Atomic edits + optional `verify` command | Adds **`<1 ms` built-in structural sanity checks** (JSON syntax, JS/TS regex + multi-line template-aware brace balance across LSL/JS/TS/Rust/Go/C/C++, memory line-cap/`Links:`/sibling-link validation), UTF-8 BOM + CRLF preservation, NUL-byte binary refusal, `../` & symlink boundary guard, and in-process secret blocking | Catches broken JSON, missing braces, broken memory links, BOM/CRLF corruption, and secret leaks **immediately without a shell round-trip** |
| **Windows Reliability** | Standard Node process handling; manual overwrite issues if binary/folder locked | **Zombie-free `taskkill /F /T /PID`** timeout cleanup in `run_checks`, **lock-safe live `.exe` → `.exe.old` self-upgrades**, non-destructive `--replace-legacy` backups + **2-second `rollback`**, and persistent MCP **`-32700` parse-error recovery** | Zero orphaned processes, zero OS Error 32 upgrade failures, and instant safe rollback |
| **Telemetry & Benchmarking** | Static benchmark docs | **Live cumulative ledger** (`~/.gemini/cache/agy-fast-mem/stats.jsonl`) via `agy-fast-mem stats` + **live read-only `agy-fast-mem bench`** on your own workspace | Real measured tokens saved (with dedicated **LSL/SLua** counter), Tier-2 cloud checks avoided, `rg`/PowerShell spawns avoided, and secrets blocked |

### 2. What Our Integrated Memory Layer Adds
1. **Two-Tier Plain-Markdown Store (`~/.gemini/memory/` + `<workspace>/.agents/memory/`):** 100% human-readable, zero-database Markdown files (`INDEX.md`, `ACTIVE.md` hand-off, focused topic files) that survive `/compact` and new sessions without polluting your git history or `GEMINI.md`.
2. **Cache-Stable Compact Recall:** `SessionStart` compresses `INDEX.md` and non-IDLE `ACTIVE.md` into a tight wire format (**−88.0%** tokens vs. full dump, **−29.9%** vs. raw Markdown tables) using static `YYYY-MM-DD` dates so LLM KV prompt caches stay hot.
3. **Warm `memory_ops` MCP Tool (Zero PowerShell):** Batches up to 10 actions (`savings`/`stats`, `outline`, `read_section`, `context`, `search`, `lesson`, `handoff`, `archive`, `check`, `init`) in a single ~3 ms call — avoiding ~300–500 ms Windows PowerShell cold starts per command while keeping single small memory reads on Antigravity's Tier-1 `read_file` (~6.7 ms).
4. **Cross-Domain `batch_search` & Memory Backlinks:** Combine codebase queries (`text`, `regex`, `symbol`, `glob`, `fuzzy`, `related`, `git`) with Okapi BM25 + optional YAML frontmatter (`tags` boost, `deprecated` downrank) memory search in **one tool call**, and automatically surface matching memory gotchas & backlinks inside `type: "related"`.
5. **Zero-Leak Secret Protection:** A single-pass compiled `RegexSet` guard runs in both Antigravity's `PreToolUse` hook and inside `apply_edits` / `lesson` / `handoff`, blocking accidental API keys, GitHub PATs, JWTs, PEM private keys, and DB credentials while staying UUID- and `<redacted>`-safe.
6. **Built-In Lifecycle, Walk-Test Link Hygiene & Deduplication:** One-command `lesson` (auto-dated + discriminator-safe Jaccard paraphrase deduplication), `handoff` (`active`/`idle` + optional YAML frontmatter + stale warnings), `archive --older-than 90d --dry-run` (moves old bullets to `archive/` while remaining searchable via `--include-archive`), zero-cost `CONTEXT.md` detection, and full zero-regex "walk test" link verification across all memory files.

### 3. Ergonomic, Adaptive Packing & Protocol Enhancements (v1.0.1 – v1.3.0)
- **Telemetry-Driven Inline Packing (Zero Quality Loss):** Failure-first smart `run_checks` compaction (keeps error/panic `-1 / +4` windows + `--> file:line` carets inline, cutting failure tokens by 50–80%), fair multi-slice budgeting in `read_slices`, adaptive multi-file `quick_outline` packing, and match-centered search clipping + minified-blob shield — always preserving the 100% untouched full output in disk spills when overflow occurs.
- **Self-Documenting Compact Schemas + Serde Aliases:** Every tool description includes concise inner-object key maps (`edits:[...]`, `checks:[...]`, `queries:[...]`, `ops:[...]`) *and* accepts common LLM field shorthand (`old`/`find` → `target`, `new`/`replace` → `replacement`, `cmd` → `command`, `timeout` → `timeoutSec`) to eliminate avoidable schema retries.
- **Dual-Framing MCP Stdio Server:** Auto-detects both LSP `Content-Length` and NDJSON framing per message, accepts both JSON arrays and stringified-JSON arrays (`vec_or_json_string`), supports `toolSummary`, and recovers cleanly from malformed JSON (`-32700`) without dropping the server connection.
- **Per-Workspace Excludes (`<workspace>/.agents/agy-fast-mem.toml`):** Exclude frozen or generated trees via `ignore_globs` while keeping active directories 100% searchable.
- **Strict Antigravity Compliance:** Ships embedded `assets/logo.svg`, full `plugin.json` metadata, lean `rules/AGENTS.md`, and an on-demand `skills/agy-fast-mem/SKILL.md` passing `agy plugin validate --strict` with **0 errors, 0 warnings, and 0 hints**.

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

### macOS & Linux (1-Line POSIX `sh` — SHA-256 Verified)
```sh
curl -fsSL https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.sh | sh
# With legacy plugin backup & 2-second rollback:
curl -fsSL https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.sh | sh -s -- --replace-legacy
```

### Self-Update Anytime
```powershell
agy-fast-mem update --check   # Check for a newer GitHub Release without changing files
agy-fast-mem update           # Pure-Rust SHA-256 verified update (preserves --lazy / --tools)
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

## First-Class Language & Infra Outliners (24+ Formats)

- **Second Life LSL (`.lsl`):** Character-level comment/multi-line-string/brace state machine supporting K&R, Allman, and multi-line function/event headers. Extracts `// @version`, globals, user functions, `default` and named `state <name>` blocks, and state-scoped events (`default.state_entry`, `default.http_response`, `locked.timer`), plus a **Mono-hygiene header** showing script size in KB (vs. 64 KiB Mono cap) and duplicate-handler or unbalanced-brace warnings.
- **Second Life SLua / Luau / Lua (`.slua`, `.luau`, `.lua`):** Long-string (`[[ ... ]]`), `elseif`, and single-line Luau `if ... then ... else` aware parser extracting `type`/`export type`, `local function`/`function M:bar`, and `LLEvents:on(...)` / `LLTimers:every/once(...)` callbacks.
- **Web, Backend, Mobile & SQL:** TypeScript & JavaScript (**including Express/Fastify/REST `router.get/post/put/patch/delete/use` endpoint maps**), **C#**, **Java**, **Kotlin**, **PHP**, **Ruby** (postfix-`if`-safe), **Protobuf (`.proto`)**, SQL (`CREATE/ALTER TABLE`, `INDEX`, `VIEW`, `FUNCTION` with `$$` blocks, `TRIGGER`, PostgreSQL RLS `POLICY`), HTML/Vue/Svelte landmarks (`<section id>`, `<div data-tab>`, `<template>`, `<style>`, `<script>`), CSS/SCSS.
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
# Diagnostics, Self-Update, Undo, Security & Benchmarks
agy-fast-mem doctor .             # Live cmd /c hooks + MCP stdio + agy validate --strict + savings
agy-fast-mem update [--check]     # Pure-Rust SHA-256 verified self-updater (preserves MCP prefs)
agy-fast-mem undo-last [--list]   # Tamper-checked restore of most recent apply_edits batch
agy-fast-mem clean-cache [--dry-run] # Prune spill/undo/.old cache files (preserves memories & stats)
agy-fast-mem scan-secrets . [--staged] [--exclude-tests] [--json]
agy-fast-mem reindex . [--apply]  # Non-destructive INDEX.md date/orphan sync
agy-fast-mem stats . [--json] [--reset]
agy-fast-mem bench .              # Read-only workspace speed & token benchmark
agy-fast-mem swarm-brief          # 1-line CLI brief for /swarm workers

# Cold --cli Bridge (~5 ms for /swarm workers & scripts)
agy-fast-mem --cli search  '{"queries":[{"type":"text","pattern":"llHTTPRequest","fileType":"lsl","enclosing":true,"contextLines":1,"exclude":"**/vendor/**"}]}' .
agy-fast-mem --cli outline '{"paths":["scripts/demo_door.lsl"],"mode":"skeleton"}' .
agy-fast-mem --cli slice   '{"symbols":["scripts/demo_door.lsl::default.http_response"],"lineRanges":[{"path":"app.log","tail":20}],"padLines":1}' .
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

### Optional Per-Workspace Overrides (`<workspace>/.agents/agy-fast-mem.toml`)
```toml
ignore_globs = ["generated/**", "frozen/**"]
# Optional safe clamped overrides (never weaken secret guard or write boundaries):
# max_output_bytes = 12000
# stale_topic_days = 60
# stale_active_days = 10
# snapshot_max_chars = 700
```

---

## Security, File Integrity & Hygiene
- **Zero Git Noise:** Never modifies your repository files or `GEMINI.md` unless explicitly requested via `apply_edits`.
- **Two-Phase Atomic Edits & Strict Write Boundaries:** Preserves CRLF/LF line endings & UTF-8 BOM, refuses binary files (NUL-byte check), blocks `../` escapes, symlink escapes, Windows reserved device names (`CON`, `NUL`, `COM1`…), and NTFS alternate data streams (`:`), strictly restricts memory writes to canonical `~/.gemini/memory/` or `<cwd>/.agents/memory/`, runs in-process `RegexSet` secret guarding (including `replacement`/`new`/`replace` aliases), and performs `<1 ms` post-edit JSON syntax & brace-balance checks.
- **Hardened Read-Only Git & Bounded I/O:** `batch_search(type:"git")` blocks mutating flags (including `branch -l`), `--no-index`/`--contents`/`--exclude-from` probes, and repo-config hooks/textconv execution (`-c core.hooksPath= -c diff.textconv= -c core.fsmonitor=false`). MCP framing enforces a strict `16 MiB` limit, regex NFA/DFA sizes are capped at `2 MiB`, and `run_checks` caps captured stdout/stderr at `4 MiB` per stream.
- **Cross-Platform Process & Update Safety:** Zombie-free `run_checks` timeout cleanup on both Windows (`taskkill /F /T /PID`) and Unix (dedicated process group `kill -9 -<pid>`), lock-safe back-to-back Windows self-upgrades, symlink-safe install/rollback/undo, and HTTPS/TLS 1.2 downloads with exact 64-hex token `SHA256SUMS.txt` verification.
- **Tier-1 Fast-Path Hygiene:** Keeps single small memory reads on built-in `read_file` (`6.7 ms` local allowlist) while batching multi-op searches, edits, checks, and warm memory ops through MCP.

---

## Credits & Acknowledgments

- **[`INK-Q/agy-fast`](https://github.com/INK-Q/agy-fast)** by **[inkwhite](https://github.com/INK-Q)** (MIT License) — the original Node.js Google Antigravity accelerator whose batched MCP design (`batch_search`, `quick_outline`, `read_slices`, `apply_edits`, `run_checks`) and fast `SessionStart` snapshot workflow directly inspired this Rust rewrite.
- **[BurntSushi / `ripgrep`](https://github.com/BurntSushi/ripgrep)** (`ignore`, `grep-searcher`, `grep-regex`) and **[`rayon`](https://github.com/rayon-rs/rayon)** — powering zero-spawn parallel in-process code search and outlining.
- **[`VRVirtuosos/agy-mem`](https://github.com/VRVirtuosos/agy-mem)** — our standalone companion binary for users who want only the plain-Markdown AI memory layer without code MCP tools.

---

## License

MIT — see [LICENSE](LICENSE).
