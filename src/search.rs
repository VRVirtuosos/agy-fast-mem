use crate::config::{load_workspace_ignore_globs, Config};
use crate::memory;
use crate::outliners::{detect_lang, find_enclosing_symbol, outline_file, FileOutline};
use crate::paths::{
    canonicalize_nearest, enforce_inline_cap, find_project_memory_dir, global_memory_dir,
    list_md_files_with_archive, normalize_path_key, normalize_slashes, read_clean, read_text_safe,
    unix_now_secs, SafeTextRead, DEFAULT_MAX_FILE_BYTES,
};
use crate::stats::{record_event_if, StatEvent};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::UTF8;
use grep_searcher::SearcherBuilder;
use ignore::overrides::OverrideBuilder;
use ignore::WalkBuilder;
use rayon::prelude::*;
use regex::Regex;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MAX_WALK_FILES: usize = 50_000;
const MAX_REGEX_SIZE_BYTES: usize = 2 * 1024 * 1024;
const MAX_GLOB_PATTERN_CHARS: usize = 512;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    #[serde(rename = "type", default = "default_q_type")]
    pub qtype: String,
    #[serde(alias = "query", default)]
    pub pattern: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub file_type: Option<String>,
    #[serde(default)]
    pub case_sensitive: Option<bool>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub enclosing: Option<bool>,
    #[serde(default, alias = "context")]
    pub context_lines: Option<usize>,
    #[serde(
        default,
        alias = "excludeGlob",
        deserialize_with = "crate::paths::deserialize_opt_string_or_vec"
    )]
    pub exclude: Option<Vec<String>>,
    #[serde(default)]
    pub max_matches: Option<usize>,
    #[serde(default)]
    pub max_matches_per_file: Option<usize>,
    #[serde(default)]
    pub include_archive: Option<bool>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
}

fn default_q_type() -> String {
    "text".to_string()
}

fn matches_file_type(lang: &str, path: &Path, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    if f.is_empty() {
        return true;
    }
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match f.as_str() {
        "lsl" => lang == "lsl",
        "slua" | "luau" => matches!(lang, "slua" | "lua") || matches!(ext.as_str(), "slua" | "luau"),
        "lua" => matches!(lang, "lua" | "slua"),
        "ts" | "typescript" => lang == "ts",
        "js" | "javascript" => lang == "js",
        "rs" | "rust" => lang == "rs",
        "py" | "python" => lang == "py",
        "go" => lang == "go",
        "c" => lang == "c",
        "cpp" | "c++" => lang == "cpp",
        "cs" | "csharp" => lang == "cs",
        "java" => lang == "java",
        "kt" | "kotlin" => lang == "kt",
        "php" => lang == "php",
        "rb" | "ruby" => lang == "rb",
        "proto" | "protobuf" => lang == "proto",
        "html" | "vue" | "svelte" => lang == "html",
        "css" | "scss" => lang == "css",
        "sql" => lang == "sql",
        "sh" | "bash" => lang == "sh",
        "ps1" | "powershell" => lang == "ps1",
        "md" | "markdown" => lang == "md",
        "json" => lang == "json",
        "yaml" | "yml" => lang == "yaml",
        "toml" => lang == "toml",
        "docker" | "dockerfile" => lang == "dockerfile",
        "make" | "makefile" => lang == "makefile",
        "caddy" | "caddyfile" => lang == "caddy",
        "ini" | "conf" | "cfg" | "service" => lang == "ini",
        other => ext == other || lang == other,
    }
}

fn is_noisy_artifact(path: &Path) -> bool {
    let norm = normalize_slashes(&path.to_string_lossy()).to_lowercase();
    for skip in [
        "/.git/",
        "/node_modules/",
        "/target/",
        "/dist/",
        "/build/",
        "/coverage/",
        "/__pycache__/",
    ] {
        if norm.contains(skip) {
            return true;
        }
    }
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(
        fname.as_str(),
        "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "cargo.lock"
    ) || fname.ends_with(".min.js")
        || fname.ends_with(".min.css")
    {
        return true;
    }
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "avif"
            | "gif"
            | "ico"
            | "woff"
            | "woff2"
            | "ttf"
            | "pdf"
            | "zip"
            | "tar"
            | "gz"
            | "exe"
            | "dll"
            | "pdb"
            | "rlib"
            | "rmeta"
            | "o"
            | "obj"
            | "lib"
            | "so"
            | "dylib"
            | "db"
            | "sqlite"
            | "bin"
            | "pyc"
    ) {
        return true;
    }
    if ext == "jsonl" {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() > 256 * 1024 {
                return true;
            }
        }
    }
    false
}

fn is_skipped_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "node_modules"
            | "target"
            | "dist"
            | "build"
            | "coverage"
            | "__pycache__"
            | ".next"
            | ".nuxt"
            | ".venv"
            | "venv"
    )
}

fn rel_display(path: &Path, cwd: &Path) -> String {
    let rel = path.strip_prefix(cwd).unwrap_or(path);
    normalize_slashes(&rel.to_string_lossy())
}

#[derive(Debug, Clone)]
struct CandidateFile {
    path: PathBuf,
    disp: String,
    disp_low: String,
    lang: &'static str,
    len: u64,
}

/// Shared per-batch filesystem walk cache: walks each unique `search_root` ONCE across all
/// queries in a `batch_search` call (capped at 50,000 files to protect against accidental root scans).
struct WalkCache {
    workspace: PathBuf,
    custom_globs: Vec<String>,
    entries: HashMap<PathBuf, (Vec<CandidateFile>, bool)>,
}

impl WalkCache {
    fn new(workspace: &Path) -> Self {
        Self {
            workspace: workspace.to_path_buf(),
            custom_globs: load_workspace_ignore_globs(workspace),
            entries: HashMap::new(),
        }
    }

    fn get_or_walk(&mut self, root: &Path) -> &(Vec<CandidateFile>, bool) {
        if !self.entries.contains_key(root) {
            let mut files = Vec::new();
            let mut capped = false;
            if root.is_file() {
                let len = std::fs::metadata(root).map(|m| m.len()).unwrap_or(0);
                let disp = rel_display(root, &self.workspace);
                let disp_low = disp.to_lowercase();
                files.push(CandidateFile {
                    path: root.to_path_buf(),
                    disp,
                    disp_low,
                    lang: detect_lang(root),
                    len,
                });
            } else {
                let mut wb = WalkBuilder::new(root);
                wb.hidden(false)
                    .git_ignore(true)
                    .git_global(true)
                    .git_exclude(true);
                if !self.custom_globs.is_empty() {
                    let mut ob = OverrideBuilder::new(&self.workspace);
                    for g in &self.custom_globs {
                        let neg = if g.starts_with('!') {
                            g.clone()
                        } else {
                            format!("!{g}")
                        };
                        let _ = ob.add(&neg);
                    }
                    if let Ok(ov) = ob.build() {
                        wb.overrides(ov);
                    }
                }
                wb.filter_entry(|ent| {
                    if ent.depth() == 0 {
                        return true;
                    }
                    if ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        let nm = ent.file_name().to_string_lossy().to_lowercase();
                        return !is_skipped_dir_name(&nm);
                    }
                    true
                });

                for ent in wb.build().flatten() {
                    let p = ent.path();
                    if !p.is_file() || is_noisy_artifact(p) {
                        continue;
                    }
                    if files.len() >= MAX_WALK_FILES {
                        capped = true;
                        break;
                    }
                    let len = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    let disp = rel_display(p, &self.workspace);
                    let disp_low = disp.to_lowercase();
                    files.push(CandidateFile {
                        path: p.to_path_buf(),
                        disp,
                        disp_low,
                        lang: detect_lang(p),
                        len,
                    });
                }
            }
            self.entries.insert(root.to_path_buf(), (files, capped));
        }
        self.entries.get(root).unwrap()
    }
}

fn compile_glob_regex(raw_pat: &str) -> Option<Regex> {
    let norm = raw_pat
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    if norm.is_empty() || norm.chars().count() > MAX_GLOB_PATTERN_CHARS {
        return None;
    }
    let chars: Vec<char> = norm.chars().collect();
    let mut rx = String::from("(?i)^");
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            if chars.get(i + 2) == Some(&'/') {
                rx.push_str("(?:.*/)?");
                i += 3;
            } else {
                rx.push_str(".*");
                i += 2;
            }
            continue;
        }
        if chars[i] == '*' {
            rx.push_str("[^/]*");
            i += 1;
            continue;
        }
        if chars[i] == '?' {
            rx.push('.');
            i += 1;
            continue;
        }
        if chars[i] == '{' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '}') {
                let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let parts: Vec<String> = inner
                    .split(',')
                    .map(|p| regex::escape(p.trim()))
                    .filter(|p| !p.is_empty())
                    .collect();
                if !parts.is_empty() {
                    rx.push_str("(?:");
                    rx.push_str(&parts.join("|"));
                    rx.push(')');
                    i += rel_end + 2;
                    continue;
                }
            }
        }
        rx.push_str(&regex::escape(&chars[i].to_string()));
        i += 1;
    }
    rx.push('$');
    Regex::new(&rx).ok()
}

fn is_minified_filename(disp_low: &str) -> bool {
    disp_low.ends_with(".min.js")
        || disp_low.ends_with(".min.css")
        || disp_low.ends_with(".bundle.js")
        || disp_low.ends_with(".map")
}

/// UTF-8-safe, zero-OOM line clipper centered around the actual match when lines exceed `max_chars`.
fn clip_line_centered(line: &str, locator: Option<&Regex>, max_chars: usize) -> String {
    let trimmed = line.trim();
    if trimmed.len() <= max_chars {
        return trimmed.to_string();
    }
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let m_byte = locator.and_then(|re| re.find(trimmed)).map(|m| m.start());
    let Some(center_b) = m_byte else {
        let head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        return format!("{head}…");
    };

    // Bound byte window around `center_b` before walking chars (avoids O(1 MB) scan on huge blobs)
    let pad_bytes = max_chars * 4;
    let mut lo_b = center_b.saturating_sub(pad_bytes);
    while lo_b > 0 && !trimmed.is_char_boundary(lo_b) {
        lo_b -= 1;
    }
    let mut hi_b = (center_b + pad_bytes).min(trimmed.len());
    while hi_b < trimmed.len() && !trimmed.is_char_boundary(hi_b) {
        hi_b += 1;
    }
    let window = &trimmed[lo_b..hi_b];
    let rel_center_chars = window[..center_b.saturating_sub(lo_b)].chars().count();
    let win_chars: Vec<char> = window.chars().collect();
    let half = max_chars / 2;
    let start_c = rel_center_chars.saturating_sub(half);
    let end_c = (start_c + max_chars).min(win_chars.len());
    let actual_start = end_c.saturating_sub(max_chars);
    let body: String = win_chars[actual_start..end_c].iter().collect();
    let need_pre = lo_b > 0 || actual_start > 0;
    let need_suf = hi_b < trimmed.len() || end_c < win_chars.len();
    format!(
        "{}{body}{}",
        if need_pre { "…" } else { "" },
        if need_suf { "…" } else { "" }
    )
}

fn compile_exclude_regexes(excl: Option<&[String]>) -> Vec<Regex> {
    let mut out = Vec::new();
    let Some(items) = excl else {
        return out;
    };
    for raw in items {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                if let Some(re) = compile_glob_regex(trimmed) {
                    out.push(re);
                }
            }
        }
    }
    out
}

fn is_excluded(excl_res: &[Regex], disp_low: &str) -> bool {
    if excl_res.is_empty() {
        return false;
    }
    let fname = disp_low.rsplit('/').next().unwrap_or(disp_low);
    excl_res
        .iter()
        .any(|re| re.is_match(disp_low) || re.is_match(fname))
}

fn run_grep_query(
    q: &SearchQuery,
    cwd: &Path,
    walk_cache: &mut WalkCache,
    outline_cache: &mut HashMap<PathBuf, Option<FileOutline>>,
) -> String {
    let raw_pat = q.pattern.trim();
    if raw_pat.is_empty() {
        return "ERROR: empty pattern".into();
    }

    let eff_pat = if q.qtype.eq_ignore_ascii_case("symbol") {
        format!(r"\b{}\b", regex::escape(raw_pat))
    } else if q.qtype.eq_ignore_ascii_case("text") {
        regex::escape(raw_pat)
    } else {
        raw_pat.to_string()
    };

    let case_sensitive = q
        .case_sensitive
        .unwrap_or_else(|| raw_pat.chars().any(|c| c.is_uppercase()));

    let matcher = match RegexMatcherBuilder::new()
        .case_insensitive(!case_sensitive)
        .size_limit(MAX_REGEX_SIZE_BYTES)
        .dfa_size_limit(MAX_REGEX_SIZE_BYTES)
        .build(&eff_pat)
    {
        Ok(m) => m,
        Err(e) => return format!("ERROR: invalid regex `{raw_pat}`: {e}"),
    };

    let search_root = match q.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let p = PathBuf::from(sub);
            if p.is_absolute() { p } else { cwd.join(p) }
        }
        None => cwd.to_path_buf(),
    };
    if !search_root.exists() {
        return format!("ERROR: path not found: {}", search_root.display());
    }

    let mode = q.mode.as_deref().unwrap_or("content").to_lowercase();
    let max_matches = q.max_matches.unwrap_or(24).clamp(1, 200);
    let max_per_file = q.max_matches_per_file.unwrap_or(3).clamp(1, 50);
    let ctx_lines = q.context_lines.unwrap_or(0).min(3);
    let want_enclosing = q.enclosing.unwrap_or(false) || q.qtype.eq_ignore_ascii_case("symbol");
    let ft_filter = q.file_type.as_deref().unwrap_or("");
    let excl_res = compile_exclude_regexes(q.exclude.as_deref());

    let explicit_file = search_root.is_file();
    let locator_re = regex::RegexBuilder::new(&eff_pat)
        .case_insensitive(!case_sensitive)
        .size_limit(MAX_REGEX_SIZE_BYTES)
        .build()
        .ok();

    let (all_candidates, walk_capped) = walk_cache.get_or_walk(&search_root);
    let walk_capped = *walk_capped;
    let files_to_scan: Vec<&CandidateFile> = all_candidates
        .iter()
        .filter(|c| {
            c.len <= DEFAULT_MAX_FILE_BYTES as u64
                && (explicit_file || !is_minified_filename(&c.disp_low))
                && (ft_filter.is_empty() || matches_file_type(c.lang, &c.path, ft_filter))
                && !is_excluded(&excl_res, &c.disp_low)
        })
        .collect();

    let files_only = mode == "files_with_matches";
    let count_only = mode == "count";

    // Parallel in-process ripgrep with early-exit, minified-blob shield, & match-centered clipping!
    type FileHits = (PathBuf, String, usize, Vec<(usize, String)>);
    let mut per_file_hits: Vec<FileHits> = files_to_scan
        .par_iter()
        .filter_map(|cand| {
            let mut searcher = SearcherBuilder::new().line_number(true).build();
            let mut file_hit_count = 0usize;
            let mut kept_hits: Vec<(usize, String)> = Vec::new();
            let mut skipped_minified = false;
            let skip_blob_lang = !matches!(cand.lang, "md" | "json" | "toml" | "yaml");
            let _ = searcher.search_path(
                &matcher,
                &cand.path,
                UTF8(|lnum, line| {
                    if !explicit_file
                        && skip_blob_lang
                        && lnum == 1
                        && line.len() > 2000
                        && cand.len > 4096
                    {
                        skipped_minified = true;
                        return Ok(false);
                    }
                    file_hit_count += 1;
                    if files_only {
                        return Ok(false); // instant early-exit on 1st match!
                    }
                    if !count_only && kept_hits.len() < max_per_file {
                        let clipped = clip_line_centered(line, locator_re.as_ref(), 180);
                        kept_hits.push((lnum as usize, clipped));
                    }
                    Ok(true)
                }),
            );
            if skipped_minified || file_hit_count == 0 {
                None
            } else {
                Some((cand.path.clone(), cand.disp.clone(), file_hit_count, kept_hits))
            }
        })
        .collect();
    per_file_hits.sort_by(|a, b| a.1.cmp(&b.1));

    let mut lines_out: Vec<String> = Vec::new();
    let mut file_counts: Vec<(String, usize)> = Vec::new();
    let mut total_hits = 0usize;
    let mut omitted_hits = 0usize;

    for (fp, disp, file_hit_count, kept_hits) in per_file_hits {
        total_hits += file_hit_count;
        file_counts.push((disp.clone(), file_hit_count));

        if files_only || count_only {
            continue;
        }

        let fo_opt = if want_enclosing {
            outline_cache
                .entry(fp.clone())
                .or_insert_with(|| outline_file(&fp, &disp).ok())
                .as_ref()
        } else {
            None
        };

        let ctx_src: Option<Vec<String>> = if ctx_lines > 0 && lines_out.len() < max_matches {
            match read_text_safe(&fp, DEFAULT_MAX_FILE_BYTES) {
                SafeTextRead::Ok { text, .. } => {
                    Some(text.lines().map(|l| l.to_string()).collect())
                }
                _ => None,
            }
        } else {
            None
        };

        omitted_hits += file_hit_count.saturating_sub(kept_hits.len());

        for (lnum, text) in &kept_hits {
            if lines_out.len() >= max_matches {
                omitted_hits += 1;
                continue;
            }
            let enc_tag = fo_opt
                .and_then(|fo| find_enclosing_symbol(&fo.symbols, *lnum))
                .map(|s| format!(" [in {}]", s.name))
                .unwrap_or_default();
            let snippet = text.as_str();
            if let Some(ref flines) = ctx_src {
                let start_ctx = lnum.saturating_sub(ctx_lines).max(1);
                let end_ctx = (lnum + ctx_lines).min(flines.len());
                for ln in start_ctx..*lnum {
                    let csnip: String = flines[ln - 1].trim().chars().take(160).collect();
                    lines_out.push(format!("  {disp}:{ln} - {csnip}"));
                }
                lines_out.push(format!("  {disp}:{lnum}{enc_tag} | {snippet}"));
                for ln in (*lnum + 1)..=end_ctx {
                    let csnip: String = flines[ln - 1].trim().chars().take(160).collect();
                    lines_out.push(format!("  {disp}:{ln} - {csnip}"));
                }
            } else {
                lines_out.push(format!("  {disp}:{lnum}{enc_tag} | {snippet}"));
            }
        }
    }

    let cap_note = if walk_capped {
        format!("\n  [WARN: walk capped at {MAX_WALK_FILES} files — narrow cwd or path]")
    } else {
        String::new()
    };

    if total_hits == 0 {
        return format!("  (no matches){cap_note}");
    }

    if files_only {
        let shown: Vec<String> = file_counts
            .iter()
            .take(max_matches)
            .map(|(f, _)| format!("  {f}"))
            .collect();
        return format!(
            "  {} matching file(s):\n{}{cap_note}",
            file_counts.len(),
            shown.join("\n")
        );
    }
    if count_only {
        let shown: Vec<String> = file_counts
            .iter()
            .take(max_matches)
            .map(|(f, c)| format!("  {f}: {c}"))
            .collect();
        return format!(
            "  {total_hits} match(es) across {} file(s):\n{}{cap_note}",
            file_counts.len(),
            shown.join("\n")
        );
    }

    let mut out = lines_out.join("\n");
    if omitted_hits > 0 {
        out.push_str(&format!(
            "\n  ... ({omitted_hits} additional match(es) omitted across {} file(s))",
            file_counts.len()
        ));
    }
    out.push_str(&cap_note);
    out
}

fn run_glob_or_fuzzy(q: &SearchQuery, cwd: &Path, walk_cache: &mut WalkCache) -> String {
    let pat = q.pattern.trim().replace('\\', "/").to_lowercase();
    if pat.is_empty() {
        return "ERROR: empty pattern".into();
    }
    let max_m = q.max_matches.unwrap_or(30).clamp(1, 200);
    let is_glob = q.qtype.eq_ignore_ascii_case("glob");
    let has_slash = pat.contains('/');
    let glob_re = if is_glob {
        compile_glob_regex(&pat)
    } else {
        None
    };
    let excl_res = compile_exclude_regexes(q.exclude.as_deref());

    let search_root = match q.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let p = PathBuf::from(sub);
            if p.is_absolute() { p } else { cwd.join(p) }
        }
        None => cwd.to_path_buf(),
    };
    if !search_root.exists() {
        return format!("ERROR: path not found: {}", search_root.display());
    }

    let (candidates, walk_capped) = walk_cache.get_or_walk(&search_root);
    let walk_capped = *walk_capped;
    let mut scored: Vec<(usize, String)> = Vec::new();
    for cand in candidates {
        if is_excluded(&excl_res, &cand.disp_low) {
            continue;
        }
        let low = &cand.disp_low;
        let sub_low = rel_display(&cand.path, &search_root).to_lowercase();
        if is_glob {
            let hit = glob_re
                .as_ref()
                .map(|r| {
                    r.is_match(low)
                        || r.is_match(&sub_low)
                        || (!has_slash && r.is_match(low.rsplit('/').next().unwrap_or(low)))
                })
                .unwrap_or_else(|| low.contains(&pat));
            if hit {
                scored.push((0, cand.disp.clone()));
            }
        } else {
            let fname = low.rsplit('/').next().unwrap_or(low);
            if fname == pat {
                scored.push((0, cand.disp.clone()));
            } else if fname.contains(&pat) {
                scored.push((1, cand.disp.clone()));
            } else if low.contains(&pat) {
                scored.push((2, cand.disp.clone()));
            } else {
                let mut pi = pat.chars().peekable();
                for ch in low.chars() {
                    if pi.peek() == Some(&ch) {
                        pi.next();
                    }
                }
                if pi.peek().is_none() {
                    scored.push((3, cand.disp.clone()));
                }
            }
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let cap_note = if walk_capped {
        format!("\n  [WARN: walk capped at {MAX_WALK_FILES} files]")
    } else {
        String::new()
    };
    if scored.is_empty() {
        return format!("  (no matching files){cap_note}");
    }
    let shown: Vec<String> = scored
        .iter()
        .take(max_m)
        .map(|(_, f)| format!("  {f}"))
        .collect();
    let extra = if scored.len() > max_m {
        format!("\n  ... ({} more file(s))", scored.len() - max_m)
    } else {
        String::new()
    };
    format!("{}{extra}{cap_note}", shown.join("\n"))
}

fn is_generic_related_stem(stem_low: &str) -> bool {
    stem_low.len() < 4
        || matches!(
            stem_low,
            "index"
                | "main"
                | "mod"
                | "lib"
                | "app"
                | "init"
                | "__init__"
                | "utils"
                | "helpers"
                | "types"
                | "config"
                | "test"
                | "tests"
                | "readme"
        )
}

fn contains_token_boundary(haystack_low: &str, needle_low: &str) -> bool {
    if needle_low.is_empty() {
        return false;
    }
    let bytes = haystack_low.as_bytes();
    let nlen = needle_low.len();
    let mut pos = 0usize;
    while let Some(idx) = haystack_low[pos..].find(needle_low) {
        let abs = pos + idx;
        let before_ok = abs == 0
            || !(bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        let after_idx = abs + nlen;
        let after_ok = after_idx >= bytes.len()
            || !(bytes[after_idx].is_ascii_alphanumeric() || bytes[after_idx] == b'_');
        if before_ok && after_ok {
            return true;
        }
        pos = abs + 1;
    }
    false
}

/// Cross-domain memory impact & backlink lookup for `batch_search(type:"related")`.
fn find_related_memory_hits(
    target_p: &Path,
    target_disp: &str,
    stem: &str,
    lsl_consts: &HashSet<String>,
    cwd: &Path,
    include_archive: bool,
) -> Vec<String> {
    let norm_disp = normalize_slashes(target_disp)
        .trim_start_matches("./")
        .to_lowercase();
    let fname_low = target_p
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let stem_low = stem.to_lowercase();
    let generic_stem = is_generic_related_stem(&stem_low);
    let target_key = normalize_path_key(&canonicalize_nearest(target_p));

    // For generic stems (e.g. `src/index.js` or `outliners/mod.rs`), match parent/file suffix
    let parent_fname_low = {
        let segs: Vec<&str> = norm_disp.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 2 {
            format!("{}/{}", segs[segs.len() - 2], segs[segs.len() - 1])
        } else {
            norm_disp.clone()
        }
    };
    let top_lsl_consts: Vec<String> = {
        let mut v: Vec<String> = lsl_consts.iter().cloned().collect();
        v.sort();
        v.into_iter().take(3).collect()
    };

    let mut mem_files = Vec::new();
    if let Some(proj_dir) = find_project_memory_dir(cwd, false) {
        mem_files.extend(list_md_files_with_archive(&proj_dir, "project", include_archive));
    }
    mem_files.extend(list_md_files_with_archive(
        &global_memory_dir(),
        "global",
        include_archive,
    ));

    let mut hits: Vec<String> = Vec::new();
    for mf in mem_files {
        if mf.rel_name.eq_ignore_ascii_case("INDEX.md") {
            continue;
        }
        let mf_key = normalize_path_key(&canonicalize_nearest(&mf.full_path));
        if mf_key == target_key {
            continue; // never self-match when targeting a memory file!
        }
        let Some(text) = read_clean(&mf.full_path) else {
            continue;
        };
        let mut cur_heading = "(top)".to_string();
        for (li, raw_line) in text.lines().enumerate() {
            let trimmed = raw_line.trim();
            if let Some(h) = trimmed
                .strip_prefix("### ")
                .or_else(|| trimmed.strip_prefix("## "))
                .or_else(|| trimmed.strip_prefix("# "))
            {
                cur_heading = h.trim().to_string();
            }
            if trimmed.is_empty() {
                continue;
            }
            let low = trimmed.to_lowercase();
            let matched = if generic_stem {
                (!norm_disp.is_empty() && low.contains(&norm_disp))
                    || (parent_fname_low.contains('/') && low.contains(&parent_fname_low))
            } else {
                (!norm_disp.is_empty() && low.contains(&norm_disp))
                    || (!fname_low.is_empty() && contains_token_boundary(&low, &fname_low))
                    || contains_token_boundary(&low, &stem_low)
                    || top_lsl_consts
                        .iter()
                        .any(|c| raw_line.contains(c.as_str()))
            };
            if matched {
                let snip: String = trimmed
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(120)
                    .collect();
                hits.push(format!(
                    "{}:{}:L{} | {} — {}",
                    mf.scope,
                    mf.rel_name,
                    li + 1,
                    cur_heading,
                    snip
                ));
                break; // 1 best line per memory file to stay concise
            }
        }
        if hits.len() >= 5 {
            break;
        }
    }
    hits
}

fn run_related_query(q: &SearchQuery, cwd: &Path, walk_cache: &mut WalkCache) -> (String, bool) {
    let target_raw = q.pattern.trim();
    if target_raw.is_empty() {
        return ("ERROR: related query requires a file path in `pattern`".into(), false);
    }
    let clean_target = normalize_slashes(target_raw)
        .trim_start_matches("./")
        .to_string();
    let target_p = {
        let p = PathBuf::from(&clean_target);
        if p.is_absolute() { p } else { cwd.join(p) }
    };
    let stem = target_p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| clean_target.clone());
    let lang = detect_lang(&target_p);
    let is_mem_target = lang == "md"
        && (clean_target.to_lowercase().contains(".agents/memory/")
            || clean_target.to_lowercase().contains(".gemini/memory/"));

    let mut importers: Vec<String> = Vec::new();
    let mut tests: Vec<String> = Vec::new();
    let mut lsl_peers: Vec<String> = Vec::new();

    let mut lsl_consts: HashSet<String> = HashSet::new();
    if lang == "lsl" {
        if let SafeTextRead::Ok { text, .. } = read_text_safe(&target_p, DEFAULT_MAX_FILE_BYTES) {
            if let Ok(re) = Regex::new(r"\b(?:integer|string)\s+([A-Z][A-Z0-9_]{5,})\b") {
                for cap in re.captures_iter(&text) {
                    lsl_consts.insert(cap[1].to_string());
                }
            }
        }
    }

    let import_re = Regex::new(&format!(
        r#"(?i)(?:import|require|from|include|use|mod|using)\b[^\n]*\b{}\b"#,
        regex::escape(&stem)
    ))
    .ok();
    let stem_low = stem.to_lowercase();
    let target_disp = rel_display(&target_p, cwd);

    let (candidates, _) = walk_cache.get_or_walk(cwd);
    let per_file: Vec<(Option<String>, Option<String>, Option<String>)> = candidates
        .par_iter()
        .filter(|c| c.disp != target_disp)
        .map(|cand| {
            let low = &cand.disp_low;
            if (low.contains("test") || low.contains("spec")) && low.contains(&stem_low) {
                return (None, Some(cand.disp.clone()), None);
            }
            if lang == "lsl" && cand.lang == "lsl" && !lsl_consts.is_empty() {
                if let SafeTextRead::Ok { text, .. } =
                    read_text_safe(&cand.path, DEFAULT_MAX_FILE_BYTES)
                {
                    let shared: Vec<&String> = lsl_consts
                        .iter()
                        .filter(|c| text.contains(c.as_str()))
                        .take(3)
                        .collect();
                    if !shared.is_empty() {
                        let names: Vec<&str> = shared.iter().map(|s| s.as_str()).collect();
                        return (
                            None,
                            None,
                            Some(format!("{} (shared: {})", cand.disp, names.join(", "))),
                        );
                    }
                }
            } else if let Some(ref re) = import_re {
                if matches!(
                    cand.lang,
                    "js" | "ts" | "rs" | "py" | "go" | "c" | "cpp" | "cs" | "java" | "kt" | "php" | "rb"
                ) {
                    if let SafeTextRead::Ok { text, .. } = read_text_safe(&cand.path, 512 * 1024) {
                        if re.is_match(&text) {
                            return (Some(cand.disp.clone()), None, None);
                        }
                    }
                }
            }
            (None, None, None)
        })
        .collect();

    for (imp, tst, peer) in per_file {
        if let Some(i) = imp {
            importers.push(i);
        }
        if let Some(t) = tst {
            tests.push(t);
        }
        if let Some(l) = peer {
            lsl_peers.push(l);
        }
    }

    let mem_hits = find_related_memory_hits(
        &target_p,
        &target_disp,
        &stem,
        &lsl_consts,
        cwd,
        q.include_archive.unwrap_or(false),
    );
    let has_mem_hits = !mem_hits.is_empty();

    let mut sections = Vec::new();
    if !importers.is_empty() {
        importers.sort();
        sections.push(format!(
            "  Importers ({}): {}",
            importers.len(),
            importers.into_iter().take(12).collect::<Vec<_>>().join(", ")
        ));
    }
    if !tests.is_empty() {
        tests.sort();
        sections.push(format!(
            "  Tests ({}): {}",
            tests.len(),
            tests.into_iter().take(8).collect::<Vec<_>>().join(", ")
        ));
    }
    if !lsl_peers.is_empty() {
        lsl_peers.sort();
        sections.push(format!(
            "  LSL sibling scripts ({}):\n    {}",
            lsl_peers.len(),
            lsl_peers.into_iter().take(10).collect::<Vec<_>>().join("\n    ")
        ));
    }
    if !mem_hits.is_empty() {
        let lbl = if is_mem_target {
            "Memory backlinks"
        } else {
            "Memory notes & gotchas"
        };
        sections.push(format!(
            "  {lbl} ({}):\n    {}",
            mem_hits.len(),
            mem_hits.join("\n    ")
        ));
    }
    if sections.is_empty() {
        (
            "  (no related importers, tests, LSL siblings, or memory notes found)".into(),
            false,
        )
    } else {
        (sections.join("\n"), has_mem_hits)
    }
}

fn validate_readonly_git_args(sub: &str, rest: &[String]) -> Result<(), String> {
    // Block output-writing, external-file-reading, and external-command flags across all subcommands.
    // Note: `--git-dir` (without `=`) is allowed strictly on `rev-parse` (`git rev-parse --git-dir`).
    for arg in rest {
        let low = arg.to_lowercase();
        let blocked_global = low == "--output"
            || low.starts_with("--output=")
            || low == "--ext-diff"
            || low == "--textconv"
            || low == "--no-index"
            || low == "--contents"
            || low.starts_with("--contents=")
            || low == "--ignore-revs-file"
            || low.starts_with("--ignore-revs-file=")
            || low == "--exclude-from"
            || low.starts_with("--exclude-from=")
            || low == "--orderfile"
            || low.starts_with("--orderfile=")
            || arg == "-O"
            || arg.starts_with("-O")
            || low == "-c"
            || low.starts_with("--exec=")
            || low.starts_with("--git-dir=")
            || low.starts_with("--work-tree=")
            || (low == "--work-tree" && sub != "rev-parse")
            || (low == "--git-dir" && sub != "rev-parse");
        if blocked_global {
            return Err(format!("ERROR: git flag `{arg}` is blocked in read-only mode"));
        }
    }

    if sub == "branch" {
        let mut allow_next_val = false;
        let mut list_mode = false;
        for arg in rest {
            if allow_next_val {
                allow_next_val = false;
                continue;
            }
            if !arg.starts_with('-') {
                if !list_mode {
                    return Err(format!(
                        "ERROR: `git branch {arg}` blocked (pass `--list` to filter branches read-only)"
                    ));
                }
                continue;
            }
            // IMPORTANT: `-l` on `git branch` is `--create-reflog` (mutating!), NOT `--list`!
            let ok = matches!(
                arg.as_str(),
                "-a" | "--all"
                    | "-r"
                    | "--remotes"
                    | "-v"
                    | "-vv"
                    | "--verbose"
                    | "--list"
                    | "--show-current"
                    | "--no-color"
                    | "--color"
                    | "--merged"
                    | "--no-merged"
                    | "--contains"
                    | "--no-contains"
                    | "--points-at"
            ) || arg.starts_with("--sort=")
                || arg.starts_with("--format=")
                || arg.starts_with("--abbrev")
                || arg.starts_with("--color=")
                || arg.starts_with("--contains=")
                || arg.starts_with("--no-contains=")
                || arg.starts_with("--merged=")
                || arg.starts_with("--no-merged=")
                || arg.starts_with("--points-at=");
            if !ok {
                return Err(format!(
                    "ERROR: mutating or disallowed `git branch` flag `{arg}` blocked in read-only mode"
                ));
            }
            if arg == "--list" {
                list_mode = true;
            }
            if matches!(
                arg.as_str(),
                "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at"
            ) {
                allow_next_val = true;
            }
        }
    } else if sub == "tag" {
        let mut allow_next_val = false;
        let mut list_mode = false;
        for arg in rest {
            if allow_next_val {
                allow_next_val = false;
                continue;
            }
            if !arg.starts_with('-') {
                if !list_mode {
                    return Err(format!(
                        "ERROR: `git tag {arg}` blocked (pass `-l` / `--list` to list tags read-only)"
                    ));
                }
                continue;
            }
            let ok = matches!(
                arg.as_str(),
                "-l" | "--list"
                    | "-n"
                    | "--no-color"
                    | "--color"
                    | "--merged"
                    | "--no-merged"
                    | "--contains"
                    | "--no-contains"
                    | "--points-at"
            ) || arg.starts_with("-n")
                || arg.starts_with("--sort=")
                || arg.starts_with("--format=")
                || arg.starts_with("--color=")
                || arg.starts_with("--contains=")
                || arg.starts_with("--no-contains=")
                || arg.starts_with("--merged=")
                || arg.starts_with("--no-merged=")
                || arg.starts_with("--points-at=");
            if !ok {
                return Err(format!(
                    "ERROR: mutating or disallowed `git tag` flag `{arg}` blocked in read-only mode"
                ));
            }
            if matches!(arg.as_str(), "-l" | "--list") {
                list_mode = true;
            }
            if matches!(
                arg.as_str(),
                "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at"
            ) {
                allow_next_val = true;
            }
        }
    }

    Ok(())
}

fn run_git_query(q: &SearchQuery, cwd: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !q.pattern.trim().is_empty() {
        parts.extend(q.pattern.split_whitespace().map(String::from));
    }
    if let Some(ref extra) = q.args {
        parts.extend(extra.iter().cloned());
    }
    let Some(sub) = parts.first().map(|s| s.to_lowercase()) else {
        return "ERROR: git query requires a read-only subcommand (status|diff|log|show|branch|tag|blame|rev-parse|ls-files)".into();
    };
    if !matches!(
        sub.as_str(),
        "status" | "diff" | "log" | "show" | "branch" | "tag" | "blame" | "rev-parse" | "ls-files"
    ) {
        return format!("ERROR: git subcommand `{sub}` is not in the read-only allowlist");
    }
    if let Err(msg) = validate_readonly_git_args(&sub, &parts[1..]) {
        return msg;
    }
    let out = Command::new("git")
        .arg("--no-pager")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "diff.external=",
            "-c",
            "diff.textconv=",
            "-c",
            "core.hooksPath=",
        ])
        .args(&parts)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match out {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            let stderr = String::from_utf8_lossy(&o.stderr);
            if o.status.success() {
                if stdout.trim().is_empty() {
                    "  (empty git output)".into()
                } else {
                    stdout.trim_end().to_string()
                }
            } else {
                format!("ERROR (git exit {:?}): {}", o.status.code(), stderr.trim())
            }
        }
        Err(e) => format!("ERROR running git: {e}"),
    }
}

fn run_memory_query(q: &SearchQuery, cwd: &Path) -> String {
    let scope = q.scope.as_deref().unwrap_or("all");
    let limit = q.max_matches.unwrap_or(6).clamp(1, 20);
    let include_archive = q.include_archive.unwrap_or(false);
    let outcome = memory::run_search(&q.pattern, cwd, scope, limit, false, include_archive, None);
    if outcome.hits.is_empty() {
        return "  (no memory matches)".into();
    }
    outcome
        .hits
        .iter()
        .map(|h| {
            format!(
                "  [{:.1}] ({}) {}:{}-{} | {} — {}",
                h.score, h.scope, h.file, h.line, h.end_line, h.heading, h.snippet
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct BatchSearchResult {
    pub text: String,
}

pub fn run_batch_search(
    cwd: &Path,
    queries: &[SearchQuery],
    max_bytes_override: Option<usize>,
) -> BatchSearchResult {
    run_batch_search_with_stats(cwd, queries, max_bytes_override, true)
}

pub fn run_batch_search_with_stats(
    cwd: &Path,
    queries: &[SearchQuery],
    max_bytes_override: Option<usize>,
    record_stats: bool,
) -> BatchSearchResult {
    let cfg = Config::load_for_workspace(cwd);
    let max_bytes = max_bytes_override
        .unwrap_or(cfg.max_output_bytes)
        .clamp(1000, 32_000);
    let capped: Vec<&SearchQuery> = queries.iter().take(20).collect();

    let mut walk_cache = WalkCache::new(cwd);
    let mut outline_cache: HashMap<PathBuf, Option<FileOutline>> = HashMap::new();
    let mut full_out = String::new();
    let mut has_code = false;
    let mut has_mem = false;
    let mut rg_avoided = 0u64;

    for (idx, q) in capped.iter().enumerate() {
        let qt = q.qtype.to_lowercase();
        let header = format!(
            "=== Q{} [{}] `{}` ===\n",
            idx + 1,
            qt,
            q.pattern.chars().take(60).collect::<String>()
        );
        full_out.push_str(&header);

        let body = match qt.as_str() {
            "text" | "regex" | "symbol" => {
                has_code = true;
                rg_avoided += 1;
                run_grep_query(q, cwd, &mut walk_cache, &mut outline_cache)
            }
            "glob" | "fuzzy" => {
                has_code = true;
                run_glob_or_fuzzy(q, cwd, &mut walk_cache)
            }
            "related" => {
                has_code = true;
                rg_avoided += 1;
                let (txt, rel_mem) = run_related_query(q, cwd, &mut walk_cache);
                if rel_mem {
                    has_mem = true;
                }
                txt
            }
            "git" => {
                has_code = true;
                run_git_query(q, cwd)
            }
            "memory" => {
                has_mem = true;
                run_memory_query(q, cwd)
            }
            other => format!("ERROR: unknown query type `{other}`"),
        };
        full_out.push_str(&body);
        full_out.push_str("\n\n");
    }

    let cross_domain = u64::from(has_code && has_mem);
    let (inline, spilled_bytes) =
        enforce_inline_cap("batch_search", &full_out, max_bytes, cfg.enable_spill);

    let reviews_saved = capped.len().saturating_sub(1);
    let cross_note = if cross_domain > 0 {
        " | cross-domain code+memory"
    } else {
        ""
    };
    let footer = format!(
        "[Stats: {} quer(ies) in 1 call | {} cloud check(s) avoided | {} rg spawn(s) avoided{}]",
        capped.len(),
        reviews_saved,
        rg_avoided,
        cross_note
    );

    if record_stats {
        record_event_if(
            cfg.stats_tracking,
            &StatEvent {
                ts: unix_now_secs(),
                tool: "batch_search".into(),
                calls: 1,
                logical_ops: capped.len().max(1) as u64,
                spilled_bytes: spilled_bytes as u64,
                cross_domain_batches: cross_domain,
                rg_spawns_avoided: rg_avoided,
                ..Default::default()
            },
        );
    }

    BatchSearchResult {
        text: format!("{inline}{footer}"),
    }
}
