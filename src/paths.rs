use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_MAX_FILE_BYTES: usize = 2 * 1024 * 1024; // 2 MB cap for outlines/search
pub const SPILL_TTL_SECS: u64 = 24 * 60 * 60;

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(p) = env::var("USERPROFILE") {
            if !p.trim().is_empty() {
                return PathBuf::from(p);
            }
        }
        if let (Ok(d), Ok(p)) = (env::var("HOMEDRIVE"), env::var("HOMEPATH")) {
            let combined = format!("{d}{p}");
            if !combined.trim().is_empty() {
                return PathBuf::from(combined);
            }
        }
    }
    if let Ok(h) = env::var("HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h);
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn gemini_home() -> PathBuf {
    if let Ok(v) = env::var("GEMINI_HOME") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    home_dir().join(".gemini")
}

pub fn global_memory_dir() -> PathBuf {
    if let Ok(v) = env::var("ANTIGRAVITY_MEMORY_HOME") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    gemini_home().join("memory")
}

pub fn plugin_install_dir() -> PathBuf {
    gemini_home()
        .join("config")
        .join("plugins")
        .join("agy-fast-mem")
}

pub fn cache_dir() -> PathBuf {
    gemini_home().join("cache").join("agy-fast-mem")
}

pub fn spills_dir() -> PathBuf {
    cache_dir().join("spills")
}

pub fn rollback_dir() -> PathBuf {
    cache_dir().join("rollback")
}

pub fn undo_dir() -> PathBuf {
    cache_dir().join("undo")
}

pub fn stats_log_path() -> PathBuf {
    cache_dir().join("stats.jsonl")
}

pub fn stats_base_path() -> PathBuf {
    cache_dir().join("stats-base.json")
}

pub fn strip_win_verbatim(s: &str) -> &str {
    s.strip_prefix(r"\\?\")
        .or_else(|| s.strip_prefix("//?/"))
        .unwrap_or(s)
}

pub fn normalize_path_key(p: &Path) -> String {
    let s = normalize_slashes(&p.to_string_lossy());
    let clean = strip_win_verbatim(&s);
    clean.trim_end_matches('/').to_lowercase()
}

/// Canonicalizes the deepest existing prefix of `path` and appends remaining lexical components,
/// stripping Windows verbatim prefixes consistently for reliable containment comparisons.
pub fn canonicalize_nearest(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut resolved = PathBuf::new();
    let mut all_existed = true;
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => resolved.push(p.as_os_str()),
            Component::RootDir => resolved.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(nm) => {
                resolved.push(nm);
                if all_existed {
                    if resolved.exists() {
                        if let Ok(c) = fs::canonicalize(&resolved) {
                            resolved = c;
                        }
                    } else {
                        all_existed = false;
                    }
                }
            }
        }
    }
    resolved
}

pub fn path_is_inside(candidate: &Path, root: &Path) -> bool {
    let cand_k = normalize_path_key(candidate);
    let root_k = normalize_path_key(root);
    if root_k.is_empty() {
        return false;
    }
    cand_k == root_k || cand_k.starts_with(&format!("{root_k}/"))
}

pub fn normalize_slashes_lower(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

pub fn normalize_slashes(p: &str) -> String {
    p.replace('\\', "/")
}

pub fn estimate_tokens(chars: usize) -> usize {
    chars.div_ceil(4)
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn is_binary_bytes(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(8192);
    bytes[..check_len].contains(&0)
}

pub fn read_clean(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    Some(stripped.replace("\r\n", "\n"))
}

pub enum SafeTextRead {
    Ok { text: String, byte_len: usize },
    TooLarge(u64),
    Binary,
    Err(String),
}

/// Reads a text file with strict size guard and NUL-byte binary detection (lossy UTF-8 fallback for read-only inspection).
pub fn read_text_safe(path: &Path, max_bytes: usize) -> SafeTextRead {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return SafeTextRead::Err(format!("{}: {e}", path.display())),
    };
    if meta.len() > max_bytes as u64 {
        return SafeTextRead::TooLarge(meta.len());
    }
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => return SafeTextRead::Err(format!("{}: {e}", path.display())),
    };
    if is_binary_bytes(&bytes) {
        return SafeTextRead::Binary;
    }
    let byte_len = bytes.len();
    let raw = String::from_utf8_lossy(&bytes);
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    SafeTextRead::Ok {
        text: stripped.replace("\r\n", "\n"),
        byte_len,
    }
}

pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let tmp = path.with_file_name(format!(".{file_name}.{nanos}.tmp"));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(path, bytes).map_err(|e| format!("Failed writing {}: {e}", path.display()))
}

pub fn atomic_write_str(path: &Path, content: &str) -> Result<(), String> {
    atomic_write_bytes(path, content.as_bytes())
}

/// Lazily prunes spill files older than 24h and writes an overflow spill file.
pub fn write_spill(tool_name: &str, full_text: &str) -> Option<PathBuf> {
    let dir = spills_dir();
    fs::create_dir_all(&dir).ok()?;
    let now = unix_now_secs();
    if let Ok(entries) = fs::read_dir(&dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            if let Ok(meta) = ent.metadata() {
                if let Ok(modified) = meta.modified() {
                    if let Ok(age) = SystemTime::now().duration_since(modified) {
                        if age.as_secs() > SPILL_TTL_SECS {
                            let _ = fs::remove_file(&p);
                        }
                    }
                }
            }
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let safe_tool: String = tool_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let path = dir.join(format!("{safe_tool}-{now}-{nanos}.txt"));
    fs::write(&path, full_text).ok()?;
    Some(path)
}

/// Enforces the strict UTF-8 byte inline cap, spilling overflow cleanly to disk.
/// Returns `(inline_text, spilled_bytes)`.
pub fn enforce_inline_cap(
    tool_name: &str,
    full_text: &str,
    max_bytes: usize,
    enable_spill: bool,
) -> (String, usize) {
    if full_text.len() <= max_bytes {
        return (full_text.to_string(), 0);
    }
    let spill_note = if enable_spill {
        match write_spill(tool_name, full_text) {
            Some(p) => format!(
                "\n... [truncated to <= {max_bytes}B; full output ({} B) saved: {} — inspect specific lines via read_file]",
                full_text.len(),
                p.display()
            ),
            None => format!(
                "\n... [truncated to <= {max_bytes}B from {} B]",
                full_text.len()
            ),
        }
    } else {
        format!(
            "\n... [truncated to <= {max_bytes}B from {} B]",
            full_text.len()
        )
    };

    let budget = max_bytes.saturating_sub(spill_note.len() + 8);
    let mut cut = budget.min(full_text.len());
    while cut > 0 && !full_text.is_char_boundary(cut) {
        cut -= 1;
    }
    let slice = &full_text[..cut];
    let safe_slice = match slice.rfind('\n') {
        Some(nl) if nl > budget / 2 => &slice[..nl],
        _ => slice,
    };
    let out = format!("{safe_slice}{spill_note}");
    let saved = full_text.len().saturating_sub(out.len());
    (out, saved)
}

pub fn find_project_memory_dir(start: &Path, require_index: bool) -> Option<PathBuf> {
    let mut cur = fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
    let home_lower = home_dir().to_string_lossy().to_lowercase();
    for _ in 0..6 {
        let cand = cur.join(".agents").join("memory");
        let ok = if require_index {
            cand.join("INDEX.md").is_file()
        } else {
            cand.is_dir()
        };
        if ok {
            return Some(cand);
        }
        if cur.join(".git").exists() {
            return None;
        }
        let parent = cur.parent()?.to_path_buf();
        if parent == cur || parent.to_string_lossy().to_lowercase() == home_lower {
            break;
        }
        cur = parent;
    }
    None
}

#[derive(Debug, Clone)]
pub struct MemoryFile {
    pub scope: String,
    pub rel_name: String,
    pub full_path: PathBuf,
}

fn push_subdir_md(dir: &Path, sub: &str, scope_label: &str, out: &mut Vec<MemoryFile>) {
    let sub_dir = dir.join(sub);
    let Ok(entries) = fs::read_dir(&sub_dir) else {
        return;
    };
    let mut names: Vec<_> = entries.flatten().collect();
    names.sort_by_key(|e| e.file_name());
    for ent in names {
        let full = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if full.is_file() && name.ends_with(".md") {
            out.push(MemoryFile {
                scope: format!("{scope_label}:{sub}"),
                rel_name: format!("{sub}/{name}"),
                full_path: full,
            });
        }
    }
}

pub fn list_md_files(dir: &Path, scope_label: &str) -> Vec<MemoryFile> {
    list_md_files_with_archive(dir, scope_label, false)
}

pub fn list_md_files_with_archive(
    dir: &Path,
    scope_label: &str,
    include_archive: bool,
) -> Vec<MemoryFile> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    let mut names: Vec<_> = entries.flatten().collect();
    names.sort_by_key(|e| e.file_name());
    for ent in names {
        let full = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if full.is_file() && name.ends_with(".md") {
            out.push(MemoryFile {
                scope: scope_label.to_string(),
                rel_name: name,
                full_path: full,
            });
        } else if full.is_dir() && name == "local" {
            push_subdir_md(dir, "local", scope_label, &mut out);
        } else if include_archive && full.is_dir() && name == "archive" {
            push_subdir_md(dir, "archive", scope_label, &mut out);
        }
    }
    out
}

pub fn resolve_memory_file(file_arg: &str, workspace: &Path) -> Option<MemoryFile> {
    let trimmed = file_arg.trim();
    if trimmed.is_empty() {
        return None;
    }

    let g_dir = global_memory_dir();
    let g_canon = canonicalize_nearest(&g_dir);
    let p_dir_opt = find_project_memory_dir(workspace, false);
    let p_canon_opt = p_dir_opt.as_deref().map(canonicalize_nearest);

    let direct = PathBuf::from(trimmed);
    if direct.is_file() {
        let is_md = direct
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"));
        if is_md {
            let direct_c = canonicalize_nearest(&direct);
            let in_global = path_is_inside(&direct_c, &g_canon);
            let in_proj = p_canon_opt
                .as_ref()
                .map(|pc| path_is_inside(&direct_c, pc))
                .unwrap_or(false);
            if in_global || in_proj {
                let rel = direct_c
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| trimmed.to_string());
                let scope = if in_global { "global" } else { "project" };
                return Some(MemoryFile {
                    scope: scope.to_string(),
                    rel_name: rel,
                    full_path: direct_c,
                });
            }
        }
        return None;
    }

    let mut candidates = vec![trimmed.to_string()];
    if !trimmed.to_lowercase().ends_with(".md") {
        candidates.push(format!("{trimmed}.md"));
    }

    let try_dir = |dir: &Path, dir_canon: &Path, scope: &str| -> Option<MemoryFile> {
        for cand in &candidates {
            let direct_fp = dir.join(cand);
            if direct_fp.is_file() {
                let fp_c = canonicalize_nearest(&direct_fp);
                if path_is_inside(&fp_c, dir_canon) {
                    return Some(MemoryFile {
                        scope: scope.to_string(),
                        rel_name: cand.replace('\\', "/"),
                        full_path: fp_c,
                    });
                }
            }
            for sub in ["local", "archive"] {
                let sub_fp = dir.join(sub).join(cand);
                if sub_fp.is_file() {
                    let fp_c = canonicalize_nearest(&sub_fp);
                    if path_is_inside(&fp_c, dir_canon) {
                        return Some(MemoryFile {
                            scope: format!("{scope}:{sub}"),
                            rel_name: format!("{sub}/{cand}"),
                            full_path: fp_c,
                        });
                    }
                }
            }
        }
        None
    };

    if let (Some(proj_dir), Some(proj_canon)) = (p_dir_opt.as_deref(), p_canon_opt.as_deref()) {
        if let Some(mf) = try_dir(proj_dir, proj_canon, "project") {
            return Some(mf);
        }
    }
    try_dir(&g_dir, &g_canon, "global")
}

pub fn extract_links_header(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in content.lines().take(15) {
        let trimmed = line
            .trim()
            .trim_start_matches(['>', '-', '*', '_'])
            .trim();
        let low = trimmed.to_lowercase();
        if !low.starts_with("links:") {
            continue;
        }
        let rest = &trimmed["links:".len()..];
        for raw_item in rest.split([',', ';']) {
            let item = raw_item
                .trim()
                .trim_matches(|c| matches!(c, '`' | '_' | '*' | ' ' | '\t'));
            if item.is_empty() {
                continue;
            }
            let target = if let (Some(lp), Some(rp)) = (item.find("]("), item.rfind(')')) {
                if rp > lp + 2 {
                    &item[lp + 2..rp]
                } else {
                    item
                }
            } else {
                item
            };
            let clean = target.trim().trim_matches(|c| matches!(c, '`' | '"' | '\''));
            if !clean.is_empty()
                && clean.to_lowercase().ends_with(".md")
                && !out
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(clean))
            {
                out.push(clean.to_string());
            }
        }
    }
    out
}

pub fn extract_iso_date(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    for i in 0..=bytes.len() - 10 {
        if bytes[i] == b'2'
            && bytes[i + 1] == b'0'
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
            && bytes[i + 4] == b'-'
            && bytes[i + 5].is_ascii_digit()
            && bytes[i + 6].is_ascii_digit()
            && bytes[i + 7] == b'-'
            && bytes[i + 8].is_ascii_digit()
            && bytes[i + 9].is_ascii_digit()
        {
            if !text.is_char_boundary(i) || !text.is_char_boundary(i + 10) {
                continue;
            }
            let slice = &text[i..i + 10];
            let m: u32 = slice[5..7].parse().ok()?;
            let d: u32 = slice[8..10].parse().ok()?;
            if (1..=12).contains(&m) && (1..=31).contains(&d) {
                return Some(slice);
            }
        }
    }
    None
}

pub fn today_iso() -> String {
    let days = (unix_now_secs() / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn days_since_iso(text: &str) -> Option<i64> {
    let slice = extract_iso_date(text)?;
    let y: i64 = slice[0..4].parse().ok()?;
    let m: u32 = slice[5..7].parse().ok()?;
    let d: u32 = slice[8..10].parse().ok()?;
    let target_days = days_from_civil(y, m, d);
    let now_days = (unix_now_secs() / 86_400) as i64;
    Some(now_days - target_days)
}

pub fn parse_duration_days(spec: &str) -> Option<i64> {
    let s = spec.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some(num) = s.strip_suffix('d') {
        return num.trim().parse::<i64>().ok().filter(|&n| n >= 0);
    }
    if let Some(num) = s.strip_suffix('w') {
        return num.trim().parse::<i64>().ok().filter(|&n| n >= 0).map(|n| n * 7);
    }
    if let Some(num) = s.strip_suffix('m') {
        return num.trim().parse::<i64>().ok().filter(|&n| n >= 0).map(|n| n * 30);
    }
    if let Some(num) = s.strip_suffix('y') {
        return num.trim().parse::<i64>().ok().filter(|&n| n >= 0).map(|n| n * 365);
    }
    s.parse::<i64>().ok().filter(|&n| n >= 0)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}
