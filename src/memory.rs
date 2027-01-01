use crate::config::Config;
use crate::paths::{
    atomic_write_str, canonicalize_nearest, days_since_iso, display_path, estimate_tokens,
    extract_iso_date, extract_links_header, extract_md_links, find_project_memory_dir,
    global_memory_dir, list_md_files, list_md_files_with_archive, normalize_path_key,
    parse_frontmatter, path_is_inside, read_clean, strip_win_verbatim_path, today_iso, MemoryFile,
};
use crate::secrets::detect_secrets;
use crate::stats::{record_event, StatEvent};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const LIMIT_INDEX: usize = 60;
pub const LIMIT_ACTIVE: usize = 40;
pub const LIMIT_TOPIC: usize = 150;
pub const LIMIT_TOPIC_BYTES: usize = 10_240;
pub const SECTIONLESS_TOPIC_BYTES: usize = 4_096;

fn has_h2_heading(content: &str) -> bool {
    let fm = parse_frontmatter(content);
    let mut in_fence = false;
    for line in content.lines().skip(fm.body_start_idx) {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && t.starts_with("## ") && t.len() > 3 {
            return true;
        }
    }
    false
}

pub fn global_index_md(today: &str) -> String {
    format!(
        "# Global AI Memory Index (All Projects)\n\nFast plain-Markdown cross-project memory. Open only the topic file needed via `read_file`.\n\n| Topic File | Keywords | Scope | Last Updated |\n| :--- | :--- | :--- | :--- |\n| [preferences.md](preferences.md) | style, workflow, testing, deploy | Coding style, UI taste, and engineering habits | {today} |\n| [projects-registry.md](projects-registry.md) | workspaces, repos, tools, paths | Active projects and workstation tool locations | {today} |\n"
    )
}

pub fn global_preferences_md(today: &str) -> String {
    format!(
        "# User Preferences & Working Style\n\n_Last updated: {today}_\n\n## Engineering Habits\n- Keep edits focused, minimal, and backed by tests.\n- Prefer clean, maintainable architecture and clear error messages.\n- Add your personal coding, UI, testing, and deployment preferences here.\n"
    )
}

pub fn global_projects_md(today: &str) -> String {
    format!(
        "# Active Projects & Tool Registry\n\n_Last updated: {today}_\n\n## Workspaces\n| Project | Local Path | Stack | Project Memory |\n| :--- | :--- | :--- | :--- |\n| Example App | `~/projects/example-app` | Rust / TypeScript | `.agents/memory/INDEX.md` |\n"
    )
}

pub fn project_index_md(proj_name: &str, today: &str) -> String {
    format!(
        "# {proj_name} — Project Memory Index\n\nFast plain-Markdown project memory (~7 ms `read_file`). Open **only** the topic file(s) needed.\n\n| Topic File | Keywords | Covers | Last Updated |\n| :--- | :--- | :--- | :--- |\n| [lessons-and-gotchas.md](lessons-and-gotchas.md) | bugs, traps, fixes | Hard-won debugging landmines & permanent fixes | {today} |\n"
    )
}

pub fn project_active_md(proj_name: &str, today: &str) -> String {
    format!(
        "# Active Hand-Off ({proj_name})\nStatus: IDLE\nUpdated: {today}\n\n- No active mid-task checklist.\n"
    )
}

pub fn project_lessons_md(proj_name: &str, today: &str) -> String {
    format!(
        "# Lessons & Gotchas ({proj_name})\n\n_Last updated: {today}_\n\nFormat: `- [YYYY-MM-DD] **Symptom** -> Root Cause -> Permanent Fix`\n"
    )
}

#[derive(Debug, Clone)]
pub struct SectionDoc {
    pub scope: String,
    pub file: String,
    pub full_path: String,
    pub heading: String,
    pub level: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub lines: Vec<String>,
    pub file_chars: usize,
    pub related_links: Vec<String>,
    tags_lower: Vec<String>,
    is_deprecated: bool,
    raw_lower: String,
    heading_lower: String,
    file_lower: String,
    tokens: Vec<String>,
    tf: HashMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenSavingsStat {
    pub returned_chars: usize,
    pub returned_tokens: usize,
    pub full_chars: usize,
    pub full_tokens: usize,
    pub saved_tokens: usize,
    pub saved_pct: f64,
}

impl TokenSavingsStat {
    pub fn compute(returned_chars: usize, full_chars: usize) -> Self {
        let returned_tokens = estimate_tokens(returned_chars);
        let full_tokens = estimate_tokens(full_chars).max(returned_tokens);
        let saved_tokens = full_tokens.saturating_sub(returned_tokens);
        let saved_pct = if full_tokens == 0 {
            0.0
        } else {
            ((saved_tokens as f64 / full_tokens as f64) * 1000.0).round() / 10.0
        };
        Self {
            returned_chars,
            returned_tokens,
            full_chars,
            full_tokens,
            saved_tokens,
            saved_pct,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub score: f64,
    pub scope: String,
    pub file: String,
    pub path: String,
    pub line: usize,
    pub end_line: usize,
    pub heading: String,
    pub snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_section: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<TokenSavingsStat>,
}

#[derive(Debug, Serialize)]
pub struct SectionOutline {
    pub heading: String,
    pub level: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub lines: usize,
    pub est_tokens: usize,
}

#[derive(Debug, Serialize)]
pub struct OutlineResult {
    pub scope: String,
    pub file: String,
    pub path: String,
    pub total_lines: usize,
    pub total_chars: usize,
    pub total_est_tokens: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
    pub sections: Vec<SectionOutline>,
}

#[derive(Debug, Serialize)]
pub struct ReadSectionResult {
    pub scope: String,
    pub file: String,
    pub path: String,
    pub heading: String,
    pub start_line: usize,
    pub end_line: usize,
    pub content: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<String>,
    pub stats: TokenSavingsStat,
}

#[derive(Debug, Serialize)]
pub struct FileStat {
    pub scope: String,
    pub file: String,
    pub lines: usize,
    pub cap: usize,
}

#[derive(Debug, Serialize)]
pub struct CheckIssue {
    pub severity: String,
    pub scope: String,
    pub msg: String,
}

#[derive(Debug, Serialize)]
pub struct CheckReport {
    pub ok: bool,
    pub files: Vec<FileStat>,
    pub issues: Vec<CheckIssue>,
}

fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'))
        .filter(|s| s.len() >= 2)
        .map(|s| s.trim_matches('.').to_string())
        .filter(|s| s.len() >= 2)
        .collect()
}

/// Damerau-Levenshtein distance <= 1 fast check (typo-tolerant fuzzy matching for terms >= 4 chars).
pub fn is_edit_distance_le_1(a: &str, b: &str) -> bool {
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    let la = ab.len();
    let lb = bb.len();
    if la.abs_diff(lb) > 1 {
        return false;
    }
    if ab == bb {
        return true;
    }
    let mut i = 0;
    let mut j = 0;
    let mut edits = 0;
    while i < la && j < lb {
        if ab[i] == bb[j] {
            i += 1;
            j += 1;
        } else {
            edits += 1;
            if edits > 1 {
                return false;
            }
            if i + 1 < la && j + 1 < lb && ab[i] == bb[j + 1] && ab[i + 1] == bb[j] {
                i += 2;
                j += 2;
            } else if la > lb {
                i += 1;
            } else if lb > la {
                j += 1;
            } else {
                i += 1;
                j += 1;
            }
        }
    }
    if i < la || j < lb {
        edits += 1;
    }
    edits <= 1
}

fn detect_fence_marker(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

/// Splits Markdown content into sections, skipping optional YAML frontmatter (while keeping
/// exact 1-based line numbers) and ignoring `# comments` inside fenced code blocks.
pub fn split_sections(
    scope: &str,
    file: &str,
    full_path: &str,
    content: &str,
) -> Vec<SectionDoc> {
    let fm = parse_frontmatter(content);
    let tags_lower = fm.tags;
    let is_deprecated = fm.status.is_some_and(|s| {
        s.eq_ignore_ascii_case("deprecated") || s.eq_ignore_ascii_case("superseded")
    });

    let mut sections = Vec::new();
    let mut cur_heading = "(top)".to_string();
    let mut cur_level = 0usize;
    let mut cur_start = fm.body_start_idx + 1;
    let mut cur_lines: Vec<String> = Vec::new();
    let mut active_fence: Option<(char, usize)> = None;

    let file_chars = content.chars().count();
    let related_links = extract_links_header(content);

    let flush = |sections: &mut Vec<SectionDoc>,
                 heading: String,
                 level: usize,
                 start_line: usize,
                 lines: Vec<String>| {
        if lines.is_empty() {
            return;
        }
        let end_line = start_line + lines.len() - 1;
        let joined = lines.join("\n");
        let raw_lower = joined.to_lowercase();
        let heading_lower = heading.to_lowercase();
        let file_lower = file.to_lowercase();
        let tokens = tokenize(&joined);
        let mut tf = HashMap::new();
        for tok in &tokens {
            *tf.entry(tok.clone()).or_insert(0usize) += 1;
        }
        sections.push(SectionDoc {
            scope: scope.to_string(),
            file: file.to_string(),
            full_path: full_path.to_string(),
            heading,
            level,
            start_line,
            end_line,
            lines,
            file_chars,
            related_links: related_links.clone(),
            tags_lower: tags_lower.clone(),
            is_deprecated,
            raw_lower,
            heading_lower,
            file_lower,
            tokens,
            tf,
        });
    };

    for (i, line) in content.lines().enumerate().skip(fm.body_start_idx) {
        let trimmed = line.trim_start();

        if let Some((f_char, f_len)) = active_fence {
            if let Some((c, len)) = detect_fence_marker(trimmed) {
                let rest = trimmed[len..].trim();
                if c == f_char && len >= f_len && rest.is_empty() {
                    active_fence = None;
                }
            }
            cur_lines.push(line.to_string());
            continue;
        } else if let Some((c, len)) = detect_fence_marker(trimmed) {
            active_fence = Some((c, len));
            cur_lines.push(line.to_string());
            continue;
        }

        let heading_level = if trimmed.starts_with("### ") {
            3
        } else if trimmed.starts_with("## ") {
            2
        } else if trimmed.starts_with("# ") {
            1
        } else {
            0
        };

        if heading_level > 0 && trimmed.len() > heading_level + 1 {
            if !cur_lines.is_empty() {
                let only_blank_top = cur_level == 0
                    && cur_heading == "(top)"
                    && cur_lines.iter().all(|l| l.trim().is_empty());
                if only_blank_top {
                    cur_lines.clear();
                } else {
                    flush(
                        &mut sections,
                        cur_heading,
                        cur_level,
                        cur_start,
                        std::mem::take(&mut cur_lines),
                    );
                }
            }
            cur_heading = trimmed[heading_level..].trim().to_string();
            cur_level = heading_level;
            cur_start = i + 1;
            cur_lines.push(line.to_string());
        } else {
            cur_lines.push(line.to_string());
        }
    }
    if !cur_lines.is_empty() {
        flush(&mut sections, cur_heading, cur_level, cur_start, cur_lines);
    }
    sections
}

pub fn outline_file(file: &MemoryFile) -> Result<OutlineResult, String> {
    let content =
        read_clean(&file.full_path).ok_or_else(|| format!("Failed reading {}", file.full_path.display()))?;
    let total_lines = content.lines().count();
    let total_chars = content.chars().count();
    let links = extract_links_header(&content);
    let secs = split_sections(
        &file.scope,
        &file.rel_name,
        &file.full_path.to_string_lossy(),
        &content,
    );
    let sections = secs
        .into_iter()
        .map(|s| {
            let sec_chars: usize = s.lines.iter().map(|l| l.chars().count() + 1).sum();
            SectionOutline {
                heading: s.heading,
                level: s.level,
                start_line: s.start_line,
                end_line: s.end_line,
                lines: s.lines.len(),
                est_tokens: estimate_tokens(sec_chars),
            }
        })
        .collect();

    Ok(OutlineResult {
        scope: file.scope.clone(),
        file: file.rel_name.clone(),
        path: file.full_path.to_string_lossy().to_string(),
        total_lines,
        total_chars,
        total_est_tokens: estimate_tokens(total_chars),
        links,
        sections,
    })
}

pub fn read_section(file: &MemoryFile, query: &str) -> Result<ReadSectionResult, String> {
    let content =
        read_clean(&file.full_path).ok_or_else(|| format!("Failed reading {}", file.full_path.display()))?;
    let secs = split_sections(
        &file.scope,
        &file.rel_name,
        &file.full_path.to_string_lossy(),
        &content,
    );
    let q_clean = query.trim().trim_start_matches('#').trim().to_lowercase();
    if q_clean.is_empty() {
        return Err("Section heading query cannot be empty.".into());
    }

    let matched = secs
        .iter()
        .find(|s| s.heading_lower == q_clean)
        .or_else(|| secs.iter().find(|s| s.heading_lower.contains(&q_clean)))
        .or_else(|| {
            let q_terms = tokenize(&q_clean);
            if q_terms.is_empty() {
                return None;
            }
            secs.iter()
                .filter_map(|s| {
                    let h_terms = tokenize(&s.heading_lower);
                    let score: usize = q_terms
                        .iter()
                        .filter(|qt| {
                            h_terms.iter().any(|ht| {
                                ht == *qt
                                    || ht.contains(qt.as_str())
                                    || (qt.len() >= 4
                                        && ht.len() >= 4
                                        && is_edit_distance_le_1(qt, ht))
                            })
                        })
                        .count();
                    if score > 0 {
                        Some((score, s))
                    } else {
                        None
                    }
                })
                .max_by_key(|(sc, _)| *sc)
                .map(|(_, s)| s)
        });

    let Some(sec) = matched else {
        let avail: Vec<String> = secs.iter().map(|s| format!("\"{}\"", s.heading)).collect();
        return Err(format!(
            "No section matching \"{query}\" in {}. Available headings: {}",
            file.rel_name,
            avail.join(", ")
        ));
    };

    let body = sec.lines.join("\n");
    let stats = TokenSavingsStat::compute(body.chars().count(), sec.file_chars);
    Ok(ReadSectionResult {
        scope: sec.scope.clone(),
        file: sec.file.clone(),
        path: sec.full_path.clone(),
        heading: sec.heading.clone(),
        start_line: sec.start_line,
        end_line: sec.end_line,
        content: body,
        related: sec.related_links.clone(),
        stats,
    })
}

fn clip_section_chars(lines: &[String], max_chars: usize, start_line: usize, end_line: usize) -> String {
    let joined = lines.join("\n");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let mut out = String::new();
    let budget = max_chars.saturating_sub(90);
    for line in lines {
        let add = line.chars().count() + usize::from(!out.is_empty());
        if out.chars().count() + add > budget && !out.is_empty() {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    if out.is_empty() {
        out = joined.chars().take(budget).collect();
    }
    format!(
        "{out}\n... [clipped at {max_chars} chars; full section is L{start_line}-L{end_line}]"
    )
}

pub fn run_search(
    query: &str,
    workspace: &Path,
    scope: &str,
    limit: usize,
    expand_top: bool,
    include_archive: bool,
    max_chars: Option<usize>,
) -> SearchOutcome {
    let terms = tokenize(query);
    if terms.is_empty() {
        return SearchOutcome {
            hits: Vec::new(),
            stats: None,
        };
    }
    let phrase = query.trim().to_lowercase();

    let mut files = Vec::new();
    if scope != "global" {
        if let Some(proj_dir) = find_project_memory_dir(workspace, false) {
            files.extend(list_md_files_with_archive(&proj_dir, "project", include_archive));
        }
    }
    if scope != "project" {
        files.extend(list_md_files_with_archive(
            &global_memory_dir(),
            "global",
            include_archive,
        ));
    }

    let mut docs = Vec::new();
    for f in files {
        if let Some(text) = read_clean(&f.full_path) {
            docs.extend(split_sections(
                &f.scope,
                &f.rel_name,
                &f.full_path.to_string_lossy(),
                &text,
            ));
        }
    }
    if docs.is_empty() {
        return SearchOutcome {
            hits: Vec::new(),
            stats: None,
        };
    }

    let n_docs = docs.len() as f64;
    let avg_dl = (docs.iter().map(|d| d.tokens.len()).sum::<usize>() as f64 / n_docs).max(1.0);
    let mut df: HashMap<String, usize> = HashMap::new();
    for d in &docs {
        let uniq: HashSet<&String> = d.tf.keys().collect();
        for tok in uniq {
            *df.entry(tok.clone()).or_insert(0) += 1;
        }
    }

    let k1 = 1.5f64;
    let b = 0.75f64;
    let mut scored: Vec<(f64, usize)> = Vec::new();

    for (idx, doc) in docs.iter().enumerate() {
        let dl = doc.tokens.len().max(1) as f64;
        let mut score = 0.0f64;
        let mut matched_terms = 0usize;

        for q in &terms {
            let exact_tf = doc.tf.get(q).copied().unwrap_or(0) as f64;
            let substr_hit = doc.raw_lower.contains(q.as_str());
            let file_hit = doc.file_lower.contains(q.as_str());
            let head_hit = doc.heading_lower.contains(q.as_str());
            let tag_hit = doc
                .tags_lower
                .iter()
                .any(|t| t == q || t.contains(q.as_str()));

            let mut fuzzy_tf = 0.0f64;
            if exact_tf == 0.0 && !substr_hit && q.len() >= 4 {
                for (tok, &cnt) in &doc.tf {
                    if tok.len() >= 4 && is_edit_distance_le_1(q, tok) {
                        fuzzy_tf += (cnt as f64) * 0.65;
                    }
                }
            }

            let eff_tf = if exact_tf > 0.0 {
                exact_tf
            } else if substr_hit {
                1.0
            } else {
                fuzzy_tf
            };

            if eff_tf > 0.0 || file_hit || head_hit || tag_hit {
                matched_terms += 1;
                let doc_freq = df.get(q).copied().unwrap_or(1) as f64;
                let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0)
                    .ln()
                    .max(0.2);
                let bm25 = idf
                    * ((eff_tf * (k1 + 1.0)) / (eff_tf + k1 * (1.0 - b + b * (dl / avg_dl))));
                score += bm25 * 3.0;
                if head_hit {
                    score += 4.5;
                }
                if file_hit {
                    score += 3.0;
                }
                if tag_hit {
                    score += 4.0;
                }
            }
        }

        if matched_terms == 0 {
            continue;
        }
        if terms.len() > 1 && matched_terms == terms.len() {
            score *= 1.65;
        }
        if !phrase.is_empty() && doc.raw_lower.contains(&phrase) {
            score += 4.0;
        }
        if doc.is_deprecated {
            score *= 0.5;
        }
        scored.push((score, idx));
    }

    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut top_stats = None;
    let hits: Vec<SearchHit> = scored
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(rank, (score, idx))| {
            let doc = &docs[idx];
            let mut best_offset = 0usize;
            let mut best_line = doc.heading.clone();
            for (li, line) in doc.lines.iter().enumerate() {
                let t = line.trim();
                if t.is_empty() || t.starts_with('#') {
                    continue;
                }
                let low = t.to_lowercase();
                if terms.iter().any(|q| low.contains(q.as_str())) {
                    best_offset = li;
                    best_line = t.to_string();
                    break;
                }
            }
            if best_line == doc.heading {
                if let Some((li, line)) = doc
                    .lines
                    .iter()
                    .enumerate()
                    .find(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                {
                    best_offset = li;
                    best_line = line.trim().to_string();
                }
            }
            let compact: String = best_line
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(140)
                .collect();

            let full_section = if expand_top && rank == 0 {
                let expanded = match max_chars {
                    Some(cap) => clip_section_chars(&doc.lines, cap, doc.start_line, doc.end_line),
                    None => doc.lines.join("\n"),
                };
                top_stats = Some(TokenSavingsStat::compute(
                    expanded.chars().count(),
                    doc.file_chars,
                ));
                Some(expanded)
            } else {
                None
            };

            SearchHit {
                score: (score * 10.0).round() / 10.0,
                scope: doc.scope.clone(),
                file: doc.file.clone(),
                path: doc.full_path.clone(),
                line: doc.start_line + best_offset,
                end_line: doc.end_line,
                heading: doc.heading.clone(),
                snippet: compact,
                full_section,
                related: if rank == 0 {
                    doc.related_links.clone()
                } else {
                    Vec::new()
                },
            }
        })
        .collect();

    SearchOutcome {
        hits,
        stats: top_stats,
    }
}

pub fn cmd_init(workspace: &Path) -> Result<String, String> {
    let ws = strip_win_verbatim_path(
        fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf()),
    );
    let mem_dir = ws.join(".agents").join("memory");
    let proj_name = ws
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let today = today_iso();

    fs::create_dir_all(&mem_dir)
        .map_err(|e| format!("Failed creating {}: {e}", display_path(&mem_dir)))?;

    let write_if_missing = |name: &str, content: String| -> Result<(), String> {
        let fp = mem_dir.join(name);
        if !fp.exists() {
            atomic_write_str(&fp, &content)?;
        }
        Ok(())
    };

    write_if_missing("INDEX.md", project_index_md(&proj_name, &today))?;
    write_if_missing("ACTIVE.md", project_active_md(&proj_name, &today))?;
    write_if_missing("lessons-and-gotchas.md", project_lessons_md(&proj_name, &today))?;

    let gitignore = ws.join(".gitignore");
    let entry = ".agents/memory/local/";
    if gitignore.is_file() {
        let cur = fs::read_to_string(&gitignore).unwrap_or_default();
        if !cur.contains(entry) {
            let mut f = fs::OpenOptions::new()
                .append(true)
                .open(&gitignore)
                .map_err(|e| format!("Failed updating .gitignore: {e}"))?;
            let _ = writeln!(f, "\n# Private machine-local AI memory scratch\n{entry}");
        }
    }

    Ok(format!("Initialized project memory at {}", display_path(&mem_dir)))
}

fn require_project_mem_dir(workspace: &Path) -> Result<PathBuf, String> {
    if let Some(dir) = find_project_memory_dir(workspace, false) {
        return Ok(dir);
    }
    Err(format!(
        "No project memory directory (.agents/memory/) found for {}. Run `agy-fast-mem init \"{}\"` first.",
        workspace.display(),
        workspace.display()
    ))
}

fn normalize_symptom(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

const LESSON_STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "that", "this", "when", "into", "only", "after",
    "before", "while", "where", "have", "has", "not", "are", "was", "were", "can", "will",
    "should", "always", "never", "use", "using", "used", "via", "causes", "cause", "fix",
    "fixed", "error", "bug", "issue", "fail", "fails", "failed", "instead", "make", "sure",
    "must", "need", "needs", "check", "file", "files", "returns", "return", "returned",
];

fn lesson_meaningful_tokens(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .filter(|t| t.len() >= 3 && !LESSON_STOPWORDS.contains(t))
        .map(String::from)
        .collect()
}

fn lesson_numeric_tokens(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty() && t.bytes().any(|b| b.is_ascii_digit()))
        .map(String::from)
        .collect()
}

fn normalize_discriminator(tok: &str) -> &str {
    match tok {
        "production" => "prod",
        "darwin" => "macos",
        _ => tok,
    }
}

fn has_conflicting_discriminators(a: &str, b: &str) -> bool {
    // 1. Different numeric tokens (e.g. port 3000 vs 8080, HTTP 502 vs 504, v1 vs v2)
    let nums_a = lesson_numeric_tokens(a);
    let nums_b = lesson_numeric_tokens(b);
    if (!nums_a.is_empty() || !nums_b.is_empty()) && nums_a != nums_b {
        return true;
    }

    // 2. Conflicting environment / platform / architecture discriminators
    let toks_a: HashSet<&str> = a
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let toks_b: HashSet<&str> = b
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let low_a: HashSet<String> = toks_a.into_iter().map(|t| t.to_ascii_lowercase()).collect();
    let low_b: HashSet<String> = toks_b.into_iter().map(|t| t.to_ascii_lowercase()).collect();

    const GROUPS: &[&[&str]] = &[
        &["beta", "prod", "production", "staging"],
        &["windows", "linux", "macos", "darwin", "unix"],
        &["primary", "replica", "standby"],
        &["client", "server"],
        &["lsl", "slua", "luau"],
    ];

    for group in GROUPS {
        let ga: HashSet<&str> = group
            .iter()
            .filter(|&&k| low_a.contains(k))
            .map(|&k| normalize_discriminator(k))
            .collect();
        let gb: HashSet<&str> = group
            .iter()
            .filter(|&&k| low_b.contains(k))
            .map(|&k| normalize_discriminator(k))
            .collect();
        if !ga.is_empty() && !gb.is_empty() && ga != gb {
            return true;
        }
    }
    false
}

fn jaccard_similar(a: &str, b: &str, min_jaccard: f64, min_shared: usize) -> bool {
    if has_conflicting_discriminators(a, b) {
        return false;
    }
    let ta = lesson_meaningful_tokens(a);
    let tb = lesson_meaningful_tokens(b);
    if ta.is_empty() || tb.is_empty() {
        return false;
    }
    let shared = ta.intersection(&tb).count();
    if shared < min_shared {
        return false;
    }
    let union = ta.len() + tb.len() - shared;
    if union == 0 {
        return false;
    }
    (shared as f64 / union as f64) >= min_jaccard
}

fn parse_lesson_bullet(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    let start = t.find("**")?;
    let rest = &t[start + 2..];
    let end = rest.find("**")?;
    let sym = rest[..end].trim().to_string();
    if sym.is_empty() {
        return None;
    }
    let after = rest[end + 2..].trim();
    let after_arrow = after
        .strip_prefix("->")
        .or_else(|| after.strip_prefix('→'))
        .unwrap_or(after)
        .trim();
    let cause = after_arrow
        .split("->")
        .next()
        .unwrap_or(after_arrow)
        .split('→')
        .next()
        .unwrap_or(after_arrow)
        .trim()
        .to_string();
    Some((sym, cause))
}

fn find_similar_lesson(existing: &str, sym: &str, cause: &str) -> Option<(String, bool)> {
    let sym_norm = normalize_symptom(sym);
    let cand_combined = format!("{sym} {cause}");
    for line in existing.lines() {
        let Some((ex_sym, ex_cause)) = parse_lesson_bullet(line) else {
            continue;
        };
        if normalize_symptom(&ex_sym) == sym_norm {
            return Some((ex_sym, true));
        }
        let ex_combined = format!("{ex_sym} {ex_cause}");
        if !has_conflicting_discriminators(&ex_combined, &cand_combined)
            && (jaccard_similar(&ex_sym, sym, 0.80, 3)
                || jaccard_similar(&ex_combined, &cand_combined, 0.75, 3))
        {
            return Some((ex_sym, false));
        }
    }
    None
}

fn refresh_last_updated(content: &str, today: &str) -> String {
    let mut updated = false;
    let lines: Vec<String> = content
        .lines()
        .map(|line| {
            let low = line.to_lowercase();
            let trim_low = low.trim_start();
            if !updated
                && (low.contains("last updated:")
                    || trim_low.starts_with("updated:")
                    || trim_low.starts_with("last_updated:")
                    || trim_low.starts_with("last-updated:"))
            {
                if let Some(old_dt) = extract_iso_date(line) {
                    updated = true;
                    return line.replacen(old_dt, today, 1);
                }
            }
            line.to_string()
        })
        .collect();
    let mut joined = lines.join("\n");
    if content.ends_with('\n') || !joined.is_empty() {
        joined.push('\n');
    }
    joined
}

fn collapse_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn cmd_lesson(symptom: &str, cause: &str, fix: &str, workspace: &Path) -> Result<String, String> {
    let sym = collapse_single_line(symptom);
    let cau = collapse_single_line(cause);
    let fx = collapse_single_line(fix);
    if sym.is_empty() || cau.is_empty() || fx.is_empty() {
        return Err("Usage: lesson \"<symptom>\" \"<root cause>\" \"<fix>\" [workspace]".into());
    }

    let mem_dir = require_project_mem_dir(workspace)?;
    let today = today_iso();
    let entry = format!("- [{today}] **{sym}** -> {cau} -> {fx}");

    let hits = detect_secrets(&entry);
    if !hits.is_empty() {
        record_event(&StatEvent::secret_blocked("lesson"));
        let labels: Vec<&str> = hits.iter().map(|h| h.label).collect();
        return Err(format!(
            "Blocked potential secret ({}) from being written to lessons-and-gotchas.md.",
            labels.join(", ")
        ));
    }

    let target = mem_dir.join("lessons-and-gotchas.md");
    let proj_name = mem_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());

    let existing =
        read_clean(&target).unwrap_or_else(|| project_lessons_md(&proj_name, &today));
    if let Some((matched_sym, exact)) = find_similar_lesson(&existing, &sym, &cau) {
        if exact {
            return Ok(format!("Already recorded (duplicate symptom): **{sym}**"));
        }
        return Ok(format!(
            "Already recorded (similar lesson exists: **{matched_sym}**): **{sym}**"
        ));
    }

    let mut next_body = refresh_last_updated(&existing, &today);
    if !next_body.ends_with('\n') {
        next_body.push('\n');
    }
    next_body.push_str(&entry);
    next_body.push('\n');

    atomic_write_str(&target, &next_body)?;
    Ok(format!("Recorded lesson in {}:\n  {entry}", display_path(&target)))
}

pub fn cmd_handoff(
    workspace: &Path,
    status: &str,
    goal: Option<&str>,
    next_items: &[String],
    blockers: Option<&str>,
) -> Result<String, String> {
    let st_low = status.trim().to_lowercase();
    let canonical_status = match st_low.as_str() {
        "active" | "open" => "ACTIVE",
        "in_progress" | "in-progress" | "wip" => "IN_PROGRESS",
        "idle" | "done" | "complete" | "completed" | "closed" | "none" => "IDLE",
        _ => {
            return Err(
                "Invalid --status value. Expected `active`, `in_progress`, or `idle`.".into(),
            );
        }
    };

    let mem_dir = require_project_mem_dir(workspace)?;
    let proj_name = mem_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let today = today_iso();

    let body = if canonical_status == "IDLE" {
        format!(
            "# Active Hand-Off ({proj_name})\nStatus: IDLE\nUpdated: {today}\n\n- No active mid-task checklist.\n"
        )
    } else {
        let mut lines = vec![
            format!("# Active Hand-Off ({proj_name})"),
            format!("Status: {canonical_status}"),
            format!("Updated: {today}"),
            String::new(),
        ];
        if let Some(g) = goal.map(collapse_single_line).filter(|s| !s.is_empty()) {
            lines.push("## Goal".to_string());
            lines.push(format!("- {g}"));
            lines.push(String::new());
        }
        if !next_items.is_empty() {
            lines.push("## Next".to_string());
            for item in next_items.iter().take(6) {
                let t = collapse_single_line(item);
                if !t.is_empty() {
                    lines.push(format!("- {t}"));
                }
            }
            lines.push(String::new());
        }
        if let Some(b) = blockers.map(collapse_single_line).filter(|s| !s.is_empty()) {
            lines.push("## Blockers".to_string());
            lines.push(format!("- {b}"));
            lines.push(String::new());
        }
        if goal.is_none() && next_items.is_empty() && blockers.is_none() {
            lines.push("- In progress (set --goal / --next to record exact hand-off details).".to_string());
            lines.push(String::new());
        }
        lines.join("\n")
    };

    let hits = detect_secrets(&body);
    if !hits.is_empty() {
        record_event(&StatEvent::secret_blocked("handoff"));
        let labels: Vec<&str> = hits.iter().map(|h| h.label).collect();
        return Err(format!(
            "Blocked potential secret ({}) from being written to ACTIVE.md.",
            labels.join(", ")
        ));
    }

    let target = mem_dir.join("ACTIVE.md");
    atomic_write_str(&target, &body)?;
    Ok(format!(
        "Updated {} -> Status: {} ({} lines)",
        display_path(&target),
        canonical_status,
        body.lines().count()
    ))
}

fn dated_bullet_iso(line: &str) -> Option<&str> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let rest = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))?;
    let trimmed = rest.trim_start();
    if let Some(after_bracket) = trimmed.strip_prefix('[') {
        if after_bracket.len() >= 11 && after_bracket.as_bytes()[10] == b']' {
            return extract_iso_date(&after_bracket[..10]);
        }
    }
    None
}

pub fn cmd_archive(
    target_file: Option<&str>,
    all: bool,
    workspace: &Path,
    older_than_days: i64,
    dry_run: bool,
) -> Result<String, String> {
    if !all && target_file.is_none() {
        return Err("Specify a filename or `--all` for archive.".into());
    }

    let mem_dir = require_project_mem_dir(workspace)?;
    let candidates: Vec<(String, PathBuf)> = if all {
        list_md_files(&mem_dir, "project")
            .into_iter()
            .filter(|f| {
                !f.rel_name.starts_with("local/")
                    && f.rel_name != "INDEX.md"
                    && f.rel_name != "ACTIVE.md"
            })
            .map(|f| (f.rel_name, f.full_path))
            .collect()
    } else {
        let raw = target_file.unwrap().trim();
        if raw.is_empty() {
            return Err("Archive target filename cannot be empty.".into());
        }
        let mem_canon = canonicalize_nearest(&mem_dir);
        let name_cand = if raw.to_lowercase().ends_with(".md") {
            raw.to_string()
        } else {
            format!("{raw}.md")
        };
        let raw_p = PathBuf::from(&name_cand);
        let candidate_path = if raw_p.is_absolute() {
            raw_p
        } else if name_cand.contains('/') || name_cand.contains('\\') {
            workspace.join(&raw_p)
        } else {
            mem_dir.join(&name_cand)
        };
        let path_canon = canonicalize_nearest(&candidate_path);
        if !path_is_inside(&path_canon, &mem_canon) {
            return Err(format!(
                "Archive target `{raw}` resolves outside project memory store ({})",
                display_path(&mem_dir)
            ));
        }
        let rel = path_canon
            .strip_prefix(&mem_canon)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if rel.is_empty()
            || rel.contains('/')
            || rel.eq_ignore_ascii_case("INDEX.md")
            || rel.eq_ignore_ascii_case("ACTIVE.md")
        {
            return Err(format!(
                "Refused to archive protected or nested memory file `{rel}` (only top-level topic `.md` files may be archived)."
            ));
        }
        if !path_canon.is_file() {
            return Err(format!("Memory file not found: {}", display_path(&path_canon)));
        }
        vec![(rel, strip_win_verbatim_path(path_canon))]
    };

    let today = today_iso();
    let archive_dir = mem_dir.join("archive");
    let mem_canon_check = canonicalize_nearest(&mem_dir);
    if !path_is_inside(&canonicalize_nearest(&archive_dir), &mem_canon_check) {
        return Err(format!(
            "Refused to archive: `{}` resolves outside project memory store",
            display_path(&archive_dir)
        ));
    }
    let mut total_moved = 0usize;
    let mut out_lines = Vec::new();

    for (rel_name, path) in candidates {
        let Some(content) = read_clean(&path) else {
            continue;
        };
        let lines: Vec<&str> = content.lines().collect();
        let mut kept: Vec<String> = Vec::new();
        let mut archived: Vec<String> = Vec::new();
        let mut moved_entries = 0usize;

        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            let is_old = dated_bullet_iso(line)
                .and_then(days_since_iso)
                .map(|age| age > older_than_days)
                .unwrap_or(false);

            if is_old {
                moved_entries += 1;
                archived.push(line.to_string());
                i += 1;
                while i < lines.len() {
                    let next = lines[i];
                    if (next.starts_with("  ") || next.starts_with('\t')) && !next.trim().is_empty()
                    {
                        archived.push(next.to_string());
                        i += 1;
                    } else {
                        break;
                    }
                }
            } else {
                kept.push(line.to_string());
                i += 1;
            }
        }

        if moved_entries == 0 {
            continue;
        }
        total_moved += moved_entries;

        if dry_run {
            out_lines.push(format!(
                "[DRY RUN] Would archive {moved_entries} entry(ies) from {rel_name} -> archive/{rel_name} (older than {older_than_days}d)"
            ));
            for preview in archived.iter().take(5) {
                out_lines.push(format!("  {preview}"));
            }
            continue;
        }

        fs::create_dir_all(&archive_dir)
            .map_err(|e| format!("Failed creating {}: {e}", archive_dir.display()))?;
        let dest = archive_dir.join(&rel_name);
        let mut arch_body =
            read_clean(&dest).unwrap_or_else(|| format!("# Archived Memory — {rel_name}\n"));
        if !arch_body.ends_with('\n') {
            arch_body.push('\n');
        }
        arch_body.push_str(&format!("\n## Archived {today}\n"));
        for l in &archived {
            arch_body.push_str(l);
            arch_body.push('\n');
        }
        atomic_write_str(&dest, &arch_body)?;

        let mut kept_body = kept.join("\n");
        if !kept_body.ends_with('\n') {
            kept_body.push('\n');
        }
        let kept_body = refresh_last_updated(&kept_body, &today);
        atomic_write_str(&path, &kept_body)?;

        out_lines.push(format!(
            "Archived {moved_entries} entry(ies) from {rel_name} -> {} (older than {older_than_days}d)",
            display_path(&dest)
        ));
    }

    if total_moved == 0 {
        out_lines.push(format!(
            "No dated entries older than {older_than_days}d found to archive."
        ));
    } else if dry_run {
        out_lines.push(format!(
            "Dry run complete: {total_moved} total entry(ies) eligible for archiving."
        ));
    }
    Ok(out_lines.join("\n"))
}

fn has_recognized_active_status(content: &str) -> bool {
    let fm = parse_frontmatter(content);
    let check_tok = |raw: &str| -> bool {
        let tok = raw
            .trim()
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .next()
            .unwrap_or("")
            .to_string();
        matches!(
            tok.as_str(),
            "active"
                | "idle"
                | "in_progress"
                | "in-progress"
                | "wip"
                | "open"
                | "blocked"
                | "paused"
                | "done"
                | "complete"
                | "completed"
        )
    };
    if let Some(st) = fm.status {
        if check_tok(st) {
            return true;
        }
    }
    for line in content.lines().skip(fm.body_start_idx).take(12) {
        let trimmed = line.trim();
        let low = trimmed.to_lowercase();
        if let Some(rest) = low.strip_prefix("status:") {
            if check_tok(rest) {
                return true;
            }
        }
    }
    false
}

pub fn check_store_with_stale(
    dir: &Path,
    label: &str,
    stale_topic_days: i64,
    stale_active_days: i64,
) -> (Vec<FileStat>, Vec<CheckIssue>) {
    let mut stats = Vec::new();
    let mut issues = Vec::new();
    if !dir.exists() {
        return (stats, issues);
    }

    let store_canon = canonicalize_nearest(dir);
    let workspace_canon = if label == "project"
        && dir.file_name().and_then(|s| s.to_str()) == Some("memory")
        && dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            == Some(".agents")
    {
        dir.parent()
            .and_then(|p| p.parent())
            .map(canonicalize_nearest)
    } else {
        None
    };

    let index_path = dir.join("INDEX.md");
    let index_text = read_clean(&index_path);
    if index_text.is_none() {
        issues.push(CheckIssue {
            severity: "error".into(),
            scope: label.into(),
            msg: "Missing INDEX.md".into(),
        });
    }

    if let Some(ref idx) = index_text {
        for target in extract_md_links(idx) {
            let cand = dir.join(&target);
            let cand_c = canonicalize_nearest(&cand);
            if !path_is_inside(&cand_c, &store_canon) {
                issues.push(CheckIssue {
                    severity: "error".into(),
                    scope: label.into(),
                    msg: format!("INDEX.md link escapes memory store: {target}"),
                });
            } else if !cand_c.exists() {
                issues.push(CheckIssue {
                    severity: "error".into(),
                    scope: label.into(),
                    msg: format!("Broken INDEX.md link: {target}"),
                });
            }
        }
    }

    let index_low = index_text.as_deref().unwrap_or("").to_lowercase();
    for f in list_md_files(dir, label) {
        let content = read_clean(&f.full_path).unwrap_or_default();
        let trimmed = content.trim();
        let line_count = if trimmed.is_empty() {
            0
        } else {
            trimmed.lines().count()
        };
        let is_local = f.rel_name.starts_with("local/");
        let cap = if f.rel_name == "INDEX.md" {
            LIMIT_INDEX
        } else if f.rel_name == "ACTIVE.md" {
            LIMIT_ACTIVE
        } else {
            LIMIT_TOPIC
        };

        stats.push(FileStat {
            scope: f.scope.clone(),
            file: f.rel_name.clone(),
            lines: line_count,
            cap,
        });

        if line_count > cap {
            issues.push(CheckIssue {
                severity: "warn".into(),
                scope: label.into(),
                msg: format!("{} is {line_count} lines (cap {cap})", f.rel_name),
            });
        }

        let is_topic = !is_local && f.rel_name != "INDEX.md" && f.rel_name != "ACTIVE.md";
        if is_topic {
            let bytes = content.len();
            if bytes > LIMIT_TOPIC_BYTES {
                issues.push(CheckIssue {
                    severity: "warn".into(),
                    scope: label.into(),
                    msg: format!(
                        "{} is {:.1} KB (~{} est. tok; cap {:.1} KB — split or archive)",
                        f.rel_name,
                        bytes as f64 / 1024.0,
                        estimate_tokens(bytes),
                        LIMIT_TOPIC_BYTES as f64 / 1024.0
                    ),
                });
            }
            if bytes > SECTIONLESS_TOPIC_BYTES && !has_h2_heading(&content) {
                issues.push(CheckIssue {
                    severity: "warn".into(),
                    scope: label.into(),
                    msg: format!(
                        "{} is {:.1} KB with no ## headings (add ## sections so outline/read_section can slice it)",
                        f.rel_name,
                        bytes as f64 / 1024.0
                    ),
                });
            }
        }

        if !is_local
            && f.rel_name != "INDEX.md"
            && f.rel_name != "ACTIVE.md"
            && index_text.is_some()
            && !index_low.contains(&f.rel_name.to_lowercase())
        {
            issues.push(CheckIssue {
                severity: "warn".into(),
                scope: label.into(),
                msg: format!("Orphan file not listed in INDEX.md: {}", f.rel_name),
            });
        }

        let base_dir = f.full_path.parent().unwrap_or(dir);
        for target in extract_links_header(&content) {
            let cand = if base_dir.join(&target).exists() {
                base_dir.join(&target)
            } else {
                dir.join(&target)
            };
            let cand_c = canonicalize_nearest(&cand);
            if !path_is_inside(&cand_c, &store_canon) {
                issues.push(CheckIssue {
                    severity: "error".into(),
                    scope: label.into(),
                    msg: format!(
                        "Links: target `{target}` in {} escapes memory store",
                        f.rel_name
                    ),
                });
            } else if !cand_c.is_file() {
                issues.push(CheckIssue {
                    severity: "error".into(),
                    scope: label.into(),
                    msg: format!("Broken Links: target `{target}` in {}", f.rel_name),
                });
            }
        }

        // Full ICM "Walk Test" verification of inline Markdown links across all topic files & ACTIVE.md
        if f.rel_name != "INDEX.md" {
            for target in extract_md_links(&content) {
                let has_sep = target.contains('/') || target.contains('\\');
                let is_sibling_md =
                    !has_sep && !target.starts_with("..") && target.to_ascii_lowercase().ends_with(".md");
                if is_sibling_md {
                    let cand = if base_dir.join(&target).exists() {
                        base_dir.join(&target)
                    } else {
                        dir.join(&target)
                    };
                    let cand_c = canonicalize_nearest(&cand);
                    if !path_is_inside(&cand_c, &store_canon) || !cand_c.is_file() {
                        issues.push(CheckIssue {
                            severity: "error".into(),
                            scope: label.into(),
                            msg: format!("Broken sibling link `{target}` in {}", f.rel_name),
                        });
                    }
                } else if has_sep || target.starts_with("..") {
                    let cand = base_dir.join(&target);
                    let cand_c = canonicalize_nearest(&cand);
                    let in_store = path_is_inside(&cand_c, &store_canon);
                    let in_ws = workspace_canon
                        .as_ref()
                        .is_some_and(|wc| path_is_inside(&cand_c, wc));

                    // Also support clean workspace-root-relative links (e.g. `src/main.rs`) when not using `..`
                    let ws_rel_ok = if !target.starts_with("..") {
                        workspace_canon.as_ref().is_some_and(|wc| {
                            let w_cand = canonicalize_nearest(&wc.join(&target));
                            path_is_inside(&w_cand, wc) && w_cand.exists()
                        })
                    } else {
                        false
                    };

                    if ws_rel_ok {
                        continue;
                    }
                    if !in_store && !in_ws {
                        issues.push(CheckIssue {
                            severity: "warn".into(),
                            scope: label.into(),
                            msg: format!(
                                "Relative link `{target}` in {} escapes workspace/memory store",
                                f.rel_name
                            ),
                        });
                    } else if !cand_c.exists() {
                        issues.push(CheckIssue {
                            severity: "warn".into(),
                            scope: label.into(),
                            msg: format!("Broken relative link `{target}` in {}", f.rel_name),
                        });
                    }
                }
            }
        }

        if f.rel_name.eq_ignore_ascii_case("ACTIVE.md") && !has_recognized_active_status(&content) {
            issues.push(CheckIssue {
                severity: "warn".into(),
                scope: label.into(),
                msg: "ACTIVE.md is missing a recognized Status: (ACTIVE or IDLE)".into(),
            });
        }

        if f.rel_name.eq_ignore_ascii_case("lessons-and-gotchas.md") {
            let bullets: Vec<(usize, String)> = content
                .lines()
                .enumerate()
                .filter_map(|(li, l)| parse_lesson_bullet(l).map(|(s, _)| (li + 1, s)))
                .take(120)
                .collect();
            let mut dup_warns = 0usize;
            'dup_outer: for i in 0..bullets.len() {
                for j in (i + 1)..bullets.len() {
                    let (l1, s1) = &bullets[i];
                    let (l2, s2) = &bullets[j];
                    if normalize_symptom(s1) == normalize_symptom(s2)
                        || jaccard_similar(s1, s2, 0.80, 3)
                    {
                        issues.push(CheckIssue {
                            severity: "warn".into(),
                            scope: label.into(),
                            msg: format!(
                                "Possible duplicate lesson in lessons-and-gotchas.md: L{l1} & L{l2} (\"{s1}\" ~ \"{s2}\")"
                            ),
                        });
                        dup_warns += 1;
                        if dup_warns >= 5 {
                            break 'dup_outer;
                        }
                    }
                }
            }
        }

        if f.rel_name != "INDEX.md"
            && !(f.rel_name.eq_ignore_ascii_case("ACTIVE.md") && is_active_idle(&content))
        {
            let stale_limit = if f.rel_name.eq_ignore_ascii_case("ACTIVE.md") {
                stale_active_days
            } else {
                stale_topic_days
            };
            if let Some(dt) = extract_verified_date(&content) {
                if let Some(age) = days_since_iso(dt) {
                    if age > stale_limit {
                        issues.push(CheckIssue {
                            severity: "warn".into(),
                            scope: label.into(),
                            msg: format!(
                                "{} last verified {age}d ago (>{stale_limit}d)",
                                f.rel_name
                            ),
                        });
                    }
                }
            }
        }

        for hit in detect_secrets(&content) {
            issues.push(CheckIssue {
                severity: "error".into(),
                scope: label.into(),
                msg: format!(
                    "SECRET LEAK ({}) in {}:{}",
                    hit.label, f.rel_name, hit.line
                ),
            });
        }
    }

    (stats, issues)
}

pub fn run_check(workspace: &Path) -> CheckReport {
    let cfg = Config::load_for_workspace(workspace);
    let (mut files, mut issues) = check_store_with_stale(
        &global_memory_dir(),
        "global",
        cfg.stale_topic_days,
        cfg.stale_active_days,
    );
    for w in cfg.warnings {
        issues.push(CheckIssue {
            severity: "warn".into(),
            scope: "config".into(),
            msg: w,
        });
    }
    if let Some(proj_dir) = find_project_memory_dir(workspace, false) {
        let (p_files, p_issues) = check_store_with_stale(
            &proj_dir,
            "project",
            cfg.stale_topic_days,
            cfg.stale_active_days,
        );
        files.extend(p_files);
        issues.extend(p_issues);
    }
    let has_errors = issues.iter().any(|i| i.severity == "error");
    CheckReport {
        ok: !has_errors,
        files,
        issues,
    }
}

/// Fast `<1ms` post-edit memory sanity helper for `apply_edits`.
/// Fast (<1 ms) post-edit memory hygiene check that also recognizes sibling files
/// being created/edited in the same atomic `apply_edits` batch (`planned_keys`).
pub fn check_memory_file_sanity_with_planned(
    path: &Path,
    content: &str,
    planned_keys: &HashSet<String>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let line_count = content.trim().lines().count();
    let cap = if name.eq_ignore_ascii_case("INDEX.md") {
        LIMIT_INDEX
    } else if name.eq_ignore_ascii_case("ACTIVE.md") {
        LIMIT_ACTIVE
    } else {
        LIMIT_TOPIC
    };
    if line_count > cap {
        warnings.push(format!("{name} is {line_count} lines (cap {cap})"));
    }
    let is_local_mem = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("local"));
    let is_topic = !is_local_mem
        && !name.eq_ignore_ascii_case("INDEX.md")
        && !name.eq_ignore_ascii_case("ACTIVE.md");
    if is_topic {
        let bytes = content.len();
        if bytes > LIMIT_TOPIC_BYTES {
            warnings.push(format!(
                "{name} is {:.1} KB (~{} est. tok; cap {:.1} KB)",
                bytes as f64 / 1024.0,
                estimate_tokens(bytes),
                LIMIT_TOPIC_BYTES as f64 / 1024.0
            ));
        }
        if bytes > SECTIONLESS_TOPIC_BYTES && !has_h2_heading(content) {
            warnings.push(format!(
                "{name} is {:.1} KB with no ## headings (add ## sections for targeted slicing)",
                bytes as f64 / 1024.0
            ));
        }
    }
    if let Some(dir) = path.parent() {
        let dir_c = canonicalize_nearest(dir);
        let exists_or_planned = |p: &Path| -> bool {
            p.is_file() || planned_keys.contains(&normalize_path_key(p))
        };
        for target in extract_links_header(content) {
            let cand_c = canonicalize_nearest(&dir.join(&target));
            if !path_is_inside(&cand_c, &dir_c) {
                warnings.push(format!(
                    "Links: target `{target}` in {name} escapes memory folder"
                ));
            } else if !exists_or_planned(&cand_c) {
                warnings.push(format!("broken Links: target `{target}` in {name}"));
            }
        }
        for target in extract_md_links(content) {
            if !target.contains('/')
                && !target.contains('\\')
                && !target.starts_with("..")
                && target.to_ascii_lowercase().ends_with(".md")
            {
                let cand_c = canonicalize_nearest(&dir.join(&target));
                if !path_is_inside(&cand_c, &dir_c) || !exists_or_planned(&cand_c) {
                    warnings.push(format!("broken sibling link `{target}` in {name}"));
                }
            }
        }
    }
    warnings
}

// --- Zero-regex SessionStart compression & scanning helpers ---

pub fn extract_verified_date(content: &str) -> Option<&str> {
    let fm = parse_frontmatter(content);
    if let Some(dt) = fm.updated {
        return Some(dt);
    }
    for line in content.lines().skip(fm.body_start_idx).take(25) {
        let low = line.to_lowercase();
        if let Some(pos) = low.find("last updated:") {
            if let Some(dt) = extract_iso_date(&line[pos + "last updated:".len()..]) {
                return Some(dt);
            }
        }
        if let Some(pos) = low.find("verified:") {
            if let Some(dt) = extract_iso_date(&line[pos + "verified:".len()..]) {
                return Some(dt);
            }
        }
        if let Some(pos) = low.find("updated:") {
            if let Some(dt) = extract_iso_date(&line[pos + "updated:".len()..]) {
                return Some(dt);
            }
        }
    }
    None
}

pub fn is_active_idle(text: &str) -> bool {
    let fm = parse_frontmatter(text);
    if let Some(st) = fm.status {
        let tok = st
            .trim()
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .next()
            .unwrap_or("")
            .to_string();
        if !tok.is_empty() {
            return tok == "idle";
        }
    }
    for line in text.lines().skip(fm.body_start_idx).take(12) {
        let trimmed = line.trim();
        let low = trimmed.to_lowercase();
        if let Some(rest) = low.strip_prefix("status:") {
            let status_tok = rest
                .trim()
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .next()
                .unwrap_or("");
            if status_tok == "idle" {
                return true;
            }
        }
    }
    false
}

pub fn extract_active_updated(text: &str) -> Option<&str> {
    let fm = parse_frontmatter(text);
    if let Some(dt) = fm.updated {
        return Some(dt);
    }
    for line in text.lines().skip(fm.body_start_idx).take(12) {
        let trimmed = line.trim();
        let low = trimmed.to_lowercase();
        if let Some(rest) = low.strip_prefix("updated:") {
            let offset = trimmed.len() - rest.len();
            if let Some(dt) = extract_iso_date(&trimmed[offset..]) {
                return Some(dt);
            }
        }
    }
    None
}

fn quick_health_scan(
    mem_dir: &Path,
    index_content: &str,
    prefix: &str,
    stale_topic_days: i64,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let Ok(entries) = fs::read_dir(mem_dir) else {
        return warnings;
    };
    let index_low = index_content.to_lowercase();
    for ent in entries.flatten() {
        let path = ent.path();
        if !path.is_file() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if !name.ends_with(".md") || name == "INDEX.md" || name == "ACTIVE.md" {
            continue;
        }
        if !index_low.contains(&name.to_lowercase()) {
            warnings.push(format!("{prefix} orphan not in INDEX.md: {name}"));
        }
        let content = read_clean(&path).unwrap_or_default();
        let line_count = content.trim().lines().count();
        if line_count > LIMIT_TOPIC {
            warnings.push(format!("{prefix} {name} is {line_count} lines (cap {LIMIT_TOPIC})"));
        }
        if let Some(dt) = extract_verified_date(&content) {
            if let Some(age) = days_since_iso(dt) {
                if age > stale_topic_days {
                    warnings.push(format!("{prefix} {name} stale ({age}d old)"));
                }
            }
        }
    }
    warnings
}

fn extract_md_target(cell: &str) -> String {
    let t = cell.trim().trim_matches('`');
    if let (Some(lb), Some(rb)) = (t.find("]("), t.rfind(')')) {
        if rb > lb + 2 {
            let target = t[lb + 2..rb].trim();
            if !target.is_empty() {
                return target.to_string();
            }
        }
    }
    t.to_string()
}

fn is_separator_cell(cell: &str) -> bool {
    let t = cell.trim();
    !t.is_empty() && t.chars().all(|c| matches!(c, '-' | ':' | ' '))
}

pub fn compress_index_md(content: &str) -> Vec<String> {
    let mut table_rows = Vec::new();
    let mut seen_header = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            continue;
        }
        let inner = trimmed.trim_matches('|');
        let cells: Vec<&str> = inner.split('|').map(str::trim).collect();
        if cells.len() < 2 {
            continue;
        }
        if cells.iter().all(|c| is_separator_cell(c)) {
            seen_header = true;
            continue;
        }
        let first_low = cells[0].to_lowercase();
        if !seen_header
            && (first_low.contains("topic")
                || first_low.contains("file")
                || first_low == "name"
                || first_low == "doc")
        {
            continue;
        }
        let file_name = extract_md_target(cells[0]);
        if file_name.is_empty() {
            continue;
        }
        let formatted = match cells.len() {
            2 => {
                if cells[1].is_empty() {
                    file_name
                } else {
                    format!("{file_name} | {}", cells[1])
                }
            }
            3 => {
                if let Some(dt) = extract_iso_date(cells[2]) {
                    format!("{file_name} | {} ({dt})", cells[1])
                } else {
                    format!("{file_name} | {} | {}", cells[1], cells[2])
                }
            }
            _ => {
                let kw = cells[1];
                let desc = cells[2];
                let dt = extract_iso_date(cells[3]);
                let mut parts = vec![file_name];
                if !kw.is_empty() {
                    parts.push(kw.to_string());
                }
                if !desc.is_empty() {
                    parts.push(desc.to_string());
                }
                let joined = parts.join(" | ");
                if let Some(d) = dt {
                    format!("{joined} ({d})")
                } else {
                    joined
                }
            }
        };
        table_rows.push(formatted);
    }

    if !table_rows.is_empty() {
        return table_rows;
    }

    let mut bullets = Vec::new();
    for line in content.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            let clean = rest.trim();
            if !clean.is_empty() {
                bullets.push(clean.to_string());
            }
        }
    }
    if !bullets.is_empty() {
        return bullets;
    }

    content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

pub fn format_active_markdown(
    active_text: &str,
    proj_name: &str,
    stale_active_days: i64,
) -> Option<String> {
    let trimmed = active_text.trim();
    if trimmed.is_empty() || is_active_idle(trimmed) {
        return None;
    }
    let fm = parse_frontmatter(trimmed);
    let stale_tag = extract_active_updated(trimmed)
        .and_then(days_since_iso)
        .filter(|&age| age > stale_active_days)
        .map(|age| format!(" [STALE HAND-OFF: {age}d old — confirm with user before resuming]"))
        .unwrap_or_default();
    let clipped: String = trimmed
        .lines()
        .skip(fm.body_start_idx)
        .take(40)
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!("### Active Hand-Off ({proj_name}){stale_tag}\n{clipped}"))
}

pub fn format_active_compact(
    active_text: &str,
    proj_name: &str,
    stale_active_days: i64,
) -> Option<String> {
    let trimmed = active_text.trim();
    if trimmed.is_empty() || is_active_idle(trimmed) {
        return None;
    }
    let fm = parse_frontmatter(trimmed);
    let updated = extract_active_updated(trimmed);
    let stale_tag = updated
        .and_then(days_since_iso)
        .filter(|&age| age > stale_active_days)
        .map(|age| format!(" [STALE HAND-OFF: {age}d old — confirm before resuming]"))
        .unwrap_or_default();

    let mut goal: Option<String> = None;
    let mut next_items: Vec<String> = Vec::new();
    let mut blockers: Option<String> = None;
    let mut fallback_lines: Vec<String> = Vec::new();
    let mut cur_section = "";

    for line in trimmed.lines().skip(fm.body_start_idx) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("# ") {
            continue;
        }
        let low = t.to_lowercase();
        if low.starts_with("status:") || low.starts_with("updated:") {
            continue;
        }
        if low.starts_with("## ") {
            if low.contains("goal") {
                cur_section = "goal";
            } else if low.contains("next") {
                cur_section = "next";
            } else if low.contains("blocker") {
                cur_section = "blockers";
            } else {
                cur_section = "";
            }
            continue;
        }
        let clean = t.trim_start_matches(['-', '*', ' ']).trim().to_string();
        if clean.is_empty() {
            continue;
        }
        if let Some(rest) = low.strip_prefix("goal:") {
            let off = clean.len().saturating_sub(rest.len());
            let val = clean[off..].trim();
            if !val.is_empty() {
                goal = Some(val.to_string());
                continue;
            }
        }
        if let Some(rest) = low.strip_prefix("blockers:") {
            let off = clean.len().saturating_sub(rest.len());
            let val = clean[off..].trim();
            if !val.is_empty() {
                blockers = Some(val.to_string());
                continue;
            }
        }
        match cur_section {
            "goal" if goal.is_none() => goal = Some(clean),
            "next" if next_items.len() < 3 => next_items.push(clean),
            "blockers" if blockers.is_none() => blockers = Some(clean),
            _ if fallback_lines.len() < 3 => fallback_lines.push(clean),
            _ => {}
        }
    }

    let mut parts = Vec::new();
    if let Some(g) = goal {
        parts.push(format!("Goal: {g}"));
    }
    if !next_items.is_empty() {
        parts.push(format!("Next: {}", next_items.join("; ")));
    }
    if let Some(b) = blockers {
        if !b.eq_ignore_ascii_case("none") {
            parts.push(format!("Blockers: {b}"));
        }
    }
    if parts.is_empty() {
        parts.push(fallback_lines.join(" | "));
    }

    let date_part = updated.map(|d| format!(", {d}")).unwrap_or_default();
    Some(format!(
        "ACTIVE({proj_name}{date_part}){stale_tag}: {}",
        parts.join(" | ")
    ))
}

/// Renders the memory-only portion of `SessionStart` (100% read-only, zero regex).
pub fn build_memory_sections(
    workspace_roots: &[PathBuf],
    cfg: &Config,
    format_override: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let format = format_override.unwrap_or(cfg.inject_format.as_str());
    let compact = format != "markdown";

    let mut sections = Vec::new();
    let mut warnings = Vec::new();

    let global_dir = global_memory_dir();
    if let Some(global_idx) = read_clean(&global_dir.join("INDEX.md")) {
        let g_trimmed = global_idx.trim();
        if !g_trimmed.is_empty() {
            if compact {
                let rows = compress_index_md(g_trimmed);
                sections.push(format!("G({}):\n{}", global_dir.display(), rows.join("\n")));
            } else {
                sections.push(format!(
                    "### Global Memory Index ({})\n{g_trimmed}",
                    global_dir.display()
                ));
            }
            warnings.extend(quick_health_scan(
                &global_dir,
                g_trimmed,
                "[global]",
                cfg.stale_topic_days,
            ));
        }
    }

    let mut seen_mem_dirs: HashSet<String> = HashSet::new();
    for root in workspace_roots {
        let Some(mem_dir) = find_project_memory_dir(root, true) else {
            continue;
        };
        let key = mem_dir.to_string_lossy().to_lowercase();
        if !seen_mem_dirs.insert(key) {
            continue;
        }
        let proj_name = mem_dir
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".into());

        if let Some(proj_idx) = read_clean(&mem_dir.join("INDEX.md")) {
            let p_trimmed = proj_idx.trim();
            if !p_trimmed.is_empty() {
                if compact {
                    let rows = compress_index_md(p_trimmed);
                    sections.push(format!(
                        "P:{proj_name}({}):\n{}",
                        display_path(&mem_dir),
                        rows.join("\n")
                    ));
                } else {
                    sections.push(format!(
                        "### Project Memory Index: {proj_name} ({})\n{p_trimmed}",
                        display_path(&mem_dir)
                    ));
                }
                warnings.extend(quick_health_scan(
                    &mem_dir,
                    p_trimmed,
                    &format!("[{proj_name}]"),
                    cfg.stale_topic_days,
                ));
            }
        }

        if cfg.inject_active {
            if let Some(active_raw) = read_clean(&mem_dir.join("ACTIVE.md")) {
                let active_block = if compact {
                    format_active_compact(&active_raw, &proj_name, cfg.stale_active_days)
                } else {
                    format_active_markdown(&active_raw, &proj_name, cfg.stale_active_days)
                };
                if let Some(block) = active_block {
                    sections.push(block);
                }
            }
        }

        if let Some(local_idx) = read_clean(&mem_dir.join("local").join("INDEX.md")) {
            let l_trimmed = local_idx.trim();
            if !l_trimmed.is_empty() {
                if compact {
                    let rows = compress_index_md(l_trimmed);
                    sections.push(format!("L:{proj_name}:\n{}", rows.join("\n")));
                } else {
                    sections.push(format!("### Private Local Memory ({proj_name})\n{l_trimmed}"));
                }
            }
        }
    }

    (sections, warnings)
}

const GENERIC_DIRTY_TOKENS: &[&str] = &[
    "src", "lib", "test", "tests", "spec", "specs", "docs", "doc", "public", "static", "assets",
    "backend", "frontend", "scripts", "script", "index", "main", "mod", "readme", "package",
    "cargo", "config", "utils", "util", "helpers", "helper", "types", "common", "shared", "dist",
    "build", "target", "lock", "json", "toml", "yaml", "yml", "html", "css", "scss", "txt",
];

fn extract_dirty_path_tokens(dirty_paths: &[String]) -> HashSet<String> {
    let mut out = HashSet::new();
    for p in dirty_paths {
        for seg in p.split(|c: char| !c.is_ascii_alphanumeric()) {
            if seg.is_empty() {
                continue;
            }
            let low = seg.to_ascii_lowercase();
            if low.len() >= 4 && !GENERIC_DIRTY_TOKENS.contains(&low.as_str()) {
                out.insert(low);
            }
            // Also split camelCase / PascalCase boundaries (e.g. `DemoDoor` -> `demo`, `door`)
            let mut word = String::new();
            let mut prev_lower = false;
            for ch in seg.chars() {
                if ch.is_ascii_uppercase() && prev_lower && !word.is_empty() {
                    let wlow = word.to_ascii_lowercase();
                    if wlow.len() >= 4 && !GENERIC_DIRTY_TOKENS.contains(&wlow.as_str()) {
                        out.insert(wlow);
                    }
                    word.clear();
                }
                word.push(ch);
                prev_lower = ch.is_ascii_lowercase();
            }
            if !word.is_empty() {
                let wlow = word.to_ascii_lowercase();
                if wlow.len() >= 4 && !GENERIC_DIRTY_TOKENS.contains(&wlow.as_str()) {
                    out.insert(wlow);
                }
            }
        }
    }
    out
}

/// Annotates up to 2 compact `P:<proj>(...)` `INDEX.md` topic rows matching dirty git paths
/// with a tiny `*` marker on the filename (`topic.md* | ...`), adding 0..2 bytes total.
pub fn annotate_index_with_dirty_paths(section: &str, dirty_paths: &[String]) -> String {
    if dirty_paths.is_empty() {
        return section.to_string();
    }
    let dirty_tokens = extract_dirty_path_tokens(dirty_paths);
    if dirty_tokens.is_empty() {
        return section.to_string();
    }
    let lines: Vec<&str> = section.lines().collect();
    if lines.len() <= 1 {
        return section.to_string();
    }

    let mut scores: Vec<(usize, usize)> = Vec::new();
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let mut row_tokens: HashSet<String> = HashSet::new();
        for tok in line.split(|c: char| !c.is_ascii_alphanumeric()) {
            let low = tok.to_ascii_lowercase();
            if low.len() >= 4 && !GENERIC_DIRTY_TOKENS.contains(&low.as_str()) {
                row_tokens.insert(low);
            }
        }
        let hits = row_tokens.intersection(&dirty_tokens).count();
        if hits > 0 {
            scores.push((hits, idx));
        }
    }
    if scores.is_empty() {
        return section.to_string();
    }
    scores.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let starred: HashSet<usize> = scores.into_iter().take(2).map(|(_, i)| i).collect();

    let mut out = Vec::with_capacity(lines.len());
    for (idx, line) in lines.into_iter().enumerate() {
        if starred.contains(&idx) {
            if let Some(pipe) = line.find(" | ") {
                out.push(format!("{}*{}", &line[..pipe], &line[pipe..]));
            } else {
                out.push(format!("{line}*"));
            }
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

fn derive_topic_meta(file_name: &str, content: &str) -> (String, String, String) {
    let fm = parse_frontmatter(content);
    let mut title = String::new();
    let mut headings: Vec<String> = fm.tags.into_iter().take(5).collect();
    let had_fm_tags = !headings.is_empty();
    for line in content.lines().skip(fm.body_start_idx) {
        let t = line.trim();
        if let Some(h1) = t.strip_prefix("# ") {
            if title.is_empty() {
                title = h1.trim().chars().take(65).collect();
            }
        } else if !had_fm_tags {
            if let Some(h2) = t.strip_prefix("## ") {
                let clean: String = h2
                    .trim()
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
                    .collect();
                for tok in clean.split_whitespace().take(2) {
                    if tok.len() >= 3
                        && !headings.contains(&tok.to_string())
                        && headings.len() < 5
                    {
                        headings.push(tok.to_string());
                    }
                }
            }
        }
    }
    if title.is_empty() {
        title = file_name.trim_end_matches(".md").replace(['-', '_'], " ");
    }
    if headings.is_empty() {
        for tok in file_name.trim_end_matches(".md").split(['-', '_']) {
            if tok.len() >= 2 && headings.len() < 4 {
                headings.push(tok.to_lowercase());
            }
        }
    }
    let dt = extract_verified_date(content)
        .map(String::from)
        .unwrap_or_else(today_iso);
    let safe_kw = headings.join(", ").replace('|', "/");
    let safe_title = title.replace('|', "/");
    (safe_kw, safe_title, dt)
}

/// Non-destructively syncs `.agents/memory/INDEX.md` against topic files on disk:
/// - Never overwrites existing `Keywords` or `Covers` cells.
/// - Refreshes trailing `YYYY-MM-DD` date cells when a topic file has a newer `_Last updated:_`.
/// - Appends rows for unindexed `.md` topic files.
/// - Flags dead `INDEX.md` links pointing to missing `.md` files (without deleting them).
pub fn cmd_reindex(workspace: &Path, dry_run: bool) -> Result<String, String> {
    let Some(mem_dir) = find_project_memory_dir(workspace, false) else {
        return Err(format!(
            "No `.agents/memory` directory found under {}. Run `init` first.",
            workspace.display()
        ));
    };
    let idx_path = mem_dir.join("INDEX.md");
    let raw_idx = read_clean(&idx_path)
        .ok_or_else(|| format!("INDEX.md not found in {}", mem_dir.display()))?;

    let mut topic_files: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&mem_dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            let nm = ent.file_name().to_string_lossy().to_string();
            if nm.ends_with(".md")
                && !nm.eq_ignore_ascii_case("INDEX.md")
                && !nm.eq_ignore_ascii_case("ACTIVE.md")
            {
                topic_files.push(nm);
            }
        }
    }
    topic_files.sort();

    let mut topic_dates: HashMap<String, String> = HashMap::new();
    for tf in &topic_files {
        if let Some(txt) = read_clean(&mem_dir.join(tf)) {
            if let Some(dt) = extract_verified_date(&txt) {
                topic_dates.insert(tf.to_lowercase(), dt.to_string());
            }
        }
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut dates_refreshed: Vec<String> = Vec::new();
    let mut dead_links: Vec<String> = Vec::new();
    let mut indexed_lower: HashSet<String> = HashSet::new();

    for line in raw_idx.lines() {
        let mut updated_line = line.to_string();
        // Parse exact `[label](target.md)` inside table rows (immune to cross-column false matches)
        if let Some(lp) = line.find("](") {
            let after = &line[lp + 2..];
            if let Some(rel_rp) = after.find(')') {
                let target = after[..rel_rp].trim();
                let target_low = target.to_lowercase();
                if target_low.ends_with(".md")
                    && !target.contains('/')
                    && !target.contains('\\')
                    && !target.contains("://")
                    && !target.chars().any(char::is_whitespace)
                {
                    indexed_lower.insert(target_low.clone());
                    if !mem_dir.join(target).is_file() {
                        dead_links.push(target.to_string());
                    } else if let Some(file_dt) = topic_dates.get(&target_low) {
                        if let Some(row_dt) = extract_iso_date(line) {
                            if file_dt.as_str() > row_dt {
                                updated_line = line.replacen(row_dt, file_dt, 1);
                                dates_refreshed.push(format!("{target}: {row_dt} -> {file_dt}"));
                            }
                        }
                    }
                }
            }
        }
        out_lines.push(updated_line);
    }

    let mut added_rows: Vec<String> = Vec::new();
    for tf in &topic_files {
        if !indexed_lower.contains(&tf.to_lowercase()) {
            let content = read_clean(&mem_dir.join(tf)).unwrap_or_default();
            let (kw, covers, dt) = derive_topic_meta(tf, &content);
            let row = format!("| [{tf}]({tf}) | {kw} | {covers} | {dt} |");
            out_lines.push(row);
            added_rows.push(format!("{tf} (updated {dt})"));
        }
    }

    let changed = !dates_refreshed.is_empty() || !added_rows.is_empty();
    if changed && !dry_run {
        let mut final_body = out_lines.join("\n");
        if !final_body.ends_with('\n') {
            final_body.push('\n');
        }
        atomic_write_str(&idx_path, &final_body)?;
    }

    let prefix = if dry_run { "[DRY RUN] " } else { "" };
    let mut msg = format!(
        "{prefix}Memory Reindex ({}): {} date(s) refreshed, {} orphan(s) added, {} dead link(s) flagged",
        display_path(&mem_dir),
        dates_refreshed.len(),
        added_rows.len(),
        dead_links.len()
    );
    for d in &dates_refreshed {
        msg.push_str(&format!("\n  [DATE] {d}"));
    }
    for a in &added_rows {
        msg.push_str(&format!("\n  [ADD]  {a}"));
    }
    for dl in &dead_links {
        msg.push_str(&format!(
            "\n  [DEAD] {dl} (listed in INDEX.md but file missing on disk)"
        ));
    }
    if dry_run && changed {
        msg.push_str("\nRun with `dryRun: false` (or CLI `--apply`) to write INDEX.md.");
    }
    Ok(msg)
}
