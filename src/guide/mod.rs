//! Guide mode (see `design/guide-mode.md`).
//!
//! Work terminals run `hook.bash` (via `supershell attach`), which appends one
//! record per command to the session's `events` file while a guide runs. The
//! guide follows that log, checks the active step against it and against the
//! system, and draws the step card.

pub mod attach;
pub mod events;
pub mod log;
pub mod screen;
pub mod session;
pub mod validate;

use crate::paths::{build_app_context, test_mode_root};
use crate::quest::{Course, Mode};
use anyhow::Context;
use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode, size,
};
use crossterm::{execute, queue};
use events::{CommandEvent, EventReader};
use log::{GuideLog, LogChoice};
use screen::{CardOptions, card_lines, card_parts, fit_card};
use session::{CheckRequest, CheckResult, GuideProgress, GuideSession, run_checks};
use std::env;
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The bash hook, also printed by `supershell hook`.
pub const HOOK: &str = include_str!("../hook.bash");

const TICK: Duration = Duration::from_millis(200);

/// How far PgUp/PgDn scroll: most of a window, keeping a few lines of overlap.
fn page_rows() -> usize {
    let rows = size().map(|(_, r)| r as usize).unwrap_or(24);
    rows.saturating_sub(8).max(1)
}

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

/// A course id as a file name: letters, digits, `.`, `-`, `_`; others become `_`.
fn safe_id(id: &str) -> String {
    let id: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    if id.is_empty() || id.starts_with('.') {
        format!("course{id}")
    } else {
        id
    }
}

/// How long fetching a course from a URL may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest course file fetched from a URL.
const FETCH_MAX_BYTES: u64 = 4 << 20;

/// Where a course comes from: `supershell guide <this>`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CourseSource {
    File(PathBuf),
    /// An `http://` URL (the lab serves courses from `apt.lab`, without TLS).
    Url(String),
}

impl CourseSource {
    fn parse(arg: &str) -> Self {
        let arg = arg.trim();
        let lower = arg.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            CourseSource::Url(arg.to_string())
        } else {
            CourseSource::File(PathBuf::from(arg))
        }
    }

    /// The file name without `.yaml`/`.yml`: the course id when it sets none.
    fn stem(&self) -> String {
        let name = match self {
            CourseSource::File(p) => p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            CourseSource::Url(u) => {
                let path = u.split(['?', '#']).next().unwrap_or_default();
                path.trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_string()
            }
        };
        name.strip_suffix(".yaml")
            .or_else(|| name.strip_suffix(".yml"))
            .unwrap_or(&name)
            .to_string()
    }
}

/// Where a course fetched from `url` is kept, so it opens again when the
/// server can't be reached.
fn cached_course_path(guide_dir: &Path, url: &str) -> PathBuf {
    let name = url.split_once("://").map_or(url, |(_, rest)| rest);
    let name = name
        .strip_suffix(".yaml")
        .or_else(|| name.strip_suffix(".yml"))
        .unwrap_or(name);
    guide_dir
        .join("courses")
        .join(format!("{}.yaml", safe_id(name)))
}

/// Fetches a course with one plain HTTP request.
fn fetch_course(url: &str) -> anyhow::Result<String> {
    if url.to_ascii_lowercase().starts_with("https://") {
        anyhow::bail!("{url}: https isn't supported (the lab serves plain http://)");
    }
    let resp = crate::probe::http_get_max(url, FETCH_TIMEOUT, FETCH_MAX_BYTES)
        .with_context(|| format!("Could not fetch {url}"))?;
    if resp.status != 200 {
        anyhow::bail!("Could not fetch {url}: the server answered {}", resp.status);
    }
    Ok(resp.body)
}

/// The course's YAML, and a name for it in messages. A URL is fetched and
/// kept; if fetching fails, the copy kept last time is used.
fn read_course(source: &CourseSource, guide_dir: &Path) -> anyhow::Result<(String, String)> {
    match source {
        CourseSource::File(path) => {
            let path = fs::canonicalize(path)
                .with_context(|| format!("Course file not found: {}", path.display()))?;
            let text = fs::read_to_string(&path)
                .with_context(|| format!("Failed to read {}", path.display()))?;
            Ok((text, path.display().to_string()))
        }
        CourseSource::Url(url) => {
            let cache = cached_course_path(guide_dir, url);
            match fetch_course(url) {
                Ok(text) => {
                    if let Some(dir) = cache.parent() {
                        fs::create_dir_all(dir)?;
                    }
                    let tmp = cache.with_extension("yaml.tmp");
                    fs::write(&tmp, &text)?;
                    fs::rename(&tmp, &cache)?;
                    Ok((text, url.clone()))
                }
                Err(e) => match fs::read_to_string(&cache) {
                    Ok(text) => {
                        println!(">> [GUIDE] {e:#}. Using the copy from last time.");
                        Ok((text, url.clone()))
                    }
                    Err(_) => Err(e),
                },
            }
        }
    }
}

/// `supershell guide [COURSE] [--reset] [--log FILE | --no-log]`: open a guide
/// course (a file or an http:// URL; the last one if none) and follow the
/// attached terminals until the student quits. Everything it sees goes to the
/// guide log (`log.rs`).
pub fn run_guide(course_arg: Option<String>, reset: bool, log: LogChoice) -> anyhow::Result<()> {
    let guide_dir = build_app_context().guide_dir;
    let last_path = guide_dir.join("last");

    let source = match course_arg {
        Some(arg) => CourseSource::parse(&arg),
        None => match fs::read_to_string(&last_path) {
            Ok(p) if !p.trim().is_empty() => CourseSource::parse(&p),
            _ => {
                println!(">> [GUIDE] Usage: supershell guide <course.yaml or http:// URL>");
                return Ok(());
            }
        },
    };
    let (text, name) = read_course(&source, &guide_dir)?;
    let course: Course =
        serde_yml::from_str(&text).with_context(|| format!("{name} is not a course file"))?;
    if course.mode != Mode::Guide {
        anyhow::bail!("{name} is not a guide course (it needs `mode: guide`)");
    }
    let problems = validate::guide_problems(&course);
    if !problems.is_empty() {
        println!(">> [GUIDE] {name} has problems:");
        for p in &problems {
            println!("   - {p}");
        }
        anyhow::bail!("fix the course file, then try again");
    }
    for w in validate::guide_warnings(&course) {
        eprintln!(">> [WARN] {w}");
    }

    let stem = source.stem();
    let id = safe_id(course.id.as_deref().unwrap_or(&stem));
    let progress_path = guide_dir.join(format!("{id}.json"));
    let was_reset = reset && progress_path.exists();
    if was_reset {
        fs::remove_file(&progress_path).context("Failed to reset progress")?;
        println!(">> [GUIDE] Progress for {id} reset.");
    }
    fs::create_dir_all(&guide_dir).context("Failed to create the guide data dir")?;
    let mut guide_log = match log {
        LogChoice::Default => GuideLog::open(&log::default_path(&guide_dir, &id)),
        LogChoice::File(path) => GuideLog::open(&path),
        LogChoice::Off => GuideLog::off(),
    };
    if was_reset {
        guide_log.reset(&id);
    }
    // The file's full path, or the URL, for a bare `supershell guide`.
    let remembered = match &source {
        CourseSource::File(_) => name.clone(),
        CourseSource::Url(url) => url.clone(),
    };
    fs::write(&last_path, remembered.as_bytes())?;

    let session = GuideSession::new(course, &id, GuideProgress::load(&progress_path));
    session.progress.save(&progress_path)?;
    guide_log.start(&session, &remembered);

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

    let mut run = Run {
        session,
        reader: EventReader::new(&events_path),
        checker: Checker::start(),
        started,
        progress_path,
        home: env::var("HOME").ok(),
        log: guide_log,
    };
    let interactive = std::io::stdout().is_terminal() && std::io::stdin().is_terminal();
    let result = if interactive {
        run.full_screen()
    } else {
        run.plain()
    };

    // Leave the marker alone if another guide has taken over since.
    if fs::read_to_string(&active).is_ok_and(|m| m == marker) {
        let _ = fs::remove_file(&active);
    }
    run.log.observe(&run.session);
    run.log.stop(&run.session);
    let s = &run.session;
    if s.is_finished() {
        println!(">> [GUIDE] {}: complete.", s.course().title);
    } else {
        println!(
            ">> [GUIDE] {}: step {} of {}. Run `supershell guide` to pick up here.",
            s.course().title,
            s.current() + 1,
            s.step_count()
        );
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

/// Runs system checks on its own thread, one request at a time, so a slow
/// check never stalls the screen and a check is never started twice at once.
struct Checker {
    requests: Sender<CheckRequest>,
    results: Receiver<CheckResult>,
    in_flight: bool,
    /// Step and generation of the last request, and when it was sent.
    last: Option<(usize, u64, Instant)>,
}

impl Checker {
    fn start() -> Self {
        let (requests, inbox) = mpsc::channel::<CheckRequest>();
        let (outbox, results) = mpsc::channel();
        // Ends when the guide drops its sender.
        std::thread::spawn(move || {
            for req in inbox {
                if outbox.send(run_checks(&req)).is_err() {
                    break;
                }
            }
        });
        Checker {
            requests,
            results,
            in_flight: false,
            last: None,
        }
    }

    /// Answers that came back since the last call.
    fn take(&mut self) -> Vec<CheckResult> {
        let mut out = Vec::new();
        loop {
            match self.results.try_recv() {
                Ok(r) => {
                    self.in_flight = false;
                    out.push(r);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.in_flight = false;
                    break;
                }
            }
        }
        out
    }

    /// Sends the session's request if none is running, and either it is new
    /// (another step, or a command since) or `interval` has passed.
    fn maybe_send(&mut self, session: &GuideSession) {
        if self.in_flight {
            return;
        }
        let Some(req) = session.check_request() else {
            return;
        };
        let due = match self.last {
            Some((step, generation, at)) => {
                step != req.step
                    || generation != req.generation
                    || at.elapsed() >= session.poll_interval()
            }
            None => true,
        };
        if due {
            self.last = Some((req.step, req.generation, Instant::now()));
            self.in_flight = self.requests.send(req).is_ok();
        }
    }
}

struct Run {
    session: GuideSession,
    reader: EventReader,
    checker: Checker,
    started: u64,
    progress_path: PathBuf,
    home: Option<String>,
    log: GuideLog,
}

impl Run {
    /// New commands, then the system checks that came back, then the next
    /// check if one is due. Saves when anything changed. Returns the commands
    /// handled.
    fn tick(&mut self) -> anyhow::Result<(Vec<CommandEvent>, bool)> {
        let mut handled = Vec::new();
        for ev in self.reader.read_new()? {
            // A shell's first record after the guide starts can be the last
            // command it ran before: skip anything typed before we started.
            if ev.entered_at < self.started {
                continue;
            }
            self.session.on_command(&ev);
            self.log.command(&ev, &self.session);
            handled.push(ev);
        }
        let mut moved = self.session.refresh();
        for result in self.checker.take() {
            moved |= self.session.apply_checks(result);
        }
        self.log.observe(&self.session);
        self.checker.maybe_send(&self.session);
        let changed = moved || !handled.is_empty();
        if changed {
            self.save();
        }
        Ok((handled, changed))
    }

    /// The step card, redrawn on every change; keys move between steps.
    fn full_screen(&mut self) -> anyhow::Result<()> {
        let color = env::var_os("NO_COLOR").is_none();
        let mut out = std::io::stdout();
        enable_raw_mode().context("Terminal refused raw mode")?;
        let _ = execute!(out, EnterAlternateScreen, Hide);

        let result = (|| -> anyhow::Result<()> {
            let mut view = self.session.current();
            // How far the card's body is scrolled down, for a short window.
            let mut scroll = 0;
            let mut drawn_view = view;
            let mut redraw = true;
            loop {
                let following = view == self.session.current();
                let (_, changed) = self.tick()?;
                self.session.completed.clear(); // the card shows the latest
                if changed {
                    redraw = true;
                    if following {
                        view = self.session.current();
                    }
                }
                if redraw {
                    if view != drawn_view {
                        scroll = 0; // another step: start at its top
                        drawn_view = view;
                    }
                    scroll = self.draw(&mut out, view, scroll, color)?;
                    redraw = false;
                }
                if !event::poll(TICK)? {
                    continue;
                }
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        let ctrl_c = key.code == KeyCode::Char('c')
                            && key.modifiers.contains(KeyModifiers::CONTROL);
                        match key.code {
                            KeyCode::Char('q') => return Ok(()),
                            _ if ctrl_c => return Ok(()),
                            KeyCode::Enter => {
                                let step = self.session.current();
                                if !self.session.confirm() {
                                    continue;
                                }
                                self.log.confirmed(step);
                                self.log.observe(&self.session);
                                self.save();
                                view = self.session.current();
                            }
                            KeyCode::Char('h') => {
                                self.session.hint_open = !self.session.hint_open;
                                view = self.session.current();
                            }
                            KeyCode::Left => view = view.saturating_sub(1),
                            KeyCode::Right => view = (view + 1).min(self.session.current()),
                            // The mouse wheel arrives as Up/Down in most terminals.
                            KeyCode::Up => scroll = scroll.saturating_sub(1),
                            KeyCode::Down => scroll += 1,
                            KeyCode::PageUp => scroll = scroll.saturating_sub(page_rows()),
                            KeyCode::PageDown => scroll += page_rows(),
                            KeyCode::Home => scroll = 0,
                            KeyCode::End => scroll = usize::MAX,
                            _ => continue,
                        }
                        redraw = true;
                    }
                    Event::Resize(_, _) => redraw = true,
                    _ => {}
                }
            }
        })();

        let _ = execute!(out, Show, LeaveAlternateScreen);
        let _ = disable_raw_mode();
        result
    }

    fn save(&self) {
        if let Err(e) = self.session.progress.save(&self.progress_path) {
            eprintln!(">> [WARN] Could not save guide progress: {e}");
        }
    }

    /// Draws step `view`'s card, its body scrolled by `scroll` lines (clamped
    /// to what the window needs). Returns the scroll used.
    fn draw(
        &self,
        out: &mut std::io::Stdout,
        view: usize,
        scroll: usize,
        color: bool,
    ) -> anyhow::Result<usize> {
        let (cols, rows) = size().unwrap_or((80, 24));
        let opts = CardOptions {
            width: cols as usize,
            color,
            home: self.home.as_deref(),
            keys: true,
            success: true,
        };
        let card = card_parts(&self.session, view, &opts);
        let (lines, scroll) = fit_card(&card, rows as usize, scroll, color);
        queue!(out, MoveTo(0, 0), Clear(ClearType::All))?;
        write!(out, "{}", lines.join("\r\n"))?;
        out.flush()?;
        Ok(scroll)
    }

    /// No terminal (a pipe, a log, a test): print each new step's card, each
    /// command and each coach line as they happen. Ends when the course is done.
    fn plain(&mut self) -> anyhow::Result<()> {
        let home = self.home.clone();
        let opts = CardOptions {
            width: 80,
            color: false,
            home: home.as_deref(),
            keys: false,
            success: false,
        };
        // Each line on stdin is an Enter press, for `Confirm` steps.
        let (enter_tx, enter) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                if line.is_err() || enter_tx.send(()).is_err() {
                    break;
                }
            }
        });
        let mut shown_step = None;
        let mut shown_state: Vec<String> = Vec::new();
        loop {
            while enter.try_recv().is_ok() {
                let step = self.session.current();
                if self.session.confirm() {
                    println!("  ⏎ confirmed");
                    self.log.confirmed(step);
                    self.log.observe(&self.session);
                    self.save();
                }
            }
            let (handled, _) = self.tick()?;
            for ev in &handled {
                println!("{}", format_event(ev, "ran", opts.home, false));
            }
            if !handled.is_empty()
                && let Some(coach) = &self.session.coach
            {
                print_coach(coach);
            }
            // State coach lines, each time they change (a step's card below
            // shows them too).
            let state = self.session.state_coach();
            if state != shown_state {
                for line in state.iter().filter(|l| !shown_state.contains(l)) {
                    print_coach(line);
                }
                shown_state = state;
            }
            for msg in self.session.completed.drain(..) {
                println!();
                for (i, line) in msg.lines().enumerate() {
                    println!("  {}{line}", if i == 0 { "✓ " } else { "" });
                }
            }
            if shown_step != Some(self.session.current()) {
                shown_step = Some(self.session.current());
                println!();
                for line in card_lines(&self.session, self.session.current(), &opts) {
                    println!("{line}");
                }
            }
            std::io::stdout().flush()?;
            if self.session.is_finished() {
                return Ok(());
            }
            std::thread::sleep(TICK);
        }
    }
}

/// A coach line in plain output; a line break in it starts an indented line.
fn print_coach(say: &str) {
    for (i, line) in say.lines().enumerate() {
        println!("{}{line}", if i == 0 { "  ▸ " } else { "    " });
    }
}

/// One command as a line: `last  ~/unit3  $ ls | grep x   ✗ 1 (0 1)`.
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
    fn course_sources_are_files_or_urls() {
        assert_eq!(
            CourseSource::parse("http://apt.lab/guide/unit3.yaml"),
            CourseSource::Url("http://apt.lab/guide/unit3.yaml".into())
        );
        assert_eq!(
            CourseSource::parse("HTTPS://x/y"),
            CourseSource::Url("HTTPS://x/y".into())
        );
        assert_eq!(
            CourseSource::parse("lessons/http.yaml"),
            CourseSource::File("lessons/http.yaml".into())
        );
    }

    #[test]
    fn course_stems_drop_the_extension_and_the_query() {
        let stem = |s: &str| CourseSource::parse(s).stem();
        assert_eq!(stem("http://apt.lab/guide/unit3.yaml"), "unit3");
        assert_eq!(stem("http://apt.lab/guide/unit3.yml?v=2"), "unit3");
        assert_eq!(stem("~/lessons/unit-4.yaml"), "unit-4");
        assert_eq!(stem("http://apt.lab/"), "apt.lab");
    }

    #[test]
    fn fetched_courses_are_kept_under_a_safe_name() {
        let path = cached_course_path(Path::new("/data/guide"), "http://apt.lab/guide/unit3.yaml");
        assert_eq!(
            path,
            Path::new("/data/guide/courses/apt.lab_guide_unit3.yaml")
        );
    }

    #[test]
    fn https_is_refused_before_connecting() {
        let err = fetch_course("https://apt.lab/guide/unit3.yaml").unwrap_err();
        assert!(err.to_string().contains("https isn't supported"), "{err}");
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
}
