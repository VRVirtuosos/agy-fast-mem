use crate::checks::{run_single_check, CheckCmd};
use crate::config::Config;
use crate::memory::check_memory_file_sanity;
use crate::outliners::{check_brace_balance, detect_lang};
use crate::paths::{
    atomic_write_bytes, enforce_inline_cap, is_binary_bytes, normalize_slashes, unix_now_secs,
};
use crate::secrets::{detect_secrets, is_memory_path};
use crate::stats::{record_event, StatEvent};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditHunk {
    #[serde(alias = "old", alias = "find")]
    pub target: String,
    #[serde(alias = "new", alias = "replace")]
    pub replacement: String,
    #[serde(default)]
    pub start_line: Option<usize>,
    #[serde(default)]
    pub end_line: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEdit {
    pub path: String,
    #[serde(default)]
    pub create: Option<String>,
    #[serde(default)]
    pub hunks: Option<Vec<EditHunk>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyEditsOpts {
    pub edits: Vec<FileEdit>,
    #[serde(default)]
    pub best_effort: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub verify: Option<String>,
    #[serde(default)]
    pub verify_timeout_sec: Option<u64>,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

fn canonicalize_within_cwd(cwd: &Path, raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("Empty file path".into());
    }
    let cwd_canon = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let candidate = {
        let p = PathBuf::from(trimmed);
        if p.is_absolute() {
            p
        } else {
            cwd_canon.join(p)
        }
    };

    // Walk up to nearest existing ancestor to canonicalize cleanly and block `../` symlink escapes.
    let mut probe = candidate.as_path();
    let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
    while !probe.exists() {
        if let Some(nm) = probe.file_name() {
            tail_parts.push(nm.to_os_string());
        }
        let Some(parent) = probe.parent() else {
            return Err(format!("Invalid path: {trimmed}"));
        };
        probe = parent;
    }
    let mut resolved = fs::canonicalize(probe)
        .map_err(|e| format!("Failed resolving ancestor for {trimmed}: {e}"))?;
    for part in tail_parts.into_iter().rev() {
        if part == ".." {
            return Err(format!("Path traversal blocked: {trimmed}"));
        }
        resolved.push(part);
    }

    let cwd_norm = normalize_slashes(&cwd_canon.to_string_lossy()).to_lowercase();
    let res_norm = normalize_slashes(&resolved.to_string_lossy()).to_lowercase();
    let cwd_prefix = format!("{}/", cwd_norm.trim_end_matches('/'));
    let inside_cwd = res_norm == cwd_norm.trim_end_matches('/') || res_norm.starts_with(&cwd_prefix);
    let inside_mem = is_memory_path(&resolved.to_string_lossy(), &cwd_canon.to_string_lossy());
    if !inside_cwd && !inside_mem {
        return Err(format!(
            "Write boundary violation: `{trimmed}` resolves outside cwd `{}`",
            cwd_canon.display()
        ));
    }
    Ok(resolved)
}

fn find_line_byte_offset(text: &str, one_based_line: usize) -> usize {
    if one_based_line <= 1 {
        return 0;
    }
    let mut line = 1usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            line += 1;
            if line == one_based_line {
                return idx + 1;
            }
        }
    }
    text.len()
}

fn byte_offset_to_line(text: &str, byte_off: usize) -> usize {
    let clamped = byte_off.min(text.len());
    text[..clamped].bytes().filter(|&b| b == b'\n').count() + 1
}

/// Applies one hunk with exact matching and unique-block drift auto-recovery (`<= 50` lines).
fn apply_single_hunk(text: &str, hunk: &EditHunk) -> Result<(String, usize, usize, bool), String> {
    let target = hunk.target.replace("\r\n", "\n");
    let repl = hunk.replacement.replace("\r\n", "\n");
    if target.is_empty() {
        return Err("Hunk `target` cannot be empty".into());
    }

    let matches: Vec<usize> = text.match_indices(&target).map(|(i, _)| i).collect();
    if matches.is_empty() {
        return Err(format!(
            "Target not found: `{}`",
            target.lines().next().unwrap_or("").chars().take(60).collect::<String>()
        ));
    }

    let mut drifted = false;
    let chosen_off = if let (Some(sl), Some(el)) = (hunk.start_line, hunk.end_line) {
        let lo_byte = find_line_byte_offset(text, sl.max(1));
        let hi_byte = find_line_byte_offset(text, el.saturating_add(1));
        let in_bounds: Vec<usize> = matches
            .iter()
            .copied()
            .filter(|&pos| pos >= lo_byte && pos < hi_byte)
            .collect();
        if in_bounds.len() == 1 {
            in_bounds[0]
        } else if in_bounds.len() > 1 {
            return Err(format!(
                "Ambiguous target: {} matches inside L{}-L{}",
                in_bounds.len(),
                sl,
                el
            ));
        } else if matches.len() == 1 {
            // Drift auto-recovery if unique occurrence is within 50 lines
            let actual_line = byte_offset_to_line(text, matches[0]);
            if actual_line.abs_diff(sl) <= 50 || actual_line.abs_diff(el) <= 50 {
                drifted = true;
                matches[0]
            } else {
                return Err(format!(
                    "Target drifted beyond 50-line recovery window (expected L{sl}-L{el}, found at L{actual_line})"
                ));
            }
        } else {
            return Err(format!(
                "Target not found in L{sl}-L{el} and appears {} times elsewhere",
                matches.len()
            ));
        }
    } else if matches.len() == 1 {
        matches[0]
    } else {
        let lines_list: Vec<String> = matches
            .iter()
            .take(6)
            .map(|&off| format!("L{}", byte_offset_to_line(text, off)))
            .collect();
        return Err(format!(
            "Ambiguous target appears {} times (at {}). Include more context or startLine/endLine.",
            matches.len(),
            lines_list.join(", ")
        ));
    };

    let start_ln = byte_offset_to_line(text, chosen_off);
    let end_ln = start_ln + repl.lines().count().saturating_sub(1);
    let mut next = String::with_capacity(text.len() - target.len() + repl.len());
    next.push_str(&text[..chosen_off]);
    next.push_str(&repl);
    next.push_str(&text[chosen_off + target.len()..]);
    Ok((next, start_ln, end_ln, drifted))
}

fn compact_diff(old_text: &str, new_text: &str) -> String {
    let old_l: Vec<&str> = old_text.lines().collect();
    let new_l: Vec<&str> = new_text.lines().collect();
    let mut first_diff = 0usize;
    while first_diff < old_l.len() && first_diff < new_l.len() && old_l[first_diff] == new_l[first_diff]
    {
        first_diff += 1;
    }
    let mut old_end = old_l.len();
    let mut new_end = new_l.len();
    while old_end > first_diff
        && new_end > first_diff
        && old_l[old_end - 1] == new_l[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }
    if first_diff == old_end && first_diff == new_end {
        return "  (no byte changes)".into();
    }
    let ctx_start = first_diff.saturating_sub(2);
    let old_ctx_end = (old_end + 2).min(old_l.len());
    let new_ctx_end = (new_end + 2).min(new_l.len());
    let mut out = format!(
        "  @@ L{}-L{} -> L{}-L{} @@\n",
        first_diff + 1,
        old_end.max(first_diff + 1),
        first_diff + 1,
        new_end.max(first_diff + 1)
    );
    for l in &old_l[ctx_start..first_diff] {
        out.push_str(&format!("   {l}\n"));
    }
    for l in old_l[first_diff..old_end].iter().take(12) {
        out.push_str(&format!("  -{l}\n"));
    }
    if old_end.saturating_sub(first_diff) > 12 {
        out.push_str(&format!(
            "  -... ({} more removed line(s))\n",
            old_end - first_diff - 12
        ));
    }
    for l in new_l[first_diff..new_end].iter().take(12) {
        out.push_str(&format!("  +{l}\n"));
    }
    if new_end.saturating_sub(first_diff) > 12 {
        out.push_str(&format!(
            "  +... ({} more added line(s))\n",
            new_end - first_diff - 12
        ));
    }
    for l in &new_l[new_end..new_ctx_end.min(new_l.len())] {
        out.push_str(&format!("   {l}\n"));
    }
    let _ = old_ctx_end;
    out
}

fn post_edit_sanity_warnings(path: &Path, content: &str, is_mem: bool) -> Vec<String> {
    let mut warns = Vec::new();
    let lang = detect_lang(path);
    if lang == "json" {
        if let Err(e) = serde_json::from_str::<serde_json::Value>(content) {
            warns.push(format!("JSON syntax error: {e}"));
        }
    } else if let Some(bal) = check_brace_balance(lang, content) {
        warns.push(format!("{lang} structural warning: {bal}"));
    }
    if is_mem && lang == "md" {
        warns.extend(check_memory_file_sanity(path, content));
    }
    warns
}

struct PlannedWrite {
    disp: String,
    resolved: PathBuf,
    old_lf: String,
    new_lf: String,
    is_crlf: bool,
    has_bom: bool,
    summary_line: String,
    sanity_warnings: Vec<String>,
}

pub struct ApplyEditsResult {
    pub ok: bool,
    pub text: String,
}

pub fn run_apply_edits(cwd: &Path, opts: &ApplyEditsOpts) -> ApplyEditsResult {
    let cfg = Config::load();
    let max_bytes = opts
        .max_bytes
        .unwrap_or(cfg.max_output_bytes)
        .clamp(1500, 32_000);

    if opts.edits.is_empty() {
        return ApplyEditsResult {
            ok: false,
            text: "ERROR: `edits` array cannot be empty.".into(),
        };
    }

    let cwd_str = cwd.to_string_lossy().to_string();
    let mut planned: Vec<PlannedWrite> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut seen_create_lower: HashSet<String> = HashSet::new();

    // Phase 1: Validate & compute every file in RAM (zero partial writes on failure!)
    for ed in &opts.edits {
        let disp = normalize_slashes(ed.path.trim());
        let resolved = match canonicalize_within_cwd(cwd, &ed.path) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{disp}: {e}"));
                continue;
            }
        };
        let is_mem = is_memory_path(&resolved.to_string_lossy(), &cwd_str);

        if ed.create.is_some() && ed.hunks.as_ref().is_some_and(|h| !h.is_empty()) {
            errors.push(format!("{disp}: specify either `create` OR `hunks`, not both"));
            continue;
        }

        if let Some(ref create_body) = ed.create {
            let low_key = normalize_slashes(&resolved.to_string_lossy()).to_lowercase();
            if !seen_create_lower.insert(low_key) {
                errors.push(format!(
                    "{disp}: duplicate/case-colliding `create` path in batch"
                ));
                continue;
            }
            let new_lf = create_body.replace("\r\n", "\n");
            if is_mem {
                let hits = detect_secrets(&new_lf);
                if !hits.is_empty() {
                    record_event(&StatEvent::secret_blocked("apply_edits"));
                    let labels: Vec<&str> = hits.iter().map(|h| h.label).collect();
                    errors.push(format!(
                        "{disp}: BLOCKED potential secret ({}) in memory file",
                        labels.join(", ")
                    ));
                    continue;
                }
            }
            let sanity = post_edit_sanity_warnings(&resolved, &new_lf, is_mem);
            let lines_cnt = new_lf.lines().count();
            planned.push(PlannedWrite {
                disp: disp.clone(),
                resolved,
                old_lf: String::new(),
                new_lf,
                is_crlf: false,
                has_bom: false,
                summary_line: format!("CREATE {disp} ({lines_cnt} lines)"),
                sanity_warnings: sanity,
            });
            continue;
        }

        let Some(ref hunks) = ed.hunks else {
            errors.push(format!("{disp}: missing `create` or `hunks`"));
            continue;
        };
        if hunks.is_empty() {
            errors.push(format!("{disp}: `hunks` cannot be empty"));
            continue;
        }

        let raw_bytes = match fs::read(&resolved) {
            Ok(b) => b,
            Err(e) => {
                errors.push(format!("{disp}: cannot read file: {e}"));
                continue;
            }
        };
        if is_binary_bytes(&raw_bytes) {
            errors.push(format!(
                "{disp}: refused to edit binary file (NUL byte detected)"
            ));
            continue;
        }
        let has_bom = raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
        let raw_str = match String::from_utf8(if has_bom {
            raw_bytes[3..].to_vec()
        } else {
            raw_bytes
        }) {
            Ok(s) => s,
            Err(_) => {
                errors.push(format!("{disp}: file is not valid UTF-8"));
                continue;
            }
        };
        let is_crlf = raw_str.contains("\r\n");
        let old_lf = raw_str.replace("\r\n", "\n");

        let mut cur = old_lf.clone();
        let mut ranges_changed = Vec::new();
        let mut drift_count = 0usize;
        let mut file_failed = false;

        for (hi, h) in hunks.iter().enumerate() {
            match apply_single_hunk(&cur, h) {
                Ok((next, sl, el, drifted)) => {
                    cur = next;
                    ranges_changed.push(format!("L{sl}-L{el}"));
                    if drifted {
                        drift_count += 1;
                    }
                }
                Err(e) => {
                    errors.push(format!("{disp} hunk #{}: {e}", hi + 1));
                    file_failed = true;
                    break;
                }
            }
        }
        if file_failed {
            continue;
        }

        if is_mem {
            let hits = detect_secrets(&cur);
            if !hits.is_empty() {
                record_event(&StatEvent::secret_blocked("apply_edits"));
                let labels: Vec<&str> = hits.iter().map(|h| h.label).collect();
                errors.push(format!(
                    "{disp}: BLOCKED potential secret ({}) in memory file",
                    labels.join(", ")
                ));
                continue;
            }
        }

        let sanity = post_edit_sanity_warnings(&resolved, &cur, is_mem);
        let drift_tag = if drift_count > 0 {
            format!(" [auto-recovered {drift_count} drifted hunk(s)]")
        } else {
            String::new()
        };
        let eol_tag = if is_crlf { "CRLF" } else { "LF" };
        planned.push(PlannedWrite {
            disp: disp.clone(),
            resolved,
            old_lf,
            new_lf: cur,
            is_crlf,
            has_bom,
            summary_line: format!(
                "EDIT {disp} ({}, {eol_tag}{drift_tag})",
                ranges_changed.join(", ")
            ),
            sanity_warnings: sanity,
        });
    }

    // Atomic abort if any file failed and !best_effort
    if !errors.is_empty() && !opts.best_effort {
        let mut msg = String::from("ABORTED (atomic — 0 files modified):\n");
        for e in &errors {
            msg.push_str(&format!("  ! {e}\n"));
        }
        return ApplyEditsResult { ok: false, text: msg };
    }

    // Phase 2: Commit (or dry-run)
    let mut full_out = String::new();
    let mut committed = 0usize;
    for pw in &planned {
        if !opts.dry_run {
            let encoded_str = if pw.is_crlf {
                pw.new_lf.replace('\n', "\r\n")
            } else {
                pw.new_lf.clone()
            };
            let mut bytes = Vec::with_capacity(encoded_str.len() + 3);
            if pw.has_bom {
                bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            bytes.extend_from_slice(encoded_str.as_bytes());
            if let Err(e) = atomic_write_bytes(&pw.resolved, &bytes) {
                errors.push(format!("{}: {e}", pw.disp));
                continue;
            }
        }
        committed += 1;
        let prefix = if opts.dry_run { "[DRY RUN] " } else { "" };
        full_out.push_str(&format!("{prefix}{}\n", pw.summary_line));
        full_out.push_str(&compact_diff(&pw.old_lf, &pw.new_lf));
        for w in &pw.sanity_warnings {
            full_out.push_str(&format!("  [SANITY WARN] {w}\n"));
        }
        full_out.push('\n');
    }

    if !errors.is_empty() {
        full_out.push_str("--- Failed Edits ---\n");
        for e in &errors {
            full_out.push_str(&format!("  ! {e}\n"));
        }
        full_out.push('\n');
    }

    let mut verify_ok = true;
    let mut has_verify = false;
    if let Some(ref vcmd) = opts.verify {
        if !vcmd.trim().is_empty() && !opts.dry_run && committed > 0 {
            has_verify = true;
            let vres = run_single_check(
                &CheckCmd {
                    name: Some("verify".into()),
                    command: vcmd.clone(),
                    cwd: None,
                    timeout_sec: opts.verify_timeout_sec.or(Some(45)),
                },
                cwd,
            );
            verify_ok = vres.passed;
            full_out.push_str(&format!(
                "--- Inline Verify ({} in {} ms) ---\n{}\n",
                if vres.passed { "PASS" } else { "FAIL" },
                vres.elapsed_ms,
                vres.compact_output
            ));
        }
    }

    let logical_ops = opts.edits.len() + usize::from(has_verify);
    let (inline, spilled_bytes) =
        enforce_inline_cap("apply_edits", &full_out, max_bytes, cfg.enable_spill);

    let reviews_saved = logical_ops.saturating_sub(1);
    let footer = format!(
        "[Stats: {committed}/{} file(s) {} | {} cloud check(s) avoided]",
        opts.edits.len(),
        if opts.dry_run { "previewed" } else { "updated" },
        reviews_saved
    );

    if !opts.dry_run {
        record_event(&StatEvent {
            ts: unix_now_secs(),
            tool: "apply_edits".into(),
            calls: 1,
            logical_ops: logical_ops.max(1) as u64,
            spilled_bytes: spilled_bytes as u64,
            ..Default::default()
        });
    }

    ApplyEditsResult {
        ok: errors.is_empty() && verify_ok,
        text: format!("{inline}{footer}"),
    }
}
