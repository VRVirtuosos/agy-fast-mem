use crate::config::Config;
use crate::outliners::{
    detect_lang, format_outline, is_lsl_or_slua, outline_text, FileOutline,
};
use crate::paths::{
    clamp_preserving_footer, display_path, enforce_inline_cap, estimate_tokens, normalize_slashes,
    read_text_safe, unix_now_secs, write_spill, SafeTextRead, DEFAULT_MAX_FILE_BYTES,
};
use crate::stats::{record_event_if, StatEvent, READ_FILE_WINDOW_BYTES};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineRangeReq {
    pub path: String,
    #[serde(default)]
    pub start: Option<usize>,
    #[serde(default)]
    pub end: Option<usize>,
    #[serde(default, alias = "tailLines")]
    pub tail: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct SliceRequest {
    pub symbols: Vec<String>,
    pub line_ranges: Vec<LineRangeReq>,
    pub outlines: Vec<String>,
    pub pad_lines: usize,
    pub max_bytes: Option<usize>,
}

enum RangeEntry {
    Span(usize, usize, Option<String>),
    OpenEnd(usize),
    Tail(usize),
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

fn read_cached_file(
    cache: &mut HashMap<PathBuf, Result<(String, usize), String>>,
    full: &Path,
    disp: &str,
) -> Result<(String, usize), String> {
    if let Some(hit) = cache.get(full) {
        return hit.clone();
    }
    let res = match read_text_safe(full, DEFAULT_MAX_FILE_BYTES) {
        SafeTextRead::Ok { text, byte_len } => Ok((text, byte_len)),
        SafeTextRead::TooLarge(sz) => Err(format!(
            "{disp}: skipped ({:.1} MB > 2 MB cap)",
            sz as f64 / (1024.0 * 1024.0)
        )),
        SafeTextRead::Binary => Err(format!("{disp}: skipped (binary file)")),
        SafeTextRead::Err(e) => Err(e),
    };
    cache.insert(full.to_path_buf(), res.clone());
    res
}

pub struct ReadSlicesResult {
    pub text: String,
}

pub fn run_read_slices(cwd: &Path, req: &SliceRequest) -> ReadSlicesResult {
    let cfg = Config::load_for_workspace(cwd);
    let max_bytes = req
        .max_bytes
        .unwrap_or(cfg.max_slice_output_bytes)
        .clamp(1000, 32_000);
    let pad = req.pad_lines.min(12);

    let mut per_file_ranges: BTreeMap<String, Vec<RangeEntry>> = BTreeMap::new();
    let mut file_cache: HashMap<PathBuf, Result<(String, usize), String>> = HashMap::new();
    let mut outline_cache: HashMap<PathBuf, FileOutline> = HashMap::new();
    let mut errors: Vec<String> = Vec::new();
    let mut logical_ops = 0usize;

    // 1. Parse `path::sym1,sym2` symbol shorthand requests (caching file bytes for Step 3)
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
        let fo = if let Some(cached_fo) = outline_cache.get(&full) {
            cached_fo.clone()
        } else {
            match read_cached_file(&mut file_cache, &full, &disp) {
                Ok((text, byte_len)) => {
                    let lang = detect_lang(&full);
                    let built = outline_text(&disp, lang, &text, byte_len);
                    outline_cache.insert(full.clone(), built.clone());
                    built
                }
                Err(e) => {
                    errors.push(e);
                    continue;
                }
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
                    .push(RangeEntry::Span(s, e, Some(sym.name.clone())));
            } else {
                let avail: Vec<&str> = fo.symbols.iter().take(10).map(|s| s.name.as_str()).collect();
                errors.push(format!(
                    "{disp}: symbol `{sym_q}` not found (sample symbols: {})",
                    avail.join(", ")
                ));
            }
        }
    }

    // 2. Add explicit line range / tail requests
    for lr in &req.line_ranges {
        logical_ops += 1;
        let disp = normalize_slashes(lr.path.trim());
        if let Some(tail_n) = lr.tail {
            per_file_ranges
                .entry(disp)
                .or_default()
                .push(RangeEntry::Tail(tail_n.clamp(1, 500)));
        } else {
            let s = lr.start.unwrap_or(1).max(1).saturating_sub(pad).max(1);
            match lr.end {
                Some(e_raw) => {
                    let e = e_raw.max(s).saturating_add(pad);
                    per_file_ranges
                        .entry(disp)
                        .or_default()
                        .push(RangeEntry::Span(s, e, None));
                }
                None => {
                    per_file_ranges
                        .entry(disp)
                        .or_default()
                        .push(RangeEntry::OpenEnd(s));
                }
            }
        }
    }

    let mut blocks: Vec<String> = Vec::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut raw_bytes = 0usize;
    let mut window_raw_bytes = 0usize;
    let mut lsl_raw_bytes = 0usize;
    let mut lsl_out_bytes = 0usize;

    // 3. Emit merged slices per file (reusing cached bytes from Step 1)
    for (disp, entries) in per_file_ranges {
        let full = resolve_path(cwd, &disp);
        let lang = detect_lang(&full);
        match read_cached_file(&mut file_cache, &full, &disp) {
            Ok((text, byte_len)) => {
                if seen_files.insert(disp.clone()) {
                    raw_bytes += byte_len;
                    window_raw_bytes += byte_len.min(READ_FILE_WINDOW_BYTES);
                    if is_lsl_or_slua(lang) {
                        lsl_raw_bytes += byte_len;
                    }
                }
                let lines: Vec<&str> = text.lines().collect();
                let total = lines.len();
                let mut labels: Vec<String> = Vec::new();
                let mut raw_ranges: Vec<(usize, usize)> = Vec::new();

                for ent in entries {
                    match ent {
                        RangeEntry::Span(s, e, lbl) => {
                            if let Some(l) = lbl {
                                labels.push(l);
                            }
                            raw_ranges.push((s.min(total.max(1)), e.min(total.max(1))));
                        }
                        RangeEntry::OpenEnd(s) => {
                            raw_ranges.push((s.min(total.max(1)), total.max(1)));
                        }
                        RangeEntry::Tail(n) => {
                            let start_l = total.saturating_sub(n).saturating_add(1).max(1);
                            raw_ranges.push((start_l, total.max(1)));
                        }
                    }
                }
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
                blocks.push(block);
            }
            Err(e) => errors.push(e),
        }
    }

    // 4. Optional inline outlines requested alongside slices
    for raw_p in &req.outlines {
        logical_ops += 1;
        let disp = normalize_slashes(raw_p.trim());
        let full = resolve_path(cwd, raw_p);
        let lang = detect_lang(&full);
        match read_cached_file(&mut file_cache, &full, &disp) {
            Ok((text, byte_len)) => {
                if seen_files.insert(disp.clone()) {
                    raw_bytes += byte_len;
                    window_raw_bytes += byte_len.min(READ_FILE_WINDOW_BYTES);
                    if is_lsl_or_slua(lang) {
                        lsl_raw_bytes += byte_len;
                    }
                }
                let fo = outline_cache
                    .entry(full)
                    .or_insert_with(|| outline_text(&disp, lang, &text, byte_len));
                let formatted = format_outline(fo, "outline");
                if is_lsl_or_slua(lang) {
                    lsl_out_bytes += formatted.len();
                }
                blocks.push(format!("{formatted}\n"));
            }
            Err(e) => errors.push(e),
        }
    }

    let mut err_block = String::new();
    if !errors.is_empty() {
        err_block.push_str("--- Warnings / Errors ---\n");
        for e in errors {
            err_block.push_str(&format!("  ! {e}\n"));
        }
        err_block.push('\n');
    }

    let mut full_out = blocks.concat();
    full_out.push_str(&err_block);

    // Fair multi-slice inline budgeting: when >=2 blocks overflow `max_bytes`, preserve 100% untouched
    // `full_out` in spill while giving every requested block a fair share (preventing slice starvation!).
    let (inline, spilled_bytes) = if blocks.len() >= 2 && full_out.len() > max_bytes {
        let spill_note = if cfg.enable_spill {
            match write_spill("read_slices", &full_out) {
                Some(p) => format!(
                    "... [fair-budgeted {} slices to <= {max_bytes}B; full output ({} B) saved: {}]\n",
                    blocks.len(),
                    full_out.len(),
                    display_path(&p)
                ),
                None => format!(
                    "... [fair-budgeted {} slices to <= {max_bytes}B from {} B]\n",
                    blocks.len(),
                    full_out.len()
                ),
            }
        } else {
            format!(
                "... [fair-budgeted {} slices to <= {max_bytes}B from {} B]\n",
                blocks.len(),
                full_out.len()
            )
        };

        let avail = max_bytes.saturating_sub(spill_note.len() + err_block.len() + 32);
        let base_share = (avail / blocks.len()).max(350);
        let mut small_used = 0usize;
        let mut big_count = 0usize;
        for b in &blocks {
            if b.len() <= base_share {
                small_used += b.len();
            } else {
                big_count += 1;
            }
        }
        let big_share = avail
            .saturating_sub(small_used)
            .checked_div(big_count)
            .map_or(base_share, |q| q.max(350));

        let mut fair_out = String::new();
        for b in &blocks {
            if b.len() <= big_share {
                fair_out.push_str(b);
            } else {
                let trim_note = format!(
                    "  ... [trimmed {} B; inspect full slice in spill file]\n\n",
                    b.len().saturating_sub(big_share)
                );
                let lim = big_share.saturating_sub(trim_note.len()).min(b.len());
                let mut cut = lim;
                while cut > 0 && !b.is_char_boundary(cut) {
                    cut -= 1;
                }
                let slice = &b[..cut];
                let safe = match slice.rfind('\n') {
                    Some(nl) if nl > 40 => &slice[..=nl],
                    _ => slice,
                };
                fair_out.push_str(safe);
                fair_out.push_str(&trim_note);
            }
        }
        fair_out.push_str(&err_block);
        let clamped = clamp_preserving_footer(&fair_out, &spill_note, max_bytes);
        let sp = full_out.len().saturating_sub(clamped.len());
        (clamped, sp)
    } else {
        enforce_inline_cap("read_slices", &full_out, max_bytes, cfg.enable_spill)
    };
    let returned_bytes = inline.len();
    let saved_bytes = raw_bytes.saturating_sub(returned_bytes);
    let window_saved_bytes = window_raw_bytes.saturating_sub(returned_bytes);
    let lsl_saved_bytes = lsl_raw_bytes.saturating_sub(lsl_out_bytes).min(saved_bytes);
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

    record_event_if(
        cfg.stats_tracking,
        &StatEvent {
            ts: unix_now_secs(),
            tool: "read_slices".into(),
            calls: 1,
            logical_ops: logical_ops.max(1) as u64,
            saved_bytes: saved_bytes as u64,
            window_saved_bytes: window_saved_bytes as u64,
            spilled_bytes: spilled_bytes as u64,
            lsl_saved_bytes: lsl_saved_bytes as u64,
            ..Default::default()
        },
    );

    ReadSlicesResult {
        text: format!("{inline}{footer}"),
    }
}
