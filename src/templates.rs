use serde_json::{json, Map, Value};
use std::path::Path;

pub const LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128">
  <defs>
    <linearGradient id="g" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#38BDF8"/>
      <stop offset="100%" stop-color="#6366F1"/>
    </linearGradient>
  </defs>
  <rect width="128" height="128" rx="28" fill="#0F172A"/>
  <path d="M70 18 L34 68 H62 L54 110 L94 56 H66 Z" fill="url(#g)"/>
  <circle cx="96" cy="94" r="14" fill="#22C55E"/>
  <circle cx="96" cy="94" r="6" fill="#0F172A"/>
</svg>
"##;

pub const PLUGIN_JSON: &str = r#"{
  "name": "agy-fast-mem",
  "displayName": "agy-fast-mem",
  "version": "1.4.0",
  "description": "Unified single-binary Rust MCP, hooks, and CLI engine for Google Antigravity: in-process ripgrep batch search, first-class LSL/SLua + 24-language outlining, atomic CRLF-safe edits, failure-first concurrent checks, compact ~15ms SessionStart recall, RegexSet secret guard, and unified token-savings telemetry.",
  "logo": "assets/logo.svg",
  "license": "MIT",
  "author": {
    "name": "VRVirtuosos",
    "url": "https://github.com/VRVirtuosos"
  },
  "homepage": "https://github.com/VRVirtuosos/agy-fast-mem",
  "repository": "https://github.com/VRVirtuosos/agy-fast-mem",
  "keywords": [
    "rust",
    "performance",
    "memory",
    "mcp",
    "ripgrep",
    "lsl",
    "slua",
    "token-savings"
  ],
  "suggestedPrompts": [
    "Show my unified agy-fast-mem token savings and live stats",
    "Outline my LSL scripts and extract the http_response handler",
    "Search both the codebase and project memory in one batch call"
  ]
}
"#;

pub fn hooks_json() -> &'static str {
    #[cfg(windows)]
    {
        r#"{
  "agy-fast-mem-session-start": {
    "enabled": true,
    "SessionStart": [
      {
        "type": "command",
        "command": ".\\bin\\agy-fast-mem.exe hook session-start",
        "timeout": 5
      }
    ]
  },
  "agy-fast-mem-secret-guard": {
    "enabled": true,
    "PreToolUse": [
      {
        "matcher": "^(write_file|write_to_file|edit_file|replace_file_content|multi_replace_file_content|call_mcp_tool|.*apply_edits)$",
        "hooks": [
          {
            "type": "command",
            "command": ".\\bin\\agy-fast-mem.exe hook secret-guard",
            "timeout": 5
          }
        ]
      }
    ]
  }
}
"#
    }
    #[cfg(not(windows))]
    {
        r#"{
  "agy-fast-mem-session-start": {
    "enabled": true,
    "SessionStart": [
      {
        "type": "command",
        "command": "./bin/agy-fast-mem hook session-start",
        "timeout": 5
      }
    ]
  },
  "agy-fast-mem-secret-guard": {
    "enabled": true,
    "PreToolUse": [
      {
        "matcher": "^(write_file|write_to_file|edit_file|replace_file_content|multi_replace_file_content|call_mcp_tool|.*apply_edits)$",
        "hooks": [
          {
            "type": "command",
            "command": "./bin/agy-fast-mem hook secret-guard",
            "timeout": 5
          }
        ]
      }
    ]
  }
}
"#
    }
}

pub const ALL_MCP_TOOLS: &[&str] = &[
    "batch_search",
    "quick_outline",
    "read_slices",
    "apply_edits",
    "run_checks",
    "memory_ops",
];

pub fn mcp_config_json(
    bin_path: &Path,
    custom_tools: Option<&[String]>,
    lazy_all: bool,
) -> String {
    let mut tools_map = Map::new();
    let selected: Vec<&str> = match custom_tools {
        Some(list) if !list.is_empty() => ALL_MCP_TOOLS
            .iter()
            .copied()
            .filter(|t| list.iter().any(|u| u.eq_ignore_ascii_case(t)))
            .collect(),
        _ => ALL_MCP_TOOLS.to_vec(),
    };
    for t in selected {
        tools_map.insert(t.to_string(), json!({ "eager": !lazy_all }));
    }
    let cfg = json!({
        "mcpServers": {
            "fm": {
                "command": bin_path.to_string_lossy(),
                "args": ["mcp"],
                "tools": Value::Object(tools_map)
            }
        }
    });
    serde_json::to_string_pretty(&cfg).unwrap_or_default()
}

/// Lean unified rules (~530 est. tokens) covering code acceleration, LSL/SLua, memory recall, and Tier-1 read hygiene.
pub const RULES_AGENTS_MD: &str = r#"# agy-fast-mem Unified Protocol (Code + Memory)

Single-binary Rust plugin (`fm` MCP tools + `SessionStart`/`PreToolUse` hooks + cold `--cli`). Pass abs `cwd` and short `toolSummary` on MCP calls.

## 1. Code Acceleration (`mcp_agy-fast-mem_fm_*`, 8.8 KB cap + spill cache)
- **`batch_search`**: Pack `>=2` `text`/`regex`/`symbol`/`glob`/`fuzzy`/`related`/`git` **or `memory`** queries in 1 call (in-process ripgrep, `0` rg spawns; supports `fileType`: `lsl`, `slua`, `luau`, `js`, `ts`, `rs`, `py`, `sql`, `html`, `css`, `sh`, `ps1`, `md`, `json`, `yaml`, `toml`, `caddy`, `ini`; `enclosing: true` tags LSL `state.event` & Express routes).
- **`quick_outline` + `read_slices`**: Small `<=800`-line files -> built-in `read_file` (Tier-1, 6.7 ms). Large/`>=3` files or `.lsl`/`.slua` scripts -> `quick_outline(mode:"skeleton")` first (shows `~tok` & LSL Mono KB/brace health), then `read_slices(symbols:["file.lsl::default.http_response,fn"])` or ranged `read_file`.
- **`apply_edits`**: Pack `>=2` files or edit + inline `verify` (atomic, preserves CRLF/LF & BOM, runs in-process secret guard + `<1 ms` JSON/brace/LSL sanity check). Single-file edits without `verify` -> built-in `edit_file`.
- **`run_checks`**: Pack `>=2` independent build/lint/test checks concurrently (`CI=1`, `compact: true`).

## 2. Plain-Markdown AI Memory (`~/.gemini/memory/` + `.agents/memory/`)
- **Tier-1 Read Rule:** Single small memory reads (`INDEX.md`, small topics) stay on built-in **`read_file`** (6.7 ms, zero cloud check). After `/compact`, read `.agents/memory/INDEX.md` via `read_file`.
- **Warm Batched Ops (`memory_ops`):** Use `memory_ops` (zero PowerShell) for `savings`/`stats`, `lesson`, `handoff`, `archive`, `context`, `outline`, `read_section`, `check`, `init`, or `>=2` memory actions in 1 call.
- **Hygiene:** Caps: `INDEX` <=60, `ACTIVE` <=40, topics <=150 lines; static `YYYY-MM-DD` dates; never write secrets (`PreToolUse` + `apply_edits` block).
- **Subagents / `/swarm`:** Pass `agy-fast-mem --cli <search|outline|slice|edit|check|memory>` (5 ms cold). Read the bundled **`agy-fast-mem` skill** for full flags, `stats`, `bench`, `rollback`, and `config.toml`.
"#;

pub const SKILL_AGY_FAST_MEM_MD: &str = r#"---
name: agy-fast-mem
description: Operate the unified agy-fast-mem Rust engine (in-process ripgrep code acceleration, first-class LSL/SLua + 18-language outlining, atomic edits, concurrent checks, local Markdown AI memory, live token-savings stats, workspace benchmarks, and rollback). Use whenever the user asks for token savings or stats, LSL/SLua outlines or symbol slices, cross-domain code+memory searches, recording lessons/hand-offs, archiving old memories, running benchmarks, configuring config.toml or ignore_globs, or rolling back plugins.
metadata:
  version: "1.4.0"
---

# agy-fast-mem Operator Skill (v1.4.0)

Use this skill whenever the user asks to inspect stats/token savings, outline/slice LSL/SLua/code files, search code + memory together, manage local AI memory, benchmark performance, configure settings, or roll back.

## Binary Path (CLI / Terminal / Swarm Workers)
- **Windows:** `& "$env:USERPROFILE\.gemini\config\plugins\agy-fast-mem\bin\agy-fast-mem.exe"` (or `%USERPROFILE%\.gemini\memory\agy-fast-mem.cmd`)
- **macOS / Linux:** `"$HOME/.gemini/config/plugins/agy-fast-mem/bin/agy-fast-mem"`

## Plain-English Request -> Exact Tool or Command

| User Request | Preferred Execution Path |
| :--- | :--- |
| "Show my token savings / live stats" | MCP `memory_ops(ops:[{action:"savings"}])` or CLI `agy-fast-mem stats "<ws>"` |
| "Reset my live stats ledger" | MCP `memory_ops(ops:[{action:"stats", reset:true}])` or CLI `agy-fast-mem stats --reset` |
| "Outline my LSL/SLua/JS/SQL/HTML files" | MCP `quick_outline(cwd:"<ws>", paths:[...], mode:"skeleton")` |
| "Read the `http_response` event / symbol from `.lsl`" | MCP `read_slices(cwd:"<ws>", symbols:["path/script.lsl::default.http_response"], padLines:2)` |
| "Search code AND memory together for X" | MCP `batch_search(cwd:"<ws>", queries:[{type:"text",pattern:"X",enclosing:true},{type:"memory",pattern:"X"}])` |
| "Find importers, tests, or LSL sibling scripts for file" | MCP `batch_search(cwd:"<ws>", queries:[{type:"related",pattern:"path/to/file"}])` |
| "Save a lesson about ..." | MCP `memory_ops(ops:[{action:"lesson", symptom:"...", cause:"...", fix:"..."}])` |
| "Update hand-off / mark memory idle" | MCP `memory_ops(ops:[{action:"handoff", status:"active|idle", goal:"...", next:[...], blockers:"..."}])` |
| "Preview archiving old memory entries" | MCP `memory_ops(ops:[{action:"archive", all:true, olderThan:"90d", dryRun:true}])` |
| "Sync / reindex INDEX.md with topic files" | MCP `memory_ops(ops:[{action:"reindex", dryRun:true}])` or CLI `agy-fast-mem reindex "<ws>" [--apply]` |
| "Search archived memory for Z" | MCP `memory_ops(ops:[{action:"search", query:"Z", includeArchive:true}])` |
| "Undo my last multi-file apply_edits batch" | CLI `agy-fast-mem undo-last [--list] [--dry-run] [--force]` |
| "Clean old spill, undo & `.old` cache files" | CLI `agy-fast-mem clean-cache [--dry-run]` |
| "Scan workspace or staged git diff for secrets" | CLI `agy-fast-mem scan-secrets "<ws>" [--staged] [--exclude-tests]` |
| "Check for or install agy-fast-mem updates" | CLI `agy-fast-mem update [--check]` |
| "Run memory & plugin diagnostics" | CLI `agy-fast-mem doctor "<ws>"` |
| "Benchmark agy-fast-mem on this workspace" | CLI `agy-fast-mem bench "<ws>"` (read-only) |
| "Roll back to separate agy-fast + agy-mem" | CLI `agy-fast-mem rollback` |

## Optional Configuration Files

### 1. Global Config (`~/.gemini/memory/config.toml`)
```toml
inject_format = "compact"        # "compact" (default) or "markdown"
max_inject_chars = 3500          # Total SessionStart budget (500..16000)
snapshot_max_chars = 700         # Independent cap on workspace snapshot (200..2000)
inject_active = true             # Include non-IDLE ACTIVE.md at SessionStart
stale_topic_days = 45            # Days before topic files show stale warnings
stale_active_days = 7            # Days before ACTIVE.md flags [STALE HAND-OFF]
default_context_max_chars = 1200 # Cap on memory context expansion
max_output_bytes = 8800          # Inline UTF-8 byte cap for search/outline/edits/checks/memory
max_slice_output_bytes = 14400   # Inline UTF-8 byte cap for batched read_slices (2000..32000)
enable_spill = true              # Spill overflow to ~/.gemini/cache/agy-fast-mem/spills/
stats_tracking = true            # Append live tool deltas to ~/.gemini/cache/agy-fast-mem/stats.jsonl
```

### 2. Per-Workspace Overrides (`<workspace>/.agents/agy-fast-mem.toml`)
```toml
ignore_globs = ["generated/**", "vendor/**"]
# Optional safe overrides: max_output_bytes, max_slice_output_bytes, stale_topic_days, stale_active_days, snapshot_max_chars
```

## Safety & Tier-1 Hygiene
- Keep single small memory reads (`INDEX.md`, short topic files) on built-in **`read_file`** (Tier-1 local allowlist, 6.7 ms).
- Always run `archive` with `dryRun: true` first unless the user explicitly asked to archive immediately.
- Never store secrets in memory files — blocked automatically by `PreToolUse`, `apply_edits`, `lesson`, and `handoff`.
"#;
