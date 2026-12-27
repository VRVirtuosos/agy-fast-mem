# Changelog

All notable updates to **`agy-fast-mem`** are documented here in clear, plain English so you can immediately understand what was built, why each engineering decision was made, and how to use it safely.

---

## v1.1.0 — Outliner & Glob Bug Fixes, Read-Only Git Hardening, Atomic `undo-last`, Self-Updater, `install.sh`, `reindex` & `scan-secrets`

**Summary:** A major robustness, accuracy, and cross-platform release adding 1-line macOS/Linux installation, a pure-Rust SHA-256 self-updater, tamper-safe & secret-safe `undo-last` edit recovery, non-destructive memory `reindex`, standalone `scan-secrets` scanning, and fixing several real search, outliner, and security edge cases discovered during live dogfooding — all with **zero new MCP tools** and **zero new third-party crates**.

### Bug Fixes & Security Hardening
- **Zero-Directory `**/` Globbing, Windows `\` Slashes, `{a,b}` Braces & `path` Scoping (`src/search.rs`):** Fixed `batch_search(type:"glob")` so patterns like `src/**/*.rs` match both root-level `src/main.rs` and nested files, normalized Windows backslashes, added `{a,b,c}` brace expansion, honored `path` scoping on `glob`/`fuzzy` queries, and parallelized `type:"related"` across CPU cores via `rayon`.
- **Strict Read-Only `git` Flag Guard + `blame`/`tag` (`src/search.rs`):** Hardened `batch_search(type:"git")` with per-subcommand read-only validation — blocking mutating flags like `git branch -D`, `git branch <name>`, `git tag <name>`, and `git diff --output=...` while adding read-only `git blame` and `git tag -l`.
- **Multi-Line Signatures, Rust Char/Raw-String Balance & Python PEP-8 `def` (`src/outliners/`):**
  - Fixed C-like outliners (`Rust`, `JS/TS`, `Go`, `C/C++`) so multi-line function signatures before `{` track their full body range instead of collapsing to 1 line, and added `#[test]` / `describe` / `it` / `test` test-block landmarks.
  - Added strict single-char literal (`'{'`, `'\''`) and Rust raw-string (`r#"..."#`) tracking in both `outline_clike` and `check_brace_balance` so valid Rust code like `if c == '{'` never triggers false `unbalanced {}` warnings (while keeping Rust lifetimes `'a` untouched).
  - Fixed Python `outline_python` for PEP-8 / Black multi-line `def (...) -> T:` headers and triple-quoted docstrings so functions never close prematurely before their body.
- **`apply_edits` Duplicate-Path Guard (`src/edits.rs`):** Extended batch path deduplication across *both* `create` and `hunks` entries so two `hunks` entries targeting the same file abort atomically instead of silently overwriting the first edit.

### New Features
- **Tamper-Safe, Secret-Safe `undo-last` & `replaceAll` (`src/edits.rs`, `src/sha256.rs`):**
  - Every non-dry-run `apply_edits` batch saves an atomic undo snapshot (last 5 kept in `~/.gemini/cache/agy-fast-mem/undo/`, preserving original raw CRLF/BOM bytes and recording whether created files existed before).
  - Automatically **skips caching sensitive files** (`.env*`, `*.pem`, `*.key`, or files triggering `detect_secrets()`) and checks post-edit **pure-Rust SHA-256** hashes on `agy-fast-mem undo-last [--list] [--dry-run] [--force]` so manual user edits are never silently clobbered.
  - Added optional `replaceAll: true` on `EditHunk` (honoring optional `startLine`/`endLine` scoping) for clean bulk renames.
- **POSIX 1-Line Installer (`install.sh`):** Added SHA-256-verified `curl` / `wget` installer for macOS (`arm64`) and Linux (`x86_64`) with macOS quarantine cleanup, `--replace-legacy` / `--lazy` / `--tools=...` flags, and clear source-build fallback on other architectures.
- **Built-In Self-Updater (`agy-fast-mem update [--check] [--force]`):** Pure-Rust SHA-256 verified GitHub Release updater with semver downgrade protection, live `--version` smoke test, Windows lock-safe binary rotation, and automatic preservation of existing `--lazy` / `--tools` MCP preferences.
- **Non-Destructive Memory `reindex` (`memory_ops(action:"reindex")` / `agy-fast-mem reindex [ws] [--apply]`):** Refreshes stale `Last Updated` dates in `INDEX.md`, appends rows for orphaned topic `.md` files (never overwriting existing `Keywords` or `Covers` cells), and flags dead links — defaulting safely to dry-run preview.
- **Standalone Secret Scanner (`agy-fast-mem scan-secrets [path] [--staged] [--exclude-tests] [--json]`):** Exposes our compiled single-pass `RegexSet` secret detector over any repo path or staged git diff (`--staged`), exiting `1` on findings for instant Git pre-commit / CI integration.
- **Per-Workspace Config Overrides & Monorepo Snapshot (`src/config.rs`, `src/hooks.rs`):** Unified `Config::load_for_workspace(ws)` supports safe, clamped tuning overrides (`max_output_bytes`, `stale_topic_days`, `stale_active_days`, `snapshot_max_chars`) in `.agents/agy-fast-mem.toml` alongside `ignore_globs`, and detects `pnpm-ws` / `Rust-WS` monorepos in `SessionStart`.
- **Node 24 Native GitHub Actions (`.github/workflows/`):** Upgraded CI and Release workflows to `actions/checkout@v7`, `actions/upload-artifact@v7`, and `actions/download-artifact@v8` with `fail-fast: false`.

---

## v1.0.3 — Self-Documenting Tool Schemas, Ergonomic Field Aliases, MCP Parse Resilience & Consistent LSL Stats

**Summary:** Quality-of-life and reliability improvements discovered during end-to-end live verification of every MCP tool, CLI command, and hook.

### Improved
- **Self-Documenting Compact MCP Tool Descriptions (`src/mcp.rs`):** Added concise inline item-key hints directly into the tool descriptions for `batch_search`, `apply_edits`, `run_checks`, and `memory_ops` (e.g., `edits:[{path,create?:"file text",hunks?:[{target,replacement,startLine?,endLine?}]}]` and `checks:[{name?,command,cwd?,timeoutSec?}]`) so AI agents get exact inner-object keys right on the very first call while keeping the total 6-tool schema footprint well under the `5,500 B` budget (~3,360 B / ~840 est. tokens).
- **Ergonomic Serde Field Aliases (`src/edits.rs`, `src/checks.rs`):** Added forgiving deserialization aliases for common LLM key variants — `old` / `find` -> `target` and `new` / `replace` -> `replacement` in `apply_edits` hunks, plus `cmd` -> `command` and `timeout` -> `timeoutSec` in `run_checks` items.

### Fixed
- **Persistent MCP Server Parse-Error Resilience (`src/mcp.rs`):** If a stray malformed JSON line arrives on `stdin`, `run_mcp_server` now emits a standard JSON-RPC `-32700` parse error and continues serving subsequent requests instead of terminating the stdio server loop.
- **Consistent LSL/SLua Stats Accounting (`src/outliners/mod.rs`):** Clamped `lsl_saved_bytes` to `<= saved_bytes` in `run_outline_batch` so mixed batches containing both a valid `.lsl` file and a missing/error file can never record `lsl_saved_bytes` higher than total batch `saved_bytes` in `stats.jsonl`.

---

## v1.0.2 — Windows Live-Session Cutover Hardening (`--replace-legacy`)

**Summary:** Fixes Windows OS Error 32 when running `agy-fast-mem install --replace-legacy` from *inside* an active Antigravity session whose running Node MCP process holds an open directory handle on the legacy `agy-fast` folder.

### Fixed
- **Live-Session Legacy Plugin Cutover (`src/install.rs`):** When Windows holds a CWD lock on an old plugin directory during `--replace-legacy`, `move_dir_safe` now preserves the full rollback backup in `~/.gemini/cache/agy-fast-mem/rollback/`, removes all manifests (`plugin.json`, `hooks.json`, `mcp_config.json`, `rules/`) and files so the legacy plugin is 100% deactivated immediately, avoids overwriting an existing rollback backup on retries, and updates `doctor` to inspect active manifests rather than empty CWD-locked folder shells.

---

## v1.0.1 — Directory-Pruning Parallel `batch_search` (~50–100× Faster) & Compact LSL Global Grouping

**Summary:** A performance and polish release caught by live multi-repo benchmarking right after `v1.0.0`.

### Performance & Quality Improvements
- **Directory-Level Pruning + `rayon` Parallel `batch_search` (`src/search.rs`):** Added `WalkBuilder::filter_entry` pruning so directory traversal skips `.git`, `node_modules`, `target`, `dist`, `build`, `coverage`, `__pycache__`, `.next`, `.nuxt`, and `.venv` *before* descending into them (instead of filtering files afterwards), and parallelized per-file in-process `ripgrep` scanning across CPU cores via `rayon::par_iter()`. Cuts multi-query `batch_search` latency on large workspaces containing nested build artifacts by **~50–100×**.
- **Compact LSL Global Declaration Grouping (`src/outliners/lsl.rs`):** When a Second Life `.lsl` script has more than 6 top-level global variable declarations, `quick_outline` automatically groups them into a single `L<start>-L<end> [globals] N globals (...)` summary line so user functions, `state` blocks, and `state.event` handlers appear immediately at the top and LSL skeletons drop from ~82% savings to **~88–92% token savings**.
- **Clean Read-Only `bench` Execution (`src/install.rs`):** `agy-fast-mem bench` now executes its sample search batch with `record_stats = false` so running benchmarks never adds synthetic benchmark counts to your live `~/.gemini/cache/agy-fast-mem/stats.jsonl` ledger.

---

## v1.0.0 — Unified Single-Binary Rust MCP, Hooks & CLI Engine

**Summary:** `agy-fast-mem v1.0.0` unifies **in-process Rust code acceleration** and **plain-Markdown cross-session AI memory** into a single self-contained binary (~2.8–3.5 MB, ~6–10 MB idle RAM, zero Node.js or Python required) built specifically for **Google Antigravity** (Desktop 2.0, IDE, and CLI).

### What's Included

#### 1. Parallel Unified `SessionStart` & `PreToolUse` Hooks
- **Single ~15 ms `SessionStart` Hook:** Runs two parallel Rust threads — one generating a compact, deterministic (UTF-16 sorted) workspace git/directory/stack snapshot (independently capped at `<= 700 chars` so memory indexes are never crowded out), and one loading your compressed Global + Project `INDEX.md` and non-IDLE `ACTIVE.md` hand-off using static `YYYY-MM-DD` dates for 100% KV prompt-cache stability.
- **Single-Pass `RegexSet` `PreToolUse` Secret Guard:** Protects built-in file tools (`write_file`, `edit_file`, etc.) and batched `apply_edits` from accidentally leaking API keys, GitHub PATs, JWTs, PEM keys, or database passwords into memory files — while staying UUID- and placeholder-safe.

#### 2. Six Unified MCP Tools (`mcp_config.json`, Razor-Tight `<= 5.5 KB` Schemas)
- **`batch_search` (In-Process Ripgrep + Cross-Domain BM25 Memory):** Powered by the official `ignore`, `grep-searcher`, and `grep-regex` crates (**zero `rg.exe` subprocess spawns on Windows**). Packs 1–20 queries in 1 call across `text`, `regex`, `symbol`, `glob`, `fuzzy`, `related` (importers, matching tests, and LSL sibling scripts sharing constants), hardened read-only `git`, and Okapi BM25 + fuzzy `memory` queries. Includes automatic noise shielding (skips `node_modules`, `target`, binaries, lockfiles, huge logs) and optional `<workspace>/.agents/agy-fast-mem.toml` `ignore_globs`.
- **`quick_outline` (Parallel `rayon` Outlining Across 18+ Languages):**
  - **First-Class Second Life LSL (`.lsl`):** Full character-level comment/string/brace state machine extracting `// @version`, globals, user functions, `default` and named `state <name>` blocks, and state-scoped event handlers (`default.http_response`, `locked.timer`), plus a Mono-hygiene header reporting script size in KB (vs. 64 KiB Mono cap) and duplicate-handler or unbalanced-brace warnings.
  - **First-Class SLua / Luau / Lua (`.slua`, `.luau`, `.lua`):** Extracts Luau `type`/`export type`, `local function`/`function M:bar`, and `LLEvents:on(...)` / `LLTimers:every/once(...)` handlers.
  - **Web, DB, Systems & Infra:** TypeScript/JS (**including Express/Fastify/REST `router.get/post/put/patch/delete/use` endpoint extraction**), Rust, Go, C/C++, Python, SQL (`CREATE/ALTER TABLE`, `INDEX`, `VIEW`, `FUNCTION` with `$$` dollar quotes, `TRIGGER`, RLS `POLICY`), HTML/Vue/Svelte landmarks (`<section id>`, `<template>`, `<style>`, `<script>`), CSS/SCSS, Shell/PowerShell, fenced-code-block-safe Markdown, JSON/YAML/TOML, Dockerfile, Makefile, Caddyfile site/handle blocks, and systemd/INI/conf sections. Every symbol includes an estimated `~tok` cost.
- **`read_slices`:** Extracts specific symbols (`path::sym1,sym2`, including LSL `default.event`), automatically merges overlapping line ranges so duplicate lines are never emitted, supports `padLines` boundary context, and enforces the `8.8 KB` inline cap + spill cache.
- **`apply_edits` (Two-Phase Atomic + Quality Sanity Checks):** Validates all file edits in RAM before touching disk (canonicalized `cwd` write-boundary guard, NTFS case-collision guard, NUL-byte binary file refusal), preserves exact original **CRLF/LF line endings and UTF-8 BOM**, auto-recovers `<= 50`-line unique-block drift, runs in-process secret guarding on memory files, runs `<1 ms` **post-edit structural sanity checks** (JSON syntax, brace balance on LSL/JS/TS/Rust/Go/C/C++, and memory line-cap/`Links:` validation), returns compact `±2`-line diff context, and supports optional inline `verify`.
- **`run_checks` (Concurrent & Zombie-Free):** Executes 1–12 independent build/lint/test commands in parallel (`CI=1`, compact failure summaries, `8.8 KB` spill cap, and Windows `taskkill /F /T /PID` process-tree termination on timeout).
- **`memory_ops` (Warm Batched Memory Workflows — Zero PowerShell):** Packs 1–10 memory actions (`savings`/`stats`, `outline`, `read_section`, `context`, `search`, `lesson`, `handoff`, `archive`, `check`, `init`) in 1 warm call (~3 ms local execution), while keeping single small memory reads routed to Antigravity's Tier-1 built-in `read_file` (6.7 ms).

#### 3. Unified Stats, Live Benchmark, Dual-Framing MCP & Safe Rollback
- **`agy-fast-mem stats` (alias `savings`):** Combines deterministic prompt/memory/schema/workspace savings with a live append-only `~/.gemini/cache/agy-fast-mem/stats.jsonl` ledger tracking measured tokens saved (with a dedicated LSL/SLua counter), Tier-2 cloud safety reviews avoided, cross-domain batches, avoided `rg.exe` & PowerShell spawns, spill bytes kept out of chat, estimated time saved, and secrets blocked.
- **`agy-fast-mem bench [workspace]`:** Built-in read-only workspace benchmark measuring cold `SessionStart`, cross-domain `batch_search`, parallel code/LSL outlining, cold `--cli` startup, and prompt footprint.
- **Zero-Breakage Cutover & 2-Second Rollback:** `install --replace-legacy` backs up existing `agy-fast` / `agy-mem` plugins into `~/.gemini/cache/agy-fast-mem/rollback/` instead of deleting them (and keeps 100% of `~/.gemini/memory/` untouched). Run `agy-fast-mem rollback` anytime to restore legacy plugins instantly.
- **Full Antigravity Compatibility:** Dual `Content-Length` + NDJSON MCP stdio framing, `vec_or_json_string` parameter compatibility, `toolSummary` support, embedded `assets/logo.svg`, Windows lock-safe binary self-upgrades, lean `rules/AGENTS.md` (~530 est. tokens), bundled on-demand `skills/agy-fast-mem/SKILL.md` (0 always-on tokens), `agy plugin validate --strict` verification in `doctor`, and ~5 ms cold `--cli` parity for `/swarm` workers.
