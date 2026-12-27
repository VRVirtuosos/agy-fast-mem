use crate::outliners::{slice_est_tokens, Symbol};
use regex::Regex;
use std::sync::OnceLock;

fn js_route_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?:router|app|fastify|server|api)\s*\.\s*(get|post|put|patch|delete|all|use)\s*\(\s*["'`]([^"'`]+)["'`]"#,
        )
        .expect("valid route regex")
    })
}

fn js_test_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"^\s*(describe|it|test)(?:\.(?:only|skip|each|concurrent))?\s*\(\s*["'`]([^"'`]+)["'`]"#,
        )
        .expect("valid js test regex")
    })
}

fn js_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s*\*?\s+([A-Za-z_$][A-Za-z0-9_$]*)")
            .expect("valid js fn regex")
    })
}

fn js_const_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?(?:\([^)]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>|^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s+)?function\b")
            .expect("valid js arrow fn regex")
    })
}

fn js_class_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(class|interface|type|enum)\s+([A-Za-z_$][A-Za-z0-9_$]*)")
            .expect("valid js class regex")
    })
}

fn js_method_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:public|private|protected|static|readonly|async|get|set|\s)*([A-Za-z_$][A-Za-z0-9_$]*)\s*\([^;]*\)\s*(?::\s*[^{]+)?\{")
            .expect("valid js method regex")
    })
}

fn rs_decl_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(fn|struct|enum|trait|impl|mod|type|const|static)\s+([A-Za-z_][A-Za-z0-9_<>: ]*)")
            .expect("valid rs decl regex")
    })
}

fn go_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*func\s+(?:\([^)]*\)\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*\(")
            .expect("valid go fn regex")
    })
}

fn go_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*type\s+([A-Za-z_][A-Za-z0-9_]*)\s+(struct|interface)\b")
            .expect("valid go type regex")
    })
}

fn cpp_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:template\s*<[^>]*>\s*)?(class|struct|enum(?:\s+class)?|namespace)\s+([A-Za-z_][A-Za-z0-9_:]*)")
            .expect("valid cpp type regex")
    })
}

fn cpp_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:[A-Za-z_~][A-Za-z0-9_:*&<>\s]*\s+)?([A-Za-z_~][A-Za-z0-9_:~]*)\s*\([^;]*\)\s*(?:const\s*)?(?:noexcept\s*)?(?:override\s*)?\{")
            .expect("valid cpp fn regex")
    })
}

fn cs_java_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|internal|static|final|abstract|sealed|partial|readonly|ref)\s+)*(namespace|class|interface|struct|enum|record)\s+([A-Za-z_][A-Za-z0-9_.]*)")
            .expect("valid cs/java type regex")
    })
}

fn cs_java_method_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|internal|static|final|abstract|virtual|override|async|synchronized|extern|new)\s+)+(?:[A-Za-z_][A-Za-z0-9_<>,\[\]?.:\s]*\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(")
            .expect("valid cs/java method regex")
    })
}

fn kt_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|internal|open|abstract|sealed|data|inner|value|enum|annotation|companion)\s+)*(class|interface|object)\s+([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid kt type regex")
    })
}

fn kt_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|internal|open|override|suspend|inline|operator|infix|tailrec|external)\s+)*fun\s+(?:<[^>]*>\s*)?(?:[A-Za-z0-9_<>?.,\s]+\.)?([A-Za-z_][A-Za-z0-9_]*)\s*\(")
            .expect("valid kt fn regex")
    })
}

fn php_type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:(?:abstract|final|readonly)\s+)*(namespace|class|interface|trait|enum)\s+([A-Za-z_][A-Za-z0-9_\\]*)")
            .expect("valid php type regex")
    })
}

fn php_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:(?:public|private|protected|static|final|abstract)\s+)*function\s+&?\s*([A-Za-z_][A-Za-z0-9_]*)\s*\(")
            .expect("valid php fn regex")
    })
}

fn proto_decl_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(message|service|enum|oneof|rpc)\s+([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid proto regex")
    })
}

/// Checks if `chars[i]` starts a strict character literal (`'x'`, `'\''`, `'\n'`, `'\x7f'`, `'\u{1f600}'`)
/// WITHOUT misidentifying Rust lifetimes (`'a`, `'static`). Returns the index after the closing `'`.
pub fn match_char_literal(chars: &[char], i: usize) -> Option<usize> {
    if chars.get(i) != Some(&'\'') {
        return None;
    }
    let c1 = *chars.get(i + 1)?;
    if c1 == '\\' {
        let mut j = i + 2;
        if j >= chars.len() {
            return None;
        }
        if chars[j] == 'u' && chars.get(j + 1) == Some(&'{') {
            j += 2;
            while j < chars.len() && chars[j] != '}' && j - i < 14 {
                j += 1;
            }
            if chars.get(j) == Some(&'}') && chars.get(j + 1) == Some(&'\'') {
                return Some(j + 2);
            }
            return None;
        }
        // Standard escape (`\n`, `\'`, `\\`, `\x7f`, `\0`)
        let mut k = j + 1;
        while k < chars.len() && k - j <= 4 {
            if chars[k] == '\'' {
                return Some(k + 1);
            }
            if !chars[k].is_ascii_hexdigit() {
                break;
            }
            k += 1;
        }
        None
    } else if c1 != '\'' && chars.get(i + 2) == Some(&'\'') {
        Some(i + 3)
    } else {
        None
    }
}

/// Checks if `chars[i]` starts a Rust raw string (`r"..."`, `r#"..."#`, `br#"..."#`).
/// Returns `(hash_count, index_after_opening_quote)`.
pub fn match_rust_raw_string_start(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let prev = if i > 0 { Some(chars[i - 1]) } else { None };
    if prev.is_some_and(|p| p.is_ascii_alphanumeric() || p == '_') {
        return None;
    }
    let mut j = i;
    if chars.get(j) == Some(&'b') {
        j += 1;
    }
    if chars.get(j) != Some(&'r') {
        return None;
    }
    j += 1;
    let mut hashes = 0usize;
    while chars.get(j) == Some(&'#') {
        hashes += 1;
        j += 1;
    }
    if chars.get(j) == Some(&'"') {
        Some((hashes, j + 1))
    } else {
        None
    }
}

/// Checks if a JS/TS regex literal can start at `chars[i] == '/'` based on the previous token.
/// Explicitly excludes `<` so JSX/TSX closing tags (`<span>a</span><span>b</span>`) are NEVER
/// misparsed as regex literals!
pub fn is_js_regex_preceder_char(c: char) -> bool {
    matches!(
        c,
        '(' | '[' | '{' | ',' | ';' | ':' | '=' | '!' | '&' | '|' | '?' | '+' | '-' | '*' | '%' | '^' | '~'
    )
}

pub fn is_js_regex_preceder_kw(word: &str) -> bool {
    matches!(
        word,
        "return"
            | "case"
            | "throw"
            | "typeof"
            | "void"
            | "delete"
            | "in"
            | "of"
            | "instanceof"
            | "new"
            | "yield"
            | "await"
            | "else"
            | "do"
    )
}

/// Attempts to skip a single-line JS/TS regex literal `/pattern/flags` starting at `chars[i] == '/'`.
/// Handles `\/` escapes and `[...]` character classes (e.g. `/[/"]/g`). Returns index after closing `/flags`
/// or `None` if no closing `/` exists on this line (defensive fallback to division).
pub fn try_skip_js_regex(chars: &[char], i: usize) -> Option<usize> {
    if chars.get(i) != Some(&'/') {
        return None;
    }
    let next = chars.get(i + 1).copied()?;
    if next == '/' || next == '*' {
        return None;
    }
    let mut j = i + 1;
    let mut in_class = false;
    while j < chars.len() {
        let ch = chars[j];
        if ch == '\\' {
            j += 2;
            continue;
        }
        if ch == '[' && !in_class {
            in_class = true;
            j += 1;
            continue;
        }
        if ch == ']' && in_class {
            in_class = false;
            j += 1;
            continue;
        }
        if ch == '/' && !in_class {
            let mut end = j + 1;
            while end < chars.len() && chars[end].is_ascii_alphabetic() {
                end += 1;
            }
            return Some(end);
        }
        j += 1;
    }
    None
}

fn brace_delta_line(
    line: &str,
    lang: &str,
    in_block: &mut bool,
    raw_hashes: &mut Option<usize>,
    in_backtick: &mut bool,
    tpl_expr_stack: &mut Vec<i32>,
    cur_depth: i32,
) -> (i32, i32) {
    let allow_single = matches!(lang, "js" | "ts" | "php");
    let allow_bt = matches!(lang, "js" | "ts" | "go");
    let is_js_ts = matches!(lang, "js" | "ts");
    let is_rust = lang == "rs";
    let allow_char_lit = matches!(lang, "rs" | "go" | "c" | "cpp" | "cs" | "java" | "kt");
    let allow_hash_comment = lang == "php";
    let chars: Vec<char> = line.chars().collect();
    let mut opens = 0i32;
    let mut closes = 0i32;
    let mut str_d: Option<char> = if *in_backtick { Some('`') } else { None };
    let mut can_start_regex = true;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();

        if let Some(need_h) = *raw_hashes {
            if c == '"' {
                let mut h = 0usize;
                while h < need_h && chars.get(i + 1 + h) == Some(&'#') {
                    h += 1;
                }
                if h == need_h {
                    *raw_hashes = None;
                    i += 1 + need_h;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        if *in_block {
            if c == '*' && next == Some('/') {
                *in_block = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if let Some(d) = str_d {
            let allow_esc = !(d == '`' && lang == "go");
            if c == '\\' && allow_esc {
                i += 2;
                continue;
            }
            if is_js_ts && d == '`' && c == '$' && next == Some('{') {
                let eff_d = cur_depth + opens - closes;
                tpl_expr_stack.push(eff_d);
                opens += 1;
                str_d = None;
                *in_backtick = false;
                can_start_regex = true;
                i += 2;
                continue;
            }
            if c == d {
                str_d = None;
                if d == '`' {
                    *in_backtick = false;
                }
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
        if allow_hash_comment && c == '#' {
            break;
        }
        if c == '/' && next == Some('*') {
            *in_block = true;
            i += 2;
            continue;
        }
        if is_js_ts && c == '/' && can_start_regex {
            if let Some(after) = try_skip_js_regex(&chars, i) {
                can_start_regex = false;
                i = after;
                continue;
            }
        }
        if is_rust {
            if let Some((h, after)) = match_rust_raw_string_start(&chars, i) {
                *raw_hashes = Some(h);
                i = after;
                continue;
            }
        }
        if allow_char_lit && c == '\'' {
            if let Some(after) = match_char_literal(&chars, i) {
                can_start_regex = false;
                i = after;
                continue;
            }
        }
        if c == '"' || (c == '\'' && allow_single) || (c == '`' && allow_bt) {
            str_d = Some(c);
            if c == '`' {
                *in_backtick = true;
            }
            i += 1;
            continue;
        }
        if c == '{' {
            opens += 1;
            can_start_regex = true;
            i += 1;
            continue;
        }
        if c == '}' {
            closes += 1;
            if is_js_ts {
                let eff_d = cur_depth + opens - closes;
                if tpl_expr_stack.last().copied() == Some(eff_d) {
                    tpl_expr_stack.pop();
                    str_d = Some('`');
                    *in_backtick = true;
                    i += 1;
                    continue;
                }
            }
            can_start_regex = true;
            i += 1;
            continue;
        }
        if is_js_ts && (c.is_ascii_alphabetic() || c == '_' || c == '$') {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            can_start_regex = is_js_regex_preceder_kw(&word);
            continue;
        }
        if is_js_ts && c.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                i += 1;
            }
            can_start_regex = false;
            continue;
        }
        if is_js_ts {
            if c == '=' && next == Some('>') {
                can_start_regex = true;
                i += 2;
                continue;
            }
            can_start_regex = is_js_regex_preceder_char(c);
        }
        i += 1;
    }
    (opens, closes)
}

fn clean_sig(line: &str) -> String {
    line.trim()
        .trim_end_matches('{')
        .trim()
        .chars()
        .take(105)
        .collect()
}

fn collapse_multiline_sig(lines: &[&str], start_line: usize, end_line: usize) -> String {
    let s = start_line.saturating_sub(1);
    let e = end_line.min(lines.len());
    let mut joined = String::new();
    for l in &lines[s..e] {
        let t = l.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(t);
        if joined.len() > 140 {
            break;
        }
    }
    clean_sig(&joined)
}

/// Outliner for C-family & web languages: TS/JS (including Express/REST routes & tests), Rust, Go, C, C++.
pub fn outline_clike(lang: &str, lines: &[&str]) -> Vec<Symbol> {
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut open_stack: Vec<(usize, i32)> = Vec::new();
    // Tracks a multi-line signature waiting for its opening `{`: (sym_idx, base_depth, lines_waited)
    let mut pending_sym: Option<(usize, i32, usize)> = None;
    let mut rust_next_is_test = false;
    let mut depth = 0i32;
    let mut in_block = false;
    let mut raw_hashes: Option<usize> = None;
    let mut in_backtick = false;
    let mut tpl_expr_stack: Vec<i32> = Vec::new();

    for (idx, &raw_line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        let was_in_block = in_block;
        let was_in_raw = raw_hashes.is_some();
        let was_in_bt = in_backtick;
        let (opens, closes) = brace_delta_line(
            raw_line,
            lang,
            &mut in_block,
            &mut raw_hashes,
            &mut in_backtick,
            &mut tpl_expr_stack,
            depth,
        );

        // Advance any pending multi-line signature waiting for `{`
        if let Some((ps_idx, base_d, waited)) = pending_sym {
            if !was_in_block && !was_in_raw && !was_in_bt {
                if opens > 0 {
                    symbols[ps_idx].signature =
                        collapse_multiline_sig(lines, symbols[ps_idx].start_line, line_no);
                    if depth + opens - closes > base_d {
                        open_stack.push((ps_idx, base_d));
                    } else {
                        symbols[ps_idx].end_line = line_no;
                        symbols[ps_idx].est_tokens =
                            slice_est_tokens(lines, symbols[ps_idx].start_line, line_no);
                    }
                    pending_sym = None;
                } else if trimmed.ends_with(';') || waited >= 20 {
                    let end_l = if trimmed.ends_with(';') {
                        line_no
                    } else {
                        symbols[ps_idx].start_line
                    };
                    symbols[ps_idx].end_line = end_l;
                    symbols[ps_idx].est_tokens =
                        slice_est_tokens(lines, symbols[ps_idx].start_line, end_l);
                    pending_sym = None;
                } else {
                    pending_sym = Some((ps_idx, base_d, waited + 1));
                }
            }
        } else if !was_in_block
            && !was_in_raw
            && !was_in_bt
            && !trimmed.is_empty()
            && !trimmed.starts_with("//")
            && !trimmed.starts_with('*')
        {
            if lang == "rs" && trimmed.starts_with("#[") {
                if trimmed == "#[test]" || trimmed.contains("::test]") || trimmed.contains("::test(") {
                    rust_next_is_test = true;
                }
                depth = (depth + opens - closes).max(0);
                continue;
            }

            let mut matched: Option<(String, String, String, bool, bool)> = None;
            // Tuple: (kind, name, signature, opened_now, may_open_later)

            match lang {
                "js" | "ts" => {
                    if let Some(cap) = js_route_re().captures(trimmed) {
                        let verb = cap[1].to_uppercase();
                        let route_path = &cap[2];
                        matched = Some((
                            "route".into(),
                            format!("{verb} {route_path}"),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0 && !trimmed.ends_with(';'),
                        ));
                    } else if let Some(cap) = js_test_re().captures(trimmed) {
                        let fn_name = &cap[1];
                        let label = &cap[2];
                        matched = Some((
                            "test".into(),
                            format!("{fn_name}: {label}"),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0 && !trimmed.ends_with(';'),
                        ));
                    } else if let Some(cap) = js_class_re().captures(trimmed) {
                        let k = cap[1].to_string();
                        let can_wait = opens == 0 && !trimmed.ends_with(';') && k != "type";
                        matched = Some((
                            k,
                            cap[2].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            can_wait,
                        ));
                    } else if let Some(cap) = js_fn_re().captures(trimmed) {
                        matched = Some((
                            "fn".into(),
                            cap[1].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0 && !trimmed.ends_with(';'),
                        ));
                    } else if let Some(cap) = js_const_fn_re().captures(trimmed) {
                        let nm = cap
                            .get(1)
                            .or_else(|| cap.get(2))
                            .map(|m| m.as_str().to_string())
                            .unwrap_or_default();
                        if !nm.is_empty() {
                            matched = Some((
                                "fn".into(),
                                nm,
                                clean_sig(trimmed),
                                opens > closes,
                                opens == 0 && !trimmed.ends_with(';'),
                            ));
                        }
                    } else if depth == 1 {
                        if let Some(cap) = js_method_re().captures(trimmed) {
                            let nm = &cap[1];
                            if !matches!(
                                nm,
                                "if" | "for" | "while" | "switch" | "catch" | "return" | "else"
                            ) {
                                matched = Some((
                                    "method".into(),
                                    nm.to_string(),
                                    clean_sig(trimmed),
                                    opens > closes,
                                    false,
                                ));
                            }
                        }
                    }
                }
                "rs" => {
                    if depth <= 1 {
                        if let Some(cap) = rs_decl_re().captures(trimmed) {
                            let mut kind = cap[1].to_string();
                            let raw_nm = cap[2].trim();
                            let nm = raw_nm
                                .split(['(', '{', ';', '='])
                                .next()
                                .unwrap_or(raw_nm)
                                .trim()
                                .to_string();
                            if !nm.is_empty() {
                                if kind == "fn" && rust_next_is_test {
                                    kind = "test".into();
                                }
                                rust_next_is_test = false;
                                let block_kind = matches!(
                                    kind.as_str(),
                                    "fn" | "test" | "struct" | "enum" | "trait" | "impl" | "mod"
                                );
                                let can_wait = block_kind
                                    && opens == 0
                                    && closes == 0
                                    && !trimmed.ends_with(';');
                                matched = Some((
                                    kind,
                                    nm,
                                    clean_sig(trimmed),
                                    opens > closes,
                                    can_wait,
                                ));
                            }
                        } else {
                            rust_next_is_test = false;
                        }
                    }
                }
                "go" => {
                    if depth == 0 {
                        if let Some(cap) = go_fn_re().captures(trimmed) {
                            matched = Some((
                                "fn".into(),
                                cap[1].to_string(),
                                clean_sig(trimmed),
                                opens > closes,
                                opens == 0 && !trimmed.ends_with(';'),
                            ));
                        } else if let Some(cap) = go_type_re().captures(trimmed) {
                            matched = Some((
                                cap[2].to_string(),
                                cap[1].to_string(),
                                clean_sig(trimmed),
                                opens > closes,
                                opens == 0 && !trimmed.ends_with(';'),
                            ));
                        }
                    }
                }
                "c" | "cpp" if depth <= 1 && !trimmed.ends_with(';') => {
                    if let Some(cap) = cpp_type_re().captures(trimmed) {
                        matched = Some((
                            cap[1].to_string(),
                            cap[2].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0,
                        ));
                    } else if let Some(cap) = cpp_fn_re().captures(trimmed) {
                        let nm = &cap[1];
                        if !matches!(nm, "if" | "for" | "while" | "switch" | "catch" | "else") {
                            matched = Some((
                                "fn".into(),
                                nm.to_string(),
                                clean_sig(trimmed),
                                opens > closes,
                                false,
                            ));
                        }
                    }
                }
                "cs" | "java" if depth <= 2 && !trimmed.ends_with(';') => {
                    if let Some(cap) = cs_java_type_re().captures(trimmed) {
                        matched = Some((
                            cap[1].to_string(),
                            cap[2].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0,
                        ));
                    } else if let Some(cap) = cs_java_method_re().captures(trimmed) {
                        let nm = &cap[1];
                        if !matches!(nm, "if" | "for" | "while" | "switch" | "catch" | "else" | "new") {
                            matched = Some((
                                "method".into(),
                                nm.to_string(),
                                clean_sig(trimmed),
                                opens > closes,
                                opens == 0,
                            ));
                        }
                    }
                }
                "kt" if depth <= 2 => {
                    if let Some(cap) = kt_type_re().captures(trimmed) {
                        matched = Some((
                            cap[1].to_string(),
                            cap[2].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0 && !trimmed.ends_with(';'),
                        ));
                    } else if let Some(cap) = kt_fn_re().captures(trimmed) {
                        matched = Some((
                            "fn".into(),
                            cap[1].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0 && !trimmed.contains('='),
                        ));
                    }
                }
                "php" if depth <= 2 && !trimmed.ends_with(';') => {
                    if let Some(cap) = php_type_re().captures(trimmed) {
                        matched = Some((
                            cap[1].to_string(),
                            cap[2].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0,
                        ));
                    } else if let Some(cap) = php_fn_re().captures(trimmed) {
                        matched = Some((
                            "fn".into(),
                            cap[1].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0,
                        ));
                    }
                }
                "proto" if depth <= 2 => {
                    if let Some(cap) = proto_decl_re().captures(trimmed) {
                        let k = cap[1].to_string();
                        let nm = cap[2].to_string();
                        matched = Some((
                            k.clone(),
                            nm,
                            clean_sig(trimmed),
                            opens > closes,
                            opens == 0 && k != "rpc" && !trimmed.ends_with(';'),
                        ));
                    }
                }
                _ => {}
            }

            if let Some((kind, name, signature, opened_now, may_open_later)) = matched {
                let sym_idx = symbols.len();
                symbols.push(Symbol {
                    kind,
                    name,
                    signature,
                    start_line: line_no,
                    end_line: line_no,
                    est_tokens: 0,
                });
                if opened_now {
                    open_stack.push((sym_idx, depth));
                } else if may_open_later {
                    pending_sym = Some((sym_idx, depth, 0));
                } else {
                    symbols[sym_idx].est_tokens = slice_est_tokens(lines, line_no, line_no);
                }
            }
        }

        depth = (depth + opens - closes).max(0);
        while let Some(&(_, target_d)) = open_stack.last() {
            if depth <= target_d {
                let (sym_idx, _) = open_stack.pop().unwrap();
                symbols[sym_idx].end_line = line_no;
                symbols[sym_idx].est_tokens =
                    slice_est_tokens(lines, symbols[sym_idx].start_line, line_no);
            } else {
                break;
            }
        }
    }

    let eof = lines.len().max(1);
    if let Some((ps_idx, _, _)) = pending_sym {
        symbols[ps_idx].est_tokens =
            slice_est_tokens(lines, symbols[ps_idx].start_line, symbols[ps_idx].end_line);
    }
    for (sym_idx, _) in open_stack {
        symbols[sym_idx].end_line = eof;
        symbols[sym_idx].est_tokens = slice_est_tokens(lines, symbols[sym_idx].start_line, eof);
    }
    symbols
}
