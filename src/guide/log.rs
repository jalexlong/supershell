//! The guide log: one JSON object per line for everything a guide run sees
//! (`design/course-replay.md`). On by default, beside the course's saved
//! progress; `--log FILE` writes elsewhere and `--no-log` turns it off.
//!
//! Never fatal: a log that can't be opened or written gives one warning, and
//! the guide carries on without it.

use super::events::CommandEvent;
use super::screen::condition_label;
use super::session::GuideSession;
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// A log over this size when a guide starts is moved to `<name>.1` (replacing
/// any older one), and a new one begins.
pub const ROLL_OVER_BYTES: u64 = 1 << 20;

/// Where the log goes, from the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogChoice {
    /// `<guide data dir>/<course id>.log.jsonl`.
    Default,
    /// `--log FILE`.
    File(PathBuf),
    /// `--no-log`.
    Off,
}

/// The default log for a course id (already a safe file name).
pub fn default_path(guide_dir: &Path, id: &str) -> PathBuf {
    guide_dir.join(format!("{id}.log.jsonl"))
}

/// What was last written about the session, so only changes are logged.
#[derive(Default)]
struct Seen {
    step: Option<usize>,
    finished: bool,
    conditions: Vec<bool>,
    state_coach: Vec<String>,
}

pub struct GuideLog {
    file: Option<File>,
    path: PathBuf,
    seen: Seen,
}

impl GuideLog {
    /// A log that writes nothing (`--no-log`).
    pub fn off() -> Self {
        GuideLog {
            file: None,
            path: PathBuf::new(),
            seen: Seen::default(),
        }
    }

    /// Opens `path` for appending, readable only by its owner, after rolling
    /// an oversized one over. On failure, warns and returns a log that writes
    /// nothing.
    pub fn open(path: &Path) -> Self {
        let mut log = GuideLog::off();
        log.path = path.to_path_buf();
        match open_append(path) {
            Ok(file) => log.file = Some(file),
            Err(e) => warn(path, &e),
        }
        log
    }

    #[cfg(test)]
    pub fn is_on(&self) -> bool {
        self.file.is_some()
    }

    /// The guide opened: the course, where it came from, and the step it
    /// starts at. Then the step itself.
    pub fn start(&mut self, session: &GuideSession, source: &str) {
        let course = session.course();
        self.write(json!({
            "ev": "start",
            "course": session.progress.course_id,
            "title": course.title,
            "version": course.version,
            "source": source,
            "supershell": env!("CARGO_PKG_VERSION"),
            "steps": session.step_count(),
            "step": session.current(),
            "finished": session.is_finished(),
        }));
        self.observe(session);
    }

    /// `--reset` wiped the saved progress (the log is kept).
    pub fn reset(&mut self, course_id: &str) {
        self.write(json!({"ev": "reset", "course": course_id}));
    }

    /// A command from an attached shell, and the coach line it got, if any.
    /// Call after the session has handled it.
    pub fn command(&mut self, ev: &CommandEvent, session: &GuideSession) {
        self.write(json!({
            "ev": "command",
            "cmd": ev.command,
            "status": ev.status,
            "pipe_status": ev.pipe_status,
            "cwd": ev.cwd,
            "shell": ev.shell_pid,
            "entered_at": ev.entered_at,
        }));
        if let Some(say) = &session.coach {
            self.write(json!({"ev": "coach", "say": say}));
        }
    }

    /// Enter pressed on a step that waits for it.
    pub fn confirmed(&mut self, step: usize) {
        self.write(json!({"ev": "confirm", "index": step}));
    }

    /// Everything that changed since the last call: steps finished, a step
    /// gone back to, the step now shown, its checklist, state coach lines,
    /// and the end of the course.
    pub fn observe(&mut self, session: &GuideSession) {
        if self.file.is_none() {
            return;
        }
        let now = session.current();
        if let Some(before) = self.seen.step {
            if now > before {
                for index in before..now {
                    self.write(json!({
                        "ev": "completed",
                        "index": index,
                        "objective": session.task(index).objective,
                    }));
                }
            } else if now < before {
                self.write(json!({
                    "ev": "rewound",
                    "index": now,
                    "from": before,
                    "why": session.rewound,
                }));
            }
        }
        let finished = session.is_finished();
        if self.seen.step != Some(now) {
            self.seen.conditions.clear();
            if !finished {
                self.write(json!({
                    "ev": "step",
                    "index": now,
                    "objective": session.task(now).objective,
                    "chapter": session.chapter(now).title,
                    "quest": session.quest(now).title,
                }));
            }
            self.seen.step = Some(now);
        }
        if !finished {
            let task = session.task(now);
            let met: Vec<bool> = (0..task.conditions.len())
                .map(|i| session.condition_met(now, i))
                .collect();
            if met != self.seen.conditions {
                let results: Vec<Value> = task
                    .conditions
                    .iter()
                    .zip(&met)
                    .map(|(c, ok)| json!({"label": condition_label(c), "ok": ok}))
                    .collect();
                self.write(json!({"ev": "conditions", "index": now, "results": results}));
                self.seen.conditions = met;
            }
        }
        let state = session.state_coach();
        let new: Vec<String> = state
            .iter()
            .filter(|l| !self.seen.state_coach.contains(l))
            .cloned()
            .collect();
        for say in new {
            self.write(json!({"ev": "coach", "say": say, "state": true}));
        }
        self.seen.state_coach = state;
        if finished && !self.seen.finished {
            self.write(json!({"ev": "finished"}));
        }
        self.seen.finished = finished;
    }

    /// The guide closed (quit, or the course ended).
    pub fn stop(&mut self, session: &GuideSession) {
        self.write(json!({
            "ev": "stop",
            "step": session.current(),
            "finished": session.is_finished(),
        }));
    }

    fn write(&mut self, record: Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        // `t` first, for anyone reading the file by eye (serde_json sorts the
        // rest by key).
        let body = record.to_string();
        let rest = body.strip_prefix('{').unwrap_or(&body);
        let sep = if rest.starts_with('}') { "" } else { "," };
        let mut line = format!("{{\"t\":{}{sep}{rest}", now());
        line.push('\n');
        if let Err(e) = file.write_all(line.as_bytes()) {
            warn(&self.path, &e.into());
            self.file = None;
        }
    }
}

fn now() -> f64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    (t * 1000.0).round() / 1000.0
}

fn warn(path: &Path, e: &anyhow::Error) {
    eprintln!(
        ">> [WARN] No guide log at {}: {e:#}. The guide carries on without it.",
        path.display()
    );
}

/// Rolls an oversized log over, then opens it for appending, mode 600.
fn open_append(path: &Path) -> anyhow::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    if fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > ROLL_OVER_BYTES) {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        fs::rename(path, PathBuf::from(old))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    // A file made by an older run, or by hand, may be readable by others.
    let meta = file.metadata()?;
    if meta.permissions().mode() & 0o077 != 0 {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn lines(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn default_path_sits_beside_the_progress_file() {
        assert_eq!(
            default_path(Path::new("/g"), "unit1"),
            PathBuf::from("/g/unit1.log.jsonl")
        );
    }

    #[test]
    fn records_are_appended_with_time_first_and_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("sub").join("c.log.jsonl");
        let mut log = GuideLog::open(&path);
        assert!(log.is_on());
        log.reset("c");
        drop(log);
        let mut log = GuideLog::open(&path);
        log.confirmed(3);
        let records = lines(&path);
        assert_eq!(records.len(), 2, "appended, not replaced");
        assert_eq!(records[0]["ev"], "reset");
        assert_eq!(records[1]["ev"], "confirm");
        assert_eq!(records[1]["index"], 3);
        let first_key = fs::read_to_string(&path).unwrap()[..5].to_string();
        assert_eq!(first_key, "{\"t\":");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn an_oversized_log_rolls_over_when_opened() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("c.log.jsonl");
        fs::write(&path, vec![b'x'; ROLL_OVER_BYTES as usize + 1]).unwrap();
        let mut log = GuideLog::open(&path);
        log.reset("c");
        assert_eq!(lines(&path).len(), 1, "a new log");
        let old = temp.path().join("c.log.jsonl.1");
        assert_eq!(fs::metadata(old).unwrap().len(), ROLL_OVER_BYTES + 1);
    }

    #[test]
    fn a_log_that_cannot_be_opened_writes_nothing() {
        let temp = TempDir::new().unwrap();
        // A folder where the file should be.
        let path = temp.path().join("c.log.jsonl");
        fs::create_dir(&path).unwrap();
        let mut log = GuideLog::open(&path);
        assert!(!log.is_on());
        log.reset("c"); // no panic, no file
        assert!(path.is_dir());
    }

    #[test]
    fn off_writes_nothing() {
        let mut log = GuideLog::off();
        assert!(!log.is_on());
        log.confirmed(0);
    }
}
