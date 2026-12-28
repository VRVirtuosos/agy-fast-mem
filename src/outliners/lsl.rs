use crate::outliners::{check_brace_balance, slice_est_tokens, Symbol};
use std::collections::HashSet;

const LSL_TYPES: &[&str] = &[
    "integer", "float", "string", "key", "vector", "rotation", "list",
];

fn is_lsl_type(tok: &str) -> bool {
    LSL_TYPES.contains(&tok)
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Strips `//`, `/* ... */`, and string literal contents (including multi-line LSL strings)
/// while keeping structural tokens (`{`, `}`, `(`, `)`, `;`).
fn strip_lsl_comments_and_strings(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut in_block = false;
    let mut in_str = false;

    for line in lines {
        let chars: Vec<char> = line.chars().collect();
        let mut clean = String::with_capacity(line.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            if in_block {
                if c == '*' && next == Some('/') {
                    in_block = false;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if in_str {
                if c == '\\' {
                    i += 2;
                    continue;
                }
                if c == '"' {
                    in_str = false;
                    clean.push('"');
                }
                i += 1;
                continue;
            }
            if c == '/' && next == Some('/') {
                break;
            }
            if c == '/' && next == Some('*') {
                in_block = true;
                i += 2;
                continue;
            }
            if c == '"' {
                in_str = true;
                clean.push('"');
                i += 1;
                continue;
            }
            clean.push(c);
            i += 1;
        }
        out.push(clean);
    }
    out
}

fn extract_version_header(lines: &[&str]) -> Option<String> {
    for line in lines.iter().take(6) {
        let t = line.trim();
        let low = t.to_lowercase();
        if let Some(pos) = low.find("@version") {
            let rest = t[pos + "@version".len()..].trim();
            let ver = rest.split_whitespace().next().unwrap_or("");
            if !ver.is_empty() {
                return Some(ver.to_string());
            }
        }
    }
    None
}

fn parse_func_or_event_header(code: &str) -> Option<(Option<&str>, String, String)> {
    let trimmed = code.split('{').next().unwrap_or(code).trim();
    if trimmed.is_empty() || trimmed.ends_with(';') || trimmed.contains('=') {
        return None;
    }
    let open_paren = trimmed.find('(')?;
    let close_paren = trimmed.rfind(')')?;
    if close_paren < open_paren {
        return None;
    }
    let after = trimmed[close_paren + 1..].trim();
    if !after.is_empty() {
        return None;
    }

    let before = trimmed[..open_paren].trim();
    let parts: Vec<&str> = before.split_whitespace().collect();
    let (ret_type, name) = match parts.as_slice() {
        [single] => (None, *single),
        [ty, nm] if is_lsl_type(ty) => (Some(*ty), *nm),
        _ => return None,
    };

    if name.is_empty()
        || !name.chars().all(is_ident_char)
        || matches!(
            name,
            "if" | "else" | "for" | "while" | "do" | "return" | "jump" | "state" | "default"
        )
    {
        return None;
    }

    let sig = trimmed.to_string();
    Some((ret_type, name.to_string(), sig))
}

fn parse_state_header(code: &str) -> Option<String> {
    let trimmed = code.split('{').next().unwrap_or(code).trim();
    if trimmed == "default" {
        return Some("default".to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("state ") {
        let name = rest.trim();
        if !name.is_empty() && name.chars().all(is_ident_char) && !trimmed.ends_with(';') {
            return Some(name.to_string());
        }
    }
    None
}

fn parse_global_decl(code: &str) -> Option<(String, String)> {
    let trimmed = code.trim();
    if (!trimmed.ends_with(';') && !trimmed.contains('='))
        || trimmed.contains('(')
        || trimmed.contains('{')
    {
        return None;
    }
    let mut parts = trimmed.split_whitespace();
    let ty = parts.next()?;
    if !is_lsl_type(ty) {
        return None;
    }
    let rest = parts.next()?;
    let name: String = rest.chars().take_while(|&c| is_ident_char(c)).collect();
    if name.is_empty() {
        return None;
    }
    let sig = trimmed.chars().take(90).collect::<String>();
    Some((name, sig))
}

#[derive(Clone)]
enum PendingKind {
    Fn { name: String, sig: String },
    State { name: String },
    Event { name: String, sig: String },
}

struct OpenBlock {
    sym_idx: usize,
    target_depth: i32,
    is_state: bool,
}

/// First-class Second Life LSL outliner:
/// extracts `@version`, globals, user functions, `default` / named `state` blocks,
/// and state-scoped event handlers (`default.http_response`, `running.timer`, etc.)
/// plus Mono KB size and duplicate/brace-hygiene warnings.
pub fn outline_lsl(lines: &[&str], byte_len: usize) -> (Vec<Symbol>, Option<String>, Vec<String>) {
    let cleaned = strip_lsl_comments_and_strings(lines);
    let mut symbols: Vec<Symbol> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut open_blocks: Vec<OpenBlock> = Vec::new();
    let mut active_state: Option<String> = None;
    let mut pending: Option<(PendingKind, usize)> = None;
    // Buffers a multi-line LSL function/event header: (start_line, is_event, accumulated_header, lines_waited)
    let mut header_buf: Option<(usize, bool, String, usize)> = None;

    let mut seen_fns: HashSet<String> = HashSet::new();
    let mut seen_events: HashSet<String> = HashSet::new();
    let mut state_count = 0usize;
    let mut fn_count = 0usize;
    let mut event_count = 0usize;

    let mut depth: i32 = 0;

    for (idx, code_line) in cleaned.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = code_line.trim();
        let opens = code_line.chars().filter(|&c| c == '{').count() as i32;
        let closes = code_line.chars().filter(|&c| c == '}').count() as i32;

        // Continue accumulating a multi-line LSL function/event parameter list up to `)`
        if let Some((h_start, is_ev, mut acc, waited)) = header_buf.take() {
            if !trimmed.is_empty() {
                acc.push(' ');
                acc.push_str(trimmed);
            }
            if acc.contains(')') {
                if let Some((ret_ty, nm, sig)) = parse_func_or_event_header(&acc) {
                    if !is_ev {
                        if opens > 0 {
                            fn_count += 1;
                            if !seen_fns.insert(nm.clone()) {
                                warnings.push(format!("duplicate LSL function `{nm}` at L{h_start}"));
                            }
                            let sym_idx = symbols.len();
                            symbols.push(Symbol {
                                kind: "fn".into(),
                                name: nm,
                                signature: sig,
                                start_line: h_start,
                                end_line: line_no,
                                est_tokens: 0,
                            });
                            open_blocks.push(OpenBlock {
                                sym_idx,
                                target_depth: 0,
                                is_state: false,
                            });
                        } else {
                            pending = Some((PendingKind::Fn { name: nm, sig }, h_start));
                        }
                    } else if ret_ty.is_none() {
                        if opens > 0 {
                            event_count += 1;
                            let st = active_state.as_deref().unwrap_or("default");
                            let scoped = format!("{st}.{nm}");
                            if !seen_events.insert(scoped.clone()) {
                                warnings.push(format!(
                                    "duplicate LSL event handler `{scoped}` at L{h_start}"
                                ));
                            }
                            let sym_idx = symbols.len();
                            symbols.push(Symbol {
                                kind: "event".into(),
                                name: scoped,
                                signature: format!("{st}.{sig}"),
                                start_line: h_start,
                                end_line: line_no,
                                est_tokens: 0,
                            });
                            open_blocks.push(OpenBlock {
                                sym_idx,
                                target_depth: 1,
                                is_state: false,
                            });
                        } else {
                            pending = Some((PendingKind::Event { name: nm, sig }, h_start));
                        }
                    }
                }
            } else if !trimmed.ends_with(';') && waited < 12 {
                header_buf = Some((h_start, is_ev, acc, waited + 1));
            }
            depth += opens - closes;
            while let Some(top) = open_blocks.last() {
                if depth <= top.target_depth {
                    let closed = open_blocks.pop().unwrap();
                    symbols[closed.sym_idx].end_line = line_no;
                    symbols[closed.sym_idx].est_tokens =
                        slice_est_tokens(lines, symbols[closed.sym_idx].start_line, line_no);
                    if closed.is_state {
                        active_state = None;
                    }
                } else {
                    break;
                }
            }
            continue;
        }

        // Check if a pending Allman-style header opens its `{` on this line
        if let Some((pend_kind, pend_line)) = pending.take() {
            if trimmed.starts_with('{') {
                match pend_kind {
                    PendingKind::Fn { name, sig } => {
                        fn_count += 1;
                        if !seen_fns.insert(name.clone()) {
                            warnings.push(format!("duplicate LSL function `{name}` at L{pend_line}"));
                        }
                        let sym_idx = symbols.len();
                        symbols.push(Symbol {
                            kind: "fn".into(),
                            name,
                            signature: sig,
                            start_line: pend_line,
                            end_line: line_no,
                            est_tokens: 0,
                        });
                        open_blocks.push(OpenBlock {
                            sym_idx,
                            target_depth: 0,
                            is_state: false,
                        });
                    }
                    PendingKind::State { name } => {
                        state_count += 1;
                        active_state = Some(name.clone());
                        let sig = if name == "default" {
                            "default".to_string()
                        } else {
                            format!("state {name}")
                        };
                        let sym_idx = symbols.len();
                        symbols.push(Symbol {
                            kind: "state".into(),
                            name,
                            signature: sig,
                            start_line: pend_line,
                            end_line: line_no,
                            est_tokens: 0,
                        });
                        open_blocks.push(OpenBlock {
                            sym_idx,
                            target_depth: 0,
                            is_state: true,
                        });
                    }
                    PendingKind::Event { name, sig } => {
                        event_count += 1;
                        let st = active_state.as_deref().unwrap_or("default");
                        let scoped = format!("{st}.{name}");
                        if !seen_events.insert(scoped.clone()) {
                            warnings.push(format!(
                                "duplicate LSL event handler `{scoped}` at L{pend_line}"
                            ));
                        }
                        let sym_idx = symbols.len();
                        symbols.push(Symbol {
                            kind: "event".into(),
                            name: scoped,
                            signature: format!("{st}.{sig}"),
                            start_line: pend_line,
                            end_line: line_no,
                            est_tokens: 0,
                        });
                        open_blocks.push(OpenBlock {
                            sym_idx,
                            target_depth: 1,
                            is_state: false,
                        });
                    }
                }
            } else if trimmed.is_empty() {
                // Keep pending across blank lines between header and `{`
                pending = Some((pend_kind, pend_line));
            }
        }

        if depth == 0 && !trimmed.is_empty() {
            if let Some(st_name) = parse_state_header(trimmed) {
                if opens > 0 {
                    state_count += 1;
                    active_state = Some(st_name.clone());
                    let sig = if st_name == "default" {
                        "default".to_string()
                    } else {
                        format!("state {st_name}")
                    };
                    let sym_idx = symbols.len();
                    symbols.push(Symbol {
                        kind: "state".into(),
                        name: st_name,
                        signature: sig,
                        start_line: line_no,
                        end_line: line_no,
                        est_tokens: 0,
                    });
                    open_blocks.push(OpenBlock {
                        sym_idx,
                        target_depth: 0,
                        is_state: true,
                    });
                    // Also handle single-line `default { state_entry() { ... } }` declarations
                    if let Some(after_brace) = trimmed.split_once('{').map(|(_, r)| r.trim()) {
                        if let Some((None, ev_name, ev_sig)) = parse_func_or_event_header(after_brace) {
                            if after_brace.contains('{') {
                                event_count += 1;
                                let st = active_state.as_deref().unwrap_or("default");
                                let scoped = format!("{st}.{ev_name}");
                                if !seen_events.insert(scoped.clone()) {
                                    warnings.push(format!(
                                        "duplicate LSL event handler `{scoped}` at L{line_no}"
                                    ));
                                }
                                let ev_idx = symbols.len();
                                symbols.push(Symbol {
                                    kind: "event".into(),
                                    name: scoped,
                                    signature: format!("{st}.{ev_sig}"),
                                    start_line: line_no,
                                    end_line: line_no,
                                    est_tokens: 0,
                                });
                                open_blocks.push(OpenBlock {
                                    sym_idx: ev_idx,
                                    target_depth: 1,
                                    is_state: false,
                                });
                            }
                        }
                    }
                } else {
                    pending = Some((PendingKind::State { name: st_name }, line_no));
                }
            } else if let Some((_ret, fn_name, sig)) = parse_func_or_event_header(trimmed) {
                if opens > 0 {
                    fn_count += 1;
                    if !seen_fns.insert(fn_name.clone()) {
                        warnings.push(format!("duplicate LSL function `{fn_name}` at L{line_no}"));
                    }
                    let sym_idx = symbols.len();
                    symbols.push(Symbol {
                        kind: "fn".into(),
                        name: fn_name,
                        signature: sig,
                        start_line: line_no,
                        end_line: line_no,
                        est_tokens: 0,
                    });
                    open_blocks.push(OpenBlock {
                        sym_idx,
                        target_depth: 0,
                        is_state: false,
                    });
                } else {
                    pending = Some((
                        PendingKind::Fn {
                            name: fn_name,
                            sig,
                        },
                        line_no,
                    ));
                }
            } else if let Some((g_name, sig)) = parse_global_decl(trimmed) {
                symbols.push(Symbol {
                    kind: "global".into(),
                    name: g_name,
                    signature: sig,
                    start_line: line_no,
                    end_line: line_no,
                    est_tokens: slice_est_tokens(lines, line_no, line_no),
                });
            } else if trimmed.contains('(')
                && !trimmed.contains(')')
                && !trimmed.contains('=')
                && !trimmed.ends_with(';')
            {
                header_buf = Some((line_no, false, trimmed.to_string(), 0));
            }
        } else if depth == 1 && active_state.is_some() && !trimmed.is_empty() {
            if let Some((None, ev_name, sig)) = parse_func_or_event_header(trimmed) {
                if opens > 0 {
                    event_count += 1;
                    let st = active_state.as_deref().unwrap_or("default");
                    let scoped = format!("{st}.{ev_name}");
                    if !seen_events.insert(scoped.clone()) {
                        warnings.push(format!(
                            "duplicate LSL event handler `{scoped}` at L{line_no}"
                        ));
                    }
                    let sym_idx = symbols.len();
                    symbols.push(Symbol {
                        kind: "event".into(),
                        name: scoped,
                        signature: format!("{st}.{sig}"),
                        start_line: line_no,
                        end_line: line_no,
                        est_tokens: 0,
                    });
                    open_blocks.push(OpenBlock {
                        sym_idx,
                        target_depth: 1,
                        is_state: false,
                    });
                } else {
                    pending = Some((
                        PendingKind::Event {
                            name: ev_name,
                            sig,
                        },
                        line_no,
                    ));
                }
            } else if trimmed.contains('(')
                && !trimmed.contains(')')
                && !trimmed.contains('=')
                && !trimmed.ends_with(';')
            {
                header_buf = Some((line_no, true, trimmed.to_string(), 0));
            }
        }

        depth += opens - closes;

        while let Some(top) = open_blocks.last() {
            if depth <= top.target_depth {
                let closed = open_blocks.pop().unwrap();
                symbols[closed.sym_idx].end_line = line_no;
                symbols[closed.sym_idx].est_tokens =
                    slice_est_tokens(lines, symbols[closed.sym_idx].start_line, line_no);
                if closed.is_state {
                    active_state = None;
                }
            } else {
                break;
            }
        }
    }

    // Close any unterminated blocks gracefully at EOF
    let eof = lines.len().max(1);
    for rem in open_blocks {
        symbols[rem.sym_idx].end_line = eof;
        symbols[rem.sym_idx].est_tokens =
            slice_est_tokens(lines, symbols[rem.sym_idx].start_line, eof);
    }

    // Compact dense global blocks (>6 globals) into 1 grouped range while keeping states, fns, and events explicit
    let global_indices: Vec<usize> = symbols
        .iter()
        .enumerate()
        .filter_map(|(i, s)| if s.kind == "global" { Some(i) } else { None })
        .collect();
    if global_indices.len() > 6 {
        let first_g = symbols[global_indices[0]].start_line;
        let last_g = symbols[*global_indices.last().unwrap()].end_line;
        let g_cnt = global_indices.len();
        let sample_names: Vec<String> = global_indices
            .iter()
            .take(5)
            .map(|&i| symbols[i].name.clone())
            .collect();
        let grouped = Symbol {
            kind: "globals".into(),
            name: format!("{g_cnt} globals ({}, ...)", sample_names.join(", ")),
            signature: format!("// {g_cnt} global declarations: {}, ...", sample_names.join(", ")),
            start_line: first_g,
            end_line: last_g,
            est_tokens: slice_est_tokens(lines, first_g, last_g),
        };
        let mut compacted = Vec::with_capacity(symbols.len() - g_cnt + 1);
        let mut inserted = false;
        for sym in symbols {
            if sym.kind == "global" {
                if !inserted {
                    compacted.push(grouped.clone());
                    inserted = true;
                }
            } else {
                compacted.push(sym);
            }
        }
        symbols = compacted;
    }

    let joined = lines.join("\n");
    if let Some(bal_warn) = check_brace_balance("lsl", &joined) {
        warnings.push(bal_warn);
    }

    let kb = byte_len as f64 / 1024.0;
    let ver_part = extract_version_header(lines)
        .map(|v| format!("@version {v} | "))
        .unwrap_or_default();
    let header_note = format!(
        "{ver_part}{kb:.1} KB (64 KiB Mono cap) | {state_count} state(s), {fn_count} fn(s), {event_count} event(s)"
    );

    (symbols, Some(header_note), warnings)
}
