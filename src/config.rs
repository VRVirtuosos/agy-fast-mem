use crate::paths::{global_memory_dir, read_clean};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    pub inject_format: String,
    pub max_inject_chars: usize,
    pub snapshot_max_chars: usize,
    pub inject_active: bool,
    pub stale_topic_days: i64,
    pub stale_active_days: i64,
    pub default_context_max_chars: usize,
    pub max_output_bytes: usize,
    pub max_slice_output_bytes: usize,
    pub enable_spill: bool,
    pub stats_tracking: bool,
    pub warnings: Vec<String>,
    pub source_path: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            inject_format: "compact".to_string(),
            max_inject_chars: 3500,
            snapshot_max_chars: 700,
            inject_active: true,
            stale_topic_days: 45,
            stale_active_days: 7,
            default_context_max_chars: 1200,
            max_output_bytes: 8800,
            max_slice_output_bytes: 14_400,
            enable_spill: true,
            stats_tracking: true,
            warnings: Vec::new(),
            source_path: None,
        }
    }
}

fn strip_inline_comment(raw: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &raw[..idx],
            _ => {}
        }
    }
    raw
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn parse_bool(val: &str) -> Option<bool> {
    match val.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl Config {
    /// Loads optional `<global_memory>/config.toml` with zero external crates.
    pub fn load() -> Self {
        let mut cfg = Self::default();
        let path = global_memory_dir().join("config.toml");
        let Some(raw) = read_clean(&path) else {
            return cfg;
        };
        cfg.source_path = Some(path);

        for (idx, line) in raw.lines().enumerate() {
            let line_no = idx + 1;
            let cleaned = strip_inline_comment(line).trim();
            if cleaned.is_empty() || cleaned.starts_with('[') {
                continue;
            }
            let Some((k_raw, v_raw)) = cleaned.split_once('=') else {
                cfg.warnings
                    .push(format!("config.toml:{line_no}: expected `key = value`"));
                continue;
            };
            let key = k_raw.trim().to_lowercase();
            let val = unquote(v_raw);

            match key.as_str() {
                "inject_format" => {
                    let low = val.to_lowercase();
                    if low == "compact" || low == "markdown" {
                        cfg.inject_format = low;
                    } else {
                        cfg.warnings.push(format!(
                            "config.toml:{line_no}: inject_format must be \"compact\" or \"markdown\" (got \"{val}\")"
                        ));
                    }
                }
                "max_inject_chars" => match val.parse::<usize>() {
                    Ok(n) => cfg.max_inject_chars = n.clamp(500, 16_000),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: max_inject_chars must be an integer (got \"{val}\")"
                    )),
                },
                "snapshot_max_chars" => match val.parse::<usize>() {
                    Ok(n) => cfg.snapshot_max_chars = n.clamp(200, 2_000),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: snapshot_max_chars must be an integer (got \"{val}\")"
                    )),
                },
                "inject_active" => match parse_bool(&val) {
                    Some(b) => cfg.inject_active = b,
                    None => cfg.warnings.push(format!(
                        "config.toml:{line_no}: inject_active must be true or false (got \"{val}\")"
                    )),
                },
                "stale_topic_days" => match val.parse::<i64>() {
                    Ok(n) => cfg.stale_topic_days = n.clamp(1, 3650),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: stale_topic_days must be an integer (got \"{val}\")"
                    )),
                },
                "stale_active_days" => match val.parse::<i64>() {
                    Ok(n) => cfg.stale_active_days = n.clamp(1, 365),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: stale_active_days must be an integer (got \"{val}\")"
                    )),
                },
                "default_context_max_chars" => match val.parse::<usize>() {
                    Ok(n) => cfg.default_context_max_chars = n.clamp(200, 12_000),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: default_context_max_chars must be an integer (got \"{val}\")"
                    )),
                },
                "max_output_bytes" => match val.parse::<usize>() {
                    Ok(n) => cfg.max_output_bytes = n.clamp(2000, 32_000),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: max_output_bytes must be an integer (got \"{val}\")"
                    )),
                },
                "max_slice_output_bytes" => match val.parse::<usize>() {
                    Ok(n) => cfg.max_slice_output_bytes = n.clamp(2000, 32_000),
                    Err(_) => cfg.warnings.push(format!(
                        "config.toml:{line_no}: max_slice_output_bytes must be an integer (got \"{val}\")"
                    )),
                },
                "enable_spill" => match parse_bool(&val) {
                    Some(b) => cfg.enable_spill = b,
                    None => cfg.warnings.push(format!(
                        "config.toml:{line_no}: enable_spill must be true or false (got \"{val}\")"
                    )),
                },
                "stats_tracking" => match parse_bool(&val) {
                    Some(b) => cfg.stats_tracking = b,
                    None => cfg.warnings.push(format!(
                        "config.toml:{line_no}: stats_tracking must be true or false (got \"{val}\")"
                    )),
                },
                other => {
                    cfg.warnings
                        .push(format!("config.toml:{line_no}: unknown setting `{other}`"));
                }
            }
        }
        cfg
    }

    /// Loads global `config.toml` and merges safe, clamped per-workspace overrides from
    /// `<workspace>/.agents/agy-fast-mem.toml`. Security-sensitive settings (secret guard,
    /// stats tracking, write boundaries) can NEVER be weakened by a repository config file.
    pub fn load_for_workspace(workspace: &Path) -> Self {
        let mut cfg = Self::load();
        let path = workspace.join(".agents").join("agy-fast-mem.toml");
        let Some(raw) = read_clean(&path) else {
            return cfg;
        };
        let mut in_array = false;
        for line in raw.lines() {
            let cleaned = strip_inline_comment(line).trim();
            if cleaned.is_empty() || cleaned.starts_with('[') {
                continue;
            }
            if in_array {
                if cleaned.contains(']') {
                    in_array = false;
                }
                continue;
            }
            let Some((k_raw, v_raw)) = cleaned.split_once('=') else {
                continue;
            };
            let key = k_raw.trim().to_lowercase();
            let vtrim = v_raw.trim();
            if key == "ignore_globs" {
                if vtrim.starts_with('[') && !vtrim.contains(']') {
                    in_array = true;
                }
                continue;
            }
            let val = unquote(vtrim);
            match key.as_str() {
                "max_output_bytes" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.max_output_bytes = n.clamp(2000, 32_000);
                    }
                }
                "max_slice_output_bytes" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.max_slice_output_bytes = n.clamp(2000, 32_000);
                    }
                }
                "stale_topic_days" => {
                    if let Ok(n) = val.parse::<i64>() {
                        cfg.stale_topic_days = n.clamp(1, 3650);
                    }
                }
                "stale_active_days" => {
                    if let Ok(n) = val.parse::<i64>() {
                        cfg.stale_active_days = n.clamp(1, 365);
                    }
                }
                "snapshot_max_chars" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.snapshot_max_chars = n.clamp(200, 2_000);
                    }
                }
                _ => {}
            }
        }
        cfg
    }
}

/// Loads optional per-workspace `<workspace>/.agents/agy-fast-mem.toml` `ignore_globs`.
pub fn load_workspace_ignore_globs(workspace: &Path) -> Vec<String> {
    let path = workspace.join(".agents").join("agy-fast-mem.toml");
    let Some(raw) = read_clean(&path) else {
        return Vec::new();
    };
    let mut globs = Vec::new();
    let mut in_array = false;
    let mut acc = String::new();

    for line in raw.lines() {
        let cleaned = strip_inline_comment(line).trim();
        if cleaned.is_empty() {
            continue;
        }
        if in_array {
            acc.push(' ');
            acc.push_str(cleaned);
            if cleaned.contains(']') {
                in_array = false;
                parse_glob_list(&acc, &mut globs);
                acc.clear();
            }
            continue;
        }
        if let Some((k, v)) = cleaned.split_once('=') {
            if k.trim().eq_ignore_ascii_case("ignore_globs") {
                let vtrim = v.trim();
                if vtrim.starts_with('[') && !vtrim.contains(']') {
                    in_array = true;
                    acc.push_str(vtrim);
                } else {
                    parse_glob_list(vtrim, &mut globs);
                }
            }
        }
    }
    globs
}

fn parse_glob_list(raw: &str, out: &mut Vec<String>) {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']');
    for item in inner.split(',') {
        let g = unquote(item).trim().to_string();
        if !g.is_empty() && !out.contains(&g) {
            out.push(g);
        }
    }
}
