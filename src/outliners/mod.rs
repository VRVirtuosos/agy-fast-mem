pub mod clike;
pub mod lsl;
pub mod scripting;
pub mod slua;

use crate::config::{load_workspace_ignore_globs, Config};
use crate::paths::{
    clamp_preserving_footer, display_path, enforce_inline_cap, estimate_tokens, normalize_slashes,
    read_text_safe, write_spill, SafeTextRead, DEFAULT_MAX_FILE_BYTES,
};
use crate::stats::{record_event_if, CodeSampleMetric, StatEvent, READ_FILE_WINDOW_BYTES};
use ignore::overrides::OverrideBuilder;
use ignore::WalkBuilder;
use rayon::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct Symbol {
    pub kind: String,
    pub name: String,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    pub est_tokens: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileOutline {
    pub path: String,
    pub lang: String,
    pub lines: usize,
    pub byte_len: usize,
    pub est_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_note: Option<String>,
    pub symbols: Vec<Symbol>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

pub fn detect_lang(path: &Path) -> &'static str {
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if fname == "dockerfile" || fname.starts_with("dockerfile.") {
        return "dockerfile";
    }
    if fname == "makefile" || fname == "gnumakefile" {
        return "makefile";
    }
    if fname == "caddyfile" || fname.starts_with("caddyfile.") {
        return "caddy";
    }

    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "lsl" => "lsl",
        "slua" | "luau" => "slua",
        "lua" => "lua",
        "ts" | "tsx" | "mts" | "cts" => "ts",
        "js" | "jsx" | "mjs" | "cjs" => "js",
        "rs" => "rs",
        "py" | "pyw" => "py",
        "go" => "go",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "cs" => "cs",
        "java" => "java",
        "kt" | "kts" => "kt",
        "php" => "php",
        "rb" => "rb",
        "proto" => "proto",
        "html" | "htm" | "vue" | "svelte" => "html",
        "css" | "scss" | "less" => "css",
        "sql" => "sql",
        "sh" | "bash" | "zsh" => "sh",
        "ps1" | "psm1" => "ps1",
        "md" | "markdown" => "md",
        "json" => "json",
        "yml" | "yaml" => "yaml",
        "toml" => "toml",
        "dockerfile" => "dockerfile",
        "mk" | "mak" => "makefile",
        "caddy" => "caddy",
        "ini" | "cfg" | "conf" | "service" | "timer" | "socket" => "ini",
        _ => "text",
    }
}

pub fn is_lsl_or_slua(lang: &str) -> bool {
    matches!(lang, "lsl" | "slua" | "lua")
}

pub fn slice_est_tokens(lines: &[&str], start_line: usize, end_line: usize) -> usize {
    if lines.is_empty() || start_line == 0 || start_line > lines.len() {
        return 0;
    }
    let s = start_line - 1;
    let e = end_line.min(lines.len());
    let chars: usize = lines[s..e].iter().map(|l| l.chars().count() + 1).sum();
    estimate_tokens(chars)
}

pub fn outline_text(display_path: &str, lang: &str, content: &str, byte_len: usize) -> FileOutline {
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();
    let est_tokens = estimate_tokens(content.chars().count());

    let (symbols, header_note, warnings) = match lang {
        "lsl" => lsl::outline_lsl(&lines, byte_len),
        "slua" | "lua" => (slua::outline_slua(&lines), None, Vec::new()),
        "ts" | "js" | "rs" | "go" | "c" | "cpp" | "cs" | "java" | "kt" | "php" | "proto" => {
            (clike::outline_clike(lang, &lines), None, Vec::new())
        }
        "py" | "rb" | "sql" | "html" | "css" | "sh" | "ps1" | "md" | "json" | "yaml" | "toml"
        | "dockerfile" | "makefile" | "caddy" | "ini" => (
            scripting::outline_scripting(lang, display_path, content, &lines),
            None,
            Vec::new(),
        ),
        _ => (Vec::new(), None, Vec::new()),
    };

    FileOutline {
        path: display_path.to_string(),
        lang: lang.to_string(),
        lines: total_lines,
        byte_len,
        est_tokens,
        header_note,
        symbols,
        warnings,
    }
}

pub fn outline_file(path: &Path, display_path: &str) -> Result<FileOutline, String> {
    let lang = detect_lang(path);
    match read_text_safe(path, DEFAULT_MAX_FILE_BYTES) {
        SafeTextRead::Ok { text, byte_len } => Ok(outline_text(display_path, lang, &text, byte_len)),
        SafeTextRead::TooLarge(sz) => Err(format!(
            "{display_path}: skipped (file is {:.1} MB > 2 MB cap)",
            sz as f64 / (1024.0 * 1024.0)
        )),
        SafeTextRead::Binary => Err(format!("{display_path}: skipped (binary file)")),
        SafeTextRead::Err(e) => Err(e),
    }
}

/// Finds the innermost symbol enclosing a 1-indexed line number.
pub fn find_enclosing_symbol(symbols: &[Symbol], line: usize) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|s| s.start_line <= line && line <= s.end_line)
        .min_by_key(|s| (s.end_line.saturating_sub(s.start_line), s.start_line))
}

pub fn format_outline(fo: &FileOutline, mode: &str) -> String {
    let mut out = String::new();
    let note = fo
        .header_note
        .as_deref()
        .map(|n| format!(" | {n}"))
        .unwrap_or_default();
    out.push_str(&format!(
        "=== {} [{}] ({} lines, ~{} tok{}) ===\n",
        fo.path, fo.lang, fo.lines, fo.est_tokens, note
    ));
    for w in &fo.warnings {
        out.push_str(&format!("  [WARN] {w}\n"));
    }
    if fo.symbols.is_empty() {
        out.push_str("  (no structural symbols detected)\n");
        return out;
    }
    let skeleton = mode.eq_ignore_ascii_case("skeleton");
    for s in &fo.symbols {
        if skeleton {
            out.push_str(&format!(
                "  L{:<4}-L{:<4} {} (~{} tok)\n",
                s.start_line, s.end_line, s.signature, s.est_tokens
            ));
        } else {
            out.push_str(&format!(
                "  L{:<4}-L{:<4} [{}] {} (~{} tok)\n",
                s.start_line, s.end_line, s.kind, s.name, s.est_tokens
            ));
        }
    }
    out
}

pub struct OutlineBatchResult {
    pub text: String,
}

fn is_minor_symbol_kind(kind: &str) -> bool {
    matches!(
        kind,
        "const" | "static" | "var" | "global" | "globals" | "import" | "field" | "type" | "prop" | "key"
    )
}

fn format_outline_compact(
    fo: &FileOutline,
    mode: &str,
    drop_minor: bool,
    max_syms: Option<usize>,
    has_spill: bool,
) -> String {
    let mut out = String::new();
    let note = fo
        .header_note
        .as_deref()
        .map(|n| format!(" | {n}"))
        .unwrap_or_default();
    out.push_str(&format!(
        "=== {} [{}] ({} lines, ~{} tok{}) ===\n",
        fo.path, fo.lang, fo.lines, fo.est_tokens, note
    ));
    for w in &fo.warnings {
        out.push_str(&format!("  [WARN] {w}\n"));
    }
    if fo.symbols.is_empty() {
        out.push_str("  (no structural symbols detected)\n");
        return out;
    }
    let skeleton = mode.eq_ignore_ascii_case("skeleton");
    let mut minor_omitted = 0usize;
    let mut kept: Vec<&Symbol> = Vec::new();
    for s in &fo.symbols {
        if drop_minor && is_minor_symbol_kind(&s.kind) {
            minor_omitted += 1;
        } else {
            kept.push(s);
        }
    }
    let cap = max_syms.unwrap_or(kept.len());
    let cap_omitted = kept.len().saturating_sub(cap);
    for s in kept.into_iter().take(cap) {
        if skeleton {
            out.push_str(&format!(
                "  L{:<4}-L{:<4} {} (~{} tok)\n",
                s.start_line, s.end_line, s.signature, s.est_tokens
            ));
        } else {
            out.push_str(&format!(
                "  L{:<4}-L{:<4} [{}] {} (~{} tok)\n",
                s.start_line, s.end_line, s.kind, s.name, s.est_tokens
            ));
        }
    }
    if minor_omitted > 0 || cap_omitted > 0 {
        let mut parts = Vec::new();
        if minor_omitted > 0 {
            parts.push(format!("+{minor_omitted} minor"));
        }
        if cap_omitted > 0 {
            parts.push(format!("+{cap_omitted} more"));
        }
        let suffix = if has_spill {
            "; full outline in spill"
        } else {
            ""
        };
        out.push_str(&format!(
            "  ... ({} symbol(s) compacted{suffix})\n",
            parts.join(", ")
        ));
    }
    out
}

pub fn run_outline_batch(
    cwd: &Path,
    paths: &[String],
    mode: &str,
    max_bytes: usize,
    enable_spill: bool,
) -> OutlineBatchResult {
    let capped: Vec<String> = paths.iter().take(40).cloned().collect();
    let results: Vec<(String, Result<FileOutline, String>)> = capped
        .par_iter()
        .map(|raw_p| {
            let p = PathBuf::from(raw_p);
            let full = if p.is_absolute() { p } else { cwd.join(&p) };
            let disp = normalize_slashes(raw_p);
            let res = outline_file(&full, &disp);
            (disp, res)
        })
        .collect();

    let mut full_out = String::new();
    let mut files_ok = 0usize;
    let mut raw_bytes = 0usize;
    let mut window_raw_bytes = 0usize;
    let mut lsl_raw = 0usize;
    let mut lsl_out = 0usize;

    for (disp, res) in &results {
        match res {
            Ok(fo) => {
                files_ok += 1;
                raw_bytes += fo.byte_len;
                window_raw_bytes += fo.byte_len.min(READ_FILE_WINDOW_BYTES);
                let formatted = format_outline(fo, mode);
                if is_lsl_or_slua(&fo.lang) {
                    lsl_raw += fo.byte_len;
                    lsl_out += formatted.len();
                }
                full_out.push_str(&formatted);
                full_out.push('\n');
            }
            Err(e) => {
                full_out.push_str(&format!("=== {disp} [ERROR] ===\n  {e}\n\n"));
            }
        }
    }

    // Adaptive multi-file packing when >=3 files exceed max_bytes: preserve 100% untouched full_out
    // in spill, then compact minor/tail symbols so EVERY file gets its primary landmarks inline!
    let (inline_text, spilled_bytes) = if files_ok >= 3 && full_out.len() > max_bytes {
        let (spill_note, has_spill) = if enable_spill {
            match write_spill("quick_outline", &full_out) {
                Some(p) => (
                    format!(
                        "... [adaptively packed {files_ok} outlines to <= {max_bytes}B; full output ({} B) saved: {}]\n",
                        full_out.len(),
                        display_path(&p)
                    ),
                    true,
                ),
                None => (
                    format!(
                        "... [adaptively packed {files_ok} outlines to <= {max_bytes}B from {} B]\n",
                        full_out.len()
                    ),
                    false,
                ),
            }
        } else {
            (
                format!(
                    "... [adaptively packed {files_ok} outlines to <= {max_bytes}B from {} B]\n",
                    full_out.len()
                ),
                false,
            )
        };

        let build_packed_body = |drop_minor: bool, max_syms: Option<usize>| -> String {
            let mut s = String::new();
            for (disp, res) in &results {
                match res {
                    Ok(fo) => {
                        s.push_str(&format_outline_compact(fo, mode, drop_minor, max_syms, has_spill));
                        s.push('\n');
                    }
                    Err(e) => s.push_str(&format!("=== {disp} [ERROR] ===\n  {e}\n\n")),
                }
            }
            s
        };

        // Pass 1: drop minor symbol kinds (const/var/global/type/field)
        let mut packed_body = build_packed_body(true, None);
        // Pass 2: if still over budget, fairly cap symbols per file so every file appears inline
        if packed_body.len() + spill_note.len() > max_bytes {
            let budget_lines = max_bytes.saturating_sub(spill_note.len() + files_ok * 90) / 56;
            let per_file_cap = (budget_lines / files_ok.max(1)).max(4);
            packed_body = build_packed_body(true, Some(per_file_cap));
        }
        let clamped = clamp_preserving_footer(&packed_body, &spill_note, max_bytes);
        let sp = full_out.len().saturating_sub(clamped.len());
        (clamped, sp)
    } else {
        enforce_inline_cap("quick_outline", &full_out, max_bytes, enable_spill)
    };
    let returned_bytes = inline_text.len();
    let saved_bytes = raw_bytes.saturating_sub(returned_bytes);
    let window_saved_bytes = window_raw_bytes.saturating_sub(returned_bytes);
    let lsl_saved_bytes = lsl_raw.saturating_sub(lsl_out).min(saved_bytes);

    let saved_pct = if raw_bytes == 0 {
        0.0
    } else {
        ((saved_bytes as f64 / raw_bytes as f64) * 1000.0).round() / 10.0
    };
    let footer = format!(
        "[Stats: {} file(s) outlined | ~{} tok vs ~{} full (-{:.1}%)]",
        files_ok,
        estimate_tokens(returned_bytes),
        estimate_tokens(raw_bytes),
        saved_pct
    );
    let text = format!("{inline_text}{footer}");

    let cfg = Config::load_for_workspace(cwd);
    record_event_if(
        cfg.stats_tracking,
        &StatEvent {
            ts: crate::paths::unix_now_secs(),
            tool: "quick_outline".into(),
            calls: 1,
            logical_ops: capped.len().max(1) as u64,
            saved_bytes: saved_bytes as u64,
            window_saved_bytes: window_saved_bytes as u64,
            spilled_bytes: spilled_bytes as u64,
            lsl_saved_bytes: lsl_saved_bytes as u64,
            ..Default::default()
        },
    );

    OutlineBatchResult { text }
}

/// Comment-, regex-, template-, and string-aware `{ } / ( ) / [ ]` balance checker for C-family & LSL languages.
pub fn check_brace_balance(lang: &str, content: &str) -> Option<String> {
    if !matches!(
        lang,
        "lsl" | "js" | "ts" | "rs" | "go" | "c" | "cpp" | "cs" | "java" | "kt" | "proto"
    ) {
        return None;
    }
    let is_js_ts = matches!(lang, "js" | "ts");
    let allow_single_str = is_js_ts;
    let allow_backtick = matches!(lang, "js" | "ts" | "go");
    let is_rust = lang == "rs";
    let is_lsl = lang == "lsl";
    let allow_char_lit = matches!(lang, "rs" | "go" | "c" | "cpp" | "cs" | "java" | "kt");
    let mut curly: i32 = 0;
    let mut paren: i32 = 0;
    let mut bracket: i32 = 0;
    let mut in_block_comment = false;
    let mut str_delim: Option<char> = None;
    let mut raw_hashes: Option<usize> = None;
    let mut tpl_expr_stack: Vec<i32> = Vec::new();

    for line in content.lines() {
        let chars: Vec<char> = line.chars().collect();
        let mut can_start_regex = true;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();

            if let Some(need_h) = raw_hashes {
                if c == '"' {
                    let mut h = 0usize;
                    while h < need_h && chars.get(i + 1 + h) == Some(&'#') {
                        h += 1;
                    }
                    if h == need_h {
                        raw_hashes = None;
                        i += 1 + need_h;
                        continue;
                    }
                }
                i += 1;
                continue;
            }

            if in_block_comment {
                if c == '*' && next == Some('/') {
                    in_block_comment = false;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }

            if let Some(delim) = str_delim {
                let allow_esc = !(delim == '`' && lang == "go");
                if c == '\\' && allow_esc {
                    i += 2;
                    continue;
                }
                if is_js_ts && delim == '`' && c == '$' && next == Some('{') {
                    tpl_expr_stack.push(curly);
                    curly += 1;
                    str_delim = None;
                    can_start_regex = true;
                    i += 2;
                    continue;
                }
                if c == delim {
                    str_delim = None;
                    can_start_regex = false;
                }
                i += 1;
                continue;
            }

            if c.is_whitespace() {
                i += 1;
                continue;
            }

            if c == '/' && next == Some('/') {
                break;
            }
            if c == '/' && next == Some('*') {
                in_block_comment = true;
                i += 2;
                continue;
            }
            if is_js_ts && c == '/' && can_start_regex {
                if let Some(after) = clike::try_skip_js_regex(&chars, i) {
                    can_start_regex = false;
                    i = after;
                    continue;
                }
            }
            if is_rust {
                if let Some((h, after)) = clike::match_rust_raw_string_start(&chars, i) {
                    raw_hashes = Some(h);
                    i = after;
                    continue;
                }
            }
            if allow_char_lit && c == '\'' {
                if let Some(after) = clike::match_char_literal(&chars, i) {
                    can_start_regex = false;
                    i = after;
                    continue;
                }
            }
            if c == '"' || (c == '\'' && allow_single_str) || (c == '`' && allow_backtick) {
                str_delim = Some(c);
                i += 1;
                continue;
            }

            match c {
                '{' => {
                    curly += 1;
                    can_start_regex = true;
                }
                '}' => {
                    curly -= 1;
                    if curly < 0 {
                        return Some("unbalanced `}` (extra closing brace)".into());
                    }
                    if is_js_ts && tpl_expr_stack.last().copied() == Some(curly) {
                        tpl_expr_stack.pop();
                        str_delim = Some('`');
                        i += 1;
                        continue;
                    }
                    can_start_regex = true;
                }
                '(' => {
                    paren += 1;
                    can_start_regex = true;
                }
                ')' => {
                    paren -= 1;
                    can_start_regex = false;
                }
                '[' => {
                    bracket += 1;
                    can_start_regex = true;
                }
                ']' => {
                    bracket -= 1;
                    can_start_regex = false;
                }
                _ => {
                    if is_js_ts {
                        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
                            let start = i;
                            while i < chars.len()
                                && (chars[i].is_ascii_alphanumeric()
                                    || chars[i] == '_'
                                    || chars[i] == '$')
                            {
                                i += 1;
                            }
                            let word: String = chars[start..i].iter().collect();
                            can_start_regex = clike::is_js_regex_preceder_kw(&word);
                            continue;
                        }
                        if c.is_ascii_digit() {
                            while i < chars.len()
                                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.')
                            {
                                i += 1;
                            }
                            can_start_regex = false;
                            continue;
                        }
                        if c == '=' && next == Some('>') {
                            can_start_regex = true;
                            i += 2;
                            continue;
                        }
                        can_start_regex = clike::is_js_regex_preceder_char(c);
                    }
                }
            }
            i += 1;
        }
        // LSL double-quoted strings and JS/TS/Go backticks can span multiple lines; reset others at EOL.
        if let Some(d) = str_delim {
            if d != '`' && !(is_lsl && d == '"') {
                str_delim = None;
            }
        }
    }

    let mut problems = Vec::new();
    if curly != 0 {
        problems.push(format!("unbalanced `{{}}` (delta {curly:+})"));
    }
    if paren != 0 {
        problems.push(format!("unbalanced `()` (delta {paren:+})"));
    }
    if bracket != 0 {
        problems.push(format!("unbalanced `[]` (delta {bracket:+})"));
    }
    if in_block_comment {
        problems.push("unclosed `/* ... */` block comment".into());
    }
    if is_lsl && str_delim == Some('"') {
        problems.push("unclosed `\"...\"` LSL string literal".into());
    }
    if problems.is_empty() {
        None
    } else {
        Some(problems.join("; "))
    }
}

/// Samples real workspace source files (and LSL/SLua files) for `agy-fast-mem stats`.
/// Uses directory-level pruning and respects `<workspace>/.agents/agy-fast-mem.toml` `ignore_globs`.
pub fn sample_workspace_outline_savings(workspace: &Path) -> CodeSampleMetric {
    let mut code_files: Vec<PathBuf> = Vec::new();
    let mut lsl_files: Vec<PathBuf> = Vec::new();

    let mut wb = WalkBuilder::new(workspace);
    wb.hidden(true).git_ignore(true).max_depth(Some(5));
    let custom_globs = load_workspace_ignore_globs(workspace);
    if !custom_globs.is_empty() {
        let mut ob = OverrideBuilder::new(workspace);
        for g in custom_globs {
            let neg = if g.starts_with('!') { g } else { format!("!{g}") };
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
            return !matches!(
                nm.as_str(),
                ".git"
                    | "node_modules"
                    | "target"
                    | "dist"
                    | "build"
                    | "coverage"
                    | "__pycache__"
                    | ".next"
                    | ".venv"
                    | "venv"
            );
        }
        true
    });

    for ent in wb.build().flatten() {
        let p = ent.path();
        if !p.is_file() {
            continue;
        }
        let lang = detect_lang(p);
        if matches!(lang, "lsl" | "slua") {
            if lsl_files.len() < 12 {
                lsl_files.push(p.to_path_buf());
            }
        } else if matches!(
            lang,
            "js" | "ts" | "rs" | "py" | "sql" | "html" | "go" | "cs" | "java" | "kt" | "php" | "rb"
        ) && code_files.len() < 20
        {
            code_files.push(p.to_path_buf());
        }
        if code_files.len() >= 20 && lsl_files.len() >= 12 {
            break;
        }
    }

    let measure_group = |paths: &[PathBuf]| -> (usize, usize, usize, f64) {
        let mut count = 0usize;
        let mut tot_file = 0usize;
        let mut tot_sk = 0usize;
        for p in paths {
            let disp = p
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Ok(fo) = outline_file(p, &disp) {
                if fo.lines < 15 {
                    continue;
                }
                let sk = format_outline(&fo, "skeleton");
                count += 1;
                tot_file += fo.est_tokens;
                tot_sk += estimate_tokens(sk.chars().count());
            }
        }
        let avg_f = tot_file.checked_div(count).unwrap_or(0);
        let avg_s = tot_sk.checked_div(count).unwrap_or(0);
        let saved = avg_f.saturating_sub(avg_s);
        let pct = if avg_f == 0 {
            0.0
        } else {
            ((saved as f64 / avg_f as f64) * 1000.0).round() / 10.0
        };
        (count, avg_f, avg_s, pct)
    };

    let mut all_sample = code_files;
    all_sample.extend(lsl_files.iter().cloned());
    let (files_sampled, avg_file_tokens, avg_outline_tokens, saved_pct) =
        measure_group(&all_sample);
    let (lsl_files_sampled, lsl_avg_file_tokens, lsl_avg_outline_tokens, lsl_saved_pct) =
        measure_group(&lsl_files);

    CodeSampleMetric {
        files_sampled,
        avg_file_tokens,
        avg_outline_tokens,
        saved_pct,
        lsl_files_sampled,
        lsl_avg_file_tokens,
        lsl_avg_outline_tokens,
        lsl_saved_pct,
    }
}
