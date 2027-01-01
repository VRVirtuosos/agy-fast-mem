use crate::checks::{run_single_check, CheckCmd};
use crate::config::Config;
use crate::memory::check_memory_file_sanity_with_planned;
use crate::outliners::{check_brace_balance, detect_lang};
use crate::paths::{
    atomic_write_bytes, atomic_write_str, canonicalize_nearest, display_path, enforce_inline_cap,
    global_memory_dir, is_binary_bytes, normalize_path_key, normalize_slashes, path_is_inside,
    undo_dir, unix_now_secs,
};
use crate::secrets::{detect_secrets, is_memory_path};
use crate::sha256::{sha256_file, sha256_hex};
use crate::stats::{record_event_if, StatEvent};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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
    #[serde(default)]
    pub replace_all: bool,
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

fn is_windows_reserved_or_ads(name: &str) -> bool {
    if name.contains(':') {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn canonicalize_within_cwd(cwd: &Path, raw_path: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("Empty file path".into());
    }
    let cwd_canon = canonicalize_nearest(cwd);
    let raw_p = PathBuf::from(trimmed);
    let candidate = if raw_p.is_absolute() {
        raw_p
    } else {
        cwd_canon.join(raw_p)
    };

    // Forward component walk: canonicalizes every existing prefix (resolving symlinks/junctions),
    // rejects `..` inside non-existent tails, and blocks Windows reserved devices & NTFS ADS colons.
    let mut resolved = PathBuf::new();
    let mut all_existed = true;
    for comp in candidate.components() {
        match comp {
            Component::Prefix(p) => resolved.push(p.as_os_str()),
            Component::RootDir => resolved.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if all_existed && resolved.exists() {
                    resolved.pop();
                } else {
                    return Err(format!("Path traversal blocked: {trimmed}"));
                }
            }
            Component::Normal(nm) => {
                let nm_str = nm.to_string_lossy();
                if is_windows_reserved_or_ads(&nm_str) {
                    return Err(format!(
                        "Unsafe reserved device or NTFS stream name blocked: {trimmed}"
                    ));
                }
                resolved.push(nm);
                if all_existed {
                    if resolved.exists() {
                        resolved = fs::canonicalize(&resolved)
                            .map_err(|e| format!("Failed resolving {trimmed}: {e}"))?;
                    } else {
                        all_existed = false;
                    }
                }
            }
        }
    }

    // Strict write authorization: ONLY canonical cwd, canonical global_memory_dir(), or <cwd>/.agents/memory/
    let global_mem = canonicalize_nearest(&global_memory_dir());
    let proj_mem = canonicalize_nearest(&cwd_canon.join(".agents").join("memory"));
    let authorized = path_is_inside(&resolved, &cwd_canon)
        || path_is_inside(&resolved, &global_mem)
        || path_is_inside(&resolved, &proj_mem);
    if !authorized {
        return Err(format!(
            "Write boundary violation: `{trimmed}` resolves outside cwd `{}`",
            display_path(&cwd_canon)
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
fn apply_single_hunk(
    text: &str,
    hunk: &EditHunk,
) -> Result<(String, usize, usize, bool, usize), String> {
    let target = hunk.target.replace("\r\n", "\n");
    let repl = hunk.replacement.replace("\r\n", "\n");
    if target.is_empty() {
        return Err("Hunk `target` cannot be empty".into());
    }

    if let (Some(sl), Some(el)) = (hunk.start_line, hunk.end_line) {
        if sl > el {
            return Err(format!(
                "Invalid line range: startLine ({sl}) > endLine ({el})"
            ));
        }
    }

    if hunk.replace_all {
        if target.chars().count() < 2 {
            return Err("`replaceAll: true` requires a `target` of at least 2 characters".into());
        }
        let (lo_byte, hi_byte) = if let (Some(sl), Some(el)) = (hunk.start_line, hunk.end_line) {
            let lo = find_line_byte_offset(text, sl.max(1));
            let hi = find_line_byte_offset(text, el.saturating_add(1));
            (lo, hi.max(lo))
        } else {
            (0, text.len())
        };
        let slice = &text[lo_byte..hi_byte];
        let hits: Vec<usize> = slice.match_indices(&target).map(|(i, _)| lo_byte + i).collect();
        if hits.is_empty() {
            return Err(format!(
                "Target not found: `{}`",
                target.lines().next().unwrap_or("").chars().take(60).collect::<String>()
            ));
        }
        let first_ln = byte_offset_to_line(text, hits[0]);
        let last_ln = byte_offset_to_line(text, *hits.last().unwrap());
        let replaced_slice = slice.replace(&target, &repl);
        let mut next = String::with_capacity(text.len() - slice.len() + replaced_slice.len());
        next.push_str(&text[..lo_byte]);
        next.push_str(&replaced_slice);
        next.push_str(&text[hi_byte..]);
        return Ok((next, first_ln, last_ln, false, hits.len()));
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
            "Ambiguous target appears {} times (at {}). Include more context, startLine/endLine, or replaceAll:true.",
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
    Ok((next, start_ln, end_ln, drifted, 1))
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

fn post_edit_sanity_warnings(path: &Path, content: &str) -> Vec<String> {
    let mut warns = Vec::new();
    let lang = detect_lang(path);
    if lang == "json" {
        if let Err(e) = serde_json::from_str::<serde_json::Value>(content) {
            warns.push(format!("JSON syntax error: {e}"));
        }
    } else if let Some(bal) = check_brace_balance(lang, content) {
        warns.push(format!("{lang} structural warning: {bal}"));
    }
    warns
}

struct PlannedWrite {
    disp: String,
    resolved: PathBuf,
    orig_raw_bytes: Option<Vec<u8>>,
    old_lf: String,
    new_lf: String,
    diff_preview: String,
    is_crlf: bool,
    has_bom: bool,
    is_mem: bool,
    summary_line: String,
    sanity_warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoEntry {
    path: String,
    disp: String,
    existed_before: bool,
    backup_file: Option<String>,
    post_sha256: String,
    skipped_sensitive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UndoManifest {
    id: String,
    ts: u64,
    cwd: String,
    entries: Vec<UndoEntry>,
}

fn is_sensitive_filename(path: &Path) -> bool {
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    fname == ".env"
        || fname.starts_with(".env.")
        || matches!(ext.as_str(), "pem" | "key" | "p12" | "pfx" | "kdbx")
        || fname.starts_with("id_rsa")
        || fname.starts_with("id_ed25519")
        || fname.contains("secret")
        || fname.contains("credential")
}

const UNDO_TTL_SECS: u64 = 7 * 24 * 3600;

fn prune_undo_snapshots(max_keep: usize) {
    let root = undo_dir();
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        let expired = ent
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
            .is_some_and(|age| age.as_secs() > UNDO_TTL_SECS);
        if expired {
            let _ = fs::remove_dir_all(&p);
        } else {
            dirs.push(p);
        }
    }
    dirs.sort();
    if dirs.len() > max_keep {
        for old in &dirs[..dirs.len() - max_keep] {
            let _ = fs::remove_dir_all(old);
        }
    }
}

fn save_undo_snapshot(cwd: &Path, items: &[(&PlannedWrite, Vec<u8>)]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let ts = unix_now_secs();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let id = format!("{ts:012}-{nanos:09}");
    let snap_dir = undo_dir().join(&id);
    if fs::create_dir_all(&snap_dir).is_err() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(undo_dir(), fs::Permissions::from_mode(0o700));
        let _ = fs::set_permissions(&snap_dir, fs::Permissions::from_mode(0o700));
    }

    let mut manifest_entries = Vec::with_capacity(items.len());
    for (idx, (pw, post_bytes)) in items.iter().enumerate() {
        let sensitive = is_sensitive_filename(&pw.resolved)
            || !detect_secrets(&pw.old_lf).is_empty()
            || !detect_secrets(&pw.new_lf).is_empty();
        let backup_file = if sensitive {
            None
        } else if let Some(ref orig) = pw.orig_raw_bytes {
            let bname = format!("f{idx}.bak");
            let bpath = snap_dir.join(&bname);
            if fs::write(&bpath, orig).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&bpath, fs::Permissions::from_mode(0o600));
                }
                Some(bname)
            } else {
                None
            }
        } else {
            None
        };
        manifest_entries.push(UndoEntry {
            path: pw.resolved.to_string_lossy().to_string(),
            disp: pw.disp.clone(),
            existed_before: pw.orig_raw_bytes.is_some(),
            backup_file,
            post_sha256: sha256_hex(post_bytes),
            skipped_sensitive: sensitive,
        });
    }

    let manifest = UndoManifest {
        id: id.clone(),
        ts,
        cwd: cwd.to_string_lossy().to_string(),
        entries: manifest_entries,
    };
    let Ok(json_str) = serde_json::to_string_pretty(&manifest) else {
        return None;
    };
    let mpath = snap_dir.join("manifest.json");
    if atomic_write_str(&mpath, &json_str).is_err() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&mpath, fs::Permissions::from_mode(0o600));
    }
    prune_undo_snapshots(5);
    Some(id)
}

/// Lists or restores the most recent `apply_edits` batch from `~/.gemini/cache/agy-fast-mem/undo/`.
pub fn cmd_undo_last(list_only: bool, dry_run: bool, force: bool) -> Result<String, String> {
    let root = undo_dir();
    let Ok(entries) = fs::read_dir(&root) else {
        return Err("No undo snapshots available (run `apply_edits` first).".into());
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
        .collect();
    dirs.sort();
    if dirs.is_empty() {
        return Err("No undo snapshots available.".into());
    }

    if list_only {
        let mut out = String::from("Available `apply_edits` undo snapshots (newest first):\n");
        for d in dirs.iter().rev() {
            if let Ok(raw) = fs::read_to_string(d.join("manifest.json")) {
                if let Ok(m) = serde_json::from_str::<UndoManifest>(&raw) {
                    let names: Vec<&str> = m.entries.iter().map(|e| e.disp.as_str()).collect();
                    out.push_str(&format!(
                        "  {} | {} file(s) [{}] | cwd: {}\n",
                        m.id,
                        m.entries.len(),
                        names.join(", "),
                        m.cwd
                    ));
                }
            }
        }
        return Ok(out);
    }

    let latest_dir = dirs.last().unwrap().clone();
    let raw = fs::read_to_string(latest_dir.join("manifest.json"))
        .map_err(|e| format!("Failed reading undo manifest: {e}"))?;
    let manifest: UndoManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Corrupt undo manifest: {e}"))?;

    // Phase 1: Tamper check against recorded post-edit SHA-256 (protects manual user edits!)
    let mut tampered = Vec::new();
    for ent in &manifest.entries {
        if ent.skipped_sensitive {
            continue;
        }
        let target = PathBuf::from(&ent.path);
        match sha256_file(&target) {
            Ok(cur_hash) if cur_hash == ent.post_sha256 => {}
            Ok(_) => tampered.push(format!("{} (modified on disk after apply_edits)", ent.disp)),
            Err(_) => tampered.push(format!("{} (missing or unreadable on disk)", ent.disp)),
        }
    }
    if !tampered.is_empty() && !force {
        return Err(format!(
            "ABORTED undo-last (0 files changed) — file(s) changed since apply_edits:\n  - {}\nRe-run with `--force` to restore anyway.",
            tampered.join("\n  - ")
        ));
    }

    // Phase 2: Restore (or preview)
    let mut out = String::new();
    let prefix = if dry_run { "[DRY RUN] " } else { "" };
    out.push_str(&format!("{prefix}Undo snapshot `{}` ({} file(s)):\n", manifest.id, manifest.entries.len()));
    for ent in &manifest.entries {
        let target = PathBuf::from(&ent.path);
        if ent.skipped_sensitive {
            out.push_str(&format!(
                "  [SKIP] {} (sensitive file was not cached for security)\n",
                ent.disp
            ));
            continue;
        }
        if fs::symlink_metadata(&target)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            return Err(format!(
                "Refusing undo-last on symlink target: {}",
                ent.disp
            ));
        }
        if ent.existed_before {
            let Some(ref bname) = ent.backup_file else {
                out.push_str(&format!("  [WARN] {} (backup file missing)\n", ent.disp));
                continue;
            };
            if bname.contains('/') || bname.contains('\\') || bname.contains("..") {
                return Err(format!(
                    "Invalid backup filename `{bname}` in undo manifest"
                ));
            }
            let orig = fs::read(latest_dir.join(bname))
                .map_err(|e| format!("Failed reading backup for {}: {e}", ent.disp))?;
            if !dry_run {
                atomic_write_bytes(&target, &orig)?;
            }
            out.push_str(&format!("  [RESTORE] {} ({} bytes)\n", ent.disp, orig.len()));
        } else {
            if !dry_run && target.exists() {
                fs::remove_file(&target)
                    .map_err(|e| format!("Failed removing created file {}: {e}", ent.disp))?;
            }
            out.push_str(&format!("  [DELETE] {} (was newly created)\n", ent.disp));
        }
    }

    if !dry_run {
        let _ = fs::remove_dir_all(&latest_dir);
    }
    Ok(out)
}

pub struct ApplyEditsResult {
    pub ok: bool,
    pub text: String,
}

pub fn run_apply_edits(cwd: &Path, opts: &ApplyEditsOpts) -> ApplyEditsResult {
    let cfg = Config::load_for_workspace(cwd);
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
    let mut seen_paths_lower: HashSet<String> = HashSet::new();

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
        let low_key = normalize_slashes(&resolved.to_string_lossy()).to_lowercase();
        if !seen_paths_lower.insert(low_key) {
            errors.push(format!(
                "{disp}: duplicate/case-colliding path in `edits` batch — combine hunks for the same file into one entry"
            ));
            continue;
        }
        let is_mem = is_memory_path(&resolved.to_string_lossy(), &cwd_str);

        if ed.create.is_some() && ed.hunks.as_ref().is_some_and(|h| !h.is_empty()) {
            errors.push(format!("{disp}: specify either `create` OR `hunks`, not both"));
            continue;
        }

        if let Some(ref create_body) = ed.create {
            let orig_raw_bytes = if resolved.is_file() {
                fs::read(&resolved).ok()
            } else {
                None
            };
            if orig_raw_bytes.as_deref().is_some_and(is_binary_bytes) {
                errors.push(format!(
                    "{disp}: refused to overwrite binary file (NUL byte detected)"
                ));
                continue;
            }
            let has_bom = orig_raw_bytes
                .as_deref()
                .is_some_and(|b| b.starts_with(&[0xEF, 0xBB, 0xBF]));
            let is_crlf = orig_raw_bytes
                .as_deref()
                .and_then(|b| std::str::from_utf8(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)).ok())
                .is_some_and(|s| s.contains("\r\n"));
            let old_lf = orig_raw_bytes
                .as_deref()
                .and_then(|b| std::str::from_utf8(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)).ok())
                .map(|s| s.replace("\r\n", "\n"))
                .unwrap_or_default();
            let new_lf = create_body.replace("\r\n", "\n");
            if is_mem {
                let hits = detect_secrets(&new_lf);
                if !hits.is_empty() {
                    record_event_if(cfg.stats_tracking, &StatEvent::secret_blocked("apply_edits"));
                    let labels: Vec<&str> = hits.iter().map(|h| h.label).collect();
                    errors.push(format!(
                        "{disp}: BLOCKED potential secret ({}) in memory file",
                        labels.join(", ")
                    ));
                    continue;
                }
            }
            let sanity = post_edit_sanity_warnings(&resolved, &new_lf);
            let lines_cnt = new_lf.lines().count();
            let diff_preview = compact_diff(&old_lf, &new_lf);
            planned.push(PlannedWrite {
                disp: disp.clone(),
                resolved,
                orig_raw_bytes,
                old_lf,
                new_lf,
                diff_preview,
                is_crlf,
                has_bom,
                is_mem,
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
        let orig_raw_bytes = Some(raw_bytes.clone());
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
        let mut hunk_diffs: Vec<String> = Vec::new();
        let mut drift_count = 0usize;
        let mut file_failed = false;

        for (hi, h) in hunks.iter().enumerate() {
            match apply_single_hunk(&cur, h) {
                Ok((next, sl, el, drifted, count)) => {
                    if hunk_diffs.len() < 6 {
                        hunk_diffs.push(compact_diff(&cur, &next));
                    }
                    cur = next;
                    if count > 1 {
                        ranges_changed.push(format!("L{sl}-L{el} ({count}x)"));
                    } else {
                        ranges_changed.push(format!("L{sl}-L{el}"));
                    }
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
                record_event_if(cfg.stats_tracking, &StatEvent::secret_blocked("apply_edits"));
                let labels: Vec<&str> = hits.iter().map(|h| h.label).collect();
                errors.push(format!(
                    "{disp}: BLOCKED potential secret ({}) in memory file",
                    labels.join(", ")
                ));
                continue;
            }
        }

        let sanity = post_edit_sanity_warnings(&resolved, &cur);
        let drift_tag = if drift_count > 0 {
            format!(" [auto-recovered {drift_count} drifted hunk(s)]")
        } else {
            String::new()
        };
        let eol_tag = if is_crlf { "CRLF" } else { "LF" };
        let mut diff_preview = if hunks.len() <= 1 {
            compact_diff(&old_lf, &cur)
        } else {
            let mut joined = hunk_diffs.join("");
            if hunks.len() > 6 {
                joined.push_str(&format!(
                    "  ... ({} additional hunk diff(s) omitted)\n",
                    hunks.len() - 6
                ));
            }
            joined
        };
        if diff_preview.is_empty() {
            diff_preview = "  (no byte changes)\n".into();
        }
        planned.push(PlannedWrite {
            disp: disp.clone(),
            resolved,
            orig_raw_bytes,
            old_lf,
            new_lf: cur,
            diff_preview,
            is_crlf,
            has_bom,
            is_mem,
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

    // Run memory Walk-Test sanity against the complete planned batch so sibling files
    // created together in one atomic batch never trigger false broken-link warnings.
    let planned_keys: HashSet<String> = planned
        .iter()
        .map(|pw| normalize_path_key(&pw.resolved))
        .collect();
    for pw in &mut planned {
        if pw.is_mem && detect_lang(&pw.resolved) == "md" {
            pw.sanity_warnings.extend(check_memory_file_sanity_with_planned(
                &pw.resolved,
                &pw.new_lf,
                &planned_keys,
            ));
        }
    }

    // Phase 2: Commit (or dry-run) + record tamper-safe, secret-safe undo snapshot
    let mut full_out = String::new();
    let mut committed = 0usize;
    let mut undo_records: Vec<(&PlannedWrite, Vec<u8>)> = Vec::new();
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
            undo_records.push((pw, bytes));
        }
        committed += 1;
        let prefix = if opts.dry_run { "[DRY RUN] " } else { "" };
        full_out.push_str(&format!("{prefix}{}\n", pw.summary_line));
        full_out.push_str(&pw.diff_preview);
        for w in &pw.sanity_warnings {
            full_out.push_str(&format!("  [SANITY WARN] {w}\n"));
        }
        full_out.push('\n');
    }
    if !opts.dry_run && !undo_records.is_empty() {
        let _ = save_undo_snapshot(cwd, &undo_records);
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
        record_event_if(
            cfg.stats_tracking,
            &StatEvent {
                ts: unix_now_secs(),
                tool: "apply_edits".into(),
                calls: 1,
                logical_ops: logical_ops.max(1) as u64,
                spilled_bytes: spilled_bytes as u64,
                ..Default::default()
            },
        );
    }

    ApplyEditsResult {
        ok: errors.is_empty() && verify_ok,
        text: format!("{inline}{footer}"),
    }
}
