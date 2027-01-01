use crate::config::Config;
use crate::hooks::build_session_start_message;
use crate::memory::split_sections;
use crate::paths::{
    atomic_write_str, cache_dir, estimate_tokens, find_project_memory_dir, global_memory_dir,
    list_md_files, read_clean, stats_base_path, stats_log_path, unix_now_secs,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

const COMPACT_LOG_THRESHOLD_BYTES: u64 = 256 * 1024;
/// Antigravity built-in `read_file` byte cap per single call (45 KiB / 46,080 B),
/// used to track realistic window-capped read savings alongside full-file savings.
pub const READ_FILE_WINDOW_BYTES: usize = 46_080;
const SEPARATE_DEFAULT_RULES_TOK: usize = 2066 + 390; // agy-fast default + agy-mem v1.0
const SEPARATE_COMPACT_RULES_TOK: usize = 649 + 194; // agy-fast compact + agy-mem v1.1
const SEPARATE_MCP_SCHEMA_TOK: usize = 2400; // typical multi-plugin verbose eager schemas

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatEvent {
    pub ts: u64,
    pub tool: String,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub logical_ops: u64,
    #[serde(default)]
    pub saved_bytes: u64,
    #[serde(default)]
    pub window_saved_bytes: u64,
    #[serde(default)]
    pub spilled_bytes: u64,
    #[serde(default)]
    pub lsl_saved_bytes: u64,
    #[serde(default)]
    pub cross_domain_batches: u64,
    #[serde(default)]
    pub rg_spawns_avoided: u64,
    #[serde(default)]
    pub ps_spawns_avoided: u64,
    #[serde(default)]
    pub parallel_ms_saved: u64,
    #[serde(default)]
    pub secrets_blocked: u64,
}

impl StatEvent {
    pub fn secret_blocked(tool: &str) -> Self {
        Self {
            ts: unix_now_secs(),
            tool: tool.to_string(),
            secrets_blocked: 1,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CumulativeStats {
    pub total_calls: u64,
    pub total_logical_ops: u64,
    pub tier2_reviews_avoided: u64,
    pub saved_bytes: u64,
    pub saved_est_tokens: u64,
    #[serde(default)]
    pub window_saved_bytes: u64,
    #[serde(default)]
    pub window_saved_est_tokens: u64,
    pub lsl_saved_bytes: u64,
    pub lsl_saved_est_tokens: u64,
    pub spilled_bytes_offloaded: u64,
    pub spilled_est_tokens: u64,
    pub cross_domain_batches: u64,
    pub rg_spawns_avoided: u64,
    pub ps_spawns_avoided: u64,
    pub parallel_ms_saved: u64,
    pub est_seconds_saved: f64,
    pub secrets_blocked: u64,
    pub per_tool_calls: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub per_tool_ops: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub per_tool_spills: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub per_tool_saved_bytes: std::collections::BTreeMap<String, u64>,
}

impl CumulativeStats {
    fn apply(&mut self, ev: &StatEvent) {
        self.total_calls += ev.calls;
        self.total_logical_ops += ev.logical_ops;
        let avoided = ev.logical_ops.saturating_sub(ev.calls);
        self.tier2_reviews_avoided += avoided;
        self.saved_bytes += ev.saved_bytes;
        self.window_saved_bytes += ev.window_saved_bytes;
        self.lsl_saved_bytes += ev.lsl_saved_bytes;
        self.spilled_bytes_offloaded += ev.spilled_bytes;
        self.cross_domain_batches += ev.cross_domain_batches;
        self.rg_spawns_avoided += ev.rg_spawns_avoided;
        self.ps_spawns_avoided += ev.ps_spawns_avoided;
        self.parallel_ms_saved += ev.parallel_ms_saved;
        self.secrets_blocked += ev.secrets_blocked;
        if !ev.tool.is_empty() {
            if ev.calls > 0 {
                *self.per_tool_calls.entry(ev.tool.clone()).or_insert(0) += ev.calls;
            }
            if ev.logical_ops > 0 {
                *self.per_tool_ops.entry(ev.tool.clone()).or_insert(0) += ev.logical_ops;
            }
            if ev.spilled_bytes > 0 {
                *self.per_tool_spills.entry(ev.tool.clone()).or_insert(0) += 1;
            }
            if ev.saved_bytes > 0 {
                *self.per_tool_saved_bytes.entry(ev.tool.clone()).or_insert(0) += ev.saved_bytes;
            }
        }
    }

    fn finalize_derived(&mut self) {
        self.saved_est_tokens = (self.saved_bytes as usize).div_ceil(4) as u64;
        self.window_saved_est_tokens = (self.window_saved_bytes as usize).div_ceil(4) as u64;
        self.lsl_saved_est_tokens = (self.lsl_saved_bytes as usize).div_ceil(4) as u64;
        self.spilled_est_tokens = (self.spilled_bytes_offloaded as usize).div_ceil(4) as u64;
        // Transparent time estimate: ~1.4s per avoided Tier-2 cloud check + ~0.45s per avoided PowerShell start
        // + ~0.02s per avoided Windows rg.exe spawn + measured parallel check ms saved.
        let secs = (self.tier2_reviews_avoided as f64) * 1.40
            + (self.ps_spawns_avoided as f64) * 0.45
            + (self.rg_spawns_avoided as f64) * 0.02
            + (self.parallel_ms_saved as f64) / 1000.0;
        self.est_seconds_saved = (secs * 10.0).round() / 10.0;
    }
}

/// Appends a single tiny NDJSON stat event to `~/.gemini/cache/agy-fast-mem/stats.jsonl`
/// when `enabled` is true (avoids re-reading `config.toml` when the caller already loaded `Config`).
pub fn record_event_if(enabled: bool, ev: &StatEvent) {
    if !enabled || std::env::var_os("AGY_FAST_MEM_NO_STATS").is_some() {
        return;
    }
    let dir = cache_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(line) = serde_json::to_string(ev) else {
        return;
    };
    let path = stats_log_path();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}

/// Appends a single tiny NDJSON stat event to `~/.gemini/cache/agy-fast-mem/stats.jsonl`.
/// Never called from `SessionStart` (which remains 100% read-only) and never fails the caller.
pub fn record_event(ev: &StatEvent) {
    let cfg = Config::load();
    record_event_if(cfg.stats_tracking, ev);
}

pub fn load_cumulative_stats() -> CumulativeStats {
    let base_path = stats_base_path();
    let log_path = stats_log_path();

    // Lock-free atomic compaction: rename `stats.jsonl` to a unique `.compact` file FIRST so
    // concurrent subagents append safely into a brand-new `stats.jsonl` with zero lost/doubled events.
    if let Ok(meta) = fs::metadata(&log_path) {
        if meta.len() > COMPACT_LOG_THRESHOLD_BYTES {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let compact_path = cache_dir().join(format!("stats.{nanos}.compact"));
            if fs::rename(&log_path, &compact_path).is_ok() {
                let mut merged: CumulativeStats = read_clean(&base_path)
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                if let Some(raw_old) = read_clean(&compact_path) {
                    for line in raw_old.lines() {
                        let t = line.trim();
                        if !t.is_empty() {
                            if let Ok(ev) = serde_json::from_str::<StatEvent>(t) {
                                merged.apply(&ev);
                            }
                        }
                    }
                }
                merged.finalize_derived();
                if let Ok(json_base) = serde_json::to_string_pretty(&merged) {
                    if atomic_write_str(&base_path, &json_base).is_ok() {
                        let _ = fs::remove_file(&compact_path);
                    }
                }
            }
        }
    }

    let mut agg: CumulativeStats = read_clean(&base_path)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    if let Some(raw_log) = read_clean(&log_path) {
        for line in raw_log.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<StatEvent>(t) {
                agg.apply(&ev);
            }
        }
    }
    agg.finalize_derived();
    agg
}

pub fn reset_stats() -> Result<(), String> {
    let base = stats_base_path();
    let log = stats_log_path();
    if base.exists() {
        fs::remove_file(&base).map_err(|e| format!("Failed removing {}: {e}", base.display()))?;
    }
    if log.exists() {
        fs::remove_file(&log).map_err(|e| format!("Failed removing {}: {e}", log.display()))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CodeSampleMetric {
    pub files_sampled: usize,
    pub avg_file_tokens: usize,
    pub avg_outline_tokens: usize,
    pub saved_pct: f64,
    pub lsl_files_sampled: usize,
    pub lsl_avg_file_tokens: usize,
    pub lsl_avg_outline_tokens: usize,
    pub lsl_saved_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct SizeMetric {
    pub files: usize,
    pub chars: usize,
    pub est_tokens: usize,
}

#[derive(Debug, Serialize)]
pub struct DeltaMetric {
    pub saved_tokens: usize,
    pub saved_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct SectionLookupMetric {
    pub topic_files: usize,
    pub avg_file_tokens: usize,
    pub avg_section_tokens: usize,
    pub saved_per_read_tokens: usize,
    pub saved_per_read_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct PluginOverheadMetric {
    pub separate_default_est_tokens: usize,
    pub separate_compact_est_tokens: usize,
    pub unified_rules_est_tokens: usize,
    pub unified_mcp_schema_bytes: usize,
    pub unified_mcp_schema_est_tokens: usize,
    pub unified_total_est_tokens: usize,
    pub skill_always_on_tokens: usize,
    pub saved_vs_separate_default_tokens: usize,
    pub saved_vs_separate_default_pct: f64,
    pub saved_vs_separate_compact_tokens: usize,
    pub saved_vs_separate_compact_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct SessionProjection {
    pub sessions: usize,
    pub saved_vs_full_dump_tokens: usize,
    pub saved_vs_separate_default_tokens: usize,
}

#[derive(Debug, Serialize)]
pub struct UnifiedSavingsReport {
    pub workspace: String,
    pub token_estimator: &'static str,
    pub full_dump: SizeMetric,
    pub raw_index_v1: SizeMetric,
    pub compact_v11: SizeMetric,
    pub unified_session_start: SizeMetric,
    pub startup_saved_vs_full: DeltaMetric,
    pub startup_saved_vs_v1: DeltaMetric,
    pub section_lookup: SectionLookupMetric,
    pub code_outline_potential: CodeSampleMetric,
    pub plugin_overhead: PluginOverheadMetric,
    pub live_cumulative: CumulativeStats,
    pub projections: Vec<SessionProjection>,
}

fn pct(saved: usize, base: usize) -> f64 {
    if base == 0 {
        0.0
    } else {
        ((saved as f64 / base as f64) * 1000.0).round() / 10.0
    }
}

pub fn compute_unified_savings(
    workspace: &Path,
    rules_chars: usize,
    mcp_schema_bytes: usize,
    code_sample: CodeSampleMetric,
) -> UnifiedSavingsReport {
    let mut all_files = list_md_files(&global_memory_dir(), "global");
    if let Some(proj_dir) = find_project_memory_dir(workspace, false) {
        all_files.extend(list_md_files(&proj_dir, "project"));
    }

    let mut total_chars = 0usize;
    let mut topic_files = 0usize;
    let mut topic_total_tokens = 0usize;
    let mut section_count = 0usize;
    let mut section_total_tokens = 0usize;

    for f in &all_files {
        let Some(content) = read_clean(&f.full_path) else {
            continue;
        };
        let c = content.chars().count();
        total_chars += c;

        if f.rel_name != "INDEX.md"
            && f.rel_name != "ACTIVE.md"
            && !f.rel_name.starts_with("local/")
        {
            topic_files += 1;
            topic_total_tokens += estimate_tokens(c);
            let secs = split_sections(
                &f.scope,
                &f.rel_name,
                &f.full_path.to_string_lossy(),
                &content,
            );
            for s in secs {
                let sc: usize = s.lines.iter().map(|l| l.chars().count() + 1).sum();
                section_count += 1;
                section_total_tokens += estimate_tokens(sc);
            }
        }
    }

    let full_tokens = estimate_tokens(total_chars);
    let roots = vec![workspace.to_path_buf()];

    let md_msg =
        build_session_start_message(&roots, Some("markdown"), false).unwrap_or_default();
    let md_chars = md_msg.chars().count();
    let md_tokens = estimate_tokens(md_chars);

    let compact_msg =
        build_session_start_message(&roots, Some("compact"), false).unwrap_or_default();
    let compact_chars = compact_msg.chars().count();
    let compact_tokens = estimate_tokens(compact_chars);

    let unified_ss_msg =
        build_session_start_message(&roots, Some("compact"), true).unwrap_or_default();
    let unified_ss_chars = unified_ss_msg.chars().count();
    let unified_ss_tokens = estimate_tokens(unified_ss_chars);

    let saved_vs_full = full_tokens.saturating_sub(compact_tokens);
    let saved_vs_v1 = md_tokens.saturating_sub(compact_tokens);

    let avg_file_tokens = topic_total_tokens.checked_div(topic_files).unwrap_or(0);
    let avg_section_tokens = section_total_tokens.checked_div(section_count).unwrap_or(0);
    let saved_per_read_tokens = avg_file_tokens.saturating_sub(avg_section_tokens);

    let unified_rules_tok = estimate_tokens(rules_chars);
    let unified_schema_tok = estimate_tokens(mcp_schema_bytes);
    let unified_total_tok = unified_rules_tok + unified_schema_tok;

    let sep_default_total = SEPARATE_DEFAULT_RULES_TOK + SEPARATE_MCP_SCHEMA_TOK;
    let sep_compact_total = SEPARATE_COMPACT_RULES_TOK + SEPARATE_MCP_SCHEMA_TOK;

    let saved_vs_sep_def = sep_default_total.saturating_sub(unified_total_tok);
    let saved_vs_sep_cmp = sep_compact_total.saturating_sub(unified_total_tok);

    let code_read_saved = code_sample
        .avg_file_tokens
        .saturating_sub(code_sample.avg_outline_tokens);

    // Conservative projection: per session = startup delta + 2 memory lookups + 3 code outline/slice reads.
    let per_sess_full =
        saved_vs_full + saved_per_read_tokens.saturating_mul(2) + code_read_saved.saturating_mul(3);
    let per_sess_sep_def = saved_vs_v1
        + saved_vs_sep_def
        + saved_per_read_tokens.saturating_mul(2)
        + code_read_saved.saturating_mul(3);

    let projections = [10usize, 50, 100]
        .into_iter()
        .map(|sessions| SessionProjection {
            sessions,
            saved_vs_full_dump_tokens: per_sess_full * sessions,
            saved_vs_separate_default_tokens: per_sess_sep_def * sessions,
        })
        .collect();

    UnifiedSavingsReport {
        workspace: workspace.display().to_string(),
        token_estimator: "~4 chars/token (est. tokens)",
        full_dump: SizeMetric {
            files: all_files.len(),
            chars: total_chars,
            est_tokens: full_tokens,
        },
        raw_index_v1: SizeMetric {
            files: all_files.len().min(3),
            chars: md_chars,
            est_tokens: md_tokens,
        },
        compact_v11: SizeMetric {
            files: all_files.len().min(3),
            chars: compact_chars,
            est_tokens: compact_tokens,
        },
        unified_session_start: SizeMetric {
            files: all_files.len().min(3),
            chars: unified_ss_chars,
            est_tokens: unified_ss_tokens,
        },
        startup_saved_vs_full: DeltaMetric {
            saved_tokens: saved_vs_full,
            saved_pct: pct(saved_vs_full, full_tokens),
        },
        startup_saved_vs_v1: DeltaMetric {
            saved_tokens: saved_vs_v1,
            saved_pct: pct(saved_vs_v1, md_tokens),
        },
        section_lookup: SectionLookupMetric {
            topic_files,
            avg_file_tokens,
            avg_section_tokens,
            saved_per_read_tokens,
            saved_per_read_pct: pct(saved_per_read_tokens, avg_file_tokens),
        },
        code_outline_potential: code_sample,
        plugin_overhead: PluginOverheadMetric {
            separate_default_est_tokens: sep_default_total,
            separate_compact_est_tokens: sep_compact_total,
            unified_rules_est_tokens: unified_rules_tok,
            unified_mcp_schema_bytes: mcp_schema_bytes,
            unified_mcp_schema_est_tokens: unified_schema_tok,
            unified_total_est_tokens: unified_total_tok,
            skill_always_on_tokens: 0,
            saved_vs_separate_default_tokens: saved_vs_sep_def,
            saved_vs_separate_default_pct: pct(saved_vs_sep_def, sep_default_total),
            saved_vs_separate_compact_tokens: saved_vs_sep_cmp,
            saved_vs_separate_compact_pct: pct(saved_vs_sep_cmp, sep_compact_total),
        },
        live_cumulative: load_cumulative_stats(),
        projections,
    }
}

pub fn format_unified_savings_report(r: &UnifiedSavingsReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "agy-fast-mem v{} — Unified Stats & Token Savings Report\n",
        env!("CARGO_PKG_VERSION")
    ));
    out.push_str(&format!(
        "Workspace: {}  (estimator: {})\n\n",
        r.workspace, r.token_estimator
    ));

    out.push_str("1. Startup Recall (per new session & subagent):\n");
    out.push_str(&format!(
        "   Full Memory Dump ({} files):        {:>6} chars | ~{:>5} est. tok\n",
        r.full_dump.files, r.full_dump.chars, r.full_dump.est_tokens
    ));
    out.push_str(&format!(
        "   Raw Markdown Index (v1.0):          {:>6} chars | ~{:>5} est. tok\n",
        r.raw_index_v1.chars, r.raw_index_v1.est_tokens
    ));
    out.push_str(&format!(
        "   Compact Memory Wire:                {:>6} chars | ~{:>5} est. tok  (-{:.1}% vs full / -{:.1}% vs v1.0)\n",
        r.compact_v11.chars,
        r.compact_v11.est_tokens,
        r.startup_saved_vs_full.saved_pct,
        r.startup_saved_vs_v1.saved_pct
    ));
    out.push_str(&format!(
        "   Unified SessionStart (+ Snapshot):  {:>6} chars | ~{:>5} est. tok  (1 parallel Rust spawn)\n\n",
        r.unified_session_start.chars, r.unified_session_start.est_tokens
    ));

    out.push_str("2. Always-On Prompt Overhead (Rules + Eager MCP Schemas):\n");
    out.push_str(&format!(
        "   Separate Default (rules + schemas): ~{:>5} est. tok\n",
        r.plugin_overhead.separate_default_est_tokens
    ));
    out.push_str(&format!(
        "   Separate Compact (rules + schemas): ~{:>5} est. tok\n",
        r.plugin_overhead.separate_compact_est_tokens
    ));
    out.push_str(&format!(
        "   Unified agy-fast-mem:               ~{:>5} est. tok  (rules ~{} + schemas {} B / ~{} tok + 0-tok skill)\n",
        r.plugin_overhead.unified_total_est_tokens,
        r.plugin_overhead.unified_rules_est_tokens,
        r.plugin_overhead.unified_mcp_schema_bytes,
        r.plugin_overhead.unified_mcp_schema_est_tokens
    ));
    out.push_str(&format!(
        "   -> Saved per turn/session:          ~{} tok (-{:.1}% vs default) | ~{} tok (-{:.1}% vs compact)\n\n",
        r.plugin_overhead.saved_vs_separate_default_tokens,
        r.plugin_overhead.saved_vs_separate_default_pct,
        r.plugin_overhead.saved_vs_separate_compact_tokens,
        r.plugin_overhead.saved_vs_separate_compact_pct
    ));

    out.push_str("3. Targeted Lookup Potential (Memory Sections & Workspace Code Outlines):\n");
    out.push_str(&format!(
        "   Memory topic ({} files):  ~{} tok avg file -> ~{} tok avg section  (saved ~{} tok / -{:.1}%)\n",
        r.section_lookup.topic_files,
        r.section_lookup.avg_file_tokens,
        r.section_lookup.avg_section_tokens,
        r.section_lookup.saved_per_read_tokens,
        r.section_lookup.saved_per_read_pct
    ));
    if r.code_outline_potential.files_sampled > 0 {
        out.push_str(&format!(
            "   Code outline ({} files):  ~{} tok avg file -> ~{} tok avg skeleton (saved -{:.1}%)\n",
            r.code_outline_potential.files_sampled,
            r.code_outline_potential.avg_file_tokens,
            r.code_outline_potential.avg_outline_tokens,
            r.code_outline_potential.saved_pct
        ));
    }
    if r.code_outline_potential.lsl_files_sampled > 0 {
        out.push_str(&format!(
            "   LSL / SLua  ({} files):   ~{} tok avg file -> ~{} tok avg skeleton (saved -{:.1}%)\n",
            r.code_outline_potential.lsl_files_sampled,
            r.code_outline_potential.lsl_avg_file_tokens,
            r.code_outline_potential.lsl_avg_outline_tokens,
            r.code_outline_potential.lsl_saved_pct
        ));
    }
    out.push('\n');

    let c = &r.live_cumulative;
    let avg_ops = if c.total_calls > 0 {
        format!(
            " ({:.2} ops/call)",
            c.total_logical_ops as f64 / c.total_calls as f64
        )
    } else {
        String::new()
    };
    let win_note = if c.window_saved_est_tokens > 0 {
        format!("  |  vs 46KB read_file: ~{} est. tok", c.window_saved_est_tokens)
    } else {
        String::new()
    };
    out.push_str("4. Live Cumulative Ledger (~/.gemini/cache/agy-fast-mem/stats.jsonl):\n");
    out.push_str(&format!(
        "   Tool calls / logical ops packed:    {} calls / {} ops{} -> {} Tier-2 cloud checks avoided\n",
        c.total_calls, c.total_logical_ops, avg_ops, c.tier2_reviews_avoided
    ));
    out.push_str(&format!(
        "   Measured context saved (reads):     ~{} est. tok ({} B)  |  LSL/SLua: ~{} est. tok{}\n",
        c.saved_est_tokens, c.saved_bytes, c.lsl_saved_est_tokens, win_note
    ));
    out.push_str(&format!(
        "   Spill-cap overflow kept out:        ~{} est. tok ({} B)\n",
        c.spilled_est_tokens, c.spilled_bytes_offloaded
    ));
    out.push_str(&format!(
        "   Cross-domain code+memory batches:   {}  |  rg spawns avoided: {}  |  PowerShell avoided: {}\n",
        c.cross_domain_batches, c.rg_spawns_avoided, c.ps_spawns_avoided
    ));
    out.push_str(&format!(
        "   Est. wall-clock time saved:         {:.1} s  |  Accidental secrets blocked: {}\n",
        c.est_seconds_saved, c.secrets_blocked
    ));
    if !c.per_tool_calls.is_empty() {
        let mut items: Vec<(&String, u64)> =
            c.per_tool_calls.iter().map(|(k, v)| (k, *v)).collect();
        items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let parts: Vec<String> = items
            .into_iter()
            .map(|(tool, calls)| {
                let spills = c.per_tool_spills.get(tool).copied().unwrap_or(0);
                let saved_b = c.per_tool_saved_bytes.get(tool).copied().unwrap_or(0);
                let mut extras: Vec<String> = Vec::new();
                if spills > 0 {
                    extras.push(format!("{spills} spills"));
                }
                if saved_b > 0 {
                    extras.push(format!("~{} tok", (saved_b as usize).div_ceil(4)));
                }
                if extras.is_empty() {
                    format!("{tool}={calls}")
                } else {
                    format!("{tool}={calls} ({})", extras.join(", "))
                }
            })
            .collect();
        out.push_str(&format!(
            "   Per-tool breakdown:                 {}\n",
            parts.join(" | ")
        ));
    }
    out.push('\n');

    out.push_str("5. Projected Cumulative Savings (2 memory + 3 code lookups/session):\n");
    for p in &r.projections {
        out.push_str(&format!(
            "   {:>3} sessions:  ~{:>7} est. tok vs Full Dump  |  ~{:>7} est. tok vs Separate Default\n",
            p.sessions, p.saved_vs_full_dump_tokens, p.saved_vs_separate_default_tokens
        ));
    }

    out
}

pub fn startup_savings_oneliner(workspace: &Path) -> Option<String> {
    let r = compute_unified_savings(workspace, 2200, 4800, CodeSampleMetric::default());
    if r.full_dump.est_tokens == 0 {
        return None;
    }
    Some(format!(
        "mem ~{} tok vs ~{} full (-{:.1}%) / ~{} v1.0 (-{:.1}%)",
        r.compact_v11.est_tokens,
        r.full_dump.est_tokens,
        r.startup_saved_vs_full.saved_pct,
        r.raw_index_v1.est_tokens,
        r.startup_saved_vs_v1.saved_pct
    ))
}
