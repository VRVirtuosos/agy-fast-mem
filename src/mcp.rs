use crate::checks::{run_checks_batch, CheckCmd};
use crate::config::Config;
use crate::edits::{run_apply_edits, ApplyEditsOpts, FileEdit};
use crate::memory;
use crate::outliners::{run_outline_batch, sample_workspace_outline_savings};
use crate::paths::{
    enforce_inline_cap, parse_duration_days, resolve_memory_file, unix_now_secs,
};
use crate::search::{run_batch_search, SearchQuery};
use crate::slices::{run_read_slices, LineRangeReq, SliceRequest};
use crate::stats::{
    compute_unified_savings, format_unified_savings_report, record_event_if, StatEvent,
};
use crate::templates;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::env;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const SUPPORTED_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const DEFAULT_VERSION: &str = "2025-03-26";
const MAX_MCP_MESSAGE_BYTES: usize = 16 * 1024 * 1024; // 16 MiB DoS / OOM cap

/// Returns razor-tight MCP tool JSON schemas (`<= 5,500 bytes` total across all 6 tools).
pub fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "batch_search",
            "description": "Batch 1-20 code/git/memory queries in 1 call via in-process ripgrep + BM25 memory. queries:[{type,pattern,fileType?,enclosing?,mode?,path?,contextLines?,exclude?}]. Types: text|regex|symbol|glob|fuzzy|related|git|memory. fileType: lsl,slua,luau,js,ts,rs,py,go,c,cpp,cs,java,kt,php,rb,proto,sql,html,css,sh,ps1,md,json,yaml,toml,caddy,ini. mode: content|files_with_matches|count.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "queries": { "type": "array", "items": { "type": "object" } },
                    "maxBytes": { "type": "integer" },
                    "toolSummary": { "type": "string" }
                },
                "required": ["queries"]
            }
        },
        {
            "name": "quick_outline",
            "description": "Parallel outline or signatures-only skeleton across <=40 files (LSL states/events/Mono KB, SLua/Luau, Express JS/TS routes, Rust, Python, Go, C/C++, SQL DDL/RLS, HTML landmarks, CSS, Shell/PS1, MD, JSON/YAML/TOML, Docker/Make, Caddyfile/INI) with per-symbol ~tok costs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "paths": { "type": "array", "items": { "type": "string" } },
                    "mode": { "type": "string", "enum": ["outline", "skeleton"] },
                    "maxBytes": { "type": "integer" },
                    "toolSummary": { "type": "string" }
                },
                "required": ["paths"]
            }
        },
        {
            "name": "read_slices",
            "description": "Extract specific symbols (path::sym1,sym2 incl. LSL default.event), merged lineRanges ({path,start?,end?,tail?}), or outlines across files with optional padLines.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "symbols": { "type": "array", "items": { "type": "string" } },
                    "lineRanges": { "type": "array", "items": { "type": "object" } },
                    "outlines": { "type": "array", "items": { "type": "string" } },
                    "padLines": { "type": "integer" },
                    "maxBytes": { "type": "integer" },
                    "toolSummary": { "type": "string" }
                }
            }
        },
        {
            "name": "apply_edits",
            "description": "Atomic multi-file edits preserving CRLF/LF & BOM, drift auto-recovery, memory secret guard, undo-last snapshot, <1ms JSON/brace/LSL sanity check, compact diff, and optional verify. edits:[{path,create?:\"file text\",hunks?:[{target,replacement,startLine?,endLine?,replaceAll?}]}].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "edits": { "type": "array", "items": { "type": "object" } },
                    "bestEffort": { "type": "boolean" },
                    "dryRun": { "type": "boolean" },
                    "verify": { "type": "string" },
                    "verifyTimeoutSec": { "type": "integer" },
                    "maxBytes": { "type": "integer" },
                    "toolSummary": { "type": "string" }
                },
                "required": ["edits"]
            }
        },
        {
            "name": "run_checks",
            "description": "Run 1-12 independent build/lint/test commands concurrently with CI=1, zombie-free Windows timeouts, compact failure summary, and spill-capped output. checks:[{name?,command,cwd?,timeoutSec?}].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "checks": { "type": "array", "items": { "type": "object" } },
                    "concurrency": { "type": "integer" },
                    "compact": { "type": "boolean" },
                    "maxBytes": { "type": "integer" },
                    "toolSummary": { "type": "string" }
                },
                "required": ["checks"]
            }
        },
        {
            "name": "memory_ops",
            "description": "Batch 1-10 warm memory actions (zero PowerShell). ops:[{action,file?,section?,query?,symptom?,cause?,fix?,status?,goal?,next?,blockers?,olderThan?,dryRun?,all?,reset?}]. Actions: savings|stats, outline, read_section, context, search, lesson, handoff, archive, reindex, check, init. Keep single small reads on built-in read_file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "ops": { "type": "array", "items": { "type": "object" } },
                    "maxBytes": { "type": "integer" },
                    "toolSummary": { "type": "string" }
                },
                "required": ["ops"]
            }
        }
    ])
}

pub fn mcp_schema_byte_size() -> usize {
    serde_json::to_string(&mcp_tool_definitions())
        .map(|s| s.len())
        .unwrap_or(0)
}

/// Host-compatibility helper accepting BOTH native JSON arrays `[...]` and stringified JSON `"[...]"`.
fn parse_vec_or_json_string<T: DeserializeOwned>(val: Option<&Value>) -> Result<Vec<T>, String> {
    match val {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let parsed: T = serde_json::from_value(item.clone())
                    .map_err(|e| format!("Invalid array item: {e}"))?;
                out.push(parsed);
            }
            Ok(out)
        }
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(Vec::new());
            }
            serde_json::from_str::<Vec<T>>(trimmed)
                .map_err(|e| format!("Invalid JSON-stringified array: {e}"))
        }
        Some(other) => Err(format!("Expected array or JSON string, got {other}")),
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryOp {
    pub action: String,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub section: Option<String>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub include_archive: Option<bool>,
    #[serde(default)]
    pub max_chars: Option<usize>,
    #[serde(default)]
    pub symptom: Option<String>,
    #[serde(default)]
    pub cause: Option<String>,
    #[serde(default)]
    pub fix: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::paths::deserialize_opt_string_or_vec"
    )]
    pub next: Option<Vec<String>>,
    #[serde(default)]
    pub blockers: Option<String>,
    #[serde(default)]
    pub older_than: Option<String>,
    #[serde(default)]
    pub dry_run: Option<bool>,
    #[serde(default)]
    pub all: Option<bool>,
    #[serde(default)]
    pub reset: Option<bool>,
}

pub fn run_memory_ops(
    cwd: &Path,
    ops: &[MemoryOp],
    max_bytes_override: Option<usize>,
) -> (bool, String) {
    let cfg = Config::load_for_workspace(cwd);
    let max_bytes = max_bytes_override
        .unwrap_or(cfg.max_output_bytes)
        .clamp(1500, 32_000);
    let capped: Vec<&MemoryOp> = ops.iter().take(10).collect();
    if capped.is_empty() {
        return (false, "ERROR: `ops` array cannot be empty.".into());
    }

    let mut full_out = String::new();
    let mut all_ok = true;
    let mut saved_bytes = 0usize;

    for (idx, op) in capped.iter().enumerate() {
        let act = op.action.trim().to_lowercase();
        full_out.push_str(&format!("=== Op{} [{}] ===\n", idx + 1, act));
        match act.as_str() {
            "savings" | "stats" => {
                if op.reset.unwrap_or(false) {
                    match crate::stats::reset_stats() {
                        Ok(()) => full_out.push_str("Live cumulative stats ledger reset.\n"),
                        Err(e) => {
                            all_ok = false;
                            full_out.push_str(&format!("ERROR: {e}\n"));
                        }
                    }
                } else {
                    let sample = sample_workspace_outline_savings(cwd);
                    let rep = compute_unified_savings(
                        cwd,
                        templates::RULES_AGENTS_MD.chars().count(),
                        mcp_schema_byte_size(),
                        sample,
                    );
                    full_out.push_str(&format_unified_savings_report(&rep));
                }
            }
            "outline" => {
                let Some(file) = op.file.as_deref() else {
                    all_ok = false;
                    full_out.push_str("ERROR: missing `file`\n");
                    continue;
                };
                match resolve_memory_file(file, cwd).ok_or_else(|| format!("Memory file not found: {file}")).and_then(|mf| memory::outline_file(&mf)) {
                    Ok(res) => {
                        full_out.push_str(&format!(
                            "[{}] {} ({} lines, ~{} tok)\n",
                            res.scope, res.file, res.total_lines, res.total_est_tokens
                        ));
                        for s in &res.sections {
                            full_out.push_str(&format!(
                                "  L{:<3}-L{:<3} {} ({} lines, ~{} tok)\n",
                                s.start_line, s.end_line, s.heading, s.lines, s.est_tokens
                            ));
                        }
                    }
                    Err(e) => {
                        all_ok = false;
                        full_out.push_str(&format!("ERROR: {e}\n"));
                    }
                }
            }
            "read_section" | "read" => {
                let (Some(file), Some(sec)) = (op.file.as_deref(), op.section.as_deref()) else {
                    all_ok = false;
                    full_out.push_str("ERROR: `read_section` requires `file` and `section`\n");
                    continue;
                };
                match resolve_memory_file(file, cwd)
                    .ok_or_else(|| format!("Memory file not found: {file}"))
                    .and_then(|mf| memory::read_section(&mf, sec))
                {
                    Ok(res) => {
                        saved_bytes += res
                            .stats
                            .full_chars
                            .saturating_sub(res.stats.returned_chars);
                        full_out.push_str(&format!(
                            "--- [{}] {} L{}-L{} ({}) ---\n{}\n",
                            res.scope, res.file, res.start_line, res.end_line, res.heading, res.content
                        ));
                        if !res.related.is_empty() {
                            full_out.push_str(&format!("Related: {}\n", res.related.join(", ")));
                        }
                        full_out.push_str(&format!(
                            "[Tokens: ~{} vs ~{} full (-{:.1}%)]\n",
                            res.stats.returned_tokens, res.stats.full_tokens, res.stats.saved_pct
                        ));
                    }
                    Err(e) => {
                        all_ok = false;
                        full_out.push_str(&format!("ERROR: {e}\n"));
                    }
                }
            }
            "search" | "context" => {
                let Some(q) = op.query.as_deref().filter(|s| !s.trim().is_empty()) else {
                    all_ok = false;
                    full_out.push_str("ERROR: missing `query`\n");
                    continue;
                };
                let expand = act == "context";
                let scope = op.scope.as_deref().unwrap_or("all");
                let inc_arch = op.include_archive.unwrap_or(false);
                let eff_max = if expand {
                    Some(op.max_chars.unwrap_or(cfg.default_context_max_chars))
                } else {
                    None
                };
                let outcome = memory::run_search(q, cwd, scope, 6, expand, inc_arch, eff_max);
                if outcome.hits.is_empty() {
                    full_out.push_str("  (no matches)\n");
                } else {
                    for h in &outcome.hits {
                        full_out.push_str(&format!(
                            "  [{:.1}] ({}) {}:{}-{} | {} — {}\n",
                            h.score, h.scope, h.file, h.line, h.end_line, h.heading, h.snippet
                        ));
                    }
                    if let Some(first) = outcome.hits.first() {
                        if let Some(ref full) = first.full_section {
                            full_out.push_str(&format!("\n--- Top Match ({}) ---\n{full}\n", first.file));
                        }
                        if !first.related.is_empty() {
                            full_out.push_str(&format!("Related: {}\n", first.related.join(", ")));
                        }
                    }
                    if let Some(ref st) = outcome.stats {
                        saved_bytes += st.full_chars.saturating_sub(st.returned_chars);
                        full_out.push_str(&format!(
                            "[Tokens: ~{} vs ~{} full (-{:.1}%)]\n",
                            st.returned_tokens, st.full_tokens, st.saved_pct
                        ));
                    }
                }
            }
            "lesson" => {
                let (Some(sym), Some(cause), Some(fix)) = (
                    op.symptom.as_deref(),
                    op.cause.as_deref(),
                    op.fix.as_deref(),
                ) else {
                    all_ok = false;
                    full_out.push_str("ERROR: `lesson` requires `symptom`, `cause`, `fix`\n");
                    continue;
                };
                match memory::cmd_lesson(sym, cause, fix, cwd) {
                    Ok(msg) => full_out.push_str(&format!("{msg}\n")),
                    Err(e) => {
                        all_ok = false;
                        full_out.push_str(&format!("ERROR: {e}\n"));
                    }
                }
            }
            "handoff" => {
                let status = op.status.as_deref().unwrap_or("active");
                let next = op.next.clone().unwrap_or_default();
                match memory::cmd_handoff(
                    cwd,
                    status,
                    op.goal.as_deref(),
                    &next,
                    op.blockers.as_deref(),
                ) {
                    Ok(msg) => full_out.push_str(&format!("{msg}\n")),
                    Err(e) => {
                        all_ok = false;
                        full_out.push_str(&format!("ERROR: {e}\n"));
                    }
                }
            }
            "archive" => {
                let older_spec = op.older_than.as_deref().unwrap_or("90d");
                let Some(days) = parse_duration_days(older_spec) else {
                    all_ok = false;
                    full_out.push_str(&format!("ERROR: invalid olderThan `{older_spec}`\n"));
                    continue;
                };
                let all_flag = op.all.unwrap_or(op.file.is_none());
                let dry = op.dry_run.unwrap_or(false);
                match memory::cmd_archive(op.file.as_deref(), all_flag, cwd, days, dry) {
                    Ok(msg) => full_out.push_str(&format!("{msg}\n")),
                    Err(e) => {
                        all_ok = false;
                        full_out.push_str(&format!("ERROR: {e}\n"));
                    }
                }
            }
            "reindex" => {
                let dry = op.dry_run.unwrap_or(true);
                match memory::cmd_reindex(cwd, dry) {
                    Ok(msg) => full_out.push_str(&format!("{msg}\n")),
                    Err(e) => {
                        all_ok = false;
                        full_out.push_str(&format!("ERROR: {e}\n"));
                    }
                }
            }
            "check" | "status" => {
                let rep = memory::run_check(cwd);
                let errs = rep.issues.iter().filter(|i| i.severity == "error").count();
                let warns = rep.issues.len() - errs;
                full_out.push_str(&format!(
                    "Memory Check: {} file(s) | {errs} error(s) | {warns} warning(s)\n",
                    rep.files.len()
                ));
                for iss in &rep.issues {
                    full_out.push_str(&format!(
                        "  {} [{}] {}\n",
                        iss.severity.to_uppercase(),
                        iss.scope,
                        iss.msg
                    ));
                }
                if !rep.ok {
                    all_ok = false;
                }
            }
            "init" => match memory::cmd_init(cwd) {
                Ok(msg) => full_out.push_str(&format!("{msg}\n")),
                Err(e) => {
                    all_ok = false;
                    full_out.push_str(&format!("ERROR: {e}\n"));
                }
            },
            other => {
                all_ok = false;
                full_out.push_str(&format!("ERROR: unknown memory action `{other}`\n"));
            }
        }
        full_out.push('\n');
    }

    let (inline, spilled_bytes) =
        enforce_inline_cap("memory_ops", &full_out, max_bytes, cfg.enable_spill);

    let ps_avoided = if cfg!(windows) {
        capped.len() as u64
    } else {
        0
    };
    record_event_if(
        cfg.stats_tracking,
        &StatEvent {
            ts: unix_now_secs(),
            tool: "memory_ops".into(),
            calls: 1,
            logical_ops: capped.len() as u64,
            saved_bytes: saved_bytes as u64,
            spilled_bytes: spilled_bytes as u64,
            ps_spawns_avoided: ps_avoided,
            ..Default::default()
        },
    );

    (all_ok, inline)
}

pub fn dispatch_tool_call(name: &str, args: &Value, default_cwd: &Path) -> (bool, String) {
    let cwd = args
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_cwd.to_path_buf());
    let max_bytes = args
        .get("maxBytes")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);

    match name {
        "batch_search" => match parse_vec_or_json_string::<SearchQuery>(args.get("queries")) {
            Ok(queries) if !queries.is_empty() => {
                let res = run_batch_search(&cwd, &queries, max_bytes);
                (true, res.text)
            }
            Ok(_) => (false, "ERROR: `queries` cannot be empty".into()),
            Err(e) => (false, format!("ERROR parsing `queries`: {e}")),
        },
        "quick_outline" => match parse_vec_or_json_string::<String>(args.get("paths")) {
            Ok(paths) if !paths.is_empty() => {
                let cfg = Config::load_for_workspace(&cwd);
                let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("outline");
                let mb = max_bytes.unwrap_or(cfg.max_output_bytes).clamp(1000, 32_000);
                let res = run_outline_batch(&cwd, &paths, mode, mb, cfg.enable_spill);
                (true, res.text)
            }
            Ok(_) => (false, "ERROR: `paths` cannot be empty".into()),
            Err(e) => (false, format!("ERROR parsing `paths`: {e}")),
        },
        "read_slices" => {
            let symbols = match parse_vec_or_json_string::<String>(args.get("symbols")) {
                Ok(v) => v,
                Err(e) => return (false, format!("ERROR parsing `symbols`: {e}")),
            };
            let line_ranges = match parse_vec_or_json_string::<LineRangeReq>(args.get("lineRanges"))
            {
                Ok(v) => v,
                Err(e) => return (false, format!("ERROR parsing `lineRanges`: {e}")),
            };
            let outlines = match parse_vec_or_json_string::<String>(args.get("outlines")) {
                Ok(v) => v,
                Err(e) => return (false, format!("ERROR parsing `outlines`: {e}")),
            };
            let pad_lines = args
                .get("padLines")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let res = run_read_slices(
                &cwd,
                &SliceRequest {
                    symbols,
                    line_ranges,
                    outlines,
                    pad_lines,
                    max_bytes,
                },
            );
            (true, res.text)
        }
        "apply_edits" => match parse_vec_or_json_string::<FileEdit>(args.get("edits")) {
            Ok(edits) => {
                let opts = ApplyEditsOpts {
                    edits,
                    best_effort: args
                        .get("bestEffort")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    dry_run: args
                        .get("dryRun")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    verify: args.get("verify").and_then(|v| v.as_str()).map(String::from),
                    verify_timeout_sec: args.get("verifyTimeoutSec").and_then(|v| v.as_u64()),
                    max_bytes,
                };
                let res = run_apply_edits(&cwd, &opts);
                (res.ok, res.text)
            }
            Err(e) => (false, format!("ERROR parsing `edits`: {e}")),
        },
        "run_checks" => match parse_vec_or_json_string::<CheckCmd>(args.get("checks")) {
            Ok(checks) => {
                let conc = args
                    .get("concurrency")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(4) as usize;
                let compact = args
                    .get("compact")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let res = run_checks_batch(&cwd, &checks, conc, compact, max_bytes);
                (res.all_passed, res.text)
            }
            Err(e) => (false, format!("ERROR parsing `checks`: {e}")),
        },
        "memory_ops" => match parse_vec_or_json_string::<MemoryOp>(args.get("ops")) {
            Ok(ops) => run_memory_ops(&cwd, &ops, max_bytes),
            Err(e) => (false, format!("ERROR parsing `ops`: {e}")),
        },
        other => (false, format!("Unknown tool: {other}")),
    }
}

#[derive(Clone, Copy)]
enum Framing {
    ContentLength,
    Ndjson,
}

enum ReadMsgOutcome {
    Message(Value, Framing),
    Eof,
    ParseError(String),
    FatalOversize(String),
    IoError,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> Result<Option<String>, ReadMsgOutcome> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take((max_bytes + 1) as u64)
        .read_until(b'\n', &mut buf)
        .map_err(|_| ReadMsgOutcome::IoError)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(ReadMsgOutcome::FatalOversize(format!(
            "MCP line exceeded {max_bytes}-byte cap"
        )));
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| ReadMsgOutcome::ParseError(format!("Invalid UTF-8: {e}")))
}

fn read_mcp_message<R: BufRead>(reader: &mut R) -> ReadMsgOutcome {
    loop {
        let line = match read_bounded_line(reader, MAX_MCP_MESSAGE_BYTES) {
            Ok(Some(l)) => l,
            Ok(None) => return ReadMsgOutcome::Eof,
            Err(e) => return e,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('{') {
            return match serde_json::from_str::<Value>(trimmed) {
                Ok(val) => ReadMsgOutcome::Message(val, Framing::Ndjson),
                Err(e) => ReadMsgOutcome::ParseError(e.to_string()),
            };
        }
        if trimmed.to_lowercase().starts_with("content-length:") {
            let len_str = trimmed["content-length:".len()..].trim();
            let content_len: usize = match len_str.parse() {
                Ok(n) => n,
                Err(e) => return ReadMsgOutcome::ParseError(format!("Invalid Content-Length: {e}")),
            };
            if content_len > MAX_MCP_MESSAGE_BYTES {
                return ReadMsgOutcome::FatalOversize(format!(
                    "Content-Length {content_len} exceeds {MAX_MCP_MESSAGE_BYTES}-byte cap"
                ));
            }
            // Drain remaining header lines until blank line
            loop {
                match read_bounded_line(reader, 64 * 1024) {
                    Ok(Some(hdr)) if !hdr.trim().is_empty() => continue,
                    Ok(_) => break,
                    Err(e) => return e,
                }
            }
            let mut body = vec![0u8; content_len];
            if reader.read_exact(&mut body).is_err() {
                return ReadMsgOutcome::IoError;
            }
            return match serde_json::from_slice::<Value>(&body) {
                Ok(val) => ReadMsgOutcome::Message(val, Framing::ContentLength),
                Err(e) => ReadMsgOutcome::ParseError(e.to_string()),
            };
        }
    }
}

fn write_mcp_message<W: Write>(writer: &mut W, msg: &Value, framing: Framing) -> io::Result<()> {
    let payload = serde_json::to_string(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    match framing {
        Framing::ContentLength => {
            write!(writer, "Content-Length: {}\r\n\r\n{}", payload.len(), payload)?;
        }
        Framing::Ndjson => {
            writeln!(writer, "{payload}")?;
        }
    }
    writer.flush()
}

/// Runs the persistent MCP stdio JSON-RPC 2.0 server with automatic dual-framing detection.
pub fn run_mcp_server() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let default_cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    loop {
        let (msg, framing) = match read_mcp_message(&mut reader) {
            ReadMsgOutcome::Message(m, f) => (m, f),
            ReadMsgOutcome::Eof | ReadMsgOutcome::IoError => break,
            ReadMsgOutcome::ParseError(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32700,
                        "message": format!("Parse error: {e}")
                    }
                });
                if write_mcp_message(&mut writer, &err_resp, Framing::Ndjson).is_err() {
                    break;
                }
                continue;
            }
            ReadMsgOutcome::FatalOversize(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {
                        "code": -32700,
                        "message": format!("Frame rejected: {e}")
                    }
                });
                let _ = write_mcp_message(&mut writer, &err_resp, Framing::Ndjson);
                break;
            }
        };
        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let id = msg.get("id").cloned();

        // Notifications have no `id` and expect no reply
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let req_id = id.unwrap();

        let response = match method {
            "initialize" => {
                let requested = msg
                    .get("params")
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let proto = if SUPPORTED_VERSIONS.contains(&requested) {
                    requested
                } else {
                    DEFAULT_VERSION
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": proto,
                        "capabilities": {
                            "tools": {}
                        },
                        "serverInfo": {
                            "name": "agy-fast-mem",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": req_id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": mcp_tool_definitions() }
            }),
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "resources": [] }
            }),
            "resources/templates/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "resourceTemplates": [] }
            }),
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "prompts": [] }
            }),
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let (ok, text) = dispatch_tool_call(tool_name, &args, &default_cwd);
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": !ok
                    }
                })
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {other}")
                }
            }),
        };

        if write_mcp_message(&mut writer, &response, framing).is_err() {
            break;
        }
    }
}
