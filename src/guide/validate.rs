//! Rules for guide courses (design/guide-mode.md, section 6). `supershell
//! guide` refuses a course with problems; `--validate` lists them.

use crate::construct::{PathPolicy, expand_guide_path};
use crate::probe::{self, PROBE_MAX_SECS};
use crate::quest::{Condition, ConditionType, Course};
use regex::Regex;

/// The shortest and longest `poll` a step may set, in seconds.
const POLL_RANGE: (f64, f64) = (0.2, 60.0);

/// Everything wrong with a guide course, one line each. Empty means good.
pub fn guide_problems(course: &Course) -> Vec<String> {
    let mut problems = Vec::new();

    for root in &course.roots {
        if expand_guide_path(root).is_none() {
            problems.push(format!(
                "roots: \"{root}\" must start with ~/ or /, and must not contain .."
            ));
        }
    }
    let paths = PathPolicy::from_roots(&course.roots);

    let mut steps = 0;
    for quest in &course.quests {
        for chapter in &quest.chapters {
            let at =
                |task: usize| format!("{} > {} > task {}", quest.title, chapter.title, task + 1);
            if !chapter.setup_actions.is_empty() {
                problems.push(format!(
                    "{} > {}: guide courses can't have setup_actions",
                    quest.title, chapter.title
                ));
            }
            for (t, task) in chapter.tasks.iter().enumerate() {
                steps += 1;
                if task.conditions.is_empty() {
                    problems.push(format!("{}: needs at least one condition", at(t)));
                }
                if !task.rewards.is_empty() {
                    problems.push(format!("{}: guide courses have no rewards", at(t)));
                }
                if let Some(poll) = task.poll
                    && !(POLL_RANGE.0..=POLL_RANGE.1).contains(&poll.0)
                {
                    problems.push(format!(
                        "{}: poll must be between {} and {} seconds",
                        at(t),
                        POLL_RANGE.0,
                        POLL_RANGE.1
                    ));
                }
                for condition in &task.conditions {
                    if let Some(p) = condition_problem(condition, &paths) {
                        problems.push(format!("{}: {p}", at(t)));
                    }
                }
                if task.group.as_deref().is_some_and(|g| g.trim().is_empty()) {
                    problems.push(format!("{}: group needs a name", at(t)));
                }
                for coach in &task.coach {
                    if matches!(
                        coach.when.condition_type,
                        ConditionType::HistoryContains { .. } | ConditionType::Confirm { .. }
                    ) {
                        problems.push(format!(
                            "{}: a coach `when` must be a CommandMatches, file or system condition",
                            at(t)
                        ));
                    } else if let Some(p) = condition_problem(&coach.when, &paths) {
                        problems.push(format!("{}: coach: {p}", at(t)));
                    }
                }
            }
        }
    }
    if steps == 0 {
        problems.push("the course has no tasks".to_string());
    }
    problems
}

fn condition_problem(condition: &Condition, paths: &PathPolicy) -> Option<String> {
    use ConditionType::*;
    let bad_regex = |pattern: &str| {
        Regex::new(pattern)
            .err()
            .map(|e| format!("bad pattern {pattern:?}: {e}"))
    };
    let outside = |path: &str| {
        paths.resolve(path).is_none().then(|| {
            format!(
                "path \"{path}\" must start with ~/ or / and be under one of the course's roots"
            )
        })
    };
    match &condition.condition_type {
        HistoryContains { .. } => Some(
            "HistoryContains isn't used in guide courses: CommandMatches sees every command"
                .to_string(),
        ),
        CommandMatches { pattern, .. } => bad_regex(pattern),
        FileContains { path, pattern } | FileNotContains { path, pattern } => {
            outside(path).or_else(|| bad_regex(pattern))
        }
        PathExists { path }
        | PathMissing { path }
        | IsDirectory { path }
        | IsFile { path }
        | IsExecutable { path }
        | FileEmpty { path } => outside(path),
        WorkingDir { path } => bad_regex(path),
        ServiceActive { unit } | ServiceEnabled { unit } => {
            (!probe::valid_unit(unit)).then(|| format!("bad unit name {unit:?}"))
        }
        PortListening { port, .. } => (*port == 0).then(|| "port 0 is not a port".to_string()),
        HttpGet {
            url,
            status,
            body_matches,
            header_matches,
        } => {
            if probe::parse_http_url(url).is_none() {
                Some(format!(
                    "bad url {url:?}: use http://host[:port]/path (https isn't supported)"
                ))
            } else if let Some(s) = status
                && !(100..=599).contains(s)
            {
                Some(format!("status {s} is not an HTTP status"))
            } else {
                body_matches
                    .as_deref()
                    .and_then(bad_regex)
                    .or_else(|| header_matches.as_deref().and_then(bad_regex))
            }
        }
        HostResolves { name, to } => {
            if name.trim().is_empty() {
                Some("HostResolves needs a name".to_string())
            } else if probe::resolve_target(to.as_deref()).is_none() {
                Some(format!(
                    "to: {:?} must be `self` or an address",
                    to.as_deref().unwrap_or_default()
                ))
            } else {
                None
            }
        }
        HostnameMatches { pattern } => bad_regex(pattern),
        Probe { run, timeout, .. } => {
            if run.trim().is_empty() {
                Some("Probe needs a command to run".to_string())
            } else if let Some(t) = timeout
                && !(t.0 > 0.0 && t.0 <= PROBE_MAX_SECS)
            {
                Some(format!(
                    "Probe timeout must be more than 0 and at most {PROBE_MAX_SECS} seconds"
                ))
            } else {
                None
            }
        }
        Confirm { prompt } => prompt
            .trim()
            .is_empty()
            .then(|| "Confirm needs a prompt".to_string()),
        EnvVar { .. }
        | FlagIsTrue { .. }
        | VarEquals { .. }
        | VarGreaterThan { .. }
        | VarLessThan { .. } => None,
    }
}

/// Things in a guide course worth a second look that don't stop it running
/// (design/guide-mode.md, section 9): probes that change the system. A probe
/// runs every second or so, as the student, for as long as its step is open.
pub fn guide_warnings(course: &Course) -> Vec<String> {
    let risky = Regex::new(r"(^|[\s;&|(])(sudo|rm)(\s|$)|>").expect("valid regex");
    let mut warnings = Vec::new();
    for quest in &course.quests {
        for chapter in &quest.chapters {
            for (t, task) in chapter.tasks.iter().enumerate() {
                if task.group.is_some()
                    && task
                        .conditions
                        .iter()
                        .all(crate::guide::session::is_latched_condition)
                {
                    warnings.push(format!(
                        "{} > {} > task {}: it's in a group, but only commands complete \
                         it, so nothing about it can be checked again later",
                        quest.title,
                        chapter.title,
                        t + 1
                    ));
                }
                let whens = task.coach.iter().map(|c| &c.when);
                for condition in task.conditions.iter().chain(whens) {
                    if let ConditionType::Probe { run, .. } = &condition.condition_type
                        && risky.is_match(run)
                    {
                        warnings.push(format!(
                            "{} > {} > task {}: probe `{run}` looks like it changes \
                             things (sudo, rm or >); probes run again and again, so \
                             they should only look",
                            quest.title,
                            chapter.title,
                            t + 1
                        ));
                    }
                }
            }
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(yaml: &str) -> Vec<String> {
        guide_problems(&serde_yml::from_str(yaml).expect("parses"))
    }

    #[test]
    fn a_good_course_has_no_problems() {
        let p = problems(
            r#"
title: T
mode: guide
roots: ["~/unit3", "/etc/hosts"]
quests:
  - id: q
    title: Q
    chapters:
      - title: C
        tasks:
          - objective: o
            description: d
            conditions:
              - type: FileContains
                path: "~/unit3/id-card.txt"
                pattern: '^ip: '
              - type: CommandMatches
                pattern: '^ip a'
            coach:
              - when: { type: CommandMatches, pattern: '^ifconfig' }
                say: s
"#,
        );
        assert_eq!(p, Vec::<String>::new());
    }

    const SYSTEM_CHECKS: &str = r#"
title: T
mode: guide
quests:
  - id: q
    title: Q
    chapters:
      - title: C
        tasks:
          - objective: o
            description: d
            poll: "{poll}"
            conditions:
              - type: ServiceActive
                unit: "{unit}"
              - type: PortListening
                port: {port}
              - type: HttpGet
                url: "{url}"
                body_matches: "{body}"
              - type: HostResolves
                name: "pi-07.local"
                to: "{to}"
              - type: HostnameMatches
                pattern: '^pi-\d+$'
              - type: Probe
                run: "{run}"
                timeout: {timeout}
              - type: Confirm
                prompt: "{prompt}"
"#;

    fn system_checks(changes: &[(&str, &str)]) -> String {
        let mut yaml = SYSTEM_CHECKS.to_string();
        let defaults = [
            ("poll", "2s"),
            ("unit", "nginx.service"),
            ("port", "8080"),
            ("url", "http://localhost:8080/"),
            ("body", "hello"),
            ("to", "self"),
            ("run", "grep -q pi /etc/hosts"),
            ("timeout", "2"),
            ("prompt", "I read it"),
        ];
        for (key, default) in defaults {
            let value = changes
                .iter()
                .find(|(k, _)| *k == key)
                .map_or(default, |(_, v)| v);
            yaml = yaml.replace(&format!("{{{key}}}"), value);
        }
        yaml
    }

    #[test]
    fn good_system_checks_have_no_problems() {
        let yaml = system_checks(&[]);
        assert_eq!(problems(&yaml), Vec::<String>::new());
        let course = serde_yml::from_str(&yaml).unwrap();
        assert_eq!(guide_warnings(&course), Vec::<String>::new());
    }

    #[test]
    fn finds_bad_system_checks() {
        for (change, expected) in [
            (("unit", "--all"), "bad unit name \"--all\""),
            (("port", "0"), "port 0 is not a port"),
            (("url", "https://localhost/"), "https isn't supported"),
            (("body", "("), "bad pattern \"(\""),
            (
                ("to", "there"),
                "to: \"there\" must be `self` or an address",
            ),
            (("run", " "), "Probe needs a command"),
            (("timeout", "45"), "Probe timeout must be"),
            (("prompt", ""), "Confirm needs a prompt"),
            (("poll", "100ms"), "poll must be between"),
        ] {
            let all = problems(&system_checks(&[change])).join("\n");
            assert!(
                all.contains(expected),
                "{change:?}: missing {expected:?} in:\n{all}"
            );
        }
    }

    #[test]
    fn warns_about_probes_that_change_things() {
        for run in ["sudo systemctl restart nginx", "rm -f ~/x", "echo hi > ~/x"] {
            let course = serde_yml::from_str(&system_checks(&[("run", run)])).unwrap();
            assert_eq!(guide_warnings(&course).len(), 1, "{run}");
        }
        for run in [
            "grep -q x /etc/hosts",
            "systemctl is-active sshd",
            "pgrep -x rmd",
        ] {
            let course = serde_yml::from_str(&system_checks(&[("run", run)])).unwrap();
            assert_eq!(guide_warnings(&course), Vec::<String>::new(), "{run}");
        }
    }

    #[test]
    fn finds_every_kind_of_problem() {
        let p = problems(
            r#"
title: T
mode: guide
roots: ["unit3", "~/a/../b"]
quests:
  - id: q
    title: Q
    chapters:
      - title: C
        setup_actions:
          - type: ResetWorld
        tasks:
          - objective: o
            description: d
            conditions:
              - type: IsFile
                path: "/etc/shadow"
              - type: HistoryContains
                pattern: x
              - type: CommandMatches
                pattern: '('
            rewards:
              - type: SetFlag
                key: k
                value: true
            coach:
              - when: { type: Confirm, prompt: p }
                say: s
              - when: { type: PathExists, path: "/tmp" }
                say: s
          - objective: empty
            description: d
            conditions: []
"#,
        );
        let all = p.join("\n");
        for expected in [
            "roots: \"unit3\"",
            "roots: \"~/a/../b\"",
            "can't have setup_actions",
            "path \"/etc/shadow\"",
            "HistoryContains isn't used",
            "bad pattern \"(\"",
            "no rewards",
            "coach `when` must be a CommandMatches, file or system condition",
            "coach: path \"/tmp\"",
            "task 2: needs at least one condition",
        ] {
            assert!(all.contains(expected), "missing {expected:?} in:\n{all}");
        }
    }
}
