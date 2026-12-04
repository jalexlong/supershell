//! Rules for guide courses (design/guide-mode.md, section 6). `supershell
//! guide` refuses a course with problems; `--validate` lists them.

use crate::construct::{PathPolicy, expand_guide_path};
use crate::quest::{Condition, ConditionType, Course};
use regex::Regex;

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
                for condition in &task.conditions {
                    if let Some(p) = condition_problem(condition, &paths) {
                        problems.push(format!("{}: {p}", at(t)));
                    }
                }
                for coach in &task.coach {
                    if !matches!(
                        coach.when.condition_type,
                        ConditionType::CommandMatches { .. }
                    ) {
                        problems.push(format!(
                            "{}: a coach `when` must be a CommandMatches condition",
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
        _ => None,
    }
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
            "coach `when` must be a CommandMatches",
            "task 2: needs at least one condition",
        ] {
            assert!(all.contains(expected), "missing {expected:?} in:\n{all}");
        }
    }
}
