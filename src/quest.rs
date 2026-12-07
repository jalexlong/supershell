use crate::actions::SetupAction;
use crate::construct::PathPolicy;
use crate::probe::{self, Proto, Seconds};
use crate::state::GameState;
use anyhow::Context;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

// --- LIBRARY & COURSE STRUCTS ---
pub struct Library {
    pub root_dir: PathBuf,
}

impl Library {
    pub fn new(root_dir: PathBuf) -> Self {
        Self { root_dir }
    }

    pub fn list_available_courses(&self) -> Vec<(PathBuf, String)> {
        let mut courses = Vec::new();
        if let Ok(entries) = fs::read_dir(&self.root_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(ext) = path.extension() {
                    if ext == "yaml" || ext == "yml" {
                        match Course::load(&path) {
                            Ok(course) => {
                                let display_name = if course.title == "Untitled Course" {
                                    path.file_stem().unwrap().to_string_lossy().to_string()
                                } else {
                                    course.title
                                };
                                courses.push((path, display_name));
                            }
                            Err(e) => {
                                eprintln!(">> [WARN] Skipping {:?}: {e}", path);
                            }
                        }
                    }
                }
            }
        }
        courses.sort_by(|a, b| a.1.cmp(&b.1));
        courses
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Course {
    #[serde(default = "default_title")]
    pub title: String,
    #[serde(default = "default_author")]
    pub author: String,
    #[serde(default = "default_version")]
    pub version: String,
    /// Names a guide course's save file (`guide/<id>.json`). Defaults to the
    /// file name.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    /// Guide mode: the files and folders path conditions may read
    /// (`~/unit3`, `/etc/hosts`). Game courses use `~/Construct` instead.
    #[serde(default)]
    pub roots: Vec<String>,
    /// Guide mode: how command boxes are shown unless a task says otherwise.
    #[serde(default)]
    pub reveal: Reveal,
    pub quests: Vec<Quest>,
}

/// `game` (the story, in `~/Construct`) or `guide` (a lab on the real system).
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Game,
    Guide,
}

/// When a guide step shows its `command` (design/guide-mode.md, section 7).
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Reveal {
    /// Always shown.
    Always,
    /// Shown on the first step that uses the command's first word; later steps
    /// show only the objective, and `h` reveals it.
    #[default]
    First,
    /// Hidden until `h`, or 3 failed commands in the step.
    Hint,
    /// Never shown.
    Never,
}

/// A guide step's reaction to a command the student typed.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Coach {
    /// A `CommandMatches` condition: the line shows after a matching command,
    /// until the next command. Or a file or system condition: the line shows
    /// while it holds (for example, "the card has an `ip:` line, but it's
    /// wrong").
    pub when: Condition,
    pub say: String,
}

fn default_title() -> String {
    "Untitled Course".to_string()
}
fn default_author() -> String {
    "Anonymous".to_string()
}
fn default_version() -> String {
    "0.0.0".to_string()
}

impl Course {
    fn untitled(quests: Vec<Quest>) -> Self {
        Course {
            title: default_title(),
            author: default_author(),
            version: default_version(),
            id: None,
            mode: Mode::Game,
            roots: Vec::new(),
            reveal: Reveal::default(),
            quests,
        }
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            return Ok(Course::untitled(vec![]));
        }
        let content =
            fs::read_to_string(path).with_context(|| format!("Failed to read {path:?}"))?;
        if let Ok(course) = serde_yml::from_str::<Course>(&content) {
            return Ok(course);
        }
        if let Ok(quests) = serde_yml::from_str::<Vec<Quest>>(&content) {
            return Ok(Course::untitled(quests));
        }
        if let Ok(quest) = serde_yml::from_str::<Quest>(&content) {
            return Ok(Course::untitled(vec![quest]));
        }
        Err(anyhow::anyhow!(
            "Failed to parse {path:?} as Course, Vec<Quest>, or Quest"
        ))
    }

    pub fn get_active_content(
        &self,
        quest_id: &str,
        chapter_idx: usize,
        task_idx: usize,
    ) -> Option<(&Quest, &Chapter, &Task)> {
        let quest = self.quests.iter().find(|q| q.id == quest_id)?;
        let chapter = quest.chapters.get(chapter_idx)?;
        let task = chapter.tasks.get(task_idx)?;
        Some((quest, chapter, task))
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Quest {
    #[serde(alias = "name")]
    pub id: String,
    pub title: String,
    #[serde(default = "default_true")]
    pub construct: bool,
    pub chapters: Vec<Chapter>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Chapter {
    pub title: String,
    #[serde(default)]
    pub intro: String,
    #[serde(default)]
    pub outro: String,
    #[serde(default)]
    pub setup_actions: Vec<SetupAction>,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Task {
    pub description: String,
    #[serde(default)]
    pub instruction: String,
    pub objective: String,
    #[serde(default)]
    pub success_msg: String,
    #[serde(default)]
    pub hint: String,
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub rewards: Vec<Reward>,
    /// Guide mode: the command to try, shown in a box (see `reveal`).
    #[serde(default)]
    pub command: Option<String>,
    /// Guide mode: overrides the course's `reveal` for this step.
    #[serde(default)]
    pub reveal: Option<Reveal>,
    /// Guide mode: reactions to commands typed during this step.
    #[serde(default)]
    pub coach: Vec<Coach>,
    /// Guide mode: how often this step's system checks run (default 1 s).
    #[serde(default)]
    pub poll: Option<Seconds>,
    /// Guide mode: steps with the same group keep being checked while a later
    /// step of the group is still ahead. If one of them stops passing (a
    /// file was wiped, a line went wrong), the guide goes back to it; once
    /// it's fixed, the steps after it tick again on their own.
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "type")]
pub enum Reward {
    SetFlag { key: String, value: bool },
    SetVar { key: String, value: i32 },
    AddVar { key: String, amount: i32 },
}

// --- LOGIC ENGINE ---

/// The result of a condition check.
#[derive(Debug, PartialEq)]
pub enum ValidationResult {
    Valid,
    SyntaxError,        // Regex failed
    LogicError(String), // State check failed (Command right, context wrong)
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "type")]
pub enum ConditionType {
    // INPUT CHECKS
    /// `status` (guide mode): the exit status the command must have (a
    /// number, or `any`); default 0.
    CommandMatches {
        pattern: String,
        #[serde(default)]
        status: Option<StatusRule>,
    },
    HistoryContains {
        pattern: String,
    },

    // EXISTENCE CHECKS
    PathExists {
        path: String,
    },
    PathMissing {
        path: String,
    },

    // TYPE CHECKS
    IsDirectory {
        path: String,
    },
    IsFile {
        path: String,
    },
    IsExecutable {
        path: String,
    },

    // CONTENT CHECKS
    FileContains {
        path: String,
        pattern: String,
    },
    FileNotContains {
        path: String,
        pattern: String,
    },
    FileEmpty {
        path: String,
    },

    // ENVIRONMENT CHECKS
    WorkingDir {
        path: String,
    },
    EnvVar {
        name: String,
        value: String,
    },

    // GAME STATE CHECKS
    FlagIsTrue {
        key: String,
    },
    VarEquals {
        key: String,
        value: i32,
    },
    VarGreaterThan {
        key: String,
        value: i32,
    },
    VarLessThan {
        key: String,
        value: i32,
    },

    // SYSTEM CHECKS (guide mode, design/guide-mode.md section 5.2)
    /// `systemctl is-active`.
    ServiceActive {
        unit: String,
    },
    /// `systemctl is-enabled`.
    ServiceEnabled {
        unit: String,
    },
    PortListening {
        port: u16,
        #[serde(default)]
        proto: Proto,
    },
    /// `status` defaults to 200; the patterns are regexes.
    HttpGet {
        url: String,
        #[serde(default)]
        status: Option<u16>,
        #[serde(default)]
        body_matches: Option<String>,
        #[serde(default)]
        header_matches: Option<String>,
    },
    /// `to`: `self` (an address of this machine) or an address; missing
    /// means anywhere. `{hostname}` in `name` is this machine's name.
    HostResolves {
        name: String,
        #[serde(default)]
        to: Option<String>,
    },
    HostnameMatches {
        pattern: String,
    },
    /// `bash -c <run>` as the student; `expect_status` defaults to 0 and
    /// `timeout` to 2 s.
    Probe {
        run: String,
        #[serde(default)]
        expect_status: Option<i32>,
        #[serde(default)]
        timeout: Option<Seconds>,
    },
    /// The student presses Enter in the guide terminal. Never true on its
    /// own: the guide latches it.
    Confirm {
        prompt: String,
    },
}

/// The exit status a `CommandMatches` wants: one number, or `any` (for a
/// command that is meant to fail, or may be stopped with Ctrl+C).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusRule {
    Code(i32),
    Any,
}

impl StatusRule {
    pub fn allows(self, status: i32) -> bool {
        match self {
            StatusRule::Code(code) => code == status,
            StatusRule::Any => true,
        }
    }
}

impl Serialize for StatusRule {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            StatusRule::Code(code) => s.serialize_i32(*code),
            StatusRule::Any => s.serialize_str("any"),
        }
    }
}

impl<'de> Deserialize<'de> for StatusRule {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Code(i32),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Code(code) => Ok(StatusRule::Code(code)),
            Raw::Text(t) if t.trim() == "any" => Ok(StatusRule::Any),
            Raw::Text(t) => Err(serde::de::Error::custom(format!(
                "bad status {t:?}: use a number or `any`"
            ))),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Condition {
    #[serde(flatten)]
    pub condition_type: ConditionType,
    pub failure_message: Option<String>,
    /// Guide mode: the checklist line for this condition.
    #[serde(default)]
    pub label: Option<String>,
}

impl Condition {
    #[cfg(test)]
    fn get_sandbox_path(path: &str) -> Option<PathBuf> {
        PathPolicy::Construct.resolve(path)
    }

    pub fn check(&self, user_command: &str, state: &GameState) -> ValidationResult {
        self.check_with_cwd(user_command, state, None)
    }

    pub fn check_with_cwd(
        &self,
        user_command: &str,
        state: &GameState,
        cwd_override: Option<&Path>,
    ) -> ValidationResult {
        self.check_in(user_command, state, cwd_override, &PathPolicy::Construct)
    }

    /// Like `check_with_cwd`, with path conditions resolved by `paths`
    /// (`~/Construct` for the game, the course's roots for a guide).
    pub fn check_in(
        &self,
        user_command: &str,
        state: &GameState,
        cwd_override: Option<&Path>,
        paths: &PathPolicy,
    ) -> ValidationResult {
        let resolve = |path: &str| paths.resolve(path);
        let is_valid = match &self.condition_type {
            ConditionType::CommandMatches { pattern, .. } => match Regex::new(pattern) {
                Ok(re) => {
                    if re.is_match(user_command) {
                        true
                    } else {
                        return ValidationResult::SyntaxError;
                    }
                }
                Err(_) => {
                    eprintln!(">> [WARN] Invalid regex pattern in quest YAML: '{pattern}'");
                    return ValidationResult::SyntaxError;
                }
            },
            ConditionType::HistoryContains { pattern } => {
                let histfile = std::env::var("HISTFILE").unwrap_or_else(|_| {
                    std::env::var("HOME")
                        .map(|home| format!("{home}/.bash_history"))
                        .unwrap_or_default()
                });
                if histfile.is_empty() {
                    false
                } else {
                    match (fs::read_to_string(&histfile), Regex::new(pattern)) {
                        (Ok(content), Ok(re)) => re.is_match(&content),
                        (_, Err(_)) => {
                            eprintln!(">> [WARN] Invalid regex in HistoryContains: '{pattern}'");
                            false
                        }
                        _ => false,
                    }
                }
            }
            // --- SANDBOXED CHECKS ---
            ConditionType::PathExists { path } => resolve(path)
                .map(|sandbox_path| sandbox_path.exists())
                .unwrap_or(false),
            ConditionType::PathMissing { path } => resolve(path)
                .map(|sandbox_path| !sandbox_path.exists())
                .unwrap_or(false),
            ConditionType::IsDirectory { path } => resolve(path)
                .map(|sandbox_path| sandbox_path.is_dir())
                .unwrap_or(false),
            ConditionType::IsFile { path } => resolve(path)
                .map(|sandbox_path| sandbox_path.is_file())
                .unwrap_or(false),
            ConditionType::IsExecutable { path } => {
                if let Some(sandbox_path) = resolve(path) {
                    if let Ok(metadata) = fs::metadata(sandbox_path) {
                        #[cfg(unix)]
                        {
                            metadata.permissions().mode() & 0o111 != 0
                        }
                        #[cfg(not(unix))]
                        {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ConditionType::FileContains { path, pattern } => {
                if let Some(sandbox_path) = resolve(path) {
                    if let Ok(content) = fs::read_to_string(sandbox_path) {
                        Regex::new(pattern)
                            .map(|re| re.is_match(&content))
                            .unwrap_or(false)
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            ConditionType::FileNotContains { path, pattern } => {
                if let Some(sandbox_path) = resolve(path) {
                    if let Ok(content) = fs::read_to_string(sandbox_path) {
                        Regex::new(pattern)
                            .map(|re| !re.is_match(&content))
                            .unwrap_or(true)
                    } else {
                        true
                    }
                } else {
                    false
                }
            }
            ConditionType::FileEmpty { path } => resolve(path)
                .and_then(|sandbox_path| fs::metadata(sandbox_path).ok())
                .map(|metadata| metadata.len() == 0)
                .unwrap_or(false),

            // --- ENV CHECKS ---
            ConditionType::WorkingDir { path } => {
                let current = cwd_override
                    .map(|cwd| cwd.to_path_buf())
                    .or_else(|| env::current_dir().ok())
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();

                Regex::new(path)
                    .map(|re| re.is_match(&current))
                    .unwrap_or(false)
            }
            ConditionType::EnvVar { name, value } => {
                env::var(name).map(|v| v == *value).unwrap_or(false)
            }

            // --- STATE CHECKS ---
            ConditionType::FlagIsTrue { key } => state.get_flag(key),
            ConditionType::VarEquals { key, value } => state.get_var(key) == *value,
            ConditionType::VarGreaterThan { key, value } => state.get_var(key) > *value,
            ConditionType::VarLessThan { key, value } => state.get_var(key) < *value,

            // --- SYSTEM CHECKS ---
            ConditionType::ServiceActive { unit } => probe::service_active(unit),
            ConditionType::ServiceEnabled { unit } => probe::service_enabled(unit),
            ConditionType::PortListening { port, proto } => probe::port_listening(*port, *proto),
            ConditionType::HttpGet {
                url,
                status,
                body_matches,
                header_matches,
            } => probe::http_check(
                url,
                *status,
                body_matches.as_deref(),
                header_matches.as_deref(),
            ),
            ConditionType::HostResolves { name, to } => probe::host_resolves(name, to.as_deref()),
            ConditionType::HostnameMatches { pattern } => probe::hostname_matches(pattern),
            ConditionType::Probe {
                run,
                expect_status,
                timeout,
            } => probe::run_probe(
                run,
                expect_status.unwrap_or(0),
                timeout
                    .and_then(Seconds::duration)
                    .unwrap_or(probe::PROBE_TIMEOUT),
            ),
            ConditionType::Confirm { .. } => false,
        };

        if is_valid {
            ValidationResult::Valid
        } else {
            let msg = self
                .failure_message
                .clone()
                .unwrap_or_else(|| "Condition not met.".to_string());
            ValidationResult::LogicError(msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_path_allows_normal_relative_paths() {
        let path = Condition::get_sandbox_path("Memory_Bank/welcome.txt")
            .expect("expected safe relative path");

        assert!(
            path.ends_with(
                Path::new("Construct")
                    .join("Memory_Bank")
                    .join("welcome.txt")
            )
        );
    }

    #[test]
    fn sandbox_path_rejects_parent_directory_traversal() {
        assert_eq!(Condition::get_sandbox_path("../outside.txt"), None);
        assert_eq!(
            Condition::get_sandbox_path("Memory_Bank/../../outside.txt"),
            None
        );
    }

    #[test]
    fn sandbox_path_rejects_absolute_paths() {
        assert_eq!(Condition::get_sandbox_path("/tmp/outside.txt"), None);
    }

    #[test]
    fn sandbox_path_rejects_empty_paths() {
        assert_eq!(Condition::get_sandbox_path(""), None);
        assert_eq!(Condition::get_sandbox_path("   "), None);
    }

    #[test]
    fn invalid_path_conditions_fail_closed() {
        let condition = Condition {
            condition_type: ConditionType::PathMissing {
                path: "../outside.txt".to_string(),
            },
            failure_message: None,
            label: None,
        };

        assert_eq!(
            condition.check("", &GameState::new()),
            ValidationResult::LogicError("Condition not met.".to_string())
        );
    }
}
