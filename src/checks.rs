use crate::config::Config;
use crate::paths::{enforce_inline_cap, unix_now_secs};
use crate::stats::{record_event_if, StatEvent};
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_STREAM_CAPTURE_BYTES: usize = 4 * 1024 * 1024; // 4 MiB cap per stream (prevents RAM OOM)

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckCmd {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(alias = "cmd")]
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default, alias = "timeout")]
    pub timeout_sec: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct CheckOutcome {
    pub name: String,
    pub passed: bool,
    pub exit_code: i32,
    pub timed_out: bool,
    pub elapsed_ms: u128,
    pub compact_output: String,
    pub full_output: String,
}

fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        // Child was spawned in its own process group (`process_group(0)`), and this runs
        // BEFORE `child.wait()` so the PID stays reserved (zero PID-reuse race).
        let pgid = format!("-{pid}");
        let res = Command::new("/bin/kill")
            .args(["-9", &pgid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if res.is_err() {
            let _ = Command::new("kill")
                .args(["-9", &pgid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn read_stream_capped<R: Read>(mut reader: R, cap: usize) -> String {
    let mut captured: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if captured.len() < cap {
                    let take = (cap - captured.len()).min(n);
                    captured.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&captured).into_owned();
    if truncated {
        text.push_str("\n[output capped at 4 MiB]");
    }
    text
}

fn is_progress_noise(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("Compiling ")
        || t.starts_with("Downloading ")
        || t.starts_with("Downloaded ")
        || t.starts_with("Locking ")
        || t.starts_with("Checking ")
        || t.starts_with("Finished ")
        || (t.starts_with("test ") && t.ends_with("... ok"))
        || t.starts_with("✔ ")
        || t.starts_with("✓ ")
        || t.starts_with("PASS ")
        || t.starts_with("ok ")
}

fn is_failure_anchor(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    low.contains("error")
        || low.contains("failed")
        || low.contains("panic")
        || low.contains("exception")
        || low.contains("assert")
        || low.contains("traceback")
        || low.contains("syntaxerror")
        || low.contains("typeerror")
        || low.contains("referenceerror")
        || low.contains("fatal")
        || low.contains("denied")
        || low.contains("timed out")
        || low.contains("not ok ")
        || line.contains('✖')
        || line.contains("FAIL ")
}

fn compact_lines(text: &str, passed: bool) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return "(no output)".into();
    }
    if passed {
        let take_n = 6;
        return if lines.len() <= take_n {
            lines.join("\n")
        } else {
            lines[lines.len() - take_n..].join("\n")
        };
    }
    if lines.len() <= 24 {
        return lines.join("\n");
    }

    // Failure-first compaction: drop passing/progress noise, then keep -1/+4 context windows
    // around every error/panic/fail anchor (preserving `--> file:line` and compiler carets!).
    let filtered: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !is_progress_noise(l))
        .collect();
    let work = if filtered.is_empty() { &lines } else { &filtered };
    if work.len() <= 28 {
        let dropped = lines.len().saturating_sub(work.len());
        return if dropped > 0 {
            format!(
                "[filtered {dropped} passing/progress line(s)]\n{}",
                work.join("\n")
            )
        } else {
            work.join("\n")
        };
    }

    let mut keep = vec![false; work.len()];
    let mut found_anchor = false;
    for (idx, line) in work.iter().enumerate() {
        if is_failure_anchor(line) {
            found_anchor = true;
            let lo = idx.saturating_sub(1);
            let hi = (idx + 4).min(work.len() - 1);
            for slot in &mut keep[lo..=hi] {
                *slot = true;
            }
        }
    }
    if !found_anchor {
        let head = work[..6.min(work.len())].join("\n");
        let tail = work[work.len().saturating_sub(18)..].join("\n");
        return format!(
            "{head}\n... ({} middle lines omitted) ...\n{tail}",
            work.len().saturating_sub(24)
        );
    }

    // Always include final 6 summary lines (e.g. `test result: FAILED...`)
    let tail_start = work.len().saturating_sub(6);
    for slot in &mut keep[tail_start..] {
        *slot = true;
    }

    let mut selected: Vec<String> = Vec::new();
    let mut omitted_in_gap = 0usize;
    for (idx, &line) in work.iter().enumerate() {
        if keep[idx] {
            if omitted_in_gap > 0 && !selected.is_empty() {
                selected.push(format!("... ({omitted_in_gap} line(s) omitted) ..."));
                omitted_in_gap = 0;
            }
            if selected.len() >= 32 {
                let rem = work.len().saturating_sub(idx);
                selected.push(format!("... ({rem} trailing line(s) omitted) ..."));
                break;
            }
            selected.push(line.to_string());
        } else {
            omitted_in_gap += 1;
        }
    }
    let noise_dropped = lines.len().saturating_sub(work.len());
    if noise_dropped > 0 {
        format!(
            "[failure-first: filtered {noise_dropped} passing/progress line(s)]\n{}",
            selected.join("\n")
        )
    } else {
        selected.join("\n")
    }
}

pub fn run_single_check(cmd_spec: &CheckCmd, default_cwd: &Path) -> CheckOutcome {
    let label = cmd_spec
        .name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| cmd_spec.command.chars().take(40).collect());
    let work_dir = match cmd_spec.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let p = PathBuf::from(sub);
            if p.is_absolute() {
                p
            } else {
                default_cwd.join(p)
            }
        }
        None => default_cwd.to_path_buf(),
    };
    let timeout = Duration::from_secs(cmd_spec.timeout_sec.unwrap_or(45).clamp(2, 180));
    let t0 = Instant::now();

    if !work_dir.is_dir() {
        let msg = format!("Check cwd not found: {}", work_dir.display());
        return CheckOutcome {
            name: label,
            passed: false,
            exit_code: -1,
            timed_out: false,
            elapsed_ms: 0,
            compact_output: msg.clone(),
            full_output: msg,
        };
    }

    #[cfg(windows)]
    if cmd_spec.command.contains('\n') || cmd_spec.command.contains('\r') {
        let msg = "Multiline commands are not supported by Windows cmd /C (cmd silently truncates after line 1); join steps with ';' or '&&' or run a script file.".to_string();
        return CheckOutcome {
            name: label,
            passed: false,
            exit_code: -1,
            timed_out: false,
            elapsed_ms: 0,
            compact_output: msg.clone(),
            full_output: msg,
        };
    }

    #[cfg(windows)]
    let mut proc_cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        // `/S /C "..."` strips strictly the single outer quote pair so embedded quotes
        // (e.g. `node -e "console.log('ok')"` or `powershell -Command "..."`) pass intact.
        c.arg("/S")
            .arg("/C")
            .raw_arg(format!("\"{}\"", cmd_spec.command.trim()));
        c
    };
    #[cfg(not(windows))]
    let mut proc_cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", &cmd_spec.command]);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c
    };
    proc_cmd
        .current_dir(&work_dir)
        .env("CI", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match proc_cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CheckOutcome {
                name: label,
                passed: false,
                exit_code: -1,
                timed_out: false,
                elapsed_ms: t0.elapsed().as_millis(),
                compact_output: format!("Failed to spawn: {e}"),
                full_output: format!("Failed to spawn: {e}"),
            };
        }
    };

    let pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let t_out = thread::spawn(move || {
        stdout_pipe
            .map(|s| read_stream_capped(s, MAX_STREAM_CAPTURE_BYTES))
            .unwrap_or_default()
    });
    let t_err = thread::spawn(move || {
        stderr_pipe
            .map(|s| read_stream_capped(s, MAX_STREAM_CAPTURE_BYTES))
            .unwrap_or_default()
    });

    let mut timed_out = false;
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if t0.elapsed() >= timeout {
                    timed_out = true;
                    kill_process_tree(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };

    let elapsed_ms = t0.elapsed().as_millis();
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    let mut combined = String::new();
    if !stdout.trim().is_empty() {
        combined.push_str(stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stderr.trim_end());
    }
    if timed_out {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&format!(
            "[TIMED OUT after {}s — process tree terminated]",
            timeout.as_secs()
        ));
    }

    let exit_code = exit_status.and_then(|s| s.code()).unwrap_or(-1);
    let passed = !timed_out && exit_code == 0;
    let compact_output = compact_lines(&combined, passed);

    CheckOutcome {
        name: label,
        passed,
        exit_code,
        timed_out,
        elapsed_ms,
        compact_output,
        full_output: combined,
    }
}

pub struct RunChecksBatchResult {
    pub all_passed: bool,
    pub text: String,
}

pub fn run_checks_batch(
    cwd: &Path,
    checks: &[CheckCmd],
    concurrency: usize,
    compact_mode: bool,
    max_bytes_override: Option<usize>,
) -> RunChecksBatchResult {
    let cfg = Config::load_for_workspace(cwd);
    let max_bytes = max_bytes_override
        .unwrap_or(cfg.max_output_bytes)
        .clamp(1500, 32_000);
    let capped: Vec<CheckCmd> = checks.iter().take(12).cloned().collect();
    if capped.is_empty() {
        return RunChecksBatchResult {
            all_passed: false,
            text: "ERROR: `checks` array cannot be empty.".into(),
        };
    }

    let workers = concurrency.clamp(1, 8).min(capped.len());
    let wall_t0 = Instant::now();

    let next_idx = Arc::new(Mutex::new(0usize));
    let results: Arc<Mutex<Vec<Option<CheckOutcome>>>> =
        Arc::new(Mutex::new(vec![None; capped.len()]));
    let tasks = Arc::new(capped);
    let base_cwd = cwd.to_path_buf();

    let mut handles = Vec::new();
    for _ in 0..workers {
        let idx_ref = Arc::clone(&next_idx);
        let res_ref = Arc::clone(&results);
        let tasks_ref = Arc::clone(&tasks);
        let cwd_clone = base_cwd.clone();
        handles.push(thread::spawn(move || loop {
            let i = {
                let mut g = idx_ref.lock().unwrap();
                let cur = *g;
                if cur >= tasks_ref.len() {
                    break;
                }
                *g += 1;
                cur
            };
            let outcome = run_single_check(&tasks_ref[i], &cwd_clone);
            res_ref.lock().unwrap()[i] = Some(outcome);
        }));
    }
    for h in handles {
        let _ = h.join();
    }

    let wall_ms = wall_t0.elapsed().as_millis();
    let outcomes: Vec<CheckOutcome> = results
        .lock()
        .unwrap()
        .iter()
        .filter_map(|o| o.clone())
        .collect();

    let sum_ms: u128 = outcomes.iter().map(|o| o.elapsed_ms).sum();
    let parallel_saved_ms = sum_ms.saturating_sub(wall_ms) as u64;
    let passed_count = outcomes.iter().filter(|o| o.passed).count();
    let all_passed = passed_count == outcomes.len();

    let mut full_out = format!(
        "Checks: {passed_count}/{} passed (wall {} ms, sum {} ms)\n\n",
        outcomes.len(),
        wall_ms,
        sum_ms
    );
    for o in &outcomes {
        let st = if o.passed {
            "PASS"
        } else if o.timed_out {
            "TIMEOUT"
        } else {
            "FAIL"
        };
        full_out.push_str(&format!(
            "=== [{}] {} (exit {}, {} ms) ===\n",
            st, o.name, o.exit_code, o.elapsed_ms
        ));
        let body = if compact_mode {
            &o.compact_output
        } else {
            &o.full_output
        };
        full_out.push_str(body);
        full_out.push_str("\n\n");
    }

    let (inline, spilled_bytes) =
        enforce_inline_cap("run_checks", &full_out, max_bytes, cfg.enable_spill);

    let reviews_saved = outcomes.len().saturating_sub(1);
    let footer = format!(
        "[Stats: {} check(s) in 1 call | {} cloud check(s) avoided | {} ms parallel overlap saved]",
        outcomes.len(),
        reviews_saved,
        parallel_saved_ms
    );

    record_event_if(
        cfg.stats_tracking,
        &StatEvent {
            ts: unix_now_secs(),
            tool: "run_checks".into(),
            calls: 1,
            logical_ops: outcomes.len() as u64,
            spilled_bytes: spilled_bytes as u64,
            parallel_ms_saved: parallel_saved_ms,
            ..Default::default()
        },
    );

    RunChecksBatchResult {
        all_passed,
        text: format!("{inline}{footer}"),
    }
}
