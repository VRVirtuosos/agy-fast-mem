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

fn brace_delta_line(line: &str, allow_single: bool, allow_bt: bool, in_block: &mut bool) -> (i32, i32) {
    let chars: Vec<char> = line.chars().collect();
    let mut opens = 0i32;
    let mut closes = 0i32;
    let mut str_d: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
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
            if c == '\\' && d != '`' {
                i += 2;
                continue;
            }
            if c == d {
                str_d = None;
            }
            i += 1;
            continue;
        }
        if c == '/' && next == Some('/') {
            break;
        }
        if c == '/' && next == Some('*') {
            *in_block = true;
            i += 2;
            continue;
        }
        if c == '"' || (c == '\'' && allow_single) || (c == '`' && allow_bt) {
            str_d = Some(c);
            i += 1;
            continue;
        }
        if c == '{' {
            opens += 1;
        } else if c == '}' {
            closes += 1;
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

/// Outliner for C-family & web languages: TS/JS (including Express/REST routes), Rust, Go, C, C++.
pub fn outline_clike(lang: &str, lines: &[&str]) -> Vec<Symbol> {
    let allow_single = matches!(lang, "js" | "ts");
    let allow_bt = matches!(lang, "js" | "ts" | "go");
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut open_stack: Vec<(usize, i32)> = Vec::new();
    let mut depth = 0i32;
    let mut in_block = false;

    for (idx, &raw_line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        let was_in_block = in_block;
        let (opens, closes) = brace_delta_line(raw_line, allow_single, allow_bt, &mut in_block);

        if !was_in_block && !trimmed.is_empty() && !trimmed.starts_with("//") && !trimmed.starts_with('*') {
            let mut matched: Option<(String, String, String, bool)> = None;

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
                        ));
                    } else if let Some(cap) = js_class_re().captures(trimmed) {
                        matched = Some((
                            cap[1].to_string(),
                            cap[2].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
                        ));
                    } else if let Some(cap) = js_fn_re().captures(trimmed) {
                        matched = Some((
                            "fn".into(),
                            cap[1].to_string(),
                            clean_sig(trimmed),
                            opens > closes,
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
                                ));
                            }
                        }
                    }
                }
                "rs" => {
                    if depth <= 1 {
                        if let Some(cap) = rs_decl_re().captures(trimmed) {
                            let kind = cap[1].to_string();
                            let raw_nm = cap[2].trim();
                            let nm = raw_nm
                                .split(['(', '{', ';', '='])
                                .next()
                                .unwrap_or(raw_nm)
                                .trim()
                                .to_string();
                            if !nm.is_empty() {
                                matched = Some((kind, nm, clean_sig(trimmed), opens > closes));
                            }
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
                            ));
                        } else if let Some(cap) = go_type_re().captures(trimmed) {
                            matched = Some((
                                cap[2].to_string(),
                                cap[1].to_string(),
                                clean_sig(trimmed),
                                opens > closes,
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
                        ));
                    } else if let Some(cap) = cpp_fn_re().captures(trimmed) {
                        let nm = &cap[1];
                        if !matches!(nm, "if" | "for" | "while" | "switch" | "catch" | "else") {
                            matched = Some((
                                "fn".into(),
                                nm.to_string(),
                                clean_sig(trimmed),
                                opens > closes,
                            ));
                        }
                    }
                }
                _ => {}
            }

            if let Some((kind, name, signature, tracks_block)) = matched {
                let sym_idx = symbols.len();
                symbols.push(Symbol {
                    kind,
                    name,
                    signature,
                    start_line: line_no,
                    end_line: line_no,
                    est_tokens: 0,
                });
                if tracks_block {
                    open_stack.push((sym_idx, depth));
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
    for (sym_idx, _) in open_stack {
        symbols[sym_idx].end_line = eof;
        symbols[sym_idx].est_tokens = slice_est_tokens(lines, symbols[sym_idx].start_line, eof);
    }
    symbols
}
