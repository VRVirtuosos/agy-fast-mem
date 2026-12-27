# Changelog

All notable updates to **`agy-fast-mem`** are documented here in clear, plain English so you can immediately understand what was built, why each engineering decision was made, and how to use it safely.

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
