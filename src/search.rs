use crate::config::{load_workspace_ignore_globs, Config};
use crate::memory;
use crate::outliners::{detect_lang, find_enclosing_symbol, outline_file, FileOutline};
use crate::paths::{
    enforce_inline_cap, normalize_slashes, read_text_safe, unix_now_secs, SafeTextRead,
    DEFAULT_MAX_FILE_BYTES,
};
use crate::stats::{record_event, StatEvent};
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

fn matches_file_type(path: &Path, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    if f.is_empty() {
        return true;
    }
    let lang = detect_lang(path);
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

fn build_walker(root: &Path, workspace: &Path) -> ignore::Walk {
    let mut wb = WalkBuilder::new(root);
    wb.hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true);
    let custom_globs = load_workspace_ignore_globs(workspace);
    if !custom_globs.is_empty() {
        let mut ob = OverrideBuilder::new(workspace);
        for g in custom_globs {
            let neg = if g.starts_with('!') {
                g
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
    wb.build()
}

fn rel_display(path: &Path, cwd: &Path) -> String {
    let rel = path.strip_prefix(cwd).unwrap_or(path);
    normalize_slashes(&rel.to_string_lossy())
}

fn run_grep_query(
    q: &SearchQuery,
    cwd: &Path,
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

    let case_sensitive = q.case_sensitive.unwrap_or_else(|| {
        // Smart-case by default: uppercase in pattern -> case-sensitive
        raw_pat.chars().any(|c| c.is_uppercase())
    });

    let matcher = match RegexMatcherBuilder::new()
        .case_insensitive(!case_sensitive)
        .build(&eff_pat)
    {
        Ok(m) => m,
        Err(e) => return format!("ERROR: invalid regex `{raw_pat}`: {e}"),
    };

    let search_root = match q.path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let p = PathBuf::from(sub);
            if p.is_absolute() {
                p
            } else {
                cwd.join(p)
            }
        }
        None => cwd.to_path_buf(),
    };

    let mode = q.mode.as_deref().unwrap_or("content").to_lowercase();
    let max_matches = q.max_matches.unwrap_or(24).clamp(1, 200);
    let max_per_file = q.max_matches_per_file.unwrap_or(3).clamp(1, 50);
    let want_enclosing = q.enclosing.unwrap_or(false) || q.qtype.eq_ignore_ascii_case("symbol");
    let ft_filter = q.file_type.as_deref().unwrap_or("");

    let mut lines_out: Vec<String> = Vec::new();
    let mut file_counts: Vec<(String, usize)> = Vec::new();
    let mut total_hits = 0usize;
    let mut omitted_hits = 0usize;

    let files_to_scan: Vec<PathBuf> = if search_root.is_file() {
        vec![search_root]
    } else {
        build_walker(&search_root, cwd)
            .flatten()
            .filter_map(|ent| {
                let p = ent.path();
                if !p.is_file() || is_noisy_artifact(p) {
                    return None;
                }
                if !ft_filter.is_empty() && !matches_file_type(p, ft_filter) {
                    return None;
                }
                if let Ok(m) = std::fs::metadata(p) {
                    if m.len() > DEFAULT_MAX_FILE_BYTES as u64 {
                        return None;
                    }
                }
                Some(p.to_path_buf())
            })
            .collect()
    };

    // Parallel in-process ripgrep across all candidate files via rayon!
    type FileHits = (PathBuf, String, Vec<(usize, String)>);
    let mut per_file_hits: Vec<FileHits> = files_to_scan
        .par_iter()
        .filter_map(|fp| {
            let mut searcher = SearcherBuilder::new().line_number(true).build();
            let mut hits_in_file: Vec<(usize, String)> = Vec::new();
            let _ = searcher.search_path(
                &matcher,
                fp,
                UTF8(|lnum, line| {
                    hits_in_file.push((lnum as usize, line.trim_end().to_string()));
                    Ok(true)
                }),
            );
            if hits_in_file.is_empty() {
                None
            } else {
                Some((fp.clone(), rel_display(fp, cwd), hits_in_file))
            }
        })
        .collect();
    per_file_hits.sort_by(|a, b| a.1.cmp(&b.1));

    for (fp, disp, hits_in_file) in per_file_hits {
        total_hits += hits_in_file.len();
        file_counts.push((disp.clone(), hits_in_file.len()));

        if mode == "files_with_matches" || mode == "count" {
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

        for (i, (lnum, text)) in hits_in_file.iter().enumerate() {
            if i >= max_per_file {
                omitted_hits += hits_in_file.len() - i;
                break;
            }
            if lines_out.len() >= max_matches {
                omitted_hits += 1;
                continue;
            }
            let enc_tag = fo_opt
                .and_then(|fo| find_enclosing_symbol(&fo.symbols, *lnum))
                .map(|s| format!(" [in {}]", s.name))
                .unwrap_or_default();
            let snippet: String = text.trim().chars().take(130).collect();
            lines_out.push(format!("  {disp}:{lnum}{enc_tag} | {snippet}"));
        }
    }

    if total_hits == 0 {
        return "  (no matches)".into();
    }

    if mode == "files_with_matches" {
        let shown: Vec<String> = file_counts
            .iter()
            .take(max_matches)
            .map(|(f, _)| format!("  {f}"))
            .collect();
        return format!(
            "  {} matching file(s):\n{}",
            file_counts.len(),
            shown.join("\n")
        );
    }
    if mode == "count" {
        let shown: Vec<String> = file_counts
            .iter()
            .take(max_matches)
            .map(|(f, c)| format!("  {f}: {c}"))
            .collect();
        return format!(
            "  {total_hits} match(es) across {} file(s):\n{}",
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
    out
}

fn compile_glob_regex(raw_pat: &str) -> Option<Regex> {
    let norm = raw_pat
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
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

fn run_glob_or_fuzzy(q: &SearchQuery, cwd: &Path) -> String {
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

    let mut scored: Vec<(usize, String)> = Vec::new();
    for ent in build_walker(&search_root, cwd).flatten() {
        let p = ent.path();
        if !p.is_file() || is_noisy_artifact(p) {
            continue;
        }
        let disp = rel_display(p, cwd);
        let low = disp.to_lowercase();
        let sub_low = rel_display(p, &search_root).to_lowercase();
        if is_glob {
            let hit = glob_re
                .as_ref()
                .map(|r| {
                    r.is_match(&low)
                        || r.is_match(&sub_low)
                        || (!has_slash && r.is_match(low.rsplit('/').next().unwrap_or(&low)))
                })
                .unwrap_or_else(|| low.contains(&pat));
            if hit {
                scored.push((0, disp));
            }
        } else {
            let fname = low.rsplit('/').next().unwrap_or(&low);
            if fname == pat {
                scored.push((0, disp));
            } else if fname.contains(&pat) {
                scored.push((1, disp));
            } else if low.contains(&pat) {
                scored.push((2, disp));
            } else {
                // Subsequence fuzzy score
                let mut pi = pat.chars().peekable();
                for ch in low.chars() {
                    if pi.peek() == Some(&ch) {
                        pi.next();
                    }
                }
                if pi.peek().is_none() {
                    scored.push((3, disp));
                }
            }
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    if scored.is_empty() {
        return "  (no matching files)".into();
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
    format!("{}{extra}", shown.join("\n"))
}

fn run_related_query(q: &SearchQuery, cwd: &Path) -> String {
    let target_raw = q.pattern.trim();
    if target_raw.is_empty() {
        return "ERROR: related query requires a file path in `pattern`".into();
    }
    let target_p = {
        let p = PathBuf::from(target_raw);
        if p.is_absolute() {
            p
        } else {
            cwd.join(p)
        }
    };
    let stem = target_p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| target_raw.to_string());
    let lang = detect_lang(&target_p);

    let mut importers: Vec<String> = Vec::new();
    let mut tests: Vec<String> = Vec::new();
    let mut lsl_peers: Vec<String> = Vec::new();

    // For LSL files, extract UPPER_SNAKE_CASE link/channel constants (>= 6 chars) to find sibling LSL scripts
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
        r#"(?i)(?:import|require|from|include|use|mod)\b[^\n]*\b{}\b"#,
        regex::escape(&stem)
    ))
    .ok();
    let stem_low = stem.to_lowercase();
    let target_disp = rel_display(&target_p, cwd);

    let candidates: Vec<(PathBuf, String)> = build_walker(cwd, cwd)
        .flatten()
        .filter_map(|ent| {
            let p = ent.path().to_path_buf();
            if !p.is_file() || is_noisy_artifact(&p) {
                return None;
            }
            let disp = rel_display(&p, cwd);
            if disp == target_disp {
                return None;
            }
            Some((p, disp))
        })
        .collect();

    let per_file: Vec<(Option<String>, Option<String>, Option<String>)> = candidates
        .par_iter()
        .map(|(p, disp)| {
            let low = disp.to_lowercase();
            if (low.contains("test") || low.contains("spec")) && low.contains(&stem_low) {
                return (None, Some(disp.clone()), None);
            }
            if lang == "lsl" && detect_lang(p) == "lsl" && !lsl_consts.is_empty() {
                if let SafeTextRead::Ok { text, .. } = read_text_safe(p, DEFAULT_MAX_FILE_BYTES) {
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
                            Some(format!("{disp} (shared: {})", names.join(", "))),
                        );
                    }
                }
            } else if let Some(ref re) = import_re {
                if matches!(detect_lang(p), "js" | "ts" | "rs" | "py" | "go" | "c" | "cpp") {
                    if let SafeTextRead::Ok { text, .. } = read_text_safe(p, 512 * 1024) {
                        if re.is_match(&text) {
                            return (Some(disp.clone()), None, None);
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
    if sections.is_empty() {
        "  (no related importers, tests, or LSL siblings found)".into()
    } else {
        sections.join("\n")
    }
}

fn validate_readonly_git_args(sub: &str, rest: &[String]) -> Result<(), String> {
    // Block output-writing and external-command flags across all subcommands
    for arg in rest {
        let low = arg.to_lowercase();
        if low == "--output"
            || low.starts_with("--output=")
            || low == "--ext-diff"
            || low == "--textconv"
            || low == "-c"
            || low.starts_with("--exec=")
        {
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
            let ok = matches!(
                arg.as_str(),
                "-a" | "--all"
                    | "-r"
                    | "--remotes"
                    | "-v"
                    | "-vv"
                    | "--verbose"
                    | "-l"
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
        .arg("-C")
        .arg(cwd)
        .args(["-c", "core.fsmonitor=false", "-c", "diff.external="])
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
                run_grep_query(q, cwd, &mut outline_cache)
            }
            "glob" | "fuzzy" => {
                has_code = true;
                run_glob_or_fuzzy(q, cwd)
            }
            "related" => {
                has_code = true;
                rg_avoided += 1;
                run_related_query(q, cwd)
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
        record_event(&StatEvent {
            ts: unix_now_secs(),
            tool: "batch_search".into(),
            calls: 1,
            logical_ops: capped.len().max(1) as u64,
            spilled_bytes: spilled_bytes as u64,
            cross_domain_batches: cross_domain,
            rg_spawns_avoided: rg_avoided,
            ..Default::default()
        });
    }

    BatchSearchResult {
        text: format!("{inline}{footer}"),
    }
}
