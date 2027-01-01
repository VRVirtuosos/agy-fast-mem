use crate::hooks::build_session_start_message;
use crate::mcp::mcp_schema_byte_size;
use crate::memory::{
    check_store_with_stale, global_index_md, global_preferences_md, global_projects_md,
};
use crate::outliners::{outline_file, sample_workspace_outline_savings};
use crate::paths::{
    atomic_write_str, gemini_home, global_memory_dir, plugin_install_dir, rollback_dir, spills_dir,
    today_iso, undo_dir, unix_now_secs,
};
use crate::search::{run_batch_search_with_stats, SearchQuery};
use crate::stats::startup_savings_oneliner;
use crate::templates;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

fn bin_filename() -> &'static str {
    if cfg!(windows) {
        "agy-fast-mem.exe"
    } else {
        "agy-fast-mem"
    }
}

/// Copies a directory recursively (fallback when cross-volume rename isn't possible),
/// strictly skipping symlinks so legacy backups can never traverse outside the plugin folder.
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("Failed creating {}: {e}", dst.display()))?;
    for ent in fs::read_dir(src)
        .map_err(|e| format!("Failed reading {}: {e}", src.display()))?
        .flatten()
    {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let sp = ent.path();
        let dp = dst.join(ent.file_name());
        if ft.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else if ft.is_file() {
            fs::copy(&sp, &dp)
                .map_err(|e| format!("Failed copying {} -> {}: {e}", sp.display(), dp.display()))?;
        }
    }
    Ok(())
}

fn remove_dir_best_effort(dir: &Path) -> bool {
    if let Ok(entries) = fs::read_dir(dir) {
        for ent in entries.flatten() {
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let p = ent.path();
            if ft.is_symlink() {
                let _ = fs::remove_file(&p);
            } else if ft.is_dir() {
                let _ = remove_dir_best_effort(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    fs::remove_dir(dir).is_ok()
}

/// Moves `src` into `dst` safely. On Windows, if a running MCP process holds an open CWD handle
/// on `src`, backs up all files to `dst` and strips `src`'s manifests/files so it is deactivated cleanly.
fn move_dir_safe(src: &Path, dst: &Path) -> Result<bool, String> {
    let src_has_manifest = src.join("plugin.json").is_file()
        || src.join("hooks.json").is_file()
        || src.join("mcp_config.json").is_file();
    if !src_has_manifest && dst.join("plugin.json").is_file() {
        // Already backed up on a previous run; just try removing empty shell dir
        return Ok(remove_dir_best_effort(src));
    }

    if dst.exists() {
        fs::remove_dir_all(dst)
            .map_err(|e| format!("Failed clearing old backup {}: {e}", dst.display()))?;
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(true);
    }
    copy_dir_recursive(src, dst)?;
    if fs::remove_dir_all(src).is_ok() {
        return Ok(true);
    }
    let removed_all = remove_dir_best_effort(src);
    if src.join("plugin.json").exists() || src.join("hooks.json").exists() {
        return Err(format!(
            "Could not deactivate locked legacy plugin at {}",
            src.display()
        ));
    }
    Ok(removed_all)
}

/// Windows lock-safe binary copy: lazily cleans unlocked `*.old` files and rotates any locked
/// live binary to `.exe.old` (or timestamped `.<ts>.exe.old` on back-to-back live upgrades).
fn install_binary_lock_safe(cur_exe: &Path, target_bin: &Path) -> Result<(), String> {
    if let Some(bin_dir) = target_bin.parent() {
        if let Ok(entries) = fs::read_dir(bin_dir) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file()
                    && p.file_name()
                        .map(|n| n.to_string_lossy().ends_with(".old"))
                        .unwrap_or(false)
                {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
    let same_path = fs::canonicalize(cur_exe)
        .ok()
        .zip(fs::canonicalize(target_bin).ok())
        .map(|(a, b)| a == b)
        .unwrap_or(false);
    if same_path {
        return Ok(());
    }

    let mut rotated_old: Option<PathBuf> = None;
    if target_bin.exists() {
        let primary_old = target_bin.with_extension(if cfg!(windows) { "exe.old" } else { "old" });
        if fs::rename(target_bin, &primary_old).is_ok() {
            rotated_old = Some(primary_old);
        } else {
            let ts = unix_now_secs();
            let fallback_old = target_bin.with_file_name(if cfg!(windows) {
                format!("agy-fast-mem.{ts}.exe.old")
            } else {
                format!("agy-fast-mem.{ts}.old")
            });
            if fs::rename(target_bin, &fallback_old).is_ok() {
                rotated_old = Some(fallback_old);
            } else {
                let _ = fs::remove_file(target_bin);
            }
        }
    }
    fs::copy(cur_exe, target_bin)
        .map_err(|e| format!("Failed copying binary to {}: {e}", target_bin.display()))?;
    if let Some(ref old_p) = rotated_old {
        let _ = fs::remove_file(old_p);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target_bin, fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

pub fn cmd_install(
    replace_legacy: bool,
    skip_doctor: bool,
    lazy_all: bool,
    custom_tools: Option<&[String]>,
) -> Result<(), String> {
    let plugin_dir = plugin_install_dir();
    let bin_dir = plugin_dir.join("bin");
    let assets_dir = plugin_dir.join("assets");
    let rules_dir = plugin_dir.join("rules");
    let skill_dir = plugin_dir.join("skills").join("agy-fast-mem");
    let target_bin = bin_dir.join(bin_filename());
    let cur_exe = env::current_exe().map_err(|e| format!("Failed resolving current exe: {e}"))?;

    for d in [&bin_dir, &assets_dir, &rules_dir, &skill_dir] {
        fs::create_dir_all(d).map_err(|e| format!("Failed creating {}: {e}", d.display()))?;
    }

    install_binary_lock_safe(&cur_exe, &target_bin)?;

    atomic_write_str(&plugin_dir.join("plugin.json"), templates::PLUGIN_JSON)?;
    atomic_write_str(&assets_dir.join("logo.svg"), templates::LOGO_SVG)?;
    atomic_write_str(&plugin_dir.join("hooks.json"), templates::hooks_json())?;
    atomic_write_str(
        &plugin_dir.join("mcp_config.json"),
        &templates::mcp_config_json(&target_bin, custom_tools, lazy_all),
    )?;
    atomic_write_str(&rules_dir.join("AGENTS.md"), templates::RULES_AGENTS_MD)?;
    atomic_write_str(&skill_dir.join("SKILL.md"), templates::SKILL_AGY_FAST_MEM_MD)?;

    println!("Installed unified plugin -> {}", plugin_dir.display());

    // Handle legacy sibling plugins cleanly (BACKUP to rollback/, never delete!)
    let plugins_root = gemini_home().join("config").join("plugins");
    let rb_dir = rollback_dir();
    for sibling in ["agy-fast", "agy-mem", "antigravity-memory-layer", "local-memory"] {
        let sib_dir = plugins_root.join(sibling);
        let is_active_plugin = sib_dir.join("plugin.json").is_file()
            || sib_dir.join("hooks.json").is_file()
            || sib_dir.join("mcp_config.json").is_file();
        if sib_dir.exists() {
            if replace_legacy {
                let backup_dst = rb_dir.join(sibling);
                let fully_removed = move_dir_safe(&sib_dir, &backup_dst)?;
                if is_active_plugin {
                    if fully_removed {
                        println!(
                            "Backed up legacy plugin `{sibling}` -> {} (restore anytime via `agy-fast-mem rollback`)",
                            backup_dst.display()
                        );
                    } else {
                        println!(
                            "Backed up & deactivated legacy plugin `{sibling}` -> {} (empty folder handle held by current session will clear after reload)",
                            backup_dst.display()
                        );
                    }
                }
            } else if is_active_plugin {
                println!(
                    "WARNING: Sibling plugin `{sibling}` detected at {}. Re-run with `--replace-legacy` to back it up and prevent duplicate hooks/rules.",
                    sib_dir.display()
                );
            }
        }
    }

    // Non-destructively seed global memory store
    let global_dir = global_memory_dir();
    fs::create_dir_all(&global_dir)
        .map_err(|e| format!("Failed creating {}: {e}", global_dir.display()))?;
    let today = today_iso();
    let mut seeded = 0usize;
    let mut kept = 0usize;
    for (name, body) in [
        ("INDEX.md", global_index_md(&today)),
        ("preferences.md", global_preferences_md(&today)),
        ("projects-registry.md", global_projects_md(&today)),
    ] {
        let dest = global_dir.join(name);
        if dest.exists() {
            kept += 1;
        } else {
            atomic_write_str(&dest, &body)?;
            seeded += 1;
        }
    }
    println!(
        "Global memory store -> {} ({seeded} seeded, {kept} existing preserved)",
        global_dir.display()
    );

    // Drop Windows helper shims inside global memory folder
    #[cfg(windows)]
    {
        let shim_body = format!("@echo off\r\n\"{}\" %*\r\n", target_bin.display());
        let _ = fs::write(global_dir.join("agy-fast-mem.cmd"), &shim_body);
        if replace_legacy {
            let _ = fs::write(global_dir.join("agy-mem.cmd"), &shim_body);
        }
    }

    if !skip_doctor {
        println!();
        let ws = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        if !cmd_doctor(&ws) {
            return Err("Doctor verification failed.".into());
        }
    }

    println!("\nNext: Start a new chat session (or reload Antigravity) to load the unified `agy-fast-mem` MCP server and ~15 ms SessionStart hook.");
    Ok(())
}

/// Returns `(lazy_all, custom_tools)` parsed from an existing `mcp_config.json`, so `update`
/// preserves the user's `--lazy` and `--tools` preferences instead of silently resetting them.
fn detect_existing_mcp_prefs(plugin_dir: &Path) -> (bool, Option<Vec<String>>) {
    let cfg_path = plugin_dir.join("mcp_config.json");
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return (false, None);
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return (false, None);
    };
    let Some(tools_obj) = v
        .pointer("/mcpServers/fm/tools")
        .and_then(|t| t.as_object())
    else {
        return (false, None);
    };
    if tools_obj.is_empty() {
        return (false, None);
    }
    let all_lazy = tools_obj
        .values()
        .all(|t| t.get("eager").and_then(|b| b.as_bool()) == Some(false));
    let keys: Vec<String> = tools_obj.keys().cloned().collect();
    let custom = if keys.len() < templates::ALL_MCP_TOOLS.len() {
        Some(keys)
    } else {
        None
    };
    (all_lazy, custom)
}

fn platform_release_asset() -> Result<&'static str, String> {
    match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => Ok("agy-fast-mem-windows-x64.exe"),
        ("macos", "aarch64") => Ok("agy-fast-mem-macos-arm64"),
        ("linux", "x86_64") => Ok("agy-fast-mem-linux-x64"),
        (os, arch) => Err(format!(
            "No prebuilt release asset for {os}/{arch}. Build from source instead:\n  git clone https://github.com/VRVirtuosos/agy-fast-mem.git && cd agy-fast-mem && cargo build --release"
        )),
    }
}

fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let clean = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_valid_release_tag(tag: &str) -> bool {
    tag.starts_with('v') && parse_semver(tag).is_some()
}

fn fetch_text_http(url: &str) -> Result<String, String> {
    let curl = Command::new("curl")
        .args([
            "--proto",
            "=https",
            "--tlsv1.2",
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "30",
            "-H",
            "User-Agent: agy-fast-mem-updater",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    if let Ok(o) = curl {
        if o.status.success() {
            return Ok(String::from_utf8_lossy(&o.stdout).to_string());
        }
    }
    #[cfg(windows)]
    {
        let ps_cmd = format!(
            "$ProgressPreference='SilentlyContinue'; (Invoke-WebRequest -Uri '{}' -UseBasicParsing -Headers @{{'User-Agent'='agy-fast-mem-updater'}}).Content",
            url.replace('\'', "''")
        );
        let ps = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Failed fetching {url}: {e}"))?;
        if ps.status.success() {
            Ok(String::from_utf8_lossy(&ps.stdout).to_string())
        } else {
            Err(format!(
                "HTTP fetch failed for {url}: {}",
                String::from_utf8_lossy(&ps.stderr).trim()
            ))
        }
    }
    #[cfg(not(windows))]
    {
        Err(format!("Failed fetching {url} via curl"))
    }
}

fn download_file_http(url: &str, dest: &Path) -> Result<(), String> {
    let curl = Command::new("curl")
        .args([
            "--proto",
            "=https",
            "--tlsv1.2",
            "-fsSL",
            "--connect-timeout",
            "10",
            "--max-time",
            "120",
            "-H",
            "User-Agent: agy-fast-mem-updater",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    if let Ok(o) = curl {
        if o.status.success() && dest.is_file() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        let ps_cmd = format!(
            "$ProgressPreference='SilentlyContinue'; Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing -Headers @{{'User-Agent'='agy-fast-mem-updater'}}",
            url.replace('\'', "''"),
            dest.display().to_string().replace('\'', "''")
        );
        let ps = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Failed downloading {url}: {e}"))?;
        if ps.status.success() && dest.is_file() {
            Ok(())
        } else {
            Err(format!(
                "Download failed for {url}: {}",
                String::from_utf8_lossy(&ps.stderr).trim()
            ))
        }
    }
    #[cfg(not(windows))]
    {
        Err(format!("Failed downloading {url} via curl"))
    }
}

/// Checks for or installs the latest GitHub Release using pure-Rust SHA-256 verification,
/// a live `--version` smoke test, Windows lock-safe rotation, and preserved `--lazy`/`--tools` prefs.
pub fn cmd_update(check_only: bool, force: bool) -> Result<String, String> {
    let asset = platform_release_asset()?;
    let cur_ver = env!("CARGO_PKG_VERSION");
    let cur_sem = parse_semver(cur_ver).unwrap_or((0, 0, 0));

    let api_body = fetch_text_http("https://api.github.com/repos/VRVirtuosos/agy-fast-mem/releases/latest")?;
    let rel_json: Value =
        serde_json::from_str(&api_body).map_err(|e| format!("Invalid GitHub API JSON: {e}"))?;
    let latest_tag = rel_json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "GitHub release JSON missing `tag_name`".to_string())?
        .trim()
        .to_string();
    if !is_valid_release_tag(&latest_tag) {
        return Err(format!("Refusing unexpected release tag `{latest_tag}`"));
    }
    let latest_sem = parse_semver(&latest_tag).unwrap();

    if latest_sem < cur_sem && !force {
        return Err(format!(
            "Refusing downgrade: installed v{cur_ver} > latest release {latest_tag} (pass `--force` to override)"
        ));
    }
    if latest_sem == cur_sem && !force {
        return Ok(format!(
            "agy-fast-mem is already up to date (v{cur_ver} == {latest_tag})."
        ));
    }
    if check_only {
        return Ok(format!(
            "Update available: v{cur_ver} -> {latest_tag} ({asset}). Run `agy-fast-mem update` to install."
        ));
    }

    let tmp_dir = env::temp_dir().join(format!(
        "agy-fast-mem-update-{}",
        crate::paths::unix_now_secs()
    ));
    fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("Failed creating temp dir {}: {e}", tmp_dir.display()))?;

    let result = (|| -> Result<String, String> {
        let base_url = format!(
            "https://github.com/VRVirtuosos/agy-fast-mem/releases/download/{latest_tag}"
        );
        let tmp_bin = tmp_dir.join(bin_filename());
        let tmp_sums = tmp_dir.join("SHA256SUMS.txt");

        download_file_http(&format!("{base_url}/{asset}"), &tmp_bin)?;
        download_file_http(&format!("{base_url}/SHA256SUMS.txt"), &tmp_sums)?;

        let sums_txt = fs::read_to_string(&tmp_sums)
            .map_err(|e| format!("Failed reading SHA256SUMS.txt: {e}"))?;
        let expected_hash = sums_txt
            .lines()
            .find_map(|l| {
                let mut toks = l.split_whitespace();
                let hash = toks.next()?;
                let fname = toks.next()?.trim_start_matches('*');
                if fname == asset
                    && hash.len() == 64
                    && hash.chars().all(|c| c.is_ascii_hexdigit())
                {
                    Some(hash.to_lowercase())
                } else {
                    None
                }
            })
            .ok_or_else(|| format!("Valid SHA-256 entry for `{asset}` not found in SHA256SUMS.txt"))?;
        let actual_hash = crate::sha256::sha256_file(&tmp_bin)?;
        if actual_hash != expected_hash {
            return Err(format!(
                "SHA-256 mismatch for {asset}! Expected {expected_hash}, got {actual_hash}"
            ));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp_bin, fs::Permissions::from_mode(0o755));
        }

        // Live `--version` smoke test on downloaded binary before replacing installed files
        let smoke = Command::new(&tmp_bin)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Smoke test failed on downloaded binary: {e}"))?;
        if !smoke.status.success() {
            return Err(format!(
                "Downloaded binary failed `--version` smoke test (exit {:?})",
                smoke.status.code()
            ));
        }

        let plugin_dir = plugin_install_dir();
        let (lazy_all, custom_tools) = detect_existing_mcp_prefs(&plugin_dir);
        let mut args: Vec<String> = vec!["install".into(), "--skip-doctor".into()];
        if lazy_all {
            args.push("--lazy".into());
        }
        if let Some(tools) = custom_tools {
            args.push("--tools".into());
            args.push(tools.join(","));
        }

        let inst = Command::new(&tmp_bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("Failed running downloaded installer: {e}"))?;
        if !inst.status.success() {
            return Err(format!(
                "Installer failed: {}",
                String::from_utf8_lossy(&inst.stderr).trim()
            ));
        }
        Ok(format!(
            "Updated agy-fast-mem: v{cur_ver} -> {latest_tag} (SHA-256 verified: {actual_hash}, MCP prefs preserved).\nReload Antigravity (or start a new chat) to activate {latest_tag}."
        ))
    })();

    let _ = fs::remove_dir_all(&tmp_dir);
    result
}

/// Reclaims disk space from spill files, undo snapshots, and unlocked `*.old` binaries
/// without touching `~/.gemini/memory/` or `stats.jsonl`.
pub fn cmd_clean_cache(dry_run: bool) -> Result<String, String> {
    let mut removed_files = 0usize;
    let mut reclaimed_bytes = 0u64;

    let mut clean_dir_contents = |dir: &Path| {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for ent in entries.flatten() {
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let p = ent.path();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_file() {
                let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                if dry_run || fs::remove_file(&p).is_ok() {
                    removed_files += 1;
                    reclaimed_bytes += sz;
                }
            } else if ft.is_dir() {
                let mut dir_bytes = 0u64;
                let mut dir_files = 0usize;
                if let Ok(sub) = fs::read_dir(&p) {
                    for se in sub.flatten() {
                        if se.file_type().map(|t| t.is_file()).unwrap_or(false) {
                            dir_bytes += se.metadata().map(|m| m.len()).unwrap_or(0);
                            dir_files += 1;
                        }
                    }
                }
                if dry_run || fs::remove_dir_all(&p).is_ok() {
                    removed_files += dir_files.max(1);
                    reclaimed_bytes += dir_bytes;
                }
            }
        }
    };

    clean_dir_contents(&spills_dir());
    clean_dir_contents(&undo_dir());

    let bin_dir = plugin_install_dir().join("bin");
    if let Ok(entries) = fs::read_dir(&bin_dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_file()
                && p.file_name()
                    .map(|n| n.to_string_lossy().ends_with(".old"))
                    .unwrap_or(false)
            {
                let sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                if dry_run || fs::remove_file(&p).is_ok() {
                    removed_files += 1;
                    reclaimed_bytes += sz;
                }
            }
        }
    }

    let prefix = if dry_run { "[DRY RUN] " } else { "" };
    let kb = reclaimed_bytes as f64 / 1024.0;
    Ok(format!(
        "{prefix}Cache cleanup: {removed_files} item(s) {} ({kb:.1} KB; memories & stats.jsonl preserved).",
        if dry_run { "would be removed" } else { "removed" }
    ))
}

pub fn cmd_uninstall() -> Result<(), String> {
    let plugin_dir = plugin_install_dir();
    if plugin_dir.exists() {
        fs::remove_dir_all(&plugin_dir)
            .map_err(|e| format!("Failed removing {}: {e}", plugin_dir.display()))?;
        println!("Removed plugin: {}", plugin_dir.display());
    } else {
        println!("Plugin not installed at: {}", plugin_dir.display());
    }
    println!(
        "Your Markdown memories were preserved safely at: {}",
        global_memory_dir().display()
    );
    Ok(())
}

pub fn cmd_rollback() -> Result<(), String> {
    let rb_dir = rollback_dir();
    if !rb_dir.is_dir() {
        return Err(format!(
            "No rollback backup directory found at {}.",
            rb_dir.display()
        ));
    }
    let plugins_root = gemini_home().join("config").join("plugins");
    fs::create_dir_all(&plugins_root)
        .map_err(|e| format!("Failed creating {}: {e}", plugins_root.display()))?;

    let plugin_dir = plugin_install_dir();
    if plugin_dir.exists() {
        fs::remove_dir_all(&plugin_dir)
            .map_err(|e| format!("Failed removing {}: {e}", plugin_dir.display()))?;
        println!("Removed unified plugin: {}", plugin_dir.display());
    }

    let mut restored = 0usize;
    for ent in fs::read_dir(&rb_dir)
        .map_err(|e| format!("Failed reading rollback dir: {e}"))?
        .flatten()
    {
        let src = ent.path();
        if !src.is_dir() {
            continue;
        }
        let name = ent.file_name();
        let dst = plugins_root.join(&name);
        let _ = move_dir_safe(&src, &dst)?;
        println!("Restored legacy plugin -> {}", dst.display());
        restored += 1;
    }

    // Restore Windows `agy-mem.cmd` shim if `agy-mem` was restored
    #[cfg(windows)]
    {
        let agy_mem_bin = plugins_root.join("agy-mem").join("bin").join("agy-mem.exe");
        if agy_mem_bin.is_file() {
            let shim = global_memory_dir().join("agy-mem.cmd");
            let _ = fs::write(
                &shim,
                format!("@echo off\r\n\"{}\" %*\r\n", agy_mem_bin.display()),
            );
        }
    }

    if restored == 0 {
        println!("No legacy plugins were present in {}.", rb_dir.display());
    } else {
        println!("\nRollback complete ({restored} plugin(s) restored). Start a new chat session to reload.");
    }
    Ok(())
}

fn run_shell_hook(plugin_dir: &Path, command: &str, stdin_json: &str) -> Result<(String, u128), String> {
    let t0 = Instant::now();
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.arg("/S")
            .arg("/C")
            .raw_arg(format!("\"{}\"", command.trim()));
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    let mut child = cmd
        .current_dir(plugin_dir)
        .env("AGY_FAST_MEM_NO_STATS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn failed: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_json.as_bytes());
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("wait failed: {e}"))?;
    let elapsed = t0.elapsed().as_millis();
    if !output.status.success() {
        return Err(format!(
            "exit={:?} stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok((String::from_utf8_lossy(&output.stdout).to_string(), elapsed))
}

fn smoke_test_mcp(bin: &Path, workspace: &Path) -> Result<(usize, usize, u128), String> {
    let t0 = Instant::now();
    let mut child = Command::new(bin)
        .arg("mcp")
        .current_dir(workspace)
        .env("AGY_FAST_MEM_NO_STATS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn mcp failed: {e}"))?;

    let mut stdin = child.stdin.take().ok_or("missing mcp stdin")?;
    let stdout = child.stdout.take().ok_or("missing mcp stdout")?;
    let mut reader = BufReader::new(stdout);

    // Test NDJSON initialize + tools/list + live tools/call
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": { "name": "doctor", "version": "1.0" } }
    });
    writeln!(stdin, "{init_req}").map_err(|e| e.to_string())?;
    let list_req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    writeln!(stdin, "{list_req}").map_err(|e| e.to_string())?;
    let call_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "memory_ops",
            "arguments": {
                "cwd": workspace.to_string_lossy(),
                "ops": [{ "action": "check" }]
            }
        }
    });
    writeln!(stdin, "{call_req}").map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;
    drop(stdin);

    let mut line1 = String::new();
    let mut line2 = String::new();
    let mut line3 = String::new();
    reader.read_line(&mut line1).map_err(|e| e.to_string())?;
    reader.read_line(&mut line2).map_err(|e| e.to_string())?;
    reader.read_line(&mut line3).map_err(|e| e.to_string())?;
    let _ = child.wait();

    let v1: Value = serde_json::from_str(line1.trim()).map_err(|e| format!("init json: {e}"))?;
    if v1["result"]["serverInfo"]["name"].as_str() != Some("agy-fast-mem") {
        return Err(format!("unexpected initialize response: {line1}"));
    }
    let v2: Value = serde_json::from_str(line2.trim()).map_err(|e| format!("list json: {e}"))?;
    let tools = v2["result"]["tools"]
        .as_array()
        .ok_or("missing tools array")?;
    let schema_bytes = serde_json::to_string(tools).map(|s| s.len()).unwrap_or(0);
    let v3: Value = serde_json::from_str(line3.trim()).map_err(|e| format!("call json: {e}"))?;
    if v3["result"]["content"][0]["text"].as_str().is_none() {
        return Err(format!("unexpected tools/call response: {line3}"));
    }

    Ok((tools.len(), schema_bytes, t0.elapsed().as_millis()))
}

pub fn cmd_doctor(workspace: &Path) -> bool {
    let mut failed = false;
    let pass = |lbl: &str, detail: String| println!("  [PASS] {lbl}: {detail}");
    let mut fail = |lbl: &str, detail: String| {
        failed = true;
        println!("  [FAIL] {lbl}: {detail}");
    };

    println!("agy-fast-mem — Doctor (v{})", env!("CARGO_PKG_VERSION"));
    let plugin_dir = plugin_install_dir();
    let target_bin = plugin_dir.join("bin").join(bin_filename());

    if target_bin.is_file() {
        let kb = fs::metadata(&target_bin).map(|m| m.len() / 1024).unwrap_or(0);
        pass("Plugin binary", format!("{} ({kb} KB)", target_bin.display()));
    } else {
        fail(
            "Plugin binary",
            format!("Missing {} (run `agy-fast-mem install`)", target_bin.display()),
        );
    }

    for mf in ["plugin.json", "hooks.json", "mcp_config.json"] {
        let fp = plugin_dir.join(mf);
        match fs::read_to_string(&fp)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(_) => pass(mf, fp.display().to_string()),
            None => fail(mf, format!("Missing or invalid JSON at {}", fp.display())),
        }
    }

    let logo_fp = plugin_dir.join("assets").join("logo.svg");
    if logo_fp.is_file() {
        pass("Plugin logo", logo_fp.display().to_string());
    } else {
        fail("Plugin logo", format!("Missing {}", logo_fp.display()));
    }

    let skill_fp = plugin_dir
        .join("skills")
        .join("agy-fast-mem")
        .join("SKILL.md");
    match fs::read_to_string(&skill_fp) {
        Ok(text) if text.contains("name: agy-fast-mem") => {
            pass("Bundled skill", skill_fp.display().to_string());
        }
        _ => fail(
            "Bundled skill",
            format!("Missing or invalid SKILL.md at {}", skill_fp.display()),
        ),
    }

    let cfg = crate::config::Config::load();
    if let Some(ref cfg_path) = cfg.source_path {
        if cfg.warnings.is_empty() {
            pass(
                "config.toml",
                format!(
                    "{} (format={}, max_inject_chars={}, max_output_bytes={}, max_slice_output_bytes={})",
                    cfg_path.display(),
                    cfg.inject_format,
                    cfg.max_inject_chars,
                    cfg.max_output_bytes,
                    cfg.max_slice_output_bytes
                ),
            );
        } else {
            println!(
                "  [WARN] config.toml ({}): {}",
                cfg_path.display(),
                cfg.warnings.join(" | ")
            );
        }
    } else {
        pass(
            "config.toml",
            format!("using built-in defaults (format={})", cfg.inject_format),
        );
    }

    let plugins_root = gemini_home().join("config").join("plugins");
    let mut conflicts = Vec::new();
    for sib in ["agy-fast", "agy-mem", "antigravity-memory-layer", "local-memory"] {
        let sib_dir = plugins_root.join(sib);
        if sib_dir.join("plugin.json").is_file()
            || sib_dir.join("hooks.json").is_file()
            || sib_dir.join("mcp_config.json").is_file()
        {
            conflicts.push(sib);
        }
    }
    if conflicts.is_empty() {
        pass("Plugin conflict check", "no duplicate memory/fast plugins active".into());
    } else {
        println!(
            "  [WARN] Plugin conflict check: sibling plugin(s) {} also installed (run `agy-fast-mem install --replace-legacy`)",
            conflicts.join(", ")
        );
    }

    if target_bin.is_file() {
        let ss_cmd = if cfg!(windows) {
            r".\bin\agy-fast-mem.exe hook session-start"
        } else {
            "./bin/agy-fast-mem hook session-start"
        };
        let ss_in = json!({
            "conversationId": "doctor",
            "workspacePaths": [workspace.to_string_lossy()],
            "cwd": workspace.to_string_lossy(),
            "hookEventName": "SessionStart"
        })
        .to_string();

        match run_shell_hook(&plugin_dir, ss_cmd, &ss_in) {
            Ok((stdout, ms)) => match serde_json::from_str::<Value>(&stdout) {
                Ok(v) => {
                    let injected = v["injectSteps"][0]["systemMessage"]["systemMessage"]
                        .as_str()
                        .unwrap_or("");
                    if !injected.is_empty() || stdout.trim() == "{}" {
                        let extra = startup_savings_oneliner(workspace)
                            .map(|s| format!(" | {s}"))
                            .unwrap_or_default();
                        pass(
                            "SessionStart hook",
                            format!("{ms} ms, {} chars injected{extra}", injected.len()),
                        );
                    } else {
                        fail("SessionStart hook", format!("unexpected payload: {stdout}"));
                    }
                }
                Err(e) => fail("SessionStart hook", format!("invalid JSON: {e}")),
            },
            Err(e) => fail("SessionStart hook", e),
        }

        let sg_cmd = if cfg!(windows) {
            r".\bin\agy-fast-mem.exe hook secret-guard"
        } else {
            "./bin/agy-fast-mem hook secret-guard"
        };
        let sg_in = json!({
            "cwd": workspace.to_string_lossy(),
            "toolCall": {
                "name": "write_file",
                "args": {
                    "Path": workspace.join(".agents").join("memory").join("doctor-test.md").to_string_lossy(),
                    "Content": format!("leak: {}_{}", "ghp", "1234567890abcdefghijklmnopqrstuvwxyz1234")
                }
            }
        })
        .to_string();

        match run_shell_hook(&plugin_dir, sg_cmd, &sg_in) {
            Ok((stdout, ms)) => match serde_json::from_str::<Value>(&stdout) {
                Ok(v) if v["decision"].as_str() == Some("deny") => {
                    pass(
                        "PreToolUse secret-guard",
                        format!("{ms} ms, blocked synthetic secret cleanly"),
                    );
                }
                Ok(_) => fail("PreToolUse secret-guard", format!("expected deny, got: {stdout}")),
                Err(e) => fail("PreToolUse secret-guard", format!("invalid JSON: {e}")),
            },
            Err(e) => fail("PreToolUse secret-guard", e),
        }

        match smoke_test_mcp(&target_bin, workspace) {
            Ok((tool_cnt, schema_bytes, ms)) => {
                pass(
                    "MCP stdio server",
                    format!(
                        "{ms} ms round-trip, {tool_cnt} tools, schemas = {schema_bytes} B (~{} est. tok; budget <= 5500 B)",
                        schema_bytes.div_ceil(4)
                    ),
                );
            }
            Err(e) => fail("MCP stdio server", e),
        }
    }

    // Run official `agy plugin validate --strict` if `agy` is installed on PATH
    if let Ok(out) = Command::new(if cfg!(windows) { "agy.cmd" } else { "agy" })
        .args(["plugin", "validate", "--strict"])
        .arg(&plugin_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
    {
        if out.status.success() {
            pass("agy validate --strict", "PASSED".into());
        } else {
            fail(
                "agy validate --strict",
                format!(
                    "FAILED: {}{}",
                    String::from_utf8_lossy(&out.stdout).trim(),
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            );
        }
    }

    let g_dir = global_memory_dir();
    let (g_stats, g_issues) =
        check_store_with_stale(&g_dir, "global", cfg.stale_topic_days, cfg.stale_active_days);
    let g_errs = g_issues.iter().filter(|i| i.severity == "error").count();
    if g_dir.join("INDEX.md").is_file() && g_errs == 0 {
        pass(
            "Global memory store",
            format!("{} ({} file(s), 0 errors)", g_dir.display(), g_stats.len()),
        );
    } else {
        fail(
            "Global memory store",
            format!("{} missing INDEX.md or has {g_errs} error(s)", g_dir.display()),
        );
    }

    println!("\nSTATUS: {}", if failed { "FAILED" } else { "READY" });
    !failed
}

/// Read-only live workspace benchmark (never modifies workspace files!).
pub fn cmd_bench(workspace: &Path) {
    println!(
        "agy-fast-mem v{} — Read-Only Live Workspace Benchmark",
        env!("CARGO_PKG_VERSION")
    );
    println!("Workspace: {}\n", workspace.display());

    let cur_exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("agy-fast-mem"));

    // 1. 10-run in-process SessionStart build + 5-run cold subprocess SessionStart
    let roots = vec![workspace.to_path_buf()];
    let mut inproc_ms = Vec::new();
    let mut ss_len = 0usize;
    for _ in 0..10 {
        let t0 = Instant::now();
        let msg = build_session_start_message(&roots, None, true).unwrap_or_default();
        ss_len = msg.len();
        inproc_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    inproc_ms.sort_by(|a, b| a.total_cmp(b));
    let p50_in = inproc_ms[inproc_ms.len() / 2];

    let ss_payload = json!({
        "conversationId": "bench",
        "workspacePaths": [workspace.to_string_lossy()],
        "cwd": workspace.to_string_lossy(),
        "hookEventName": "SessionStart"
    })
    .to_string();
    let mut cold_ms = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        if let Ok(mut ch) = Command::new(&cur_exe)
            .args(["hook", "session-start"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut si) = ch.stdin.take() {
                let _ = si.write_all(ss_payload.as_bytes());
            }
            let _ = ch.wait_with_output();
            cold_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    cold_ms.sort_by(|a, b| a.total_cmp(b));
    let p50_cold = cold_ms.get(cold_ms.len() / 2).copied().unwrap_or(0.0);

    println!("1. Unified SessionStart Hook (Workspace Snapshot + Compact Memory):");
    println!("   In-process P50 (10 runs):  {p50_in:.1} ms");
    println!("   Cold-spawn P50 (5 runs):   {p50_cold:.1} ms ({ss_len} B / ~{} est. tok)", ss_len.div_ceil(4));

    // Compare against legacy Node agy-fast SessionStart if installed (strictly read-only!)
    let legacy_fast_dir = gemini_home().join("config").join("plugins").join("agy-fast");
    let legacy_ss = legacy_fast_dir.join("dist").join("session-start.mjs");
    if legacy_ss.is_file() {
        let mut node_ms = Vec::new();
        for _ in 0..3 {
            let t0 = Instant::now();
            if let Ok(mut ch) = Command::new("node")
                .arg(&legacy_ss)
                .current_dir(&legacy_fast_dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut si) = ch.stdin.take() {
                    let _ = si.write_all(ss_payload.as_bytes());
                }
                let _ = ch.wait_with_output();
                node_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
        }
        if !node_ms.is_empty() {
            node_ms.sort_by(|a, b| a.total_cmp(b));
            let p50_node = node_ms[node_ms.len() / 2];
            println!(
                "   Legacy Node agy-fast P50:  {p50_node:.1} ms -> {:.1}x speedup",
                p50_node / p50_cold.max(0.1)
            );
        }
    }
    println!();

    // 2. 6-query cross-domain batch_search (code + memory + git)
    let queries = vec![
        SearchQuery { qtype: "text".into(), pattern: "function".into(), path: None, file_type: None, case_sensitive: None, mode: Some("count".into()), enclosing: None, max_matches: Some(10), max_matches_per_file: Some(2), include_archive: None, scope: None, args: None, context_lines: None, exclude: None },
        SearchQuery { qtype: "text".into(), pattern: "state_entry".into(), path: None, file_type: Some("lsl".into()), case_sensitive: None, mode: Some("count".into()), enclosing: None, max_matches: Some(10), max_matches_per_file: Some(2), include_archive: None, scope: None, args: None, context_lines: None, exclude: None },
        SearchQuery { qtype: "glob".into(), pattern: "**/*.lsl".into(), path: None, file_type: None, case_sensitive: None, mode: None, enclosing: None, max_matches: Some(15), max_matches_per_file: None, include_archive: None, scope: None, args: None, context_lines: None, exclude: None },
        SearchQuery { qtype: "git".into(), pattern: "status --short".into(), path: None, file_type: None, case_sensitive: None, mode: None, enclosing: None, max_matches: None, max_matches_per_file: None, include_archive: None, scope: None, args: None, context_lines: None, exclude: None },
        SearchQuery { qtype: "memory".into(), pattern: "deploy".into(), path: None, file_type: None, case_sensitive: None, mode: None, enclosing: None, max_matches: Some(5), max_matches_per_file: None, include_archive: Some(false), scope: Some("all".into()), args: None, context_lines: None, exclude: None },
    ];
    let t_bs = Instant::now();
    let bs_res = run_batch_search_with_stats(workspace, &queries, None, false);
    let bs_ms = t_bs.elapsed().as_secs_f64() * 1000.0;
    println!("2. Cross-Domain In-Process batch_search (5 queries: code + LSL + glob + git + BM25 memory):");
    println!(
        "   Total time: {bs_ms:.1} ms (0 rg.exe spawns, {} B inline output)\n",
        bs_res.text.len()
    );

    // 3. Parallel outline sampling (Code + LSL/SLua)
    let t_ol = Instant::now();
    let sample = sample_workspace_outline_savings(workspace);
    let ol_ms = t_ol.elapsed().as_secs_f64() * 1000.0;
    println!("3. Parallel Workspace Outline Sampling ({ol_ms:.1} ms):");
    println!(
        "   Code files sampled ({}): avg ~{} tok -> ~{} tok skeleton (-{:.1}%)",
        sample.files_sampled, sample.avg_file_tokens, sample.avg_outline_tokens, sample.saved_pct
    );
    if sample.lsl_files_sampled > 0 {
        println!(
            "   LSL/SLua sampled  ({}): avg ~{} tok -> ~{} tok skeleton (-{:.1}%)",
            sample.lsl_files_sampled,
            sample.lsl_avg_file_tokens,
            sample.lsl_avg_outline_tokens,
            sample.lsl_saved_pct
        );
    }
    println!();

    // 4. Cold --cli latency (5 runs)
    let mut cli_ms = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        let _ = Command::new(&cur_exe)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        cli_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    cli_ms.sort_by(|a, b| a.total_cmp(b));
    let p50_cli = cli_ms.get(cli_ms.len() / 2).copied().unwrap_or(0.0);
    let schema_b = mcp_schema_byte_size();
    let rules_b = templates::RULES_AGENTS_MD.len();
    println!("4. Cold Binary & Prompt Footprint:");
    println!("   Cold --cli startup P50:    {p50_cli:.1} ms");
    println!(
        "   Always-on rules/AGENTS.md: {rules_b} B (~{} est. tok)",
        rules_b.div_ceil(4)
    );
    println!(
        "   All 6 MCP tool schemas:    {schema_b} B (~{} est. tok; budget <= 5500 B)",
        schema_b.div_ceil(4)
    );
    let _ = outline_file;
}
