# Guide Mode: Design Document

Draft, 2026-12-03. Status: G1 built 2026-12-04 (hook, `attach`, event log); G2
built 2026-12-04 (guide courses, step card, save, validation; see 6.1); G3 built
2026-12-04 (system checks, polling, `Confirm`; see 6.2); G4 built 2026-12-04
(URL loading, arm64 binary from CI; see 6.3); G5 in progress (see 6.4): guide
courses for lab Units 1 to 11 are written (offline-lab-infra) and pass replays
(`course-replay.md`); Unit 1 has run on a real Pi.

Guide mode turns Supershell into a step-by-step lab guide. A student keeps one
terminal open for the guide; it shows the current step, the command to try, and a
live checklist that ticks itself off as the student's real machine changes. The
student works in their normal terminal. They stop flipping between a printed
handout and the Pi.

Related documents:
- `design/GDD.md`: the game (the story mode this sits beside)
- `design/architecture.md`: the current runtime
- `offline-lab-infra/lessons/roadmap.md`: the lab units guide mode is built for

---

## 1. Scope

Supershell has two modes on one engine:

| | Game mode (today) | Guide mode (this document) |
|---|---|---|
| Purpose | Learn the shell through a story, in the same genre as browser games like Terminus, but on a real shell | Walk a student through a real lab on a real machine |
| World | `~/Construct`, built and reset by setup actions | The student's real system: `~/unit3`, `/etc/hosts`, nginx, the network |
| Names commands? | Never (GDD core rule) | Yes, then fades them out (section 7) |
| Completes a task when | The right command runs in the right context | The machine reaches the right state, with commands as coaching |
| Screen | The work shell itself | A dedicated guide terminal |

Game mode keeps working unchanged. Guide mode is additive: new CLI entry points,
new optional YAML fields, new condition types. The command hook (section 4) is built
for guide mode first; moving game mode onto it is a later, separate decision.

### Goals

1. A student never needs the handout open to know what to type next.
2. Steps complete on what is **true on the machine** (nginx is active, port 8080
   answers), not only on exact keystrokes.
3. Supershell sees **every** command typed in a hooked terminal, including pipelines,
   `sudo`, builtins and `&&` chains.
4. Works on the offline lab: arm64 Parrot Pis, no internet, distributed from `apt.lab`.
5. Never breaks or slows the student's shell. If Supershell is missing, crashed or
   out of date, the terminal behaves exactly as normal.

### Non-goals

- Replacing the `check-unitN` scripts. They stay the gate before the arena.
- Replacing the handout. Concepts, diagrams and reflection prompts stay in the doc.
- Seeing everything on the machine (GUI actions, other users, child processes).
  State checks cover what the command hook can't see (section 5.4).
- Root. The guide runs as the student and never asks for a password.

---

## 2. Student experience

The handout says: open two terminals. In the first:

```bash
supershell guide unit3.yaml
```

That terminal becomes the guide. In the second, the student works as normal, after
one line that connects it:

```bash
supershell attach
```

(After the golden-image rebuild, every new terminal can connect by itself; see 4.3.)

The guide terminal, full screen:

```
 UNIT 3 · WHO'S OUT THERE?                     Part 2: Names     step 4 of 11
────────────────────────────────────────────────────────────────────────────────
 Give your Pi a real name

 Every Pi in the room is called "parrot". When everyone meets in the arena,
 that's ten machines answering to one name. Pick <zone>-<name>, like blue-falcon.

   ┌──────────────────────────────────────────────┐
   │ sudo hostnamectl set-hostname blue-falcon    │
   └──────────────────────────────────────────────┘

 ✓ the hostname isn't "parrot"
 ✗ the hostname looks like <zone>-<name>
 ✗ /etc/hosts has the new name on its 127.0.1.1 line

 ▸ You ran `hostname blue-falcon`. That changes the name only until the next
   reboot. hostnamectl makes it stick.
────────────────────────────────────────────────────────────────────────────────
 [h] hint   [←/→] earlier steps   [q] quit (progress is saved)
```

- The checklist updates live, about once a second, whether or not a command just ran.
- The `▸` line is **coaching**: a reaction to a command the student actually typed,
  or to the state of their work (a card line that's there but wrong).
- **Mistakes are recoverable.** Steps in a `group` (Unit 3's ID card steps) stay
  checked while a later step of the group is ahead. If one stops passing (a single
  `>` wiped the card), the guide goes back to it with a `↺` line saying which box
  stopped ticking, and the step's own instructions lead the fix. Then the steps up to
  where the student was tick through on their own. Found on the Pi (G5); fixes use
  the editor students already know, never a new command.
- When every box is ticked, the step shows its success message and the next step
  slides in. The work terminal is never cleared or interrupted.
- `←/→` lets students look back at earlier steps (and re-read a command) without
  losing their place.
- In a window too short for the card, the title and keys stay put and the middle
  scrolls: `↑/↓` (or the mouse wheel), PgUp/PgDn, Home/End. A yellow line says how
  much is above and below. Found on the Pi (G5): a six-line checklist fell off the
  bottom of a half-height window with no way to reach it.

### Why a dedicated terminal

- **Long-running commands stop being a problem.** While `python3 -m http.server 8000`
  holds the work terminal, the guide still sees port 8000 open and moves on. Steps
  like "start the server, then visit a neighbor" just work.
- The work shell stays a normal shell: no screen clears, no "press Enter" prompts.
- One guide can follow several work terminals (a server tab plus a client tab).

---

## 3. Architecture

```
 Work terminal(s)                         Guide terminal
 ┌───────────────────────┐                ┌────────────────────────────────┐
 │ bash + hook.bash      │                │ supershell guide               │
 │                       │   append       │  - tails the event log         │
 │ after each command:   │──────────────► │  - polls state checks (~1 s)   │
 │  one record: number,  │  events log    │  - evaluates the active step   │
 │  status, cwd, time,   │                │  - owns and writes the save    │
 │  command text         │                │  - draws the screen            │
 └───────────────────────┘                └────────────────────────────────┘
            session dir: $XDG_RUNTIME_DIR/supershell-<user>/
                       active    (exists while a guide is running)
                       events    (append-only log, records below)
```

Rules:

1. **The guide process is the only writer of guide progress.** The hook only appends
   to the event log. That removes any chance of two processes racing on a save file.
2. **The hook never forks Supershell and never prints.** It is a few lines of bash
   that append one record (4.2). If no guide is running it returns at once.
3. **The session dir is `$XDG_RUNTIME_DIR/supershell-<user>`** (Pi: `/run/user/1000`,
   per user, in memory, cleared on reboot). Without `XDG_RUNTIME_DIR` (macOS) it falls
   back to `$TMPDIR`, then `/tmp`. Created mode 0700. Progress is not stored there.
   `guide::session_dir()` in Rust and the default in `hook.bash` must agree;
   `attach` sidesteps that by writing the Rust value into its RC file.
4. **Progress lives in the data dir**, one save per guide course:
   `~/.local/share/supershell/guide/<course-id>.json`. Game mode's `save.json` is
   untouched. A reboot (part of Units 3 and 6) loses nothing; the student reopens the
   guide and it picks up at the same step.
5. **The guide log sits beside it** (decided 2026-12-09, `design/course-replay.md`):
   `~/.local/share/supershell/guide/<course-id>.log.jsonl`, one JSON object per line
   for each guide start, step shown, command, coach line, checklist change, step
   finished, step gone back to, and stop. On by default; `--log FILE` writes elsewhere
   and `--no-log` writes nothing. Mode 600; over 1 MB when a guide starts, it moves to
   `.1` and a new one begins; `--reset` keeps it and adds a `reset` record. Never
   fatal: if it can't be written, the guide warns once and carries on.

### 3.1 CLI

Guide mode uses subcommands; the game keeps its flags (`--check`, `--status`, …).

| Command | What | Status |
|---|---|---|
| `supershell guide` | Reopen the last guide course (G1's bare command list is gone; the card's `last` line replaces it) | Built (G2) |
| `supershell guide <file.yaml or http:// URL>` | Open the guide for a course file, or fetch one from `apt.lab` (8.2) | Built (G2), URL built (G4) |
| `supershell attach` | Start a hooked bash in this terminal (reads `/etc/bash.bashrc` or `/etc/bashrc`, then `~/.bashrc`, so it feels normal; prompt starts with `(guide)`) | Built |
| `supershell hook` | Print `hook.bash`, for `source <(supershell hook)` or the image snippet | Built |
| `supershell guide <file.yaml> --reset` | Start a guide course over | Built (G2) |
| `supershell guide <course> --log FILE` / `--no-log` | Write the guide log elsewhere, or not at all (on by default, 3 item 5) | Built |
| `supershell --validate <file.yaml>` | Already exists; now also lists guide-course problems | Built (G2) |

---

## 4. Seeing every command

### 4.1 Why the current hook is limited

Game mode aliases a fixed list (`ls cd cat chmod grep ssh nano vim`) to a `_g`
function that runs the command and then calls `supershell --check`. That list is the
only limit; bash itself is not. Aliases also miss `sudo …` (bash doesn't expand
aliases after `sudo`), only see the first word of a pipeline, and put Supershell in
the path of every intercepted command.

### 4.2 The new hook: `PROMPT_COMMAND`

Bash runs `PROMPT_COMMAND` just before drawing each prompt, which is right after the
previous command line finishes. At that moment `$?`, `PIPESTATUS` and `$PWD` describe
the line that just ran, and `history 1` holds its exact text. That covers every
command, pipeline, `sudo`, builtin and compound line. The hook only observes; it
never wraps or runs anything.

The hook is [`src/hook.bash`](../src/hook.bash), embedded in the binary and printed by
`supershell hook`. Its core:

```bash
__ss_hook() {
  local __ss_st=$? __ss_ps="${PIPESTATUS[*]}" # must be first: the user's status
  if [[ -z $__ss_started ]]; then             # first prompt: nothing has run yet
    __ss_started=1
    __ss_entry && __ss_last=$__ss_n           # remember where history ends
    return 0
  fi
  [[ -e $__ss_dir/active ]] || return 0      # no guide running: do nothing
  __ss_entry || return 0                     # newest history entry: number, time, text
  [[ $__ss_n != "$__ss_last" ]] || return 0  # bare Enter: nothing new ran
  __ss_last=$__ss_n
  printf '%s\037%s\037%s\037%s\037%s\037%s\037%s\036' \
    "$$" "$__ss_n" "$__ss_st" "$__ss_ps" "$__ss_t" "$PWD" "$__ss_cmd" \
    >> "$__ss_dir/events" 2> /dev/null
}
PROMPT_COMMAND="__ss_hook${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
```

What G1 settled (tested on macOS bash 3.2; the Pi's bash 5.2 is still untested):

- **Record fields:** shell PID (tells terminals apart), history number, exit status,
  every pipeline stage's status, the time the command was **typed** (bash keeps one
  per history entry: `HISTTIMEFORMAT='%s' history 1`, on every bash version, so no
  `EPOCHSECONDS`), working directory after the command, command text (may span lines).
  Fields split by US (0x1f), records ended by RS (0x1e).
- **Parsing `history 1` uses parameter expansion, not a regex,** so commands that span
  lines come through whole on every bash.
- **`PROMPT_COMMAND` is prepended as a string,** not an array: that works on bash 3.2,
  and on 5.1+ it replaces only element 0 when another tool made it an array.
- **`HISTCMD` can't be used** to spot a new command: inside `PROMPT_COMMAND` it stayed
  at 1 on bash 3.2.
- **Every command needs its own history entry,** so `attach` sets `HISTCONTROL=` and
  `HISTIGNORE=` for its shell. With Debian's default `ignoreboth`, re-running the same
  command (a checker, after a fix) would add no entry and the guide would miss it, and
  a line starting with a space would vanish. This replaces the earlier idea of the
  leading space as an escape hatch. The image-wide hook (4.3) will need the same rule
  while a guide runs.
- **Old history is ignored two ways.** A shell's first prompt only notes where history
  ends (entries loaded from `HISTFILE` carry the load time, so a time check alone
  can't spot them: found in the live test). The guide also drops records typed before
  it started (a shell that ran commands while no guide was open).
- **The `active` marker names the guide's pid** (`<pid> <start time>`), and the hook
  reports only while `kill -0 <pid>` succeeds (a builtin: no fork). A guide whose
  window was closed can't remove its marker, and without this check every attached
  shell kept logging to a file nobody reads. The guide applies the same check
  before saying another guide is running.
- **The attach RC file must not run `set -o history`:** bash turns history on after the
  RC file, and turning it on early recorded the RC file's own last line as a command.
- **Cost per prompt with no guide running:** one `[[ -e ]]` test (plus one
  `history 1` on the very first prompt). With a guide running: a `read` and a
  `kill -0` (both builtins), one `$(history 1)` subshell and one `printf`.
- **The Pis use bash only** (`golden-image/README.md`: "the Pis don't use zsh"), so a
  zsh `precmd` version can wait.
- **It fixes the `HistoryContains` quirk.** The command is in history by the time the
  hook runs.

The guide follows `events` from its last offset every 200 ms. A record cut short (no
RS at the end) waits for the next read; a shorter file means a new session, so it
reads from the top again. It runs in raw mode so `q` or Ctrl+C can remove the
`active` marker on the way out; if the terminal refuses raw mode it still runs.

### 4.3 Connecting terminals

| Stage | How a terminal gets the hook | Needs |
|---|---|---|
| Pilot | `supershell attach` in each work terminal | Nothing on the image |
| Later | One line in `/etc/bash.bashrc`: `[[ -r /usr/share/supershell/hook.bash ]] && . /usr/share/supershell/hook.bash` | Golden-image rebuild or a `.deb` from `apt.lab` |

With the image line, every terminal is connected, but the hook does nothing unless a
guide is running (the `active` file).

### 4.4 Commands the hook cannot see

| Blind spot | Covered by |
|---|---|
| `:!cmd` inside vim, programs a script starts | State checks on the result |
| A terminal opened before `attach`, or a different shell | The image line (4.3); state checks |
| Commands typed over `ssh` on a neighbor's Pi | State checks on what the neighbor's machine answers |
| Firefox and other GUI actions | State checks (nginx access log, a file appeared) |
| A command's **output** | Not in scope. A later `attach --record` could run the shell in a pseudo-terminal Supershell controls (like `script`) and capture output. |

Process tracing for the whole machine (auditd, eBPF) would see everything but needs
root, is noisy, and is more watching than a classroom tool should do. Not planned.

---

## 5. Watching system state

### 5.1 Two kinds of condition

| Kind | Evaluated | True when | Examples |
|---|---|---|---|
| **Event** | When a new command record arrives | A command matching it ran during this step (stays true afterwards: "latched") | `CommandMatches` |
| **State** | On every event and every poll tick | The machine is in that state **right now** | `ServiceActive`, `PortListening`, `FileContains`, `Probe` |

A step completes when **all** its conditions are true at the same time. Latching
event conditions makes "do X, then check Y" steps natural: once `ip -4 addr` has run,
it stays done while the student fills in the ID card.

### 5.2 New condition types

Implemented in Rust where reading the system is easy; `Probe` covers the rest.

| Condition | Fields | How it's checked |
|---|---|---|
| `CommandMatches` (extended) | `pattern`, optional `status` | Regex on the command text with a leading `sudo` dropped, whitespace collapsed and trailing slashes on paths dropped (always, in guide mode). `status` defaults to `0` in step conditions (a failed command doesn't count) and to *any* in coach rules (coaching often reacts to failures); `status: any` takes any exit status in a step too. Built (G2; `any` in G5) |
| `ServiceActive` | `unit` | `systemctl is-active --quiet <unit>`. Built (G3) |
| `ServiceEnabled` | `unit` | `systemctl is-enabled --quiet <unit>`. Built (G3) |
| `PortListening` | `port`, optional `proto` (tcp/udp) | Read `/proc/net/tcp` and `/proc/net/tcp6` (state `0A`). No root, no `ss`. Built (G3) |
| `HttpGet` | `url`, optional `status`, `body_matches`, `header_matches` | A plain HTTP/1.0 request over `std::net::TcpStream`, 2 s timeout. No new crate. Built (G3) |
| `HostResolves` | `name`, optional `to` (`self` or an address) | `std::net::ToSocketAddrs`. Built (G3) |
| `HostnameMatches` | `pattern` | `/proc/sys/kernel/hostname`. Built (G3) |
| `FileContains` and the other path conditions | as today | Paths resolved against the course's `roots` (5.3), not `~/Construct` |
| `Probe` | `run`, optional `expect_status` (default 0), `timeout` (default 2 s) | `bash -c "<run>"` as the student, no stdin. The escape hatch. Built (G3) |
| `Confirm` | `prompt` | The student presses Enter in the guide terminal. For "read this output and notice…" steps. Built (G3) |

Every condition carries a `label` (shown as a checklist line) and the existing
optional `failure_message`.

### 5.3 Paths: roots instead of the Construct sandbox

Game courses keep the `~/Construct` sandbox, failing closed. A guide course lists what
it may read:

```yaml
mode: guide
roots: ["~/unit3", "~/reflections", "/etc/hosts", "/etc/resolv.conf"]
```

Path conditions in a guide course accept `~/…` and absolute paths **under a root**;
anything else, or `..` escaping a root, fails closed as today (`construct.rs` gets a
second resolver beside `resolve_construct_path`). Guide mode only **reads** these paths.

### 5.4 Polling

- Only the **active step's** conditions are evaluated. A course with 40 probes still
  runs only 2–3 at a time.
- Default tick 1 s; a step can set `poll: 3s` for slower probes. `Probe` and
  `HttpGet` have hard timeouts, and a probe still running from the last tick is not
  started again.
- A failing check is not an error. It's an unticked box.

### 5.5 Root

The guide never runs as root and never runs `sudo`. When a step needs root
(`systemctl enable --now nginx`), the student types it in the work terminal; the
guide sees the command (event) and its effect (state). Checks that would need root to
*read* (another user's socket owner, a root-only log) are replaced by readable
equivalents (`PortListening`, `HttpGet`), or the student is in the right group (`adm`
for nginx logs; the course notes say so).

---

## 6. Course schema additions

All new fields are optional, so existing game YAML still loads. `--validate` refuses
game-only fields in guide courses and the other way round.

```yaml
title: "Unit 3: Who's out there?"
id: unit3
version: "1.0.0"
mode: guide                      # new: game (default) | guide
roots: ["~/unit3", "/etc/hosts"] # new: what path conditions may read
reveal: first                    # new: course default for showing commands (section 7)

quests:
  - id: names
    title: "Part 2: Names"
    construct: false             # guide courses never touch ~/Construct
    chapters:
      - title: "A name of your own"
        intro: |
          ...
        tasks:
          - objective: "Give your Pi a real name"
            description: |
              Every Pi in the room is called "parrot"...
            command: "sudo hostnamectl set-hostname blue-falcon"   # new
            reveal: always                                          # new, per step
            success_msg: "Named. Now make the name stick."
            hint: "Zone first, then a hyphen, then your name: blue-falcon."
            conditions:
              - type: HostnameMatches
                pattern: '^(red|blue|green|yellow)-[a-z0-9-]{1,20}$'
                label: "the hostname looks like <zone>-<name>"
              - type: Probe
                run: 'grep -qE "^127\.0\.1\.1[[:space:]]+$(hostname)\b" /etc/hosts'
                label: "/etc/hosts has the new name on its 127.0.1.1 line"
            coach:                                                  # new
              - when: { type: CommandMatches, pattern: '^hostname [a-z]' }
                say: "`hostname NAME` changes the name only until the next reboot. hostnamectl makes it stick."
              - when: { type: CommandMatches, pattern: 'hostnamectl', status: 1 }
                say: "hostnamectl needs sudo in front of it."
```

| Field | Level | Meaning |
|---|---|---|
| `mode` | course | `game` or `guide` |
| `id` | course | Names the save file (`guide/<id>.json`) |
| `roots` | course | Readable paths for path conditions |
| `reveal` | course, task | How the command box behaves (section 7) |
| `command` | task | The suggested command, shown in the box. Write values the student fills in as placeholders, `<YOUR_IP_ADDRESS>` (capitals, digits and `_` between `<` and `>`), and say in the description where to find each one; the guide draws them in bold yellow, in the box and in the description |
| `coach` | task | Reactions: `when` is a `CommandMatches` (`say` shows until the next command) or a file or system condition (`say` shows while it holds) |
| `group` | task | Steps that stay checked while a later step of the group is ahead; one that breaks sends the student back to it |
| `label` | condition | The checklist text |
| `poll` | task | State-check interval for this step |

`setup_actions` in guide courses: **refused for now** (G2). Later, possibly only
`CreateDir` and `CreateFile` under a root (for example a starter `~/unit5/site/`),
and never over an existing file. `ResetWorld` and `RemovePath` stay refused. Guide
mode must never delete a student's work.

### 6.4 What the G5 pilot settled so far

- **The Unit 3 course** lives in offline-lab-infra at
  `router/files/srv/lab/guide/unit3.yaml`, served at `http://apt.lab/guide/unit3.yaml`
  (not `lessons/guide/`: everything `apt.lab` serves sits under `router/files/srv/lab/`).
  34 steps, one quest per handout part, plus "Getting started" (attach a second
  terminal, make `~/unit3`). Its last steps go past ARENA READY: the arena map and the
  reflections.
- **`status: any`** on a step's `CommandMatches`: Unit 3 needs it for commands meant to
  fail or be stopped (`ping 1.1.1.1`, `host parrot.lab`, a slow sweep stopped with
  Ctrl+C).
- **`reveal: always`** for this course, with `hint` on three late steps that reuse
  earlier commands. First-word reveal (`first`) would hide `ip link` after `ip -4 addr`,
  though it's new; the handout shows every command anyway.
- **Probes stand in for the checker's card checks** (each card line against the real
  value, the neighbor's MAC against `ip neigh`), and only read. `check-unit3` stays
  the gate.
- **Portable shell in probes:** mawk and BSD awk reject `/[/]/` in a regex literal;
  use `split($4, a, "/")`.
- **Dry run on the Mac** with stand-ins for `ip`, `nmcli`, `hostname`, `getent`,
  `host`, `ping` and `/sys`: all 34 steps tick in order; wrong answers don't.

### 6.3 What G4 settled

- **`supershell guide http://…`** fetches the course with one plain HTTP request (10 s,
  at most 4 MiB; anything but 200 is an error). `https://` is refused with a message:
  the lab has no TLS. The URL is remembered for a bare `supershell guide`.
- **A kept copy:** each fetched course is saved in the data dir
  (`guide/courses/<host_path>.yaml`). When the server can't be reached, the guide says
  so and opens that copy; with no copy, it stops with the error. Progress is by
  course `id` (default: the file name in the URL), the same as for a file.
- **The Pi binary is built in CI**, not on the Mac: an arm64 runner builds the musl
  target natively, checks the result is static and runs `--validate` with it. No Zig
  or cross-linker on the Mac. The test suite also runs on arm64 Linux.
- **Name lookups use `getent ahosts`** where it exists: a static binary can't load the
  system's resolver plugins (mDNS for `.local` names, for one), and `getent` can, so
  `HostResolves` sees what `ping` sees. Without `getent` (a Mac) it falls back to
  Rust's own lookup.

### 6.2 What G3 settled

- **Two speeds of state check.** File and folder conditions (`PathExists`,
  `FileContains`, …) are still checked on the spot, after every command and every
  200 ms: they are fast, and a command is judged against the step it ran in. The
  new system conditions (`ServiceActive`, `ServiceEnabled`, `PortListening`,
  `HttpGet`, `HostResolves`, `HostnameMatches`, `Probe`) run on a background thread,
  so a 2 s web request never freezes the card.
- **Polling:** one check request at a time, for the current step only; a new one goes
  out at once when the step changes or a command arrives, else every `poll` (default
  1 s). `poll` and `timeout` take seconds (`2`, `0.5`) or text (`"3s"`, `"500ms"`);
  `poll` must be 0.2–60 s, a probe's `timeout` at most 30 s.
- **Stale answers don't complete a step.** Answers asked for before the latest
  command are shown on the checklist but can't finish the step; the next check can.
  Answers for another step are dropped.
- **`Confirm` latches** like a command: Enter in the full-screen guide (the key line
  shows `[Enter] confirm`, the checklist `(press Enter)`); in plain mode each line on
  stdin is an Enter. It is saved with the step's other latched conditions.
- **Checks in detail:** `systemctl is-active|is-enabled --quiet -- <unit>`, with unit
  names that can't be options, and a 5 s limit. `PortListening` reads `/proc/net`
  (TCP state `0A`, UDP `07`); on a Mac (development) it connects to the loopback
  addresses instead. `HttpGet` is `http://` only (`https` is refused by validation),
  reads at most 1 MiB, and `header_matches` is tried on each header line (use `(?i)`
  for case). `HostResolves` treats an address as "self" if it is loopback or one this
  machine can bind; `{hostname}` in `name` is replaced (`{hostname}.local`). `Probe`
  runs `bash -c` from `$HOME` with no input or output, in its own process group,
  killed whole when time runs out.
- **Validation** adds: unit names, ports, URLs, HTTP statuses, `to:` values, probe
  commands and timeouts, `Confirm` prompts, `poll`. Probes containing `sudo`, `rm`
  or `>` are a warning (in `--validate` and at guide start), not a refusal.
- **System conditions in game courses** are checked too (synchronously), and
  `Confirm` never passes there; no game course uses them yet.

### 6.1 What G2 settled

- **Steps are every task in course order** ("step 4 of 11" counts tasks across all
  quests and chapters). Progress is `guide/<id>.json` in the data dir: the step,
  the event conditions already matched, failed tries, finished. `id` defaults to the
  file name; `guide/last` remembers the course for a bare `supershell guide`.
- **A step completes when all its conditions hold at once**, checked after every
  command and every 200 ms. Steps that are already true on the system pass at once
  (a folder that exists), including right after the guide opens. Event conditions are
  saved, so a killed guide resumes on the right step.
- **`instruction`, `success_msg`, `intro` and `outro` are optional** (game YAML is
  unchanged). A chapter's `outro` is shown with the success message of its last step.
- **The card:** course title and "part · step k of n" header; the previous step's
  success message; chapter title and intro on its first step; objective, description,
  command box (wrapped to the card's width, breaking only at spaces), hint, checklist
  (✓/✗ per condition, `label` or one made from the condition), coach line; the last
  command; keys. `←/→` show earlier steps (ticked, with their commands); `h` toggles
  the hint; `↑/↓`, PgUp/PgDn, Home/End scroll the middle of the card when the window is too short (`fit_card`). Width up to 80 columns.
- **Without a terminal** (a pipe, a log, the tests) the guide prints each new step's
  card, every command, every coach line and every success message, and exits when
  the course is done. Several steps can finish in one check; each success message
  is still printed.
- **Validation** (`--validate`, and `supershell guide` refuses to start on any):
  roots must be `~/…` or absolute without `..`; path conditions must sit under a
  root; patterns must compile; no `setup_actions`, `rewards` or `HistoryContains`;
  every task has a condition; a coach `when` is a `CommandMatches`, file or system
  condition; a `group` has a name. Warned: a grouped step only commands complete
  (nothing to check again).
- **Groups** (`session.rs`): `watched_steps` are the earlier steps of a group whose
  last step is current or ahead. Their file conditions are checked inline, their
  system conditions ride along in the check request (`CheckKey::Watch`, as do state
  coach rules, `CheckKey::Coach`). A broken one rewinds (`rewound` says why) and
  sets `GuideProgress::reached`; until the student is back there, earlier steps'
  command conditions count as done.
- **Path checks are lexical:** a path under a root passes even if a symlink in it
  points elsewhere. Fine for reading a student's own files; revisit if a course ever
  needs more.

---

## 7. Showing commands without making copy machines

Guide mode breaks the GDD rule "the game never names a command" on purpose: in a lab
the command is not the puzzle. But a box that always shows the answer trains copying.
`reveal` controls that:

| `reveal` | The command box |
|---|---|
| `always` | Always shown. For new commands and long, fiddly ones |
| `first` (default) | Shown the first time a command appears in the course; later steps using the same command show only the objective, with `[h]` to reveal it |
| `hint` | Hidden; `[h]` reveals it, and so do 3 failed tries (the existing hint rule, M5) |
| `never` | Objective only. For review steps and the end of a unit |

"First time" is per command word (`ip`, `hostnamectl`; `sudo` skipped), decided by
course order: a step shows its command if no earlier step's command starts with the
same word. That needs no save and gives the same answer on every run. Across courses
(Unit 4 reusing Unit 3's `ip`) is not done yet. Earlier steps, looked at with `←`,
always show their command unless `never`. "Failed tries" means commands with a
non-zero exit status during the step.

---

## 8. Running it in the offline lab

### 8.1 The binary

The Pis are arm64 with no internet. GitHub Actions builds one static binary
(`aarch64-unknown-linux-musl`, natively on an arm64 runner) on every push: the
`supershell-linux-arm64` artifact of the Rust workflow, and a release asset for
each `v*` tag. Download it once on a connected machine and serve it next to the checkers, at `router/files/srv/lab/scripts/supershell` in
offline-lab-infra. A student installs it into `~/.local/bin`, which is already on
every account's PATH (the golden image's `pipx ensurepath`):

```bash
wget -O ~/.local/bin/supershell http://apt.lab/scripts/supershell && chmod +x ~/.local/bin/supershell
```

Later: a `supershell` `.deb` in the `apt.lab` mirror (signed, on the golden image,
with `hook.bash` in `/usr/share/supershell/` and the `/etc/bash.bashrc` line).

### 8.2 Course files

Guide courses are about the lab (zone names, `apt.lab`, `check-unitN`), so they live in
**offline-lab-infra**, beside the teacher notes: `lessons/guide/unit-3.yaml`, served at
`http://apt.lab/guide/unit3.yaml`. Students fetch them the same way as checkers, or
`supershell guide http://apt.lab/guide/unit3.yaml` fetches it itself (plain HTTP over
`TcpStream`; the lab has no HTTPS). Lessons update without reflashing a card, and a
copy of each fetched course is kept, so the guide still opens when `apt.lab` is down.

The supershell repo ships the engine, the game library, and one small example guide
course for tests (`tests/fixtures/mock_guide.yaml`).

### 8.3 How it fits a unit

```
handout (concepts) ──► supershell guide (steps) ──► check-unitN (gate) ──► arena ──► reflection
```

The last step of every guide course is the checker:

```yaml
- objective: "Run the checker"
  command: "bash check-unit3"
  conditions:
    - type: CommandMatches
      pattern: '^bash check-unit3'
      status: 0
      label: "check-unit3 says ARENA READY"
```

The checkers exit 0 only on ARENA READY, so no checker logic is copied into YAML, and
the checkers keep working for students who don't use the guide.

### 8.4 Pairs and reboots

- One pair shares one Pi and one account (`pi`), so progress is per Pi. Fine; the
  handout says so.
- Reboots (Unit 3's rename, Unit 6's "does it come back?") lose no progress. Whether
  the guide reopens by itself after login (an LXQt autostart entry) is an open question.

---

## 9. Safety and privacy

- The hook observes and never runs, blocks or changes a command. If the binary is
  missing, the hook still only appends to a file, or does nothing at all with no guide.
- Guide mode never deletes, and writes only `CreateDir`/`CreateFile` under its roots.
- Probes run as the student with the student's rights. Course YAML is trusted content
  written by the teacher; `--validate` warns on `Probe` commands containing `sudo`,
  `rm` or redirections (`>`).
- The event log holds commands typed while a guide runs. It lives in memory
  (`/run/user/…`), is readable only by the student, and is gone at reboot. Nothing is
  sent anywhere.
- **The guide log keeps those commands on disk** (3 item 5): readable only by the
  student, never sent anywhere by supershell, kept across reboots. This is the
  teacher's decision (2026-12-09) to keep command history, which the next point
  allowed for, so **students are to be told** that the guide records the commands
  they type while it runs. A teacher-progress feature (section 11) that collects the
  logs would collect command history too; collected logs are handled like collected
  bases: on school equipment, not published.
- `CONSTRUCT_UPLINK` keeps its job for game mode. `attach` sets its own variable
  (`SUPERSHELL_ATTACHED=1`) so it doesn't nest.

---

## 10. Milestones

Additive schema and new CLI, so this is a minor bump: **v0.6.0**.

| # | Milestone | Done when |
|---|---|---|
| G0 | Toolchain back on the Mac (`rustup`), quality gate green | `cargo fmt --check && cargo check && cargo test` passes |
| G1 ✓ | `hook.bash`, `supershell attach`, event log, a bare guide screen that lists incoming commands | Typing `ls \| grep x`, `sudo true`, `cd /tmp` in an attached terminal shows all three in the guide. **Done 2026-12-04 on macOS bash 3.2**; still to run on a Pi (bash 5.2) |
| G2 ✓ | Guide engine: `mode`, `roots`, latched `CommandMatches` (+`status`, sudo strip), per-course save, `command`/`reveal`, `coach`, checklist | `mock_guide.yaml` integration tests pass. **Done 2026-12-04** (macOS bash 3.2 and 5.3) |
| G3 ✓ | State conditions: `ServiceActive`, `ServiceEnabled`, `PortListening`, `HttpGet`, `HostResolves`, `HostnameMatches`, `Probe`, `Confirm`; polling | Unit tests per condition; a step completes when `python3 -m http.server` starts, while it's still running. **Done 2026-12-04** (macOS; `/proc` paths covered by unit tests, still to run on a Pi) |
| G4 ✓ | Offline distribution: musl arm64 build, served from `apt.lab`, URL loading | `wget` + `supershell guide http://apt.lab/guide/unit3.yaml` works on one Pi. **Built 2026-12-04**; still to run on a Pi (and the binary still to be added to offline-lab-infra) |
| G5 | **Pilot: Unit 3** guide course in offline-lab-infra, run on one Pi end to end | A pair finishes Unit 3 to ARENA READY using only the guide and the handout's concept pages |
| G6 | Classroom run; then Units 4–5 (long-running servers, two work terminals) | Notes from a real class |

Testing follows `CLAUDE.md`: integration tests set `SUPERSHELL_TEST_MODE=1` and
`XDG_DATA_HOME`, and guide tests also set `XDG_RUNTIME_DIR` to a `TempDir`. The hook
gets its own test: start `bash --rcfile` with the hook, feed it commands on a pty,
and assert the event records.

---

## 11. Open questions

1. **Subcommands or flags?** Section 3.1 proposes `supershell guide` / `attach`.
   Keeping everything as flags is more consistent with today; subcommands read better.
2. **Autostart the guide** after login while a course is unfinished?
3. **Default `reveal`**: is `first` right for middle and high schoolers, or should
   early units use `always`?
4. **Teacher view:** a `collect-progress.sh` like `collect-bases.sh`, or progress
   pushed to the hub once it exists. What does the teacher want to see?
5. **Should game mode move onto the `PROMPT_COMMAND` hook?** It would drop the alias
   list and the `HistoryContains` quirk, but game mode redraws in the work shell, so its
   success flow (exit code 2 → clear → refresh) needs reworking. Decide after G5.
6. **Output capture** (`attach --record`): worth it for "read the output and find X"
   steps, or is `Confirm` enough?
7. **Authoring:** guide YAML for eleven units is a lot of typing. A tool that drafts a
   guide course from a unit's teacher notes and checker is plausible later, but it
   belongs with the quest editor (v1.0.0), not here.
