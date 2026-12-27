mod checks;
mod config;
mod edits;
mod hooks;
mod install;
mod mcp;
mod memory;
mod outliners;
mod paths;
mod search;
mod secrets;
mod sha256;
mod slices;
mod stats;
mod templates;

use crate::config::Config;
use crate::mcp::{dispatch_tool_call, mcp_schema_byte_size};
use crate::outliners::sample_workspace_outline_savings;
use crate::paths::{parse_duration_days, plugin_install_dir, resolve_memory_file};
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use std::process;

fn print_usage() {
    println!(
        "agy-fast-mem v{} — Unified single-binary Rust code acceleration + local Markdown AI memory engine\n\n\
         Usage:\n  \
           agy-fast-mem mcp                                     Start persistent MCP stdio server\n  \
           agy-fast-mem hook      <session-start|secret-guard>  Run Antigravity lifecycle hook\n  \
           agy-fast-mem install   [--replace-legacy] [--lazy] [--tools a,b] [--skip-doctor]\n  \
           agy-fast-mem update    [--check] [--force]           Self-update with pure-Rust SHA-256 verification\n  \
           agy-fast-mem uninstall                               Remove plugin (preserves memories)\n  \
           agy-fast-mem rollback                                Restore backed-up legacy plugins\n  \
           agy-fast-mem undo-last [--list] [--dry-run] [--force] Undo most recent apply_edits batch\n  \
           agy-fast-mem clean-cache [--dry-run]                 Clean old spill/undo/`.old` cache files\n  \
           agy-fast-mem scan-secrets [path] [--staged] [--exclude-tests] [--json]\n  \
           agy-fast-mem reindex   [workspace] [--apply]         Sync INDEX.md dates & orphan topic files\n  \
           agy-fast-mem doctor    [workspace]                   Full live hooks + MCP + schema diagnostics\n  \
           agy-fast-mem bench     [workspace]                   Read-only live latency & token benchmark\n  \
           agy-fast-mem stats     [workspace] [--json] [--reset]  Unified token-savings & live ledger\n  \
           agy-fast-mem savings   [workspace] [--json]          Alias for `stats`\n  \
           agy-fast-mem swarm-brief                             Print 1-line Swarm worker CLI brief\n  \
           agy-fast-mem --cli     <search|outline|slice|edit|check|memory> '<json-args>' [cwd]\n\n\
         Memory CLI (100% agy-mem v1.1 compatible):\n  \
           agy-fast-mem init      [workspace]\n  \
           agy-fast-mem outline   <file> [workspace] [--json]\n  \
           agy-fast-mem read      <file> --section \"<heading>\" [workspace] [--json]\n  \
           agy-fast-mem search    \"<query>\" [workspace] [--scope all|project|global] [--limit 8] [--include-archive] [--json]\n  \
           agy-fast-mem context   \"<query>\" [workspace] [--scope all|project|global] [--limit 5] [--max-chars 1200] [--include-archive] [--json]\n  \
           agy-fast-mem lesson    \"<symptom>\" \"<root cause>\" \"<fix>\" [workspace]\n  \
           agy-fast-mem handoff   [workspace] --status active|idle [--goal \"...\"] [--next \"...\"] [--blockers \"...\"]\n  \
           agy-fast-mem archive   <file|--all> [workspace] [--older-than 90d] [--dry-run]\n  \
           agy-fast-mem check     [workspace] [--json]\n  \
           agy-fast-mem status    [workspace] [--json]\n  \
           agy-fast-mem --version",
        env!("CARGO_PKG_VERSION")
    );
}

struct ParsedArgs {
    pos: Vec<String>,
    json: bool,
    reset: bool,
    replace_legacy: bool,
    skip_doctor: bool,
    lazy_all: bool,
    tools: Option<Vec<String>>,
    include_archive: bool,
    dry_run: bool,
    all: bool,
    check_only: bool,
    force: bool,
    list_only: bool,
    apply: bool,
    staged: bool,
    exclude_tests: bool,
    scope: String,
    limit: usize,
    max_chars: Option<usize>,
    section: Option<String>,
    status: Option<String>,
    goal: Option<String>,
    next_items: Vec<String>,
    blockers: Option<String>,
    older_than: Option<String>,
    workspace: Option<String>,
}

fn parse_flags(args: &[String], default_limit: usize) -> ParsedArgs {
    let mut out = ParsedArgs {
        pos: Vec::new(),
        json: false,
        reset: false,
        replace_legacy: false,
        skip_doctor: false,
        lazy_all: false,
        tools: None,
        include_archive: false,
        dry_run: false,
        all: false,
        check_only: false,
        force: false,
        list_only: false,
        apply: false,
        staged: false,
        exclude_tests: false,
        scope: "all".into(),
        limit: default_limit,
        max_chars: None,
        section: None,
        status: None,
        goal: None,
        next_items: Vec::new(),
        blockers: None,
        older_than: None,
        workspace: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => out.json = true,
            "--reset" | "--reset-stats" => out.reset = true,
            "--replace-legacy" | "--replace-node" => out.replace_legacy = true,
            "--skip-doctor" => out.skip_doctor = true,
            "--lazy" => out.lazy_all = true,
            "--include-archive" => out.include_archive = true,
            "--dry-run" => out.dry_run = true,
            "--all" => out.all = true,
            "--check" => out.check_only = true,
            "--force" => out.force = true,
            "--list" => out.list_only = true,
            "--apply" => out.apply = true,
            "--staged" => out.staged = true,
            "--exclude-tests" => out.exclude_tests = true,
            "--tools" => {
                if let Some(val) = args.get(i + 1) {
                    let list: Vec<String> = val
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    out.tools = Some(list);
                    i += 1;
                }
            }
            "--scope" => {
                if let Some(val) = args.get(i + 1) {
                    out.scope = val.to_lowercase();
                    i += 1;
                }
            }
            "--limit" => {
                if let Some(val) = args.get(i + 1) {
                    if let Ok(n) = val.parse::<usize>() {
                        out.limit = n.clamp(1, 30);
                    }
                    i += 1;
                }
            }
            "--max-chars" => {
                if let Some(val) = args.get(i + 1) {
                    if let Ok(n) = val.parse::<usize>() {
                        out.max_chars = Some(n.clamp(200, 20_000));
                    }
                    i += 1;
                }
            }
            "--section" | "-s" => {
                if let Some(val) = args.get(i + 1) {
                    out.section = Some(val.clone());
                    i += 1;
                }
            }
            "--status" => {
                if let Some(val) = args.get(i + 1) {
                    out.status = Some(val.clone());
                    i += 1;
                }
            }
            "--goal" => {
                if let Some(val) = args.get(i + 1) {
                    out.goal = Some(val.clone());
                    i += 1;
                }
            }
            "--next" => {
                if let Some(val) = args.get(i + 1) {
                    out.next_items.push(val.clone());
                    i += 1;
                }
            }
            "--blockers" => {
                if let Some(val) = args.get(i + 1) {
                    out.blockers = Some(val.clone());
                    i += 1;
                }
            }
            "--older-than" => {
                if let Some(val) = args.get(i + 1) {
                    out.older_than = Some(val.clone());
                    i += 1;
                }
            }
            "--workspace" | "-w" | "--cwd" => {
                if let Some(val) = args.get(i + 1) {
                    out.workspace = Some(val.clone());
                    i += 1;
                }
            }
            other => out.pos.push(other.to_string()),
        }
        i += 1;
    }
    out
}

fn resolve_ws(arg: Option<&String>) -> PathBuf {
    match arg {
        Some(s) if !s.trim().is_empty() => PathBuf::from(s),
        _ => env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}

fn resolve_ws_from(f: &ParsedArgs, pos_idx: usize) -> PathBuf {
    resolve_ws(f.workspace.as_ref().or_else(|| f.pos.get(pos_idx)))
}

fn handle_cli_bridge(args: &[String]) {
    let Some(sub) = args.first().map(|s| s.to_lowercase()) else {
        eprintln!("Usage: agy-fast-mem --cli <search|outline|slice|edit|check|memory> '<json-args>' [cwd]");
        process::exit(1);
    };
    let tool_name = match sub.as_str() {
        "search" | "batch_search" => "batch_search",
        "outline" | "quick_outline" => "quick_outline",
        "slice" | "read_slices" => "read_slices",
        "edit" | "apply_edits" => "apply_edits",
        "check" | "run_checks" => "run_checks",
        "memory" | "memory_ops" => "memory_ops",
        other => {
            eprintln!("Unknown --cli tool `{other}` (expected search|outline|slice|edit|check|memory)");
            process::exit(1);
        }
    };
    let raw_json = args.get(1).map(String::as_str).unwrap_or("{}");
    let parsed: Value = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("ERROR: invalid JSON arguments: {e}");
            process::exit(1);
        }
    };
    let default_cwd = resolve_ws(args.get(2));
    let (ok, text) = dispatch_tool_call(tool_name, &parsed, &default_cwd);
    println!("{text}");
    if !ok {
        process::exit(1);
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        process::exit(1);
    }

    match args[0].as_str() {
        "-v" | "--version" | "version" => println!("agy-fast-mem {}", env!("CARGO_PKG_VERSION")),
        "-h" | "--help" | "help" => print_usage(),
        "mcp" => mcp::run_mcp_server(),
        "--cli" | "cli" => handle_cli_bridge(&args[1..]),
        "hook" => match args.get(1).map(String::as_str) {
            Some("session-start") => hooks::handle_session_start(),
            Some("secret-guard") => hooks::handle_secret_guard(),
            _ => print!("{{}}"),
        },
        "install" => {
            let f = parse_flags(&args[1..], 8);
            if let Err(e) = install::cmd_install(
                f.replace_legacy,
                f.skip_doctor,
                f.lazy_all,
                f.tools.as_deref(),
            ) {
                eprintln!("ERROR: {e}");
                process::exit(1);
            }
        }
        "uninstall" => {
            if let Err(e) = install::cmd_uninstall() {
                eprintln!("ERROR: {e}");
                process::exit(1);
            }
        }
        "rollback" => {
            if let Err(e) = install::cmd_rollback() {
                eprintln!("ERROR: {e}");
                process::exit(1);
            }
        }
        "update" => {
            let f = parse_flags(&args[1..], 8);
            match install::cmd_update(f.check_only, f.force) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "undo-last" | "undo" => {
            let f = parse_flags(&args[1..], 8);
            match edits::cmd_undo_last(f.list_only, f.dry_run, f.force) {
                Ok(msg) => print!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "clean-cache" => {
            let f = parse_flags(&args[1..], 8);
            match install::cmd_clean_cache(f.dry_run) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "reindex" => {
            let f = parse_flags(&args[1..], 8);
            let ws = resolve_ws_from(&f, 0);
            let dry = !f.apply;
            match memory::cmd_reindex(&ws, dry) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "scan-secrets" => {
            let f = parse_flags(&args[1..], 8);
            let target = resolve_ws_from(&f, 0);
            match secrets::cmd_scan_secrets(&target, f.staged, f.exclude_tests, f.json) {
                Ok((clean, msg)) => {
                    println!("{msg}");
                    if !clean {
                        process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "doctor" => {
            let f = parse_flags(&args[1..], 8);
            let ws = resolve_ws_from(&f, 0);
            if !ws.is_dir() {
                eprintln!(
                    "ERROR: Workspace directory not found: {} (usage: agy-fast-mem doctor [workspace] or --workspace <dir>)",
                    ws.display()
                );
                process::exit(1);
            }
            if !install::cmd_doctor(&ws) {
                process::exit(1);
            }
        }
        "bench" => {
            let f = parse_flags(&args[1..], 8);
            let ws = resolve_ws_from(&f, 0);
            install::cmd_bench(&ws);
        }
        "swarm-brief" => {
            let bin = plugin_install_dir().join("bin").join(if cfg!(windows) {
                "agy-fast-mem.exe"
            } else {
                "agy-fast-mem"
            });
            println!(
                "Use `\"{}\" --cli <search|outline|slice|edit|check|memory> '<json>'` for fast (~5ms) batched code/LSL/memory operations; single small reads -> read_file.",
                bin.display()
            );
        }
        "init" => {
            let f = parse_flags(&args[1..], 8);
            let ws = resolve_ws_from(&f, 0);
            match memory::cmd_init(&ws) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "stats" | "savings" => {
            let f = parse_flags(&args[1..], 8);
            if f.reset {
                match stats::reset_stats() {
                    Ok(()) => {
                        println!("Live cumulative stats ledger reset.");
                        return;
                    }
                    Err(e) => {
                        eprintln!("ERROR: {e}");
                        process::exit(1);
                    }
                }
            }
            let ws = resolve_ws_from(&f, 0);
            let code_sample = sample_workspace_outline_savings(&ws);
            let report = stats::compute_unified_savings(
                &ws,
                templates::RULES_AGENTS_MD.chars().count(),
                mcp_schema_byte_size(),
                code_sample,
            );
            if f.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                print!("{}", stats::format_unified_savings_report(&report));
            }
        }
        "outline" => {
            let f = parse_flags(&args[1..], 8);
            let Some(file_arg) = f.pos.first() else {
                eprintln!("Usage: agy-fast-mem outline <file> [workspace] [--json]");
                process::exit(1);
            };
            let ws = resolve_ws_from(&f, 1);
            // Supports both memory files (short name) AND any code/LSL/SLua file!
            let direct_path = {
                let p = PathBuf::from(file_arg);
                if p.is_absolute() { p } else { ws.join(p) }
            };
            if direct_path.is_file() && !file_arg.to_lowercase().ends_with(".md") {
                match outliners::outline_file(&direct_path, file_arg) {
                    Ok(fo) => {
                        if f.json {
                            println!("{}", serde_json::to_string_pretty(&fo).unwrap_or_default());
                        } else {
                            print!("{}", outliners::format_outline(&fo, "skeleton"));
                        }
                    }
                    Err(e) => {
                        eprintln!("ERROR: {e}");
                        process::exit(1);
                    }
                }
                return;
            }
            let Some(mf) = resolve_memory_file(file_arg, &ws) else {
                if direct_path.is_file() {
                    match outliners::outline_file(&direct_path, file_arg) {
                        Ok(fo) => {
                            if f.json {
                                println!("{}", serde_json::to_string_pretty(&fo).unwrap_or_default());
                            } else {
                                print!("{}", outliners::format_outline(&fo, "outline"));
                            }
                            return;
                        }
                        Err(e) => {
                            eprintln!("ERROR: {e}");
                            process::exit(1);
                        }
                    }
                }
                eprintln!("ERROR: File not found: {file_arg}");
                process::exit(1);
            };
            match memory::outline_file(&mf) {
                Ok(res) => {
                    if f.json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        println!(
                            "[{}] {} ({} lines, ~{} est. tokens)",
                            res.scope, res.file, res.total_lines, res.total_est_tokens
                        );
                        if !res.links.is_empty() {
                            println!("Links: {}", res.links.join(", "));
                        }
                        for s in &res.sections {
                            let hashes = if s.level == 0 {
                                String::new()
                            } else {
                                format!("{} ", "#".repeat(s.level))
                            };
                            println!(
                                "  L{:<3}-L{:<3} {}{} ({} lines, ~{} tok)",
                                s.start_line, s.end_line, hashes, s.heading, s.lines, s.est_tokens
                            );
                        }
                    }
                }
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "read" => {
            let f = parse_flags(&args[1..], 8);
            let Some(file_arg) = f.pos.first() else {
                eprintln!("Usage: agy-fast-mem read <file> --section \"<heading>\" [workspace] [--json]");
                process::exit(1);
            };
            let Some(sec_query) = f.section.as_deref() else {
                eprintln!("ERROR: Missing `--section \"<heading>\"`.");
                process::exit(1);
            };
            let ws = resolve_ws_from(&f, 1);
            let Some(mf) = resolve_memory_file(file_arg, &ws) else {
                eprintln!("ERROR: Memory file not found: {file_arg}");
                process::exit(1);
            };
            match memory::read_section(&mf, sec_query) {
                Ok(res) => {
                    if f.json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        println!(
                            "--- [{}] {} L{}-L{} ({}) ---\n{}",
                            res.scope, res.file, res.start_line, res.end_line, res.heading, res.content
                        );
                        if !res.related.is_empty() {
                            println!("\nRelated: {}", res.related.join(", "));
                        }
                        println!(
                            "[Tokens: ~{} est. tok vs ~{} full file | saved ~{} tok ({:.1}%)]",
                            res.stats.returned_tokens,
                            res.stats.full_tokens,
                            res.stats.saved_tokens,
                            res.stats.saved_pct
                        );
                    }
                }
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "search" | "context" => {
            let expand_top = args[0] == "context";
            let f = parse_flags(&args[1..], if expand_top { 5 } else { 8 });
            let Some(query) = f.pos.first() else {
                eprintln!("Usage: agy-fast-mem {} \"<query>\" [workspace]", args[0]);
                process::exit(1);
            };
            let ws = resolve_ws_from(&f, 1);
            let cfg = Config::load_for_workspace(&ws);
            let eff_max = if expand_top {
                Some(f.max_chars.unwrap_or(cfg.default_context_max_chars))
            } else {
                None
            };
            let outcome = memory::run_search(
                query,
                &ws,
                &f.scope,
                f.limit,
                expand_top,
                f.include_archive,
                eff_max,
            );
            if f.json {
                let payload = json!({
                    "ok": true,
                    "query": query,
                    "total": outcome.hits.len(),
                    "results": outcome.hits,
                    "stats": outcome.stats
                });
                println!(
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_default()
                );
            } else if outcome.hits.is_empty() {
                println!("No memory matches for \"{query}\".");
            } else {
                for h in &outcome.hits {
                    println!(
                        "[{:.1}] ({}) {}:{}-{} | {}",
                        h.score, h.scope, h.file, h.line, h.end_line, h.heading
                    );
                    println!("    {}", h.snippet);
                }
                if expand_top {
                    if let Some(first) = outcome.hits.first() {
                        if let Some(full) = first.full_section.as_deref() {
                            println!("\n--- Top Match ({}) ---\n{full}", first.file);
                        }
                        if !first.related.is_empty() {
                            println!("\nRelated: {}", first.related.join(", "));
                        }
                        if let Some(ref st) = outcome.stats {
                            println!(
                                "[Tokens: ~{} est. tok vs ~{} full file | saved ~{} tok ({:.1}%)]",
                                st.returned_tokens, st.full_tokens, st.saved_tokens, st.saved_pct
                            );
                        }
                    }
                }
            }
        }
        "lesson" => {
            let f = parse_flags(&args[1..], 8);
            if f.pos.len() < 3 {
                eprintln!(
                    "Usage: agy-fast-mem lesson \"<symptom>\" \"<root cause>\" \"<fix>\" [workspace]"
                );
                process::exit(1);
            }
            let ws = resolve_ws_from(&f, 3);
            match memory::cmd_lesson(&f.pos[0], &f.pos[1], &f.pos[2], &ws) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "handoff" => {
            let f = parse_flags(&args[1..], 8);
            let Some(status) = f.status.as_deref() else {
                eprintln!("Usage: agy-fast-mem handoff [workspace] --status active|idle");
                process::exit(1);
            };
            let ws = resolve_ws_from(&f, 0);
            match memory::cmd_handoff(
                &ws,
                status,
                f.goal.as_deref(),
                &f.next_items,
                f.blockers.as_deref(),
            ) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "archive" => {
            let f = parse_flags(&args[1..], 8);
            let older_spec = f.older_than.as_deref().unwrap_or("90d");
            let Some(older_days) = parse_duration_days(older_spec) else {
                eprintln!("ERROR: Invalid --older-than value \"{older_spec}\"");
                process::exit(1);
            };
            let (target_file, ws) = if f.all {
                (None, resolve_ws_from(&f, 0))
            } else {
                (f.pos.first().map(String::as_str), resolve_ws_from(&f, 1))
            };
            match memory::cmd_archive(target_file, f.all, &ws, older_days, f.dry_run) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("ERROR: {e}");
                    process::exit(1);
                }
            }
        }
        "check" | "status" => {
            let f = parse_flags(&args[1..], 8);
            let ws = resolve_ws_from(&f, 0);
            let report = memory::run_check(&ws);
            if f.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                let errs = report.issues.iter().filter(|i| i.severity == "error").count();
                let warns = report.issues.len() - errs;
                println!(
                    "Memory Check: {} file(s) scanned | {errs} error(s) | {warns} warning(s)",
                    report.files.len()
                );
                for s in &report.files {
                    println!("  [{}] {:<32} {:>3} / {} lines", s.scope, s.file, s.lines, s.cap);
                }
                for iss in &report.issues {
                    println!(
                        "  {} [{}] {}",
                        iss.severity.to_uppercase(),
                        iss.scope,
                        iss.msg
                    );
                }
            }
            if !report.ok {
                process::exit(1);
            }
        }
        other => {
            eprintln!("Unknown command: {other}");
            print_usage();
            process::exit(1);
        }
    }
}
