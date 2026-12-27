use crate::outliners::{slice_est_tokens, Symbol};
use regex::Regex;
use std::sync::OnceLock;

fn fn_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:local\s+)?function\s+([A-Za-z_][A-Za-z0-9_.:]*)\s*\(([^)]*)\)")
            .expect("valid lua fn regex")
    })
}

fn type_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(?:export\s+)?type\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*=")
            .expect("valid luau type regex")
    })
}

fn slua_event_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"LLEvents\s*[:.]\s*(?:on|once)\s*\(\s*["']([^"']+)["']"#)
            .expect("valid slua event regex")
    })
}

fn slua_timer_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"LLTimers\s*[:.]\s*(every|once)\s*\(").expect("valid slua timer regex")
    })
}

fn strip_lua_comment(line: &str, in_long_bracket: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_str: Option<u8> = None;

    while i < bytes.len() {
        if *in_long_bracket {
            if i + 1 < bytes.len() && bytes[i] == b']' && bytes[i + 1] == b']' {
                *in_long_bracket = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        let b = bytes[i];
        if let Some(q) = in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_str = None;
            }
            out.push(' ');
            i += 1;
            continue;
        }
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            if i + 3 < bytes.len() && bytes[i + 2] == b'[' && bytes[i + 3] == b'[' {
                *in_long_bracket = true;
                i += 4;
                continue;
            }
            break;
        }
        // Multi-line Lua/Luau long string literal `[[ ... ]]`
        if b == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            *in_long_bracket = true;
            out.push(' ');
            i += 2;
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_str = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

fn count_lua_block_delta(clean: &str) -> (i32, i32) {
    let mut opens = 0i32;
    let mut closes = 0i32;
    let mut has_elseif = 0i32;
    let mut has_if = false;
    let mut has_then = false;
    let mut has_else = false;
    let mut has_end = false;

    for tok in clean.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        match tok {
            "function" | "then" | "do" | "repeat" => {
                opens += 1;
                if tok == "then" {
                    has_then = true;
                }
            }
            "elseif" => has_elseif += 1,
            "if" => has_if = true,
            "else" => has_else = true,
            "end" | "until" => {
                closes += 1;
                if tok == "end" {
                    has_end = true;
                }
            }
            _ => {}
        }
    }
    // `elseif ... then` does NOT have its own matching `end` in Lua/Luau!
    opens = (opens - has_elseif).max(0);

    // Single-line Luau expression `local x = if cond then a else b` (or `return if ...`) has NO `end`
    let t = clean.trim();
    if has_if
        && has_then
        && has_else
        && !has_end
        && !t.starts_with("if ")
        && !t.starts_with("if(")
        && (t.contains("= if ") || t.contains("= if(") || t.starts_with("return if "))
    {
        opens = (opens - 1).max(0);
    }
    (opens, closes)
}

/// First-class SLua / Luau / Lua outliner:
/// extracts Luau `type`/`export type`, `local function`/`function M:bar`,
/// and Second Life `LLEvents:on("...", ...)` / `LLTimers:every/once(...)` handlers.
pub fn outline_slua(lines: &[&str]) -> Vec<Symbol> {
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut open_stack: Vec<(usize, i32)> = Vec::new();
    let mut depth = 0i32;
    let mut in_long_comment = false;

    for (idx, &raw_line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let clean = strip_lua_comment(raw_line, &mut in_long_comment);
        let trimmed = raw_line.trim();
        let (opens, closes) = count_lua_block_delta(&clean);

        if let Some(cap) = type_re().captures(&clean) {
            let name = cap[1].to_string();
            let sig = trimmed.chars().take(100).collect::<String>();
            symbols.push(Symbol {
                kind: "type".into(),
                name,
                signature: sig,
                start_line: line_no,
                end_line: line_no,
                est_tokens: slice_est_tokens(lines, line_no, line_no),
            });
        } else if let Some(cap) = fn_re().captures(&clean) {
            let name = cap[1].to_string();
            let sig = trimmed.chars().take(100).collect::<String>();
            let sym_idx = symbols.len();
            symbols.push(Symbol {
                kind: "fn".into(),
                name,
                signature: sig,
                start_line: line_no,
                end_line: line_no,
                est_tokens: 0,
            });
            if opens > closes {
                open_stack.push((sym_idx, depth));
            } else {
                symbols[sym_idx].est_tokens = slice_est_tokens(lines, line_no, line_no);
            }
        } else if let Some(cap) = slua_event_re().captures(raw_line) {
            let ev_name = format!("LLEvents.{}", &cap[1]);
            let sig = trimmed.chars().take(100).collect::<String>();
            let sym_idx = symbols.len();
            symbols.push(Symbol {
                kind: "event".into(),
                name: ev_name,
                signature: sig,
                start_line: line_no,
                end_line: line_no,
                est_tokens: 0,
            });
            if opens > closes {
                open_stack.push((sym_idx, depth));
            } else {
                symbols[sym_idx].est_tokens = slice_est_tokens(lines, line_no, line_no);
            }
        } else if let Some(cap) = slua_timer_re().captures(raw_line) {
            let name = format!("LLTimers.{}@L{line_no}", &cap[1]);
            let sig = trimmed.chars().take(100).collect::<String>();
            let sym_idx = symbols.len();
            symbols.push(Symbol {
                kind: "timer".into(),
                name,
                signature: sig,
                start_line: line_no,
                end_line: line_no,
                est_tokens: 0,
            });
            if opens > closes {
                open_stack.push((sym_idx, depth));
            } else {
                symbols[sym_idx].est_tokens = slice_est_tokens(lines, line_no, line_no);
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
