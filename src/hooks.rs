use crate::config::Config;
use crate::memory::{annotate_index_with_dirty_paths, build_memory_sections};
use crate::secrets::{detect_secrets, is_memory_path};
use crate::stats::{record_event, StatEvent};
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn read_stdin_safe(timeout_ms: u64) -> String {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = String::new();
        let _ = std::io::stdin().read_to_string(&mut buf);
        let _ = tx.send(buf);
    });
    rx.recv_timeout(Duration::from_millis(timeout_ms))
        .unwrap_or_default()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let cut: String = text.chars().take(max_chars.saturating_sub(76)).collect();
    let safe = match cut.rfind('\n') {
        Some(pos) if pos > 120 => &cut[..pos],
        _ => &cut,
    };
    format!(
        "{safe}\n... [truncated to stay under {max_chars} char budget; read full file via read_file]"
    )
}

fn run_git_status_summary(workspace: &Path) -> Option<(String, Vec<String>)> {
    if !workspace.join(".git").exists() {
        return None;
    }
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(workspace)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.external=",
            "status",
            "--porcelain=v1",
            "-b",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut branch = String::new();
    let mut modified = 0usize;
    let mut untracked = 0usize;
    let mut dirty_paths: Vec<String> = Vec::new();
    for (idx, line) in stdout.lines().enumerate() {
        if idx == 0 && line.starts_with("## ") {
            let b = line.trim_start_matches("## ").trim();
            branch = b.split("...").next().unwrap_or(b).to_string();
            continue;
        }
        if line.starts_with("??") {
            untracked += 1;
        } else if !line.trim().is_empty() {
            modified += 1;
        }
        if line.len() > 3 && dirty_paths.len() < 40 {
            let p = line[3..].trim().trim_matches('"');
            let clean = p.rsplit(" -> ").next().unwrap_or(p);
            if !clean.is_empty() {
                dirty_paths.push(clean.to_string());
            }
        }
    }
    if branch.is_empty() {
        return None;
    }
    let summary = if modified == 0 && untracked == 0 {
        format!("git:{branch} (clean)")
    } else {
        format!("git:{branch} (mod:{modified}, new:{untracked})")
    };
    Some((summary, dirty_paths))
}

fn is_regular_non_symlink_file(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
}

/// Builds a compact, deterministic (UTF-16 sorted) workspace snapshot strictly capped at `<= max_chars`.
/// Returns `(snapshot_text, dirty_git_paths)` using zero extra git spawns.
pub fn build_workspace_snapshot_with_dirty(
    workspace: &Path,
    max_chars: usize,
) -> Option<(String, Vec<String>)> {
    if !workspace.is_dir() {
        return None;
    }
    let Ok(entries) = fs::read_dir(workspace) else {
        return None;
    };
    let mut dirs: Vec<String> = Vec::new();
    let mut dir_paths: Vec<(String, PathBuf)> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut markers: Vec<&'static str> = Vec::new();
    let mut ctx_paths: Vec<String> = Vec::new();

    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || matches!(
                name.as_str(),
                "node_modules" | "target" | "dist" | "build" | "__pycache__"
            )
        {
            continue;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        let is_dir = ft.is_dir();
        let low = name.to_lowercase();
        if is_dir {
            if low == "lsl" && !markers.contains(&"LSL") {
                markers.push("LSL");
            }
            dirs.push(format!("{name}/"));
            dir_paths.push((name, ent.path()));
        } else {
            if low == "context.md" && ft.is_file() {
                ctx_paths.push(name.clone());
            } else if low == "package.json" && !markers.contains(&"Node") {
                markers.push("Node");
            } else if low == "pnpm-workspace.yaml" && !markers.contains(&"pnpm-ws") {
                markers.push("pnpm-ws");
            } else if low == "cargo.toml" {
                if !markers.contains(&"Rust") {
                    markers.push("Rust");
                }
                if let Ok(cargo_txt) = fs::read_to_string(ent.path()) {
                    if cargo_txt.contains("[workspace]") && !markers.contains(&"Rust-WS") {
                        markers.push("Rust-WS");
                    }
                }
            } else if (low == "pyproject.toml" || low == "requirements.txt")
                && !markers.contains(&"Python")
            {
                markers.push("Python");
            } else if low == "go.mod" && !markers.contains(&"Go") {
                markers.push("Go");
            } else if low.starts_with("docker-compose") && !markers.contains(&"Docker") {
                markers.push("Docker");
            }
            files.push(name);
        }
    }

    // Deterministic UTF-16 code-unit sort (locale-independent)
    dirs.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    dir_paths.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    files.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    // Check up to 12 top-level subdirectories for regular (non-symlink) `CONTEXT.md` files (<0.3ms)
    for (dname, dpath) in dir_paths.iter().take(12) {
        let cand = dpath.join("CONTEXT.md");
        if is_regular_non_symlink_file(&cand) {
            ctx_paths.push(format!("{dname}/CONTEXT.md"));
        }
    }
    ctx_paths.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let (git_str, dirty_paths) =
        run_git_status_summary(workspace).unwrap_or_else(|| ("git:none".into(), Vec::new()));
    let ws_name = workspace
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| workspace.display().to_string());
    let stack_str = if markers.is_empty() {
        String::new()
    } else {
        format!(" | stack:{}", markers.join(","))
    };

    let mut top_items: Vec<String> = dirs.into_iter().take(12).collect();
    let remaining = 18usize.saturating_sub(top_items.len());
    top_items.extend(files.into_iter().take(remaining));

    let ctx_line = if ctx_paths.is_empty() {
        String::new()
    } else {
        let shown: Vec<String> = ctx_paths.into_iter().take(4).collect();
        format!("\nCtx: {}", shown.join(", "))
    };

    let raw = format!(
        "WS:{ws_name} ({git_str}{stack_str})\nTop: {}{ctx_line}",
        top_items.join(", ")
    );
    Some((truncate_chars(&raw, max_chars), dirty_paths))
}

/// Renders the exact unified `SessionStart` systemMessage (100% read-only, zero regex).
/// Runs workspace snapshot and memory index loading in parallel threads.
pub fn build_session_start_message(
    workspace_roots: &[PathBuf],
    format_override: Option<&str>,
    include_snapshot: bool,
) -> Option<String> {
    let primary_ws = workspace_roots.first().cloned();
    let cfg = primary_ws
        .as_deref()
        .map(Config::load_for_workspace)
        .unwrap_or_else(Config::load);
    let format = format_override.unwrap_or(cfg.inject_format.as_str());
    let compact = format != "markdown";

    let snap_cap = cfg.snapshot_max_chars;

    let snap_handle = if include_snapshot {
        primary_ws.map(|ws| thread::spawn(move || build_workspace_snapshot_with_dirty(&ws, snap_cap)))
    } else {
        None
    };

    let (mut sections, warnings) = build_memory_sections(workspace_roots, &cfg, format_override);

    if let Some(handle) = snap_handle {
        if let Ok(Some((snap, dirty_paths))) = handle.join() {
            if compact && !dirty_paths.is_empty() {
                for sec in &mut sections {
                    if sec.starts_with("P:") {
                        *sec = annotate_index_with_dirty_paths(sec, &dirty_paths);
                    }
                }
            }
            sections.insert(0, snap);
        }
    }

    if sections.is_empty() {
        return None;
    }

    if !warnings.is_empty() {
        let top_warn: Vec<String> = warnings.into_iter().take(4).collect();
        if compact {
            sections.push(format!("WARN: {}", top_warn.join(" | ")));
        } else {
            sections.push(format!("[Memory Health] {}", top_warn.join(" | ")));
        }
    }

    let body = if compact {
        let header = "[agy-fast-mem] Single small memory reads -> read_file. Batched code/memory/LSL ops -> fm MCP tools.\n";
        format!("{header}{}", sections.join("\n\n"))
    } else {
        let header = "[agy-fast-mem — Auto-Loaded via SessionStart. Open only needed topic files via read_file or query via agy-fast-mem.]\n\n";
        format!("{header}{}", sections.join("\n\n"))
    };

    Some(truncate_chars(&body, cfg.max_inject_chars))
}

pub fn handle_session_start() {
    let raw = read_stdin_safe(350);
    let payload: Value = serde_json::from_str(raw.trim()).unwrap_or_else(|_| json!({}));

    let mut candidate_roots: Vec<PathBuf> = Vec::new();
    if let Some(arr) = payload.get("workspacePaths").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    candidate_roots.push(PathBuf::from(s));
                }
            }
        }
    }
    if let Some(cwd) = payload.get("cwd").and_then(|v| v.as_str()) {
        if !cwd.trim().is_empty() {
            candidate_roots.push(PathBuf::from(cwd));
        }
    }

    let Some(body) = build_session_start_message(&candidate_roots, None, true) else {
        print!("{{}}");
        return;
    };

    let out = json!({
        "injectSteps": [
            {
                "systemMessage": {
                    "systemMessage": body
                }
            }
        ]
    });
    print!("{out}");
}

fn extract_memory_writes(payload: &Value) -> Vec<(String, String)> {
    let Some(tool_call) = payload.get("toolCall").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let cwd = payload.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
    let name = tool_call
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    let Some(args) = tool_call.get("args").and_then(|v| v.as_object()) else {
        return Vec::new();
    };

    let mut targets = Vec::new();

    // 1. Standard built-in write/edit tools
    let direct_path = args
        .get("Path")
        .or_else(|| args.get("path"))
        .or_else(|| args.get("TargetFile"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !direct_path.is_empty() && is_memory_path(direct_path, cwd) {
        let mut texts = Vec::new();
        for key in ["Content", "CodeContent", "Replacement", "ReplacementContent"] {
            if let Some(s) = args.get(key).and_then(|v| v.as_str()) {
                texts.push(s.to_string());
            }
        }
        if let Some(edits) = args.get("Edits").and_then(|v| v.as_array()) {
            for e in edits {
                if let Some(s) = e.get("Replacement").and_then(|v| v.as_str()) {
                    texts.push(s.to_string());
                }
            }
        }
        if let Some(chunks) = args.get("ReplacementChunks").and_then(|v| v.as_array()) {
            for c in chunks {
                if let Some(s) = c.get("ReplacementContent").and_then(|v| v.as_str()) {
                    texts.push(s.to_string());
                }
            }
        }
        targets.push((direct_path.to_string(), texts.join("\n")));
    }

    // 2. Batched apply_edits (lazy via call_mcp_tool or eager)
    let is_apply_edits = name.contains("apply_edits")
        || (name == "call_mcp_tool"
            && args
                .get("ToolName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .eq_ignore_ascii_case("apply_edits"));

    if is_apply_edits {
        let mcp_args = if name == "call_mcp_tool" {
            args.get("Arguments").and_then(|v| v.as_object())
        } else {
            Some(args)
        };
        if let Some(ma) = mcp_args {
            let eff_cwd = ma
                .get("cwd")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(cwd);
            let parsed_edits: Option<Vec<Value>> = match ma.get("edits") {
                Some(Value::Array(arr)) => Some(arr.clone()),
                Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).ok(),
                _ => None,
            };
            if let Some(edits) = parsed_edits {
                for ed in edits {
                    let ed_path = ed.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    if !is_memory_path(ed_path, eff_cwd) {
                        continue;
                    }
                    let mut texts = Vec::new();
                    if let Some(c) = ed.get("create").and_then(|v| v.as_str()) {
                        texts.push(c.to_string());
                    }
                    if let Some(hunks) = ed.get("hunks").and_then(|v| v.as_array()) {
                        for h in hunks {
                            for key in ["replacement", "new", "replace"] {
                                if let Some(r) = h.get(key).and_then(|v| v.as_str()) {
                                    texts.push(r.to_string());
                                }
                            }
                        }
                    }
                    targets.push((ed_path.to_string(), texts.join("\n")));
                }
            }
        }
    }

    targets
}

pub fn handle_secret_guard() {
    let raw = read_stdin_safe(350);
    if raw.trim().is_empty() {
        print!("{{}}");
        return;
    }
    let Ok(payload) = serde_json::from_str::<Value>(raw.trim()) else {
        print!("{{}}");
        return;
    };

    let targets = extract_memory_writes(&payload);
    if targets.is_empty() {
        print!("{{}}");
        return;
    }

    for (target_path, text) in targets {
        let hits = detect_secrets(&text);
        if !hits.is_empty() {
            record_event(&StatEvent::secret_blocked("secret-guard"));
            let mut uniq: Vec<&str> = Vec::new();
            for h in hits {
                if !uniq.contains(&h.label) {
                    uniq.push(h.label);
                }
            }
            let out = json!({
                "decision": "deny",
                "reason": format!(
                    "Blocked potential secret ({}) from being written to memory file: {target_path}. Never store credentials, API keys, JWTs, or private keys in memory.",
                    uniq.join(", ")
                )
            });
            print!("{out}");
            return;
        }
    }

    print!("{{}}");
}
