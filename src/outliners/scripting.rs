use crate::memory::split_sections;
use crate::outliners::{slice_est_tokens, Symbol};
use regex::Regex;
use std::sync::OnceLock;

fn py_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(\s*)(async\s+def|def|class)\s+([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid py regex")
    })
}

fn sql_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(CREATE(?:\s+OR\s+REPLACE)?(?:\s+TEMP(?:ORARY)?)?(?:\s+UNIQUE)?(?:\s+MATERIALIZED)?\s+(?:TABLE|VIEW|FUNCTION|PROCEDURE|INDEX|TRIGGER|POLICY|TYPE)|ALTER\s+TABLE)\s+(?:IF\s+NOT\s+EXISTS\s+|IF\s+EXISTS\s+)?([A-Za-z0-9_.\x22]+)",
        )
        .expect("valid sql regex")
    })
}

fn html_landmark_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)<(section|main|nav|header|footer|form|dialog|template|div|style|script)\b([^>]*)>"#,
        )
        .expect("valid html regex")
    })
}

fn html_attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)\b(id|data-tab|data-panel|data-view)\s*=\s*["']([^"']+)["']"#)
            .expect("valid html attr regex")
    })
}

fn sh_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:function\s+([A-Za-z_][A-Za-z0-9_-]*)|([A-Za-z_][A-Za-z0-9_-]*)\s*\(\s*\)\s*\{?)")
            .expect("valid sh fn regex")
    })
}

fn ps1_fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^\s*(function|filter|workflow)\s+([A-Za-z_][A-Za-z0-9_-]*)")
            .expect("valid ps1 fn regex")
    })
}

fn make_target_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^([A-Za-z0-9_./-]+)\s*::?\s*(?:[^=]|$)").expect("valid makefile regex")
    })
}

fn py_paren_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut str_d: Option<char> = None;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(d) = str_d {
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == d {
                str_d = None;
            }
            i += 1;
            continue;
        }
        if c == '#' {
            break;
        }
        if c == '"' || c == '\'' {
            str_d = Some(c);
            i += 1;
            continue;
        }
        if c == '(' || c == '[' {
            delta += 1;
        } else if c == ')' || c == ']' {
            delta -= 1;
        }
        i += 1;
    }
    delta
}

fn outline_python(lines: &[&str]) -> Vec<Symbol> {
    let mut syms: Vec<Symbol> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new(); // (sym_idx, indent)
    let mut sig_parens = 0i32;
    let mut triple_delim: Option<&'static str> = None;

    for (idx, &line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim();

        if let Some(delim) = triple_delim {
            if trimmed.matches(delim).count() % 2 == 1 {
                triple_delim = None;
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Track multi-line PEP-8 / Black function or class signatures before checking indent-pop
        if sig_parens > 0 {
            sig_parens = (sig_parens + py_paren_delta(line)).max(0);
            continue;
        }
        if trimmed.starts_with("\"\"\"") && trimmed.matches("\"\"\"").count() % 2 == 1 {
            triple_delim = Some("\"\"\"");
            continue;
        }
        if trimmed.starts_with("'''") && trimmed.matches("'''").count() % 2 == 1 {
            triple_delim = Some("'''");
            continue;
        }

        let indent = line.len() - line.trim_start().len();
        while let Some(&(_, open_ind)) = stack.last() {
            if indent <= open_ind {
                let (sym_idx, _) = stack.pop().unwrap();
                let end_l = line_no.saturating_sub(1).max(syms[sym_idx].start_line);
                syms[sym_idx].end_line = end_l;
                syms[sym_idx].est_tokens = slice_est_tokens(lines, syms[sym_idx].start_line, end_l);
            } else {
                break;
            }
        }
        if let Some(cap) = py_re().captures(line) {
            let kind_raw = &cap[2];
            let kind = if kind_raw == "class" { "class" } else { "fn" };
            let name = cap[3].to_string();
            let sig = trimmed.trim_end_matches(':').chars().take(100).collect();
            let sym_idx = syms.len();
            syms.push(Symbol {
                kind: kind.into(),
                name,
                signature: sig,
                start_line: line_no,
                end_line: line_no,
                est_tokens: 0,
            });
            stack.push((sym_idx, indent));
            sig_parens = py_paren_delta(line).max(0);
        }
    }

    let eof = lines.len().max(1);
    for (sym_idx, _) in stack {
        syms[sym_idx].end_line = eof;
        syms[sym_idx].est_tokens = slice_est_tokens(lines, syms[sym_idx].start_line, eof);
    }
    syms
}

fn outline_sql(lines: &[&str]) -> Vec<Symbol> {
    let mut syms = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            i += 1;
            continue;
        }
        if let Some(cap) = sql_re().captures(trimmed) {
            let start_line = i + 1;
            let verb = cap[1]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_uppercase();
            let target = cap[2].trim_matches('"').to_string();
            let kind = if verb.contains("TABLE") {
                "table"
            } else if verb.contains("FUNCTION") || verb.contains("PROCEDURE") {
                "fn"
            } else if verb.contains("INDEX") {
                "index"
            } else if verb.contains("VIEW") {
                "view"
            } else if verb.contains("TRIGGER") {
                "trigger"
            } else if verb.contains("POLICY") {
                "policy"
            } else {
                "ddl"
            };
            let sig = trimmed.chars().take(100).collect::<String>();
            let mut in_dollar = false;
            let mut end_line = start_line;
            while i < lines.len() {
                let l = lines[i];
                let dollar_count = l.matches("$$").count();
                if dollar_count % 2 == 1 {
                    in_dollar = !in_dollar;
                }
                end_line = i + 1;
                if !in_dollar && l.contains(';') {
                    break;
                }
                i += 1;
            }
            syms.push(Symbol {
                kind: kind.into(),
                name: format!("{verb} {target}"),
                signature: sig,
                start_line,
                end_line,
                est_tokens: slice_est_tokens(lines, start_line, end_line),
            });
        }
        i += 1;
    }
    syms
}

fn outline_html(lines: &[&str]) -> Vec<Symbol> {
    let mut syms = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(cap) = html_landmark_re().captures(line) {
            let tag = cap[1].to_lowercase();
            let attrs = &cap[2];
            let label = html_attr_re()
                .captures(attrs)
                .map(|a| format!("<{tag} {}=\"{}\">", &a[1], &a[2]));
            let include = matches!(tag.as_str(), "script" | "style" | "template" | "main" | "dialog")
                || label.is_some();
            if include {
                let start_line = i + 1;
                let name = label.unwrap_or_else(|| format!("<{tag}>"));
                let open_pat = format!("<{tag}");
                let close_pat = format!("</{tag}>");
                let mut depth = 0i32;
                let mut end_line = start_line;
                let mut j = i;
                while j < lines.len() {
                    let low = lines[j].to_lowercase();
                    depth += low.matches(&open_pat).count() as i32;
                    depth -= low.matches(&close_pat).count() as i32;
                    end_line = j + 1;
                    if depth <= 0 || low.contains(&close_pat) && matches!(tag.as_str(), "script" | "style") {
                        break;
                    }
                    j += 1;
                }
                syms.push(Symbol {
                    kind: tag.clone(),
                    name: name.clone(),
                    signature: name,
                    start_line,
                    end_line,
                    est_tokens: slice_est_tokens(lines, start_line, end_line),
                });
                if matches!(tag.as_str(), "script" | "style") {
                    i = j;
                }
            }
        }
        i += 1;
    }
    syms
}

fn outline_brace_blocks(lines: &[&str], kind_fn: impl Fn(&str) -> Option<(String, String)>) -> Vec<Symbol> {
    let mut syms: Vec<Symbol> = Vec::new();
    let mut stack: Vec<(usize, i32)> = Vec::new();
    let mut depth = 0i32;

    for (idx, &line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim();
        let opens = line.chars().filter(|&c| c == '{').count() as i32;
        let closes = line.chars().filter(|&c| c == '}').count() as i32;

        if depth <= 1 && !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with("/*") {
            if let Some((kind, name)) = kind_fn(trimmed) {
                let sym_idx = syms.len();
                syms.push(Symbol {
                    kind,
                    name: name.clone(),
                    signature: trimmed.trim_end_matches('{').trim().chars().take(100).collect(),
                    start_line: line_no,
                    end_line: line_no,
                    est_tokens: 0,
                });
                if opens > closes {
                    stack.push((sym_idx, depth));
                } else {
                    syms[sym_idx].est_tokens = slice_est_tokens(lines, line_no, line_no);
                }
            }
        }

        depth = (depth + opens - closes).max(0);
        while let Some(&(_, target_d)) = stack.last() {
            if depth <= target_d {
                let (sym_idx, _) = stack.pop().unwrap();
                syms[sym_idx].end_line = line_no;
                syms[sym_idx].est_tokens = slice_est_tokens(lines, syms[sym_idx].start_line, line_no);
            } else {
                break;
            }
        }
    }
    let eof = lines.len().max(1);
    for (sym_idx, _) in stack {
        syms[sym_idx].end_line = eof;
        syms[sym_idx].est_tokens = slice_est_tokens(lines, syms[sym_idx].start_line, eof);
    }
    syms
}

fn outline_ini_or_toml(lines: &[&str]) -> Vec<Symbol> {
    let mut syms: Vec<Symbol> = Vec::new();
    for (idx, &line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') && t.len() >= 3 {
            let line_no = idx + 1;
            if let Some(prev) = syms.last_mut() {
                prev.end_line = line_no.saturating_sub(1).max(prev.start_line);
                prev.est_tokens = slice_est_tokens(lines, prev.start_line, prev.end_line);
            }
            let name = t.trim_matches(['[', ']']).trim().to_string();
            syms.push(Symbol {
                kind: "section".into(),
                name,
                signature: t.to_string(),
                start_line: line_no,
                end_line: lines.len().max(1),
                est_tokens: 0,
            });
        }
    }
    if let Some(last) = syms.last_mut() {
        last.end_line = lines.len().max(1);
        last.est_tokens = slice_est_tokens(lines, last.start_line, last.end_line);
    }
    syms
}

fn outline_json_or_yaml(lang: &str, lines: &[&str]) -> Vec<Symbol> {
    let mut syms: Vec<Symbol> = Vec::new();
    for (idx, &line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if lang == "json" {
            // Top-level keys indented 2 spaces inside root `{`
            if line.starts_with("  \"") || line.starts_with("\t\"") {
                let t = line.trim();
                if let Some(colon) = t.find("\":") {
                    let key = t[1..colon].to_string();
                    if let Some(prev) = syms.last_mut() {
                        prev.end_line = line_no.saturating_sub(1).max(prev.start_line);
                        prev.est_tokens = slice_est_tokens(lines, prev.start_line, prev.end_line);
                    }
                    syms.push(Symbol {
                        kind: "key".into(),
                        name: key.clone(),
                        signature: format!("\"{key}\""),
                        start_line: line_no,
                        end_line: lines.len().max(1),
                        est_tokens: 0,
                    });
                }
            }
        } else {
            // YAML top-level keys (0 indent)
            if !line.starts_with(' ')
                && !line.starts_with('\t')
                && !line.starts_with('#')
                && !line.starts_with('-')
            {
                if let Some((k, _)) = line.split_once(':') {
                    let key = k.trim().to_string();
                    if !key.is_empty() {
                        if let Some(prev) = syms.last_mut() {
                            prev.end_line = line_no.saturating_sub(1).max(prev.start_line);
                            prev.est_tokens = slice_est_tokens(lines, prev.start_line, prev.end_line);
                        }
                        syms.push(Symbol {
                            kind: "key".into(),
                            name: key.clone(),
                            signature: format!("{key}:"),
                            start_line: line_no,
                            end_line: lines.len().max(1),
                            est_tokens: 0,
                        });
                    }
                }
            }
        }
    }
    if let Some(last) = syms.last_mut() {
        last.end_line = lines.len().max(1);
        last.est_tokens = slice_est_tokens(lines, last.start_line, last.end_line);
    }
    syms
}

fn rb_decl_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(module|class|def)\s+([A-Za-z_][A-Za-z0-9_:.?!=]*)")
            .expect("valid ruby decl regex")
    })
}

/// Ruby outliner with postfix-`if`/`unless`-safe block tracking (counts statement-leading openers + trailing `do`).
fn outline_ruby(lines: &[&str]) -> Vec<Symbol> {
    let mut syms: Vec<Symbol> = Vec::new();
    let mut stack: Vec<(usize, i32)> = Vec::new();
    let mut depth = 0i32;

    for (idx, &raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let code = raw.split('#').next().unwrap_or(raw);
        let t = code.trim();
        if t.is_empty() {
            continue;
        }
        let first_tok = t
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or("");
        let mut opens = 0i32;
        let mut closes = 0i32;

        if matches!(
            first_tok,
            "module" | "class" | "def" | "if" | "unless" | "while" | "until" | "for" | "case" | "begin"
        ) || t.ends_with(" do")
            || t.contains(" do |")
            || t.contains(" do|")
            || t == "do"
        {
            opens += 1;
        }
        if first_tok == "end" || t.ends_with(" end") || t.ends_with(";end") {
            closes += 1;
        }

        if let Some(cap) = rb_decl_re().captures(t) {
            let kind_raw = &cap[1];
            let kind = if kind_raw == "def" { "fn" } else { kind_raw };
            let name = cap[2].to_string();
            let sig: String = t.chars().take(100).collect();
            let sym_idx = syms.len();
            syms.push(Symbol {
                kind: kind.into(),
                name,
                signature: sig,
                start_line: line_no,
                end_line: line_no,
                est_tokens: 0,
            });
            if opens > closes {
                stack.push((sym_idx, depth));
            } else {
                syms[sym_idx].est_tokens = slice_est_tokens(lines, line_no, line_no);
            }
        }

        depth = (depth + opens - closes).max(0);
        while let Some(&(_, target_d)) = stack.last() {
            if depth <= target_d {
                let (sym_idx, _) = stack.pop().unwrap();
                syms[sym_idx].end_line = line_no;
                syms[sym_idx].est_tokens = slice_est_tokens(lines, syms[sym_idx].start_line, line_no);
            } else {
                break;
            }
        }
    }

    let eof = lines.len().max(1);
    for (sym_idx, _) in stack {
        syms[sym_idx].end_line = eof;
        syms[sym_idx].est_tokens = slice_est_tokens(lines, syms[sym_idx].start_line, eof);
    }
    syms
}

pub fn outline_scripting(lang: &str, display_path: &str, content: &str, lines: &[&str]) -> Vec<Symbol> {
    match lang {
        "py" => outline_python(lines),
        "rb" => outline_ruby(lines),
        "sql" => outline_sql(lines),
        "html" => outline_html(lines),
        "md" => split_sections("file", display_path, display_path, content)
            .into_iter()
            .filter(|s| s.level > 0)
            .map(|s| Symbol {
                kind: format!("h{}", s.level),
                name: s.heading.clone(),
                signature: format!("{} {}", "#".repeat(s.level), s.heading),
                start_line: s.start_line,
                end_line: s.end_line,
                est_tokens: slice_est_tokens(lines, s.start_line, s.end_line),
            })
            .collect(),
        "css" => outline_brace_blocks(lines, |t| {
            if t.ends_with('{') {
                let sel = t.trim_end_matches('{').trim();
                let kind = if sel.starts_with('@') { "at-rule" } else { "rule" };
                Some((kind.into(), sel.chars().take(80).collect()))
            } else {
                None
            }
        }),
        "sh" => outline_brace_blocks(lines, |t| {
            sh_fn_re().captures(t).and_then(|c| {
                let nm = c.get(1).or_else(|| c.get(2))?.as_str();
                Some(("fn".into(), nm.to_string()))
            })
        }),
        "ps1" => outline_brace_blocks(lines, |t| {
            ps1_fn_re()
                .captures(t)
                .map(|c| (c[1].to_lowercase(), c[2].to_string()))
        }),
        "caddy" => outline_brace_blocks(lines, |t| {
            if t.ends_with('{') {
                let hdr = t.trim_end_matches('{').trim();
                let kind = if hdr.starts_with("handle") || hdr.starts_with("route") {
                    "block"
                } else {
                    "site"
                };
                Some((kind.into(), hdr.chars().take(80).collect()))
            } else {
                None
            }
        }),
        "ini" | "toml" => outline_ini_or_toml(lines),
        "json" | "yaml" => outline_json_or_yaml(lang, lines),
        "dockerfile" => lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                let t = l.trim();
                if t.to_uppercase().starts_with("FROM ") {
                    Some(Symbol {
                        kind: "stage".into(),
                        name: t.to_string(),
                        signature: t.to_string(),
                        start_line: i + 1,
                        end_line: i + 1,
                        est_tokens: slice_est_tokens(lines, i + 1, i + 1),
                    })
                } else {
                    None
                }
            })
            .collect(),
        "makefile" => lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                if l.starts_with('\t') || l.starts_with(' ') || l.starts_with('#') {
                    return None;
                }
                make_target_re().captures(l).map(|c| Symbol {
                    kind: "target".into(),
                    name: c[1].to_string(),
                    signature: l.trim().chars().take(90).collect(),
                    start_line: i + 1,
                    end_line: i + 1,
                    est_tokens: slice_est_tokens(lines, i + 1, i + 1),
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}
