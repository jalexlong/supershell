//! Draws the guide's step card (design/guide-mode.md, section 2). Returns
//! lines, so it is the same for the full-screen guide, plain output and tests.

use super::format_event;
use super::session::GuideSession;
use crate::quest::{Condition, ConditionType};
use regex::Regex;
use std::sync::LazyLock;
use textwrap::{Options, fill};

/// A placeholder in a course's text: `<YOUR_IP_ADDRESS>`, capitals,
/// digits and underscores between `<` and `>`.
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[A-Z][A-Z0-9_]*>").expect("placeholder pattern"));

/// `line` painted `base`, with each placeholder in bold yellow so students
/// see what to replace. `base` "0" is the terminal's own color.
fn paint_marked(line: &str, base: &str) -> String {
    let marked = PLACEHOLDER.replace_all(line, |m: &regex::Captures| {
        format!("\x1b[1;33m{}\x1b[0;{base}m", &m[0])
    });
    format!("\x1b[{base}m{marked}\x1b[0m")
}

/// Widest the card grows, however wide the terminal.
const MAX_WIDTH: usize = 80;

pub struct CardOptions<'a> {
    /// Terminal columns.
    pub width: usize,
    pub color: bool,
    /// For showing `~` instead of the home folder.
    pub home: Option<&'a str>,
    /// Show the key help line (full-screen guide only).
    pub keys: bool,
    /// Show the last step's success message at the top (plain output prints
    /// every success message itself).
    pub success: bool,
}

/// A card in three parts: the header stays at the top of the window and the
/// footer (last command, keys) at the bottom; the body between them scrolls
/// when the window is too short for it.
pub struct Card {
    pub head: Vec<String>,
    pub body: Vec<String>,
    pub foot: Vec<String>,
}

/// The card for step `view` as one list of lines (plain output, tests).
pub fn card_lines(s: &GuideSession, view: usize, opts: &CardOptions) -> Vec<String> {
    let card = card_parts(s, view, opts);
    [card.head, card.body, card.foot].concat()
}

/// The lines that fit a window `rows` tall, with the body scrolled down by
/// `scroll` lines. Returns them and the scroll actually used (clamped, so a
/// caller can keep it). When the body doesn't fit, one line says how much is
/// above and below and which keys scroll.
pub fn fit_card(card: &Card, rows: usize, scroll: usize, color: bool) -> (Vec<String>, usize) {
    let fixed = card.head.len() + card.foot.len();
    if card.body.len() + fixed <= rows {
        return ([&card.head[..], &card.body, &card.foot].concat(), 0);
    }
    // Room for at least two body lines and the "more" line; in a smaller
    // window, show the top of the card and cut the rest.
    if rows < fixed + 3 {
        let mut all = [&card.head[..], &card.body, &card.foot].concat();
        all.truncate(rows);
        return (all, 0);
    }
    let window = rows - fixed - 1;
    let scroll = scroll.min(card.body.len() - window);
    let above = scroll;
    let below = card.body.len() - window - scroll;
    let mut parts = Vec::new();
    if above > 0 {
        parts.push(format!("↑ {above} more above"));
    }
    if below > 0 {
        parts.push(format!("↓ {below} more below"));
    }
    let more = format!("  {}   [↑/↓] scroll", parts.join(" · "));
    let more = if color {
        format!("\x1b[1;33m{more}\x1b[0m")
    } else {
        more
    };
    let mut lines = card.head.clone();
    lines.extend_from_slice(&card.body[scroll..scroll + window]);
    lines.push(more);
    lines.extend_from_slice(&card.foot);
    (lines, scroll)
}

/// The card for step `view`; `view >= step_count()` is the "all done" card.
pub fn card_parts(s: &GuideSession, view: usize, opts: &CardOptions) -> Card {
    let width = opts.width.clamp(30, MAX_WIDTH);
    let text_width = width - 4;
    let paint = |code: &str, text: &str| {
        if opts.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    };
    let wrap = |text: &str| -> Vec<String> {
        let o = Options::new(text_width)
            .initial_indent("  ")
            .subsequent_indent("  ");
        fill(text.trim(), o).lines().map(str::to_string).collect()
    };
    let rule = paint("90", &format!("  {}", "─".repeat(width - 4)));

    let mut lines = Vec::new();
    let total = s.step_count();
    let done = view >= total;

    // Header: course title on the left, where we are on the right.
    let title = s.course().title.to_uppercase();
    let place = if done {
        "complete".to_string()
    } else {
        format!("{} · step {} of {}", s.quest(view).title, view + 1, total)
    };
    let gap = width
        .saturating_sub(4 + title.chars().count() + place.chars().count())
        .max(2);
    lines.push(format!(
        "  {}{}{}",
        paint("1;36", &title),
        " ".repeat(gap),
        paint("90", &place)
    ));
    lines.push(rule.clone());
    let head = std::mem::take(&mut lines);

    if opts.success
        && view == s.current()
        && let Some(msg) = &s.last_success
    {
        for line in wrap(&format!("✓ {msg}")) {
            lines.push(paint("32", &line));
        }
        lines.push(String::new());
    }

    if view == s.current()
        && let Some(why) = &s.rewound
    {
        for line in wrap(&format!("↺ {why}")) {
            lines.push(paint("1;33", &line));
        }
        lines.push(String::new());
    }

    if done {
        lines.push(paint("1", "  Guide complete. Every step is done."));
    } else {
        if view < s.current() {
            lines.push(paint("90", "  (an earlier step: press → to come back)"));
            lines.push(String::new());
        }
        if s.starts_chapter(view) {
            let chapter = s.chapter(view);
            lines.push(paint("1;35", &format!("  {}", chapter.title)));
            if !chapter.intro.trim().is_empty() {
                lines.extend(wrap(&chapter.intro));
            }
            lines.push(String::new());
        }

        let task = s.task(view);
        lines.push(paint("1", &format!("  {}", task.objective)));
        if !task.description.trim().is_empty() {
            lines.extend(
                wrap(&task.description)
                    .into_iter()
                    .map(|l| if opts.color { paint_marked(&l, "0") } else { l }),
            );
        }

        if s.command_visible(view)
            && let Some(command) = &task.command
        {
            lines.push(String::new());
            let (rows, wrapped) = command_box(command, width);
            lines.extend(rows.into_iter().map(|l| {
                if opts.color {
                    paint_marked(&l, "36")
                } else {
                    l
                }
            }));
            if wrapped {
                for line in wrap("(Indented rows continue the line above: type them as one line.)")
                {
                    lines.push(paint("90", &line));
                }
            }
        } else if task.command.is_some() && view == s.current() {
            lines.push(paint("90", "  (press h to see the command)"));
        }

        if s.hint_visible(view) {
            lines.push(String::new());
            for line in wrap(&format!("Hint: {}", task.hint)) {
                lines.push(paint("33", &line));
            }
        }

        lines.push(String::new());
        for (i, condition) in task.conditions.iter().enumerate() {
            let label = condition_label(condition);
            if s.condition_met(view, i) {
                lines.push(format!("  {} {label}", paint("32", "✓")));
            } else if matches!(condition.condition_type, ConditionType::Confirm { .. })
                && view == s.current()
            {
                lines.push(format!(
                    "  {} {label}  {}",
                    paint("90", "✗"),
                    paint("1;33", "(press Enter)")
                ));
            } else {
                lines.push(format!("  {} {}", paint("90", "✗"), label));
            }
        }

        if view == s.current() {
            let said: Vec<String> = s.coach.iter().cloned().chain(s.state_coach()).collect();
            if !said.is_empty() {
                lines.push(String::new());
            }
            for coach in said {
                for line in wrap(&format!("▸ {coach}")) {
                    lines.push(paint("33", &line));
                }
            }
        }
    }

    let body = std::mem::take(&mut lines);
    lines.push(rule);
    if let Some(ev) = &s.last_command {
        lines.push(format_event(ev, "last", opts.home, opts.color));
    }
    if opts.keys {
        let keys = if done {
            "  [←] look back   [q] quit (progress is saved)"
        } else if s.awaiting_confirm() {
            "  [Enter] confirm   [h] hint   [←/→] earlier steps   [q] quit (progress is saved)"
        } else {
            "  [h] hint   [←/→] earlier steps   [q] quit (progress is saved)"
        };
        lines.push(paint("90", keys));
    }
    Card {
        head,
        body,
        foot: lines,
    }
}

/// How far a wrapped command line's continuation rows are indented, so
/// they read as part of the line above, not as a command of their own.
const CONTINUATION: &str = "    ";

/// The command in a box that fits `width` columns: long lines wrap at spaces
/// (a word longer than the box is split), and the rows after the first are
/// indented. Also says whether any line wrapped.
fn command_box(command: &str, width: usize) -> (Vec<String>, bool) {
    let max_text = width.saturating_sub(8).max(10); // "    │ " … " │"
    let mut wrapped = false;
    let rows: Vec<String> = command
        .trim()
        .lines()
        .flat_map(|line| {
            // Break only at spaces: a break inside a path would read as a space.
            let o = Options::new(max_text)
                .break_words(true)
                .word_separator(textwrap::WordSeparator::AsciiSpace)
                .subsequent_indent(CONTINUATION);
            let rows: Vec<String> = textwrap::wrap(line, o)
                .into_iter()
                .map(|r| r.into_owned())
                .collect();
            wrapped |= rows.len() > 1;
            rows
        })
        .collect();
    let inner = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0) + 2;
    let mut out = vec![format!("    ┌{}┐", "─".repeat(inner))];
    for row in rows {
        let pad = inner - 1 - row.chars().count();
        out.push(format!("    │ {row}{}│", " ".repeat(pad)));
    }
    out.push(format!("    └{}┘", "─".repeat(inner)));
    (out, wrapped)
}

/// The checklist text: the condition's `label`, or one made from it.
pub fn condition_label(condition: &Condition) -> String {
    if let Some(label) = &condition.label {
        return label.clone();
    }
    match &condition.condition_type {
        ConditionType::CommandMatches { pattern, .. } => {
            format!("ran a command matching {pattern}")
        }
        ConditionType::HistoryContains { pattern } => format!("history has {pattern}"),
        ConditionType::PathExists { path } => format!("{path} exists"),
        ConditionType::PathMissing { path } => format!("{path} is gone"),
        ConditionType::IsDirectory { path } => format!("{path} is a folder"),
        ConditionType::IsFile { path } => format!("{path} is a file"),
        ConditionType::IsExecutable { path } => format!("{path} can be run"),
        ConditionType::FileContains { path, pattern } => format!("{path} has {pattern}"),
        ConditionType::FileNotContains { path, pattern } => format!("{path} has no {pattern}"),
        ConditionType::FileEmpty { path } => format!("{path} is empty"),
        ConditionType::WorkingDir { path } => format!("you are in {path}"),
        ConditionType::EnvVar { name, value } => format!("${name} is {value}"),
        ConditionType::FlagIsTrue { key } => format!("{key} is set"),
        ConditionType::VarEquals { key, value } => format!("{key} is {value}"),
        ConditionType::VarGreaterThan { key, value } => format!("{key} is over {value}"),
        ConditionType::VarLessThan { key, value } => format!("{key} is under {value}"),
        ConditionType::ServiceActive { unit } => format!("{unit} is running"),
        ConditionType::ServiceEnabled { unit } => format!("{unit} starts at boot"),
        ConditionType::PortListening { port, proto } => {
            format!("something listens on {proto} port {port}")
        }
        ConditionType::HttpGet { url, status, .. } => match status {
            Some(s) if *s != 200 => format!("{url} answers {s}"),
            _ => format!("{url} answers"),
        },
        ConditionType::HostResolves { name, to } => match to.as_deref() {
            None => format!("{name} has an address"),
            Some("self") => format!("{name} points to this machine"),
            Some(addr) => format!("{name} points to {addr}"),
        },
        ConditionType::HostnameMatches { pattern } => format!("the hostname matches {pattern}"),
        ConditionType::Probe {
            run, expect_status, ..
        } => match expect_status.unwrap_or(0) {
            0 => format!("`{run}` succeeds"),
            n => format!("`{run}` exits with {n}"),
        },
        ConditionType::Confirm { prompt } => prompt.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::events::CommandEvent;

    const COURSE: &str = r#"
title: Unit 3
mode: guide
quests:
  - id: q
    title: "Part 1: Your Pi's ID"
    chapters:
      - title: "Addresses"
        intro: "Every machine on a network has an address."
        tasks:
          - objective: "Find your address"
            description: "ip shows the addresses of this Pi."
            command: "ip -4 addr"
            hint: "Two letters, then -4, then addr."
            conditions:
              - type: CommandMatches
                pattern: '^ip (-4 )?a'
                label: "ran ip -4 addr"
            coach:
              - when: { type: CommandMatches, pattern: '^ifconfig' }
                say: "ifconfig is the old tool. Try ip."
          - objective: "Find it again"
            description: d
            command: "ip a"
            success_msg: "Twice."
            conditions:
              - type: CommandMatches
                pattern: '^ip a$'
"#;

    fn session() -> GuideSession {
        GuideSession::new(serde_yml::from_str(COURSE).unwrap(), "u3", None)
    }

    fn plain(s: &GuideSession, view: usize) -> String {
        let opts = CardOptions {
            width: 80,
            color: false,
            home: None,
            keys: true,
            success: true,
        };
        card_lines(s, view, &opts).join("\n")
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

    #[test]
    fn first_step_shows_chapter_objective_command_and_checklist() {
        let card = plain(&session(), 0);
        assert!(card.contains("UNIT 3"));
        assert!(card.contains("Part 1: Your Pi's ID · step 1 of 2"));
        assert!(card.contains("Addresses"));
        assert!(card.contains("Every machine on a network has an address."));
        assert!(card.contains("Find your address"));
        assert!(card.contains("│ ip -4 addr │"));
        assert!(card.contains("✗ ran ip -4 addr"));
        assert!(!card.contains("Hint:"));
    }

    #[test]
    fn coach_and_hint_appear_on_the_card() {
        let mut s = session();
        s.on_command(&ev("ifconfig", 127));
        s.hint_open = true;
        let card = plain(&s, 0);
        assert!(card.contains("▸ ifconfig is the old tool. Try ip."));
        assert!(card.contains("Hint: Two letters, then -4, then addr."));
        assert!(card.contains("last  /  $ ifconfig   ✗ 127"));
    }

    #[test]
    fn a_repeated_command_word_is_hidden_until_h() {
        let mut s = session();
        s.on_command(&ev("ip -4 addr", 0));
        let card = plain(&s, 1);
        assert!(!card.contains("│ ip a │"));
        assert!(card.contains("(press h to see the command)"));
    }

    #[test]
    fn earlier_steps_show_ticked_and_say_so() {
        let mut s = session();
        s.on_command(&ev("ip -4 addr", 0));
        let card = plain(&s, 0);
        assert!(card.contains("(an earlier step: press → to come back)"));
        assert!(card.contains("✓ ran ip -4 addr"));
    }

    #[test]
    fn the_last_step_leads_to_the_complete_card() {
        let mut s = session();
        s.on_command(&ev("ip -4 addr", 0));
        s.on_command(&ev("ip a", 0));
        assert!(s.is_finished());
        let card = plain(&s, s.current());
        assert!(card.contains("complete"));
        assert!(card.contains("✓ Twice."));
        assert!(card.contains("Guide complete. Every step is done."));
        assert!(card.contains("[←] look back"));
    }

    #[test]
    fn system_checks_get_readable_labels_and_confirm_asks_for_enter() {
        let yaml = r#"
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
            conditions:
              - type: ServiceActive
                unit: nginx
              - type: PortListening
                port: 53
                proto: udp
              - type: HttpGet
                url: "http://localhost/"
              - type: HostResolves
                name: "pi-07.local"
                to: self
              - type: Probe
                run: "grep -q pi /etc/hosts"
              - type: Confirm
                prompt: "I see two addresses"
"#;
        let s = GuideSession::new(serde_yml::from_str(yaml).unwrap(), "t", None);
        let card = plain(&s, 0);
        for expected in [
            "✗ nginx is running",
            "✗ something listens on UDP port 53",
            "✗ http://localhost/ answers",
            "✗ pi-07.local points to this machine",
            "✗ `grep -q pi /etc/hosts` succeeds",
            "✗ I see two addresses  (press Enter)",
            "[Enter] confirm",
        ] {
            assert!(card.contains(expected), "missing {expected:?} in:\n{card}");
        }
    }

    fn numbered(head: usize, body: usize, foot: usize) -> Card {
        let n = |p: &str, k: usize| (0..k).map(|i| format!("{p}{i}")).collect();
        Card {
            head: n("h", head),
            body: n("b", body),
            foot: n("f", foot),
        }
    }

    #[test]
    fn a_card_that_fits_is_shown_whole() {
        let card = numbered(2, 5, 2);
        let (lines, scroll) = fit_card(&card, 24, 3, false);
        assert_eq!(lines.len(), 9);
        assert_eq!(scroll, 0);
        assert!(!lines.iter().any(|l| l.contains("more")));
    }

    #[test]
    fn a_short_window_keeps_header_and_footer_and_scrolls_the_body() {
        let card = numbered(2, 20, 2);
        // 10 rows: 2 header, 5 body, 1 "more" line, 2 footer.
        let (lines, scroll) = fit_card(&card, 10, 0, false);
        assert_eq!(lines.len(), 10);
        assert_eq!(&lines[..3], ["h0", "h1", "b0"]);
        assert_eq!(lines[6], "b4");
        assert_eq!(lines[7], "  ↓ 15 more below   [↑/↓] scroll");
        assert_eq!(&lines[8..], ["f0", "f1"]);
        assert_eq!(scroll, 0);

        let (lines, scroll) = fit_card(&card, 10, 6, false);
        assert_eq!(scroll, 6);
        assert_eq!(lines[2], "b6");
        assert_eq!(lines[7], "  ↑ 6 more above · ↓ 9 more below   [↑/↓] scroll");
    }

    #[test]
    fn scrolling_stops_at_the_end_of_the_body() {
        let card = numbered(2, 20, 2);
        let (lines, scroll) = fit_card(&card, 10, usize::MAX, false);
        assert_eq!(scroll, 15);
        assert_eq!(lines[6], "b19", "the last body line shows: {lines:#?}");
        assert_eq!(lines[7], "  ↑ 15 more above   [↑/↓] scroll");
    }

    #[test]
    fn a_tiny_window_shows_the_top_of_the_card() {
        let card = numbered(2, 20, 2);
        let (lines, scroll) = fit_card(&card, 5, 4, false);
        assert_eq!(lines, ["h0", "h1", "b0", "b1", "b2"]);
        assert_eq!(scroll, 0);
    }

    #[test]
    fn the_checklist_is_in_the_body_and_the_keys_in_the_footer() {
        let card = card_parts(
            &session(),
            0,
            &CardOptions {
                width: 80,
                color: false,
                home: None,
                keys: true,
                success: true,
            },
        );
        assert!(card.head[0].contains("UNIT 3"));
        assert!(card.body.iter().any(|l| l.contains("✗ ran ip -4 addr")));
        assert!(card.foot.last().unwrap().contains("[q] quit"));
    }

    #[test]
    fn a_coach_line_with_numbered_steps_keeps_each_on_its_own_indented_line() {
        let mut s = session();
        s.coach = Some("Fix it in your editor:\n1. Open the card\n2. Delete the line".into());
        let card = plain(&s, 0);
        assert!(
            card.contains("  ▸ Fix it in your editor:\n  1. Open the card\n  2. Delete the line"),
            "{card}"
        );
    }

    #[test]
    fn going_back_says_why_at_the_top_of_the_step() {
        let mut s = session();
        s.rewound = Some("Back to this step: \"ran ip -4 addr\" stopped ticking.".into());
        let card = plain(&s, 0);
        assert!(card.contains("↺ Back to this step: \"ran ip -4 addr\" stopped ticking."));
        assert!(!plain(&s, 1).contains("↺"), "only on the current step");
    }

    #[test]
    fn placeholders_are_bold_yellow_and_the_rest_keeps_its_color() {
        assert_eq!(
            paint_marked("│ host <NEIGHBOR_HOSTNAME> │", "36"),
            "\x1b[36m│ host \x1b[1;33m<NEIGHBOR_HOSTNAME>\x1b[0;36m │\x1b[0m"
        );
        // Shell redirection and lowercase words are not placeholders.
        assert_eq!(paint_marked("a > b <x>", "0"), "\x1b[0ma > b <x>\x1b[0m");
    }

    #[test]
    fn command_box_fits_its_text() {
        assert_eq!(
            command_box("ls", 80),
            (
                vec![
                    "    ┌────┐".to_string(),
                    "    │ ls │".to_string(),
                    "    └────┘".to_string()
                ],
                false
            )
        );
    }

    #[test]
    fn command_box_wraps_to_the_card_width() {
        let long = "cut -d' ' -f1 /var/log/nginx/access.log | sort | uniq -c | sort -rn | head";
        let (boxed, wrapped) = command_box(long, 40);
        assert!(wrapped);
        assert!(boxed.len() > 3, "wrapped onto several rows: {boxed:#?}");
        assert!(boxed.iter().all(|l| l.chars().count() <= 40), "{boxed:#?}");
        let text: Vec<String> = boxed[1..boxed.len() - 1]
            .iter()
            .map(|l| {
                l.trim_start_matches("    │ ")
                    .trim_end_matches('│')
                    .trim()
                    .to_string()
            })
            .collect();
        assert_eq!(text.join(" "), long);
    }

    #[test]
    fn a_wrapped_line_indents_its_continuation_and_says_so() {
        let command = "ip neigh\necho \"neighbor: <NEIGHBOR_HOSTNAME> <NEIGHBOR_IP_ADDRESS> <NEIGHBOR_MAC_ADDRESS>\" >> ~/unit3/id-card.txt";
        let (boxed, wrapped) = command_box(command, 60);
        assert!(wrapped);
        let rows: Vec<&str> = boxed[1..boxed.len() - 1]
            .iter()
            .map(|l| l.trim_start_matches("    │ "))
            .collect();
        assert!(rows[0].starts_with("ip neigh"), "{rows:#?}");
        assert!(
            rows[1].starts_with("echo "),
            "a new line is not indented: {rows:#?}"
        );
        assert!(rows[2].starts_with("    <"), "a continuation is: {rows:#?}");

        let (_, short) = command_box("ip neigh\nhost apt.lab", 60);
        assert!(!short, "nothing wrapped");
    }
}
