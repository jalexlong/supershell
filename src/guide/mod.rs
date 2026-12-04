//! Guide mode (see `design/guide-mode.md`).
//!
//! G1: a guide terminal that shows every command typed in attached terminals.
//! Work terminals run `hook.bash`, which appends one record per command to the
//! session's `events` file while a guide is running; the guide follows it.

pub mod attach;
pub mod events;

use crate::paths::test_mode_root;
use anyhow::Context;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use events::{CommandEvent, EventReader};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The bash hook, also printed by `supershell hook`.
pub const HOOK: &str = include_str!("../hook.bash");

const TICK: Duration = Duration::from_millis(200);

/// Where a guide and its work terminals meet: `active` (present while a guide
/// runs) and `events` (the command log).
///
/// Must match the default in `hook.bash`: `$XDG_RUNTIME_DIR` (Linux: per user,
/// in memory, cleared at reboot), else `$TMPDIR`, else `/tmp`, then
/// `supershell-<user>`. Under `SUPERSHELL_TEST_MODE`, inside the test's folder.
pub fn session_dir() -> PathBuf {
    if let Some(root) = test_mode_root() {
        return root.join("run");
    }
    let base = ["XDG_RUNTIME_DIR", "TMPDIR"]
        .iter()
        .filter_map(|v| env::var_os(v).filter(|s| !s.is_empty()))
        .map(PathBuf::from)
        .next()
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let user = env::var("USER")
        .or_else(|_| env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".to_string());
    base.join(format!("supershell-{user}"))
}

/// Creates the session dir readable only by its owner. Refuses a symlink, and
/// fails if the dir belongs to someone else (chmod is then not permitted).
pub fn ensure_session_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("Failed to create session dir {dir:?}"))?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        anyhow::bail!("Session path {dir:?} is not a directory");
    }
    if meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("Session dir {dir:?} is not private and not ours"))?;
    }
    Ok(())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `supershell guide`: open the guide screen and show attached commands live.
pub fn run_guide() -> anyhow::Result<()> {
    let dir = session_dir();
    ensure_session_dir(&dir)?;
    let active = dir.join("active");
    let events_path = dir.join("events");

    if fs::read_to_string(&active).is_ok_and(|m| marker_is_live(&m)) {
        println!(">> [GUIDE] Another guide is running. This one takes over.");
    }
    fs::File::create(&events_path).context("Failed to start the event log")?;
    let started = now_secs();
    let marker = format!("{} {}\n", std::process::id(), started);
    fs::write(&active, &marker).context("Failed to mark the guide active")?;

    let result = guide_loop(&events_path, started);

    // Leave the marker alone if another guide has taken over since.
    if fs::read_to_string(&active).is_ok_and(|m| m == marker) {
        let _ = fs::remove_file(&active);
    }
    result
}

/// Whether an `active` marker (`<pid> <start time>`) names a running process.
/// Same test as the hook's `kill -0`: a guide whose window was closed leaves
/// its marker behind, and that marker means nothing.
fn marker_is_live(marker: &str) -> bool {
    let Some(pid) = marker.split_whitespace().next() else {
        return false;
    };
    if pid.parse::<u32>().is_err() {
        return false;
    }
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn guide_loop(events_path: &Path, started: u64) -> anyhow::Result<()> {
    let color = env::var_os("NO_COLOR").is_none();
    print_header(color);

    // Raw mode lets `q` and Ctrl+C end the loop so the marker is cleaned up.
    // If the terminal refuses, keep going without it (Ctrl+C still exits).
    let raw = enable_raw_mode().is_ok();
    let result = follow_events(events_path, started, raw, color);
    if raw {
        let _ = disable_raw_mode();
    }
    println!();
    result
}

fn follow_events(events_path: &Path, started: u64, raw: bool, color: bool) -> anyhow::Result<()> {
    let mut reader = EventReader::new(events_path);
    let mut shells = ShellLabels::default();
    let home = env::var("HOME").ok();
    let eol = if raw { "\r\n" } else { "\n" };
    let mut out = std::io::stdout();

    loop {
        for ev in reader.read_new()? {
            // A shell's first record after the guide starts can be the last
            // command it ran before: skip anything typed before we started.
            if ev.entered_at < started {
                continue;
            }
            let label = shells.label(ev.shell_pid);
            write!(
                out,
                "{}{eol}",
                format_event(&ev, &label, home.as_deref(), color)
            )?;
        }
        out.flush()?;

        if raw {
            if event::poll(TICK)?
                && let Event::Key(key) = event::read()?
            {
                let ctrl_c =
                    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
                if key.kind == KeyEventKind::Press && (key.code == KeyCode::Char('q') || ctrl_c) {
                    return Ok(());
                }
            }
        } else {
            std::thread::sleep(TICK);
        }
    }
}

fn print_header(color: bool) {
    let (b, d, r) = if color {
        ("\x1b[1;36m", "\x1b[0;90m", "\x1b[0m")
    } else {
        ("", "", "")
    };
    println!();
    println!("{b}  SUPERSHELL GUIDE{r}  {d}· listening{r}");
    println!("  In another terminal, run:  {b}supershell attach{r}");
    println!("  {d}Commands typed there appear here. Press q to quit.{r}");
    println!("{d}  {}{r}", "─".repeat(60));
}

/// Names attached shells T1, T2, … in the order they first send a command.
#[derive(Default)]
struct ShellLabels {
    seen: HashMap<u32, usize>,
}

impl ShellLabels {
    fn label(&mut self, pid: u32) -> String {
        let next = self.seen.len() + 1;
        format!("T{}", self.seen.entry(pid).or_insert(next))
    }
}

/// One line of the guide screen: `T1  ~/unit3  $ ls | grep x   ✗ 1 (0 1)`.
pub fn format_event(ev: &CommandEvent, label: &str, home: Option<&str>, color: bool) -> String {
    let paint = |code: &str, s: &str| {
        if color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    };

    let cwd = match home {
        Some(h) if !h.is_empty() && (ev.cwd == h || ev.cwd.starts_with(&format!("{h}/"))) => {
            format!("~{}", &ev.cwd[h.len()..])
        }
        _ => ev.cwd.clone(),
    };
    let command = ev.command.replace('\n', " ↵ ");
    let status = if ev.status == 0 {
        paint("32", "✓")
    } else {
        paint("31", &format!("✗ {}", ev.status))
    };
    let pipes = if ev.pipe_status.len() > 1 && ev.pipe_status.iter().any(|&s| s != 0) {
        let all: Vec<String> = ev.pipe_status.iter().map(|s| s.to_string()).collect();
        format!(" {}", paint("90", &format!("({})", all.join(" "))))
    } else {
        String::new()
    };

    format!(
        "  {}  {}  {} {}   {}{}",
        paint("90", label),
        paint("35", &cwd),
        paint("90", "$"),
        paint("1", &command),
        status,
        pipes
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(cwd: &str, command: &str, status: i32, pipe: Vec<i32>) -> CommandEvent {
        CommandEvent {
            shell_pid: 1,
            history_number: 1,
            status,
            pipe_status: pipe,
            entered_at: 0,
            cwd: cwd.into(),
            command: command.into(),
        }
    }

    #[test]
    fn formats_success_with_home_shortened() {
        let line = format_event(
            &ev("/home/pi/unit3", "ip -4 addr", 0, vec![0]),
            "T1",
            Some("/home/pi"),
            false,
        );
        assert_eq!(line, "  T1  ~/unit3  $ ip -4 addr   ✓");
    }

    #[test]
    fn formats_failed_pipeline_with_stage_statuses() {
        let line = format_event(
            &ev("/tmp", "ls | grep x", 1, vec![0, 1]),
            "T2",
            Some("/home/pi"),
            false,
        );
        assert_eq!(line, "  T2  /tmp  $ ls | grep x   ✗ 1 (0 1)");
    }

    #[test]
    fn does_not_shorten_a_sibling_of_home() {
        let line = format_event(
            &ev("/home/pi2", "pwd", 0, vec![0]),
            "T1",
            Some("/home/pi"),
            false,
        );
        assert!(line.contains("/home/pi2"));
    }

    #[test]
    fn shows_multiline_commands_on_one_line() {
        let line = format_event(&ev("/", "echo \"a\nb\"", 0, vec![0]), "T1", None, false);
        assert!(line.contains("echo \"a ↵ b\""));
    }

    #[test]
    fn marker_of_this_process_is_live() {
        assert!(marker_is_live(&format!(
            "{} 1733300000\n",
            std::process::id()
        )));
    }

    #[test]
    fn marker_of_a_finished_process_is_not_live() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(!marker_is_live(&format!("{pid} 1733300000\n")));
    }

    #[test]
    fn garbage_marker_is_not_live() {
        assert!(!marker_is_live(""));
        assert!(!marker_is_live("test\n"));
    }

    #[test]
    fn labels_shells_in_order_of_appearance() {
        let mut labels = ShellLabels::default();
        assert_eq!(labels.label(900), "T1");
        assert_eq!(labels.label(42), "T2");
        assert_eq!(labels.label(900), "T1");
    }
}
