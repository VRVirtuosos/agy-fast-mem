use crate::config::Config;
use crate::outliners::{
    detect_lang, format_outline, is_lsl_or_slua, outline_file, outline_text,
};
use crate::paths::{
    enforce_inline_cap, estimate_tokens, normalize_slashes, read_text_safe, unix_now_secs,
    SafeTextRead, DEFAULT_MAX_FILE_BYTES,
};
use crate::stats::{record_event, StatEvent};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineRangeReq {
    pub path: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Default)]
pub struct SliceRequest {
    pub symbols: Vec<String>,
    pub line_ranges: Vec<LineRangeReq>,
    pub outlines: Vec<String>,
    pub pad_lines: usize,
    pub max_bytes: Option<usize>,
}

fn resolve_path(cwd: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw.trim());
    if p.is_absolute() {
        p
    } else {
        cwd.join(p)
    }
}

/// Merges overlapping or adjacent 1-indexed inclusive `(start, end)` line ranges so duplicate lines are never emitted.
fn merge_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.0, r.1));
    let mut merged: Vec<(usize, usize)> = vec![ranges[0]];
    for (s, e) in ranges.into_iter().skip(1) {
        let last = merged.last_mut().unwrap();
        if s <= last.1.saturating_add(1) {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

pub struct ReadSlicesResult {
    pub text: String,
    pub raw_bytes: usize,
    pub returned_bytes: usize,
    pub lsl_saved_bytes: usize,
    pub spilled_bytes: usize,
}

pub fn run_read_slices(cwd: &Path, req: &SliceRequest) -> ReadSlicesResult {
    let cfg = Config::load();
    let max_bytes = req
        .max_bytes
        .unwrap_or(cfg.max_output_bytes)
        .clamp(1000, 32_000);
    let pad = req.pad_lines.min(12);

    let mut per_file_ranges: BTreeMap<String, Vec<(usize, usize, Option<String>)>> = BTreeMap::new();
    let mut errors: Vec<String> = Vec::new();
    let mut logical_ops = 0usize;

    // 1. Parse `path::sym1,sym2` symbol shorthand requests
    for spec in &req.symbols {
        let trimmed = spec.trim();
        let Some((path_part, syms_part)) = trimmed.split_once("::") else {
            errors.push(format!(
                "Invalid symbol spec `{trimmed}` (expected `path::sym1,sym2`)"
            ));
            continue;
        };
        let disp = normalize_slashes(path_part.trim());
        let full = resolve_path(cwd, path_part);
        let fo = match outline_file(&full, &disp) {
            Ok(o) => o,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        for sym_q in syms_part.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            logical_ops += 1;
            let q_low = sym_q.to_lowercase();
            let found = fo
                .symbols
                .iter()
                .find(|s| s.name.to_lowercase() == q_low)
                .or_else(|| {
                    fo.symbols
                        .iter()
                        .find(|s| s.name.to_lowercase().ends_with(&format!(".{q_low}")))
                })
                .or_else(|| {
                    fo.symbols
                        .iter()
                        .find(|s| s.name.to_lowercase().contains(&q_low))
                });
            if let Some(sym) = found {
                let s = sym.start_line.saturating_sub(pad).max(1);
                let e = sym.end_line.saturating_add(pad);
                per_file_ranges
                    .entry(disp.clone())
                    .or_default()
                    .push((s, e, Some(sym.name.clone())));
            } else {
                let avail: Vec<&str> = fo.symbols.iter().take(10).map(|s| s.name.as_str()).collect();
                errors.push(format!(
                    "{disp}: symbol `{sym_q}` not found (sample symbols: {})",
                    avail.join(", ")
                ));
            }
        }
    }

    // 2. Add explicit line range requests
    for lr in &req.line_ranges {
        logical_ops += 1;
        let disp = normalize_slashes(lr.path.trim());
        let s = lr.start.max(1).saturating_sub(pad).max(1);
        let e = lr.end.max(lr.start.max(1)).saturating_add(pad);
        per_file_ranges
            .entry(disp)
            .or_default()
            .push((s, e, None));
    }

    let mut full_out = String::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut raw_bytes = 0usize;
    let mut lsl_raw_bytes = 0usize;
    let mut lsl_out_bytes = 0usize;

    // 3. Emit merged slices per file
    for (disp, entries) in per_file_ranges {
        let full = resolve_path(cwd, &disp);
        let lang = detect_lang(&full);
        match read_text_safe(&full, DEFAULT_MAX_FILE_BYTES) {
            SafeTextRead::Ok { text, byte_len } => {
                if seen_files.insert(disp.clone()) {
                    raw_bytes += byte_len;
                    if is_lsl_or_slua(lang) {
                        lsl_raw_bytes += byte_len;
                    }
                }
                let lines: Vec<&str> = text.lines().collect();
                let total = lines.len();
                let labels: Vec<String> = entries
                    .iter()
                    .filter_map(|(_, _, lbl)| lbl.clone())
                    .collect();
                let raw_ranges: Vec<(usize, usize)> = entries
                    .into_iter()
                    .map(|(s, e, _)| (s.min(total.max(1)), e.min(total.max(1))))
                    .collect();
                let merged = merge_ranges(raw_ranges);

                let lbl_str = if labels.is_empty() {
                    String::new()
                } else {
                    format!(" | symbols: {}", labels.join(", "))
                };
                let mut block = format!("=== {disp} [{lang}] ({total} lines{lbl_str}) ===\n");
                for (s, e) in merged {
                    if total == 0 {
                        continue;
                    }
                    block.push_str(&format!("--- L{s}-L{e} ---\n"));
                    for ln in s..=e {
                        block.push_str(&format!("{ln:>4} | {}\n", lines[ln - 1]));
                    }
                }
                block.push('\n');
                if is_lsl_or_slua(lang) {
                    lsl_out_bytes += block.len();
                }
                full_out.push_str(&block);
            }
            SafeTextRead::TooLarge(sz) => {
                errors.push(format!(
                    "{disp}: skipped ({:.1} MB > 2 MB cap)",
                    sz as f64 / (1024.0 * 1024.0)
                ));
            }
            SafeTextRead::Binary => errors.push(format!("{disp}: skipped (binary file)")),
            SafeTextRead::Err(e) => errors.push(e),
        }
    }

    // 4. Optional inline outlines requested alongside slices
    for raw_p in &req.outlines {
        logical_ops += 1;
        let disp = normalize_slashes(raw_p.trim());
        let full = resolve_path(cwd, raw_p);
        let lang = detect_lang(&full);
        match read_text_safe(&full, DEFAULT_MAX_FILE_BYTES) {
            SafeTextRead::Ok { text, byte_len } => {
                if seen_files.insert(disp.clone()) {
                    raw_bytes += byte_len;
                    if is_lsl_or_slua(lang) {
                        lsl_raw_bytes += byte_len;
                    }
                }
                let fo = outline_text(&disp, lang, &text, byte_len);
                let formatted = format_outline(&fo, "outline");
                if is_lsl_or_slua(lang) {
                    lsl_out_bytes += formatted.len();
                }
                full_out.push_str(&formatted);
                full_out.push('\n');
            }
            SafeTextRead::TooLarge(sz) => errors.push(format!(
                "{disp}: skipped ({:.1} MB > 2 MB cap)",
                sz as f64 / (1024.0 * 1024.0)
            )),
            SafeTextRead::Binary => errors.push(format!("{disp}: skipped (binary file)")),
            SafeTextRead::Err(e) => errors.push(e),
        }
    }

    if !errors.is_empty() {
        full_out.push_str("--- Warnings / Errors ---\n");
        for e in errors {
            full_out.push_str(&format!("  ! {e}\n"));
        }
        full_out.push('\n');
    }

    let (inline, spilled_bytes) =
        enforce_inline_cap("read_slices", &full_out, max_bytes, cfg.enable_spill);
    let returned_bytes = inline.len();
    let saved_bytes = raw_bytes.saturating_sub(returned_bytes);
    let lsl_saved_bytes = lsl_raw_bytes.saturating_sub(lsl_out_bytes);
    let saved_pct = if raw_bytes == 0 {
        0.0
    } else {
        ((saved_bytes as f64 / raw_bytes as f64) * 1000.0).round() / 10.0
    };

    let footer = format!(
        "[Stats: {} slice op(s) | ~{} tok vs ~{} full (-{:.1}%)]",
        logical_ops.max(1),
        estimate_tokens(returned_bytes),
        estimate_tokens(raw_bytes),
        saved_pct
    );

    record_event(&StatEvent {
        ts: unix_now_secs(),
        tool: "read_slices".into(),
        calls: 1,
        logical_ops: logical_ops.max(1) as u64,
        saved_bytes: saved_bytes as u64,
        spilled_bytes: spilled_bytes as u64,
        lsl_saved_bytes: lsl_saved_bytes as u64,
        ..Default::default()
    });

    ReadSlicesResult {
        text: format!("{inline}{footer}"),
        raw_bytes,
        returned_bytes,
        lsl_saved_bytes,
        spilled_bytes,
    }
}
