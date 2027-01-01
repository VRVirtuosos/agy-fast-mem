# Changelog

All notable updates to **`agy-fast-mem`** are documented here in clear, plain English so you can immediately understand what was built, why each engineering decision was made, and how to use it safely.

---

## v1.4.0 — Telemetry Accuracy, Dedicated Slice Budget & Memory Density Hygiene

**Summary:** Upgrades `agy-fast-mem` with **6 telemetry-driven improvements** uncovered by live production ledger analysis — keeping the exact same **6 MCP tools (`3,446 B` schemas)**, **zero new dependencies**, and **100% backward compatibility** with existing `stats-base.json` / `stats.jsonl` ledgers.

### Telemetry & Diagnostics Accuracy
- **Zero Synthetic Ledger Pollution (`src/stats.rs`, `src/install.rs`):** `record_event_if()` now respects `AGY_FAST_MEM_NO_STATS=1`, and `agy-fast-mem doctor` sets it on both its synthetic `PreToolUse secret-guard` probe and its `MCP stdio` smoke test — eliminating self-test inflation of `secrets_blocked`, `memory_ops`, and `total_calls`.
- **Per-Tool Breakdown & Ops/Call Density in `stats` (`src/stats.rs`):** `format_unified_savings_report()` now prints `({:.2} ops/call)` packing density plus a sorted `Per-tool breakdown:` line surfacing per-tool call counts, spill counts, and measured token savings (`per_tool_ops`, `per_tool_spills`, `per_tool_saved_bytes`).
- **Realistic 46 KB `read_file`-Window Savings Metric (`src/stats.rs`, `src/slices.rs`, `src/outliners/mod.rs`):** Tracks `window_saved_bytes` (capping each unique file's baseline at Antigravity's `46,080 B` `read_file` window) alongside full-file savings and displays `vs 46KB read_file: ~N est. tok` in the stats report.

### Inline Budgeting & Memory/Cache Hygiene
- **Dedicated `max_slice_output_bytes` Cap for `read_slices` (`src/config.rs`, `src/slices.rs`, `src/templates.rs`):** Separates `read_slices` inline budgeting (default `14,400 B`, configurable globally in `config.toml` or per workspace in `.agents/agy-fast-mem.toml`, clamped `2000..=32000`) from `max_output_bytes` (`8,800 B` for `batch_search`/`quick_outline`/`apply_edits`/`run_checks`/`memory_ops`), cutting unnecessary multi-slice spill re-reads without bloating search or outline output.
- **Byte-Size, Sectionless-File & `ACTIVE.md` Staleness Checks (`src/memory.rs`):** `memory_ops check` and `apply_edits` post-edit sanity now warn when a topic file exceeds `10.0 KB` (`~2,560 tok`) or exceeds `4.0 KB` with zero `##` headings (defeating `outline`/`read_section`), and `check_store_with_stale` now properly enforces `stale_active_days` (default `7d`) on non-IDLE `ACTIVE.md` instead of `stale_topic_days` (`45d`).
- **7-Day TTL Auto-Pruning for `undo/` Snapshots (`src/edits.rs`):** `prune_undo_snapshots()` now removes expired undo directories older than 7 days in addition to keeping at most the last 5 snapshots.

---

## v1.3.2 — Red-Team Security, Crash Prevention & Parser Hardening

**Summary:** Hardens `agy-fast-mem` against **10 real vulnerabilities, crash edge cases, and parser gaps** uncovered by an adversarial red-team audit of `v1.3.1` — keeping **6 MCP tools (`3,446 B` schemas)** and **zero new dependencies**.

### Security & Crash Fixes
- **Strict Containment Guard in `archive` (`src/memory.rs`):** Closed a path-traversal vulnerability where `archive` joined `file` directly onto `.agents/memory/`, allowing `../../...` or absolute paths to target external `.md` files or protected `INDEX.md` / `ACTIVE.md` / `local/` files. Targets are now canonicalized, strictly verified via `path_is_inside` against the project memory store, restricted to top-level topic `.md` files, and reported via clean `display_path()`.
- **No-Panic `replaceAll` Line-Range Validation (`src/edits.rs`):** Validated `startLine <= endLine` (and `lo_byte <= hi_byte`) before slicing in `apply_single_hunk`, preventing inverted line hints with `replaceAll: true` from panicking/aborting the MCP server process.
- **Canonicalized `PreToolUse` Secret-Guard Path Detection (`src/secrets.rs`):** `is_memory_path()` now resolves paths (and `ANTIGRAVITY_MEMORY_HOME`) through `canonicalize_nearest()`, closing lexical `.agents/./memory/` / `sub/../memory/` and symlink bypasses against Antigravity's `PreToolUse` secret guard.
- **Multi-Match Line Scanning in `detect_secrets()` (`src/secrets.rs`):** Replaced single `.find(line)` with `.find_iter(line)` so an earlier placeholder or UUID on the same line can never mask a real secret later on that line.
- **Single-Line Sanitization for `lesson` & `handoff` (`src/memory.rs`):** Collapsed `\r`/`\n` whitespace inside `lesson` (`symptom`, `cause`, `fix`) and `handoff` (`goal`, `next`, `blockers`) to prevent Markdown heading or fake bullet injection.
- **Binary Overwrite Guard on `apply_edits(create: ...)` (`src/edits.rs`):** `create` now checks `is_binary_bytes()` before overwriting existing files (matching `hunks` mode) and preserves existing CRLF/UTF-8 BOM encodings when replacing existing text files.

### Windows, LSL & Reliability Fixes
- **Windows Multiline Command Guard (`src/checks.rs`):** `run_checks` on Windows now explicitly rejects commands containing embedded `\n`/`\r` instead of letting `cmd /C` silently truncate after line 1 and return exit `0`.
- **Single-Line LSL State/Event & Multiline Global Outlining (`src/outliners/lsl.rs`):** `parse_state_header` and `parse_func_or_event_header` now handle single-line declarations (including `default { state_entry() { ... } }`), and `parse_global_decl` detects globals initialized with multi-line LSL strings.
- **Lock-Free Read-Only Git (`src/search.rs`, `src/hooks.rs`):** Added `--no-optional-locks` to read-only `git` queries and `SessionStart` git status checks to prevent `.git/index.lock` races during concurrent commits.
- **Clean Boundary Violation Error Paths (`src/edits.rs`):** Replaced raw `cwd_canon.display()` with `display_path(&cwd_canon)` to eliminate the last `\\?\` Windows prefix leak.

---

## v1.3.1 — Real-World Dogfood Polish: Windows `cmd /S /C` Quoting, Spill-Footer Preservation & Ergonomic Memory Paths

**Summary:** Fixes **4 real-world bugs** and **4 ergonomic rough edges** uncovered during live end-to-end dogfooding of `v1.3.0` on Windows and real multi-language workspaces — keeping the exact same **6 MCP tools (`3,446 B` schemas)** and **zero new dependencies**.

### Bug Fixes
- **Windows `run_checks` & Hook Quoted-Command Execution (`src/checks.rs`, `src/install.rs`):** Switched Windows shell execution from `Command::new("cmd").args(["/c", cmd])` (which caused Rust to apply MSVC `\"` escaping that `cmd.exe` does not unescape) to `cmd /S /C` via `std::os::windows::process::CommandExt::raw_arg`. Inline commands with quoted arguments containing spaces (such as `node -e "for (let i = 0; ...)"` or `powershell -NoProfile -Command "..."`) now execute cleanly without argument splitting or syntax errors.
- **Spill-File Path Preservation Under Tight `maxBytes` (`src/paths.rs`, `src/outliners/mod.rs`, `src/slices.rs`):** Added `clamp_preserving_footer()` and used it in both adaptive multi-file `quick_outline` packing and fair multi-slice `read_slices` budgeting so clamping slightly oversized packed outputs never truncates off the spill-file path footer. Also fixed the compacted-symbol wording (`+N more symbol(s) compacted; full outline in spill`) and added a clean trailing newline to `enforce_inline_cap` so `[Stats: ...]` always starts on its own line.
- **Workspace-Relative Memory Paths in `memory_ops` (`src/paths.rs`):** `resolve_memory_file` now resolves workspace-relative paths like `.agents/memory/<topic>.md` against the target `workspace` (in addition to bare filenames and absolute paths) while preserving strict canonical `path_is_inside` containment checks and accurate `local/` / `archive/` scopes.
- **Clean Display Paths Without Windows `\\?\` Verbatim Prefix (`src/paths.rs`, `src/memory.rs`):** Added `display_path()` and `strip_win_verbatim_path()` so `SessionStart` (`P:<project>(...)`), `init`, `lesson`, `handoff`, `reindex`, `archive`, and spill paths render clean Windows paths (`D:\...`) instead of raw `\\?\D:\...` prefixes, and fixed `find_project_memory_dir`'s home-directory boundary comparison on Windows.

### Ergonomics & Hygiene
- **Consistent `lesson` Deduplication & `check` Parity (`src/memory.rs`):** `find_similar_lesson` now checks both symptom Jaccard (`>= 0.80`) and combined `symptom + cause` Jaccard (`>= 0.75`) — guarded by full combined discriminator checks (numeric tokens + env/platform pairs) — so `lesson` never appends a near-duplicate that `check` would immediately flag.
- **Batch-Aware Multi-File Memory Walk-Test Sanity (`src/edits.rs`, `src/memory.rs`):** Deferred `apply_edits` memory link validation until after Phase 1 builds the planned file batch (`check_memory_file_sanity_with_planned`), eliminating false `[SANITY WARN] broken sibling link` alerts when creating interlinked memory topics together in one atomic batch.
- **Forgiving CLI & MCP Inputs (`src/main.rs`, `src/search.rs`, `src/mcp.rs`, `src/memory.rs`):** Added `--workspace` / `-w` / `--cwd` flag support across CLI commands plus explicit directory validation in `doctor` (preventing cryptic OS error 267 on invalid flags); allowed `batch_search.exclude` and `memory_ops.handoff.next` to accept either a single string or an array of strings (plus comma-separated exclude globs); and expanded `handoff --status` to accept `in_progress` / `wip` / `open` / `done` cleanly alongside `active` / `idle`.

---

## v1.3.0 — ICM Memory Intelligence, JS/TS Regex & Template Parser Fix & 6 Telemetry-Driven Token Optimizations

**Summary:** Upgrades `agy-fast-mem` with **11 zero-bloat improvements** — combining 5 memory-intelligence & parser upgrades inspired by modern Interpreted Context Methodology (ICM) practices with 6 token/speed optimizations discovered through real-world live telemetry — keeping the exact same **6 MCP tools** (`<= 5.5 KB` schemas), **zero new third-party crates**, and **zero extra always-on tokens** on normal repositories.

### Memory Intelligence & Parser Accuracy
- **Cross-Domain Impact & Memory Backlinks (`batch_search(type:"related")`, `src/search.rs`):** `related` queries now surface **Memory notes & gotchas** referencing a target code/LSL file (matching normalized paths, exact filenames, non-generic stems with token-boundary checks, and shared LSL constants) — and when targeting a memory `.md` file, surface **Memory backlinks** from other memory topics while automatically excluding `INDEX.md` and self-matches.
- **Optional YAML Frontmatter Support (`src/paths.rs`, `src/memory.rs`):** Added a zero-regex, zero-crate `parse_frontmatter` parser (activates strictly when line 1 is `---`, closing `---`/`...` appears within lines `2..=35`, and at least one valid `key: value` line exists — immune to horizontal rules and `# comments`). Supports optional `tags` (`+4.0` BM25 boost and `reindex` keyword derivation), `status` (`0.5×` search downrank for `deprecated`/`superseded`, plus frontmatter-driven `ACTIVE.md` `IDLE`/`ACTIVE` detection), `updated`/`last_updated`/`verified` (unified staleness date across `SessionStart`, `check`, and `reindex`), and `links`/`consumes`/`produces` (merged into `Links:` headers).
- **Full ICM "Walk Test" Link Verification (`src/paths.rs`, `src/memory.rs`):** Replaced regex link matching with a single-pass `O(n)` zero-regex `extract_md_links` scanner that skips frontmatter, fenced code blocks, inline backticks, images (`![...]`), external URIs, and `#anchors`, strips titles/fragments/queries, and validates every sibling `.md` and relative link across `INDEX.md`, topic files, and `ACTIVE.md` with canonical `path_is_inside` containment checks (`apply_edits` also runs the `<1 ms` sibling link check immediately after memory edits). Also warns when `ACTIVE.md` is missing a recognized `Status:`.
- **Zero-Cost `CONTEXT.md` Awareness (`src/hooks.rs`):** `SessionStart` snapshots now detect regular (non-symlink) `CONTEXT.md` files at the workspace root and up to 12 top-level subdirectories (`<0.3 ms`), emitting compact `Ctx: ...` filename pointers *only* when present (**0 tokens** when absent, never reading contents to stay 100% prompt-injection-safe).
- **JS/TS Regex-Literal, Nested Template & Multi-Line Backtick Fix (`src/outliners/clike.rs`, `src/outliners/mod.rs`):** Added a token-aware JS/TS regex-literal scanner (`try_skip_js_regex` handling `\/` and `[...]` classes, JSX `</span><span>` safe, and chained division `a / b / c` safe) and persisted `in_backtick` + `${...}` expression brace stacks across lines in both `check_brace_balance` and `outline_clike` (while keeping Go raw backticks unescaped). Eliminates false `[SANITY WARN] unbalanced ()` alerts on `.replace(/"/g, ...)` and prevents CSS `{}` inside multi-line JS template strings from skewing outlines.

### Telemetry-Driven Token & Speed Optimizations
- **Failure-First Smart `run_checks` Compaction (`src/checks.rs`):** When a build, lint, or test command fails with >24 lines of output, `compact: true` strips progress noise (`Compiling`, `Downloading`, `test ... ok`, `✔`/`PASS`) and preserves `-1 / +4` context windows around every error/panic/fail anchor (retaining Rust `--> file:line` pointers, source lines, and carets) plus the final 6 summary lines — cutting failure token burn by **50%–80%** while keeping 100% raw output in spill files.
- **Match-Centered Clipping + Minified-Blob Shield (`src/search.rs`):** Directory-walk `batch_search` now skips obvious minified bundles (`*.min.js`, `*.min.css`, `*.bundle.js`, `*.map`) and huge single-line blobs (`>2,000` chars on line 1) without allocating multi-MB strings, while explicit single-file searches remain untouched. Matched lines clip UTF-8-safely to a `<=180`-char window centered directly on the hit so matches at column 250+ always display cleanly.
- **Fair Multi-Slice Budgeting (`src/slices.rs`):** When `read_slices` returns `>=2` blocks exceeding `maxBytes`, small slices are kept in full and leftover budget is redistributed fairly across larger blocks (trimming cleanly on `\n` boundaries while spilling the 100% untouched full output to disk) so Slice #1 never starves Slices #2–#5.
- **Discriminator-Safe Jaccard Lesson Deduplication (`src/memory.rs`):** `lesson` now detects paraphrased duplicates (`>= 0.75` Jaccard + `>= 3` shared non-stopword tokens across symptom + cause) while strictly guarding against false merges on distinct numeric tokens (`3000` vs `8080`, `502` vs `504`) or conflicting env/platform discriminators (`beta`/`prod`, `windows`/`linux`/`macos`, `primary`/`replica`, `client`/`server`, `lsl`/`slua`). `check` also flags near-duplicate lesson pairs (`>= 0.80`).
- **Parallel Zero-Latency Git-Aware `INDEX.md` `*` Hint (`src/hooks.rs`, `src/memory.rs`):** Piggybacks on `SessionStart`'s existing single `git status` call (0 extra spawns, 0 extra latency) to append a tiny `*` hint to at most the top 2 compact `INDEX.md` topics whose keywords match currently modified git files (`0–2 bytes`, skipped on clean repos or `include_snapshot == false`).
- **Adaptive Multi-File `quick_outline` Packing (`src/outliners/mod.rs`):** When outlining `>=3` files whose combined output exceeds `maxBytes`, automatically spills the untouched full outline, collapses minor symbols (`const`, `var`, `import`, `field`, etc.) first, and if still over budget fairly caps symbols per file so every file in a 5–15 file batch shows its header and primary landmarks inline.

---

## v1.2.0 — Comprehensive Red-Team Security Hardening, Outliner & Diff Accuracy, Shared WalkCache Speedups, `contextLines`/`exclude`/`tail`, `clean-cache` & 24+ Languages

**Summary:** A deep red-team security audit, bug-fix, performance optimization, and zero-bloat feature release covering 23 findings across MCP framing, write boundaries, read-only Git execution, Unix/Windows subprocess safety, LSL/SLua outliners, shared filesystem walks, and 6 new first-class languages — keeping the exact same **6 MCP tools** (`<= 5.5 KB` schemas) and **zero new third-party crates**.

### Security Hardening
- **Closed `PreToolUse` Secret-Guard Alias Bypass (`src/hooks.rs`):** Updated `extract_memory_writes` on `apply_edits` hunks to inspect `"replacement"`, `"new"`, and `"replace"` aliases (matching the serde aliases on `EditHunk`), closing a subtle bypass where an agent using `"new"` or `"replace"` could slip past the hook-level secret check.
- **Strict Write-Boundary, Path-Traversal, Windows Device & Symlink Protection (`src/edits.rs`, `src/paths.rs`):**
  - Rewrote `canonicalize_within_cwd` with a forward `Component` walk that rejects `..` inside non-existent path tails, refuses Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`) and NTFS alternate data stream colons (`:`), and strictly authorizes writes **only** inside canonical `cwd`, canonical `~/.gemini/memory/`, or `<canonical_cwd>/.agents/memory/` (closing `/outside/.agents/memory/file.md` escape).
  - Tightened `resolve_memory_file` direct-path lookup to require both `.md` extension and canonical containment inside the active global or project memory store.
  - Hardened `undo-last` against `backup_file` path traversal (`/`, `\`, `..`) and symlink-swap targets (`fs::symlink_metadata`), and made recursive installer/rollback copies and removals symlink-safe (`src/install.rs`).
- **Hardened Read-Only `batch_search(type:"git")` (`src/search.rs`):**
  - Closed the live `git branch -l <name>` mutation bypass (where `-l` means `--create-reflog`, not `--list`) — only `--list` is accepted for listing branches.
  - Hardened `git` subprocess execution with `--no-pager -c core.fsmonitor=false -c diff.external= -c diff.textconv= -c core.hooksPath=` so hostile repo configs cannot run arbitrary hooks or textconv programs during search.
  - Blocked `--no-index`, `--contents*`, `--ignore-revs-file*`, `--exclude-from*`, `-O*`, `--orderfile*`, `--git-dir=*`, and `--work-tree=*` arbitrary-file/outside-repo probes while preserving read-only `git rev-parse --git-dir`.
- **Bounded 16 MiB MCP Framing & Anti-Desync (`src/mcp.rs`):** Added `MAX_MCP_MESSAGE_BYTES = 16 MiB` bounded line and `Content-Length` reads (`read_bounded_line`), returning JSON-RPC `-32700` and cleanly closing the connection on fatal framing oversize so neither memory exhaustion nor frame desync can occur.
- **Hardened SHA-256 Verification & HTTPS/TLS 1.2 Downloads (`src/install.rs`, `install.ps1`, `install.sh`):** Enforced `--proto =https --tlsv1.2` on `curl` downloads, exact 64-hex whitespace-token filename matching against `SHA256SUMS.txt` across Rust/PowerShell/POSIX installers, and strict `^[A-Za-z0-9_,]+$` validation on `--tools=` in `install.sh`.
- **ReDoS & Stream-Cap Guards (`src/search.rs`, `src/checks.rs`):** Added 2 MiB `RegexMatcherBuilder` NFA/DFA size limits, 512-char glob length caps, and 4 MiB per-stream stdout/stderr capture caps in `run_checks` (draining excess bytes so child commands never deadlock on full pipes).

### Bug Fixes & Reliability
- **Unix Orphan Process-Group Cleanup (`src/checks.rs`):** Spawned `run_checks` child commands in their own Unix process group (`process_group(0)`) and terminated the entire group (`kill -9 -<pid>`) *before* `child.wait()` on timeout — fixing Unix timeout hangs from background grandchildren with zero PID-reuse race. Added upfront `work_dir.is_dir()` validation.
- **LSL & SLua/Luau Outliner Fixes (`src/outliners/lsl.rs`, `src/outliners/slua.rs`, `src/outliners/mod.rs`):**
  - LSL now persists string state across multi-line string literals (eliminating false brace imbalance warnings in both `quick_outline` and `apply_edits`) and buffers multi-line LSL function/event headers cleanly.
  - SLua/Luau now handles `elseif` without corrupting block depth, recognizes single-line Luau `= if ... then ... else ...` expressions, and strips multi-line `[[ ... ]]` long strings so functions never close prematurely or run to EOF.
- **Multi-Hunk Compact Diffs (`src/edits.rs`):** Replaced single first-to-last span diffing with per-hunk `@@` diff blocks (capped at 6 hunks inline) so editing both line 5 and line 500 in one file displays *both* changes cleanly instead of hiding distant hunks.
- **Lock-Free Atomic Stats Compaction & Back-to-Back Windows Upgrades (`src/stats.rs`, `src/install.rs`):** Replaced stats log compaction with atomic `fs::rename` before merge/delete to prevent concurrent event loss, added timestamped `.exe.old` fallback rotation for back-to-back live Windows self-updates, fixed `reindex` exact `](target.md)` link matching and `|` pipe escaping, fixed quoted paths in `scan-secrets --staged`, clamped `lsl_saved_bytes <= saved_bytes` in `read_slices`, and removed legacy hardcoded workspace skips from `sample_workspace_outline_savings` in favor of workspace `ignore_globs`.

### Performance & Zero-Bloat Features
- **Shared Per-Batch `WalkCache` + Early-Exit Ripgrep (`src/search.rs`, `src/slices.rs`, `src/stats.rs`):**
  - `batch_search` now walks the workspace directory tree **once** per batch (`WalkCache`, capped at 50,000 files) and reuses the indexed file list across all `text`, `regex`, `symbol`, `glob`, and `fuzzy` queries.
  - `files_with_matches` stops scanning a file immediately on its first match (`Ok(false)`), `read_slices` reuses a single-pass `file_cache` across symbol extraction and line-range slicing, and all hot tools pass `cfg.stats_tracking` directly (`record_event_if`) to avoid re-reading `config.toml` per call.
- **24+ Languages Supported (`src/outliners/`):** Added first-class outliners and `batch_search` `fileType` filters for **C# (`.cs`)**, **Java (`.java`)**, **Kotlin (`.kt`/`.kts`)**, **PHP (`.php`)**, **Ruby (`.rb`, postfix-`if`-safe)**, and **Protobuf (`.proto`)** — expanding from 18+ to **24+ languages/formats**.
- **Search `contextLines` & `exclude`, Slice `tail`, and `clean-cache`:**
  - `batch_search` queries now accept optional `contextLines` (`0..=3`, alias `context`) and per-query `exclude` glob (alias `excludeGlob`).
  - `read_slices` `lineRanges` now accepts `{path, tail: N}` (alias `tailLines`) to read the last `N` lines of any file or log without knowing its line count.
  - Added `agy-fast-mem clean-cache [--dry-run]` to safely prune spill files, old undo snapshots, and stale `.old` binaries while keeping all Markdown memories and live stats intact.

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
