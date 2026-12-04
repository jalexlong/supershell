//! The guide engine: which step is active, what completes it, what to show.
//! No terminal I/O here, so all of it is unit-testable.
//!
//! A step completes when all its conditions hold at once (design/guide-mode.md,
//! section 5.1):
//! - event conditions (`CommandMatches`) hold once a matching command ran during
//!   the step: they "latch";
//! - every other condition is checked against the system now.

use super::events::CommandEvent;
use crate::app::normalize_cmd;
use crate::construct::PathPolicy;
use crate::quest::ValidationResult;
use crate::quest::{Chapter, Condition, ConditionType, Course, Quest, Reveal, Task};
use crate::state::GameState;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Failed commands in one step before its hint (and a `hint` command) shows.
pub const HINT_AFTER_FAILS: usize = 3;

/// What a guide saves between runs: `guide/<course id>.json`.
#[derive(Debug, Serialize, Deserialize, Default, Clone, PartialEq)]
pub struct GuideProgress {
    pub course_id: String,
    pub course_version: String,
    /// Index into the course's steps (every task, in order).
    pub step: usize,
    /// Event conditions of the current step already matched.
    #[serde(default)]
    pub latched: BTreeSet<usize>,
    /// Commands with a non-zero exit status during the current step.
    #[serde(default)]
    pub failed_tries: usize,
    #[serde(default)]
    pub finished: bool,
}

impl GuideProgress {
    /// `None` if missing or unreadable: the guide then starts at step 1.
    pub fn load(path: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Atomic: write `<path>.tmp`, then rename.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StepRef {
    quest: usize,
    chapter: usize,
    task: usize,
}

pub struct GuideSession {
    course: Course,
    steps: Vec<StepRef>,
    paths: PathPolicy,
    /// Guides have no flags or variables; conditions that read them see none.
    no_game_state: GameState,
    pub progress: GuideProgress,
    /// A reaction to the last command; cleared by the next one.
    pub coach: Option<String>,
    /// The success message of the step just finished, shown above the next.
    pub last_success: Option<String>,
    /// Every success message since the caller last took them: several steps
    /// can finish in one check, and a log should show each.
    pub completed: Vec<String>,
    pub last_command: Option<CommandEvent>,
    /// The student pressed `h`.
    pub hint_open: bool,
}

impl GuideSession {
    /// `saved` is used only if it belongs to this course id.
    pub fn new(course: Course, course_id: &str, saved: Option<GuideProgress>) -> Self {
        let steps: Vec<StepRef> = course
            .quests
            .iter()
            .enumerate()
            .flat_map(|(q, quest)| {
                quest.chapters.iter().enumerate().flat_map(move |(c, ch)| {
                    (0..ch.tasks.len()).map(move |t| StepRef {
                        quest: q,
                        chapter: c,
                        task: t,
                    })
                })
            })
            .collect();

        let mut progress = match saved {
            Some(p) if p.course_id == course_id => p,
            _ => GuideProgress {
                course_id: course_id.to_string(),
                ..GuideProgress::default()
            },
        };
        progress.course_version = course.version.clone();
        if progress.step >= steps.len() {
            progress.step = steps.len();
            progress.finished = true;
            progress.latched.clear();
        }

        let paths = PathPolicy::from_roots(&course.roots);
        let mut session = GuideSession {
            course,
            steps,
            paths,
            no_game_state: GameState::new(),
            progress,
            coach: None,
            last_success: None,
            completed: Vec::new(),
            last_command: None,
            hint_open: false,
        };
        // A step already true on the system (a folder that exists) is done.
        session.refresh();
        session
    }

    pub fn course(&self) -> &Course {
        &self.course
    }

    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// The step being worked on (`step_count()` once finished).
    pub fn current(&self) -> usize {
        self.progress.step
    }

    pub fn is_finished(&self) -> bool {
        self.progress.finished
    }

    pub fn quest(&self, step: usize) -> &Quest {
        &self.course.quests[self.steps[step].quest]
    }

    pub fn chapter(&self, step: usize) -> &Chapter {
        let r = self.steps[step];
        &self.course.quests[r.quest].chapters[r.chapter]
    }

    pub fn task(&self, step: usize) -> &Task {
        let r = self.steps[step];
        &self.course.quests[r.quest].chapters[r.chapter].tasks[r.task]
    }

    /// True for the first step of each chapter (where its intro is shown).
    pub fn starts_chapter(&self, step: usize) -> bool {
        self.steps[step].task == 0
    }

    /// A command finished in an attached terminal. Returns true (always) so
    /// the caller redraws and saves.
    pub fn on_command(&mut self, ev: &CommandEvent) -> bool {
        self.last_command = Some(ev.clone());
        if self.is_finished() {
            return true;
        }
        let step = self.current();
        let matched: Vec<usize> = self
            .task(step)
            .conditions
            .iter()
            .enumerate()
            .filter(|(_, c)| event_matches(c, ev, Some(0)))
            .map(|(i, _)| i)
            .collect();
        self.progress.latched.extend(matched);
        if ev.status != 0 {
            self.progress.failed_tries += 1;
        }
        self.coach = self
            .task(step)
            .coach
            .iter()
            .find(|c| event_matches(&c.when, ev, None))
            .map(|c| c.say.clone());
        self.refresh();
        true
    }

    /// Re-checks the current step against the system and advances past every
    /// step that is now complete. Returns true if anything moved.
    pub fn refresh(&mut self) -> bool {
        let mut moved = false;
        while !self.is_finished() && self.step_complete() {
            self.advance();
            moved = true;
        }
        moved
    }

    fn step_complete(&self) -> bool {
        let conditions = &self.task(self.current()).conditions;
        !conditions.is_empty()
            && (0..conditions.len()).all(|i| self.condition_met(self.current(), i))
    }

    /// For the checklist. Earlier steps are done, so all their boxes are ticked.
    pub fn condition_met(&self, step: usize, index: usize) -> bool {
        if step < self.current() {
            return true;
        }
        if step > self.current() {
            return false;
        }
        let condition = &self.task(step).conditions[index];
        if is_event_condition(condition) {
            return self.progress.latched.contains(&index);
        }
        let cwd = self.last_command.as_ref().map(|ev| Path::new(&ev.cwd));
        matches!(
            condition.check_in("", &self.no_game_state, cwd, &self.paths),
            ValidationResult::Valid
        )
    }

    fn advance(&mut self) {
        let step = self.current();
        let mut message = self.task(step).success_msg.trim().to_string();
        let last_in_chapter = step + 1 == self.steps.len()
            || self.steps[step + 1].chapter != self.steps[step].chapter
            || self.steps[step + 1].quest != self.steps[step].quest;
        if last_in_chapter {
            let outro = self.chapter(step).outro.trim();
            if !outro.is_empty() {
                if !message.is_empty() {
                    message.push_str("\n\n");
                }
                message.push_str(outro);
            }
        }
        if !message.is_empty() {
            self.completed.push(message.clone());
        }
        self.last_success = (!message.is_empty()).then_some(message);

        self.progress.step += 1;
        self.progress.latched.clear();
        self.progress.failed_tries = 0;
        self.coach = None;
        self.hint_open = false;
        if self.progress.step >= self.steps.len() {
            self.progress.finished = true;
        }
    }

    pub fn reveal(&self, step: usize) -> Reveal {
        self.task(step).reveal.unwrap_or(self.course.reveal)
    }

    /// Whether the step's command box is shown (design/guide-mode.md, section 7).
    /// Earlier steps show theirs unless `never`, so a student can look back.
    pub fn command_visible(&self, step: usize) -> bool {
        if self.task(step).command.is_none() {
            return false;
        }
        let revealed_by_hint = self.hint_open || self.progress.failed_tries >= HINT_AFTER_FAILS;
        match self.reveal(step) {
            Reveal::Never => false,
            _ if step < self.current() => true,
            Reveal::Always => true,
            Reveal::First => self.first_use(step) || revealed_by_hint,
            Reveal::Hint => revealed_by_hint,
        }
    }

    /// The step's `hint` text is shown.
    pub fn hint_visible(&self, step: usize) -> bool {
        step == self.current()
            && !self.task(step).hint.trim().is_empty()
            && (self.hint_open || self.progress.failed_tries >= HINT_AFTER_FAILS)
    }

    /// No earlier step's command starts with the same word.
    fn first_use(&self, step: usize) -> bool {
        let Some(word) = self.task(step).command.as_deref().and_then(command_word) else {
            return true;
        };
        !(0..step).any(|i| self.task(i).command.as_deref().and_then(command_word) == Some(word))
    }
}

/// The command as matched: a leading `sudo` dropped, whitespace collapsed,
/// trailing slashes on paths dropped (tab completion).
pub fn normalize_for_match(command: &str) -> String {
    let mut cmd = command.trim();
    while let Some(rest) = cmd.strip_prefix("sudo") {
        if !rest.starts_with(char::is_whitespace) {
            break;
        }
        cmd = rest.trim_start();
    }
    normalize_cmd(cmd)
}

/// The first word of a command, ignoring `sudo`: what `reveal: first` tracks.
pub fn command_word(command: &str) -> Option<&str> {
    let mut words = command.split_whitespace();
    let mut word = words.next()?;
    while word == "sudo" {
        word = words.next()?;
    }
    Some(word)
}

pub fn is_event_condition(condition: &Condition) -> bool {
    matches!(
        condition.condition_type,
        ConditionType::CommandMatches { .. } | ConditionType::HistoryContains { .. }
    )
}

/// A `CommandMatches` condition matches this command and its exit status.
/// With no `status` in the YAML, `default_status` applies: `Some(0)` for step
/// conditions (a failed command doesn't count), `None` (any) for coach rules,
/// which often react to failures. Anything else never matches an event.
pub fn event_matches(
    condition: &Condition,
    ev: &CommandEvent,
    default_status: Option<i32>,
) -> bool {
    let ConditionType::CommandMatches { pattern, status } = &condition.condition_type else {
        return false;
    };
    status
        .or(default_status)
        .is_none_or(|want| ev.status == want)
        && Regex::new(pattern).is_ok_and(|re| re.is_match(&normalize_for_match(&ev.command)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn course(yaml: &str) -> Course {
        serde_yml::from_str(yaml).expect("test course parses")
    }

    fn ev(command: &str, status: i32) -> CommandEvent {
        CommandEvent {
            shell_pid: 1,
            history_number: 1,
            status,
            pipe_status: vec![status],
            entered_at: 0,
            cwd: "/".into(),
            command: command.into(),
        }
    }

    const TWO_COMMANDS: &str = r#"
title: T
mode: guide
quests:
  - id: q
    title: Q
    chapters:
      - title: C
        outro: "Chapter done."
        tasks:
          - objective: "Look at your address"
            description: d
            command: "ip -4 addr"
            success_msg: "Found it."
            hint: "ip shows addresses."
            conditions:
              - type: CommandMatches
                pattern: '^ip (-4 )?a(ddr)?( show)?$'
            coach:
              - when: { type: CommandMatches, pattern: '^ifconfig' }
                say: "ifconfig is the old tool. Try ip."
          - objective: "And your routes"
            description: d
            command: "ip route"
            success_msg: "Routes too."
            conditions:
              - type: CommandMatches
                pattern: '^ip r(oute)?$'
              - type: CommandMatches
                pattern: '^ping -c ?1 '
                status: 1
"#;

    #[test]
    fn a_matching_command_completes_the_step() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        assert_eq!(s.current(), 0);
        s.on_command(&ev("ls", 0));
        assert_eq!(s.current(), 0);
        s.on_command(&ev("ip addr", 0));
        assert_eq!(s.current(), 1);
        assert_eq!(s.last_success.as_deref(), Some("Found it."));
    }

    #[test]
    fn a_failed_command_does_not_count_and_counts_as_a_try() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        s.on_command(&ev("ip addr", 1));
        assert_eq!(s.current(), 0);
        assert_eq!(s.progress.failed_tries, 1);
    }

    #[test]
    fn sudo_is_ignored_when_matching() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        s.on_command(&ev("sudo   ip -4 addr", 0));
        assert_eq!(s.current(), 1);
    }

    #[test]
    fn event_conditions_latch_until_the_step_is_done() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        s.on_command(&ev("ip a", 0));
        s.on_command(&ev("ip route", 0));
        assert_eq!(s.current(), 1, "still needs the ping");
        assert!(s.condition_met(1, 0));
        assert!(!s.condition_met(1, 1));
        s.on_command(&ev("ping -c1 192.0.2.1", 0));
        assert_eq!(s.current(), 1, "status must be 1, as the step says");
        s.on_command(&ev("ping -c 1 192.0.2.1", 1));
        assert!(s.is_finished());
        assert_eq!(
            s.last_success.as_deref(),
            Some("Routes too.\n\nChapter done.")
        );
        assert_eq!(
            s.completed,
            vec!["Found it.", "Routes too.\n\nChapter done."]
        );
    }

    #[test]
    fn coach_reacts_to_a_command_and_clears_on_the_next() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        s.on_command(&ev("ifconfig eth0", 127));
        assert_eq!(
            s.coach.as_deref(),
            Some("ifconfig is the old tool. Try ip.")
        );
        s.on_command(&ev("pwd", 0));
        assert_eq!(s.coach, None);
    }

    #[test]
    fn reveal_first_shows_a_command_word_only_once() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        assert!(s.command_visible(0), "first use of ip");
        s.on_command(&ev("ip a", 0));
        assert!(!s.command_visible(1), "ip again: objective only");
        assert!(s.command_visible(0), "earlier steps stay visible");
        s.hint_open = true;
        assert!(s.command_visible(1), "h reveals it");
    }

    #[test]
    fn three_failed_commands_reveal_the_hint() {
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        assert!(!s.hint_visible(0));
        for _ in 0..HINT_AFTER_FAILS {
            s.on_command(&ev("ip adr", 1));
        }
        assert!(s.hint_visible(0));
    }

    #[test]
    fn saved_progress_resumes_only_for_the_same_course() {
        let saved = GuideProgress {
            course_id: "t".into(),
            step: 1,
            ..GuideProgress::default()
        };
        let s = GuideSession::new(course(TWO_COMMANDS), "t", Some(saved.clone()));
        assert_eq!(s.current(), 1);
        let other = GuideSession::new(course(TWO_COMMANDS), "other", Some(saved));
        assert_eq!(other.current(), 0);
    }

    #[test]
    fn progress_saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guide").join("t.json");
        let mut s = GuideSession::new(course(TWO_COMMANDS), "t", None);
        s.on_command(&ev("ip a", 0));
        s.progress.save(&path).unwrap();
        assert_eq!(GuideProgress::load(&path), Some(s.progress.clone()));
        assert_eq!(GuideProgress::load(&dir.path().join("missing.json")), None);
    }

    #[test]
    fn state_conditions_complete_from_the_system_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        let yaml = format!(
            r#"
title: T
mode: guide
roots: ["{root}"]
quests:
  - id: q
    title: Q
    chapters:
      - title: C
        tasks:
          - objective: "Make a folder"
            description: d
            conditions:
              - type: IsDirectory
                path: "{root}/work"
"#
        );
        let mut s = GuideSession::new(course(&yaml), "t", None);
        assert!(!s.refresh());
        fs::create_dir(dir.path().join("work")).unwrap();
        assert!(s.refresh());
        assert!(s.is_finished());
    }

    #[test]
    fn paths_outside_the_roots_never_pass() {
        let yaml = r#"
title: T
mode: guide
roots: ["/nonexistent-root"]
quests:
  - id: q
    title: Q
    chapters:
      - title: C
        tasks:
          - objective: "x"
            description: d
            conditions:
              - type: PathExists
                path: "/"
"#;
        let s = GuideSession::new(course(yaml), "t", None);
        assert_eq!(s.current(), 0, "/ exists, but it is not under a root");
    }

    #[test]
    fn normalizes_sudo_spacing_and_trailing_slashes() {
        assert_eq!(normalize_for_match("sudo  cd  /tmp/ "), "cd /tmp");
        assert_eq!(normalize_for_match("sudoedit x"), "sudoedit x");
        assert_eq!(
            command_word("sudo systemctl start nginx"),
            Some("systemctl")
        );
        assert_eq!(command_word("  "), None);
    }
}
