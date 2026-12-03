# Guide Mode: Design Document

Draft, 2026-12-03. Status: proposal, nothing built.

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
- The `▸` line is **coaching**: a reaction to a command the student actually typed.
- When every box is ticked, the step shows its success message and the next step
  slides in. The work terminal is never cleared or interrupted.
- `←/→` lets students look back at earlier steps (and re-read a command) without
  losing their place.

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
                     session dir: $XDG_RUNTIME_DIR/supershell/
                       active    (exists while a guide is running)
                       events    (append-only log, records below)
```

Rules:

1. **The guide process is the only writer of guide progress.** The hook only appends
   to the event log. That removes any chance of two processes racing on a save file.
2. **The hook never forks Supershell and never prints.** It is a few lines of bash
   that append one record (4.2). If no guide is running it returns at once.
3. **The session dir is in `$XDG_RUNTIME_DIR`** (`/run/user/1000`: per user, in
   memory, cleared on reboot). Progress is not stored there.
4. **Progress lives in the data dir**, one save per guide course:
   `~/.local/share/supershell/guide/<course-id>.json`. Game mode's `save.json` is
   untouched. A reboot (part of Units 3 and 6) loses nothing; the student reopens the
   guide and it picks up at the same step.

### 3.1 CLI

Proposed entry points. The current CLI is all flags (`--check`, `--status`); guide mode
is the moment to add subcommands, keeping the old flags as they are.

| Command | What |
|---|---|
| `supershell guide <file.yaml>` | Open the guide for a course file (path or `apt.lab` URL, 8.2) |
| `supershell guide` | Reopen the last guide course |
| `supershell attach` | Start a hooked bash in this terminal (sources `~/.bashrc` first, so it feels normal) |
| `supershell hook` | Print `hook.bash`, for `source <(supershell hook)` or the image snippet |
| `supershell guide --reset <course-id>` | Start a guide course over |
| `supershell --validate <file.yaml>` | Already exists; extended to guide fields |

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

Sketch of `hook.bash` (embedded in the binary, printed by `supershell hook`). Not yet
run: it needs bash 5.1+, and the Mac has only bash 3.2. G1 tests it on a Pi.

```bash
# Supershell guide hook. Observes only. Safe to source more than once.
[[ -n ${__ss_loaded-} ]] && return
__ss_loaded=1
__ss_dir=${XDG_RUNTIME_DIR:-/tmp}/supershell
__ss_last=

__ss_hook() {
  local status=$? pipe="${PIPESTATUS[*]}"     # must be the first line
  [[ -e $__ss_dir/active ]] || return 0      # no guide running: do nothing
  local h n cmd
  h=$(HISTTIMEFORMAT= builtin history 1) || return 0
  [[ $h =~ ^[[:space:]]*([0-9]+)[*]?[[:space:]]+(.*)$ ]] || return 0
  n=${BASH_REMATCH[1]} cmd=${BASH_REMATCH[2]}
  [[ $n == "$__ss_last" ]] && return 0       # bare Enter, or nothing new
  __ss_last=$n
  # Fields split by US (0x1f), records ended by RS (0x1e): never typed at a prompt.
  printf '%s\x1f%s\x1f%s\x1f%s\x1f%s\x1f%s\x1f%s\x1e' \
    "$$" "$n" "$status" "$pipe" "$EPOCHSECONDS" "$PWD" "$cmd" \
    >> "$__ss_dir/events" 2>/dev/null
  return 0
}

PROMPT_COMMAND=(__ss_hook "${PROMPT_COMMAND[@]}")   # first, so $? is the user's
```

Details:

- **Record fields:** shell PID (tells terminals apart), history number, exit status,
  every pipeline stage's status, time, working directory, command text (may be
  multi-line).
- **Cost per prompt with no guide running:** one `[[ -e ]]` test. With a guide
  running: one `$(history 1)` subshell and one `printf`. Neither is noticeable on a
  Pi 500.
- **Repeats and bare Enter:** filtered by history number, so `HISTCONTROL=ignoredups`
  doesn't double-count and pressing Enter on an empty line sends nothing.
- **A leading space hides a command** under `ignorespace` (Debian's stock
  `~/.bashrc` sets `ignoreboth`; check the Pi's). That's an acceptable escape hatch; state checks still see the result.
- **`PROMPT_COMMAND` as an array** needs bash 5.1+. Parrot 7 is on Debian 13's
  bash 5.2. Prepending keeps any existing entries (VTE, QTerminal) working.
- **The Pis use bash only** (`golden-image/README.md`: "the Pis don't use zsh"), so a
  zsh `precmd` version can wait.
- **It fixes the `HistoryContains` quirk.** The command is in history by the time the
  hook runs.

The guide reads `events` from its last offset, using inotify when it can and a short
poll when it can't. A record cut short (no RS at the end) is left for the next read.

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
| `CommandMatches` (extended) | `pattern`, optional `status` (e.g. `0`), `sudo: optional` (default in guide mode) | Regex on the command text. In guide mode a leading `sudo ` is stripped before matching |
| `ServiceActive` | `unit` | `systemctl is-active --quiet <unit>` |
| `ServiceEnabled` | `unit` | `systemctl is-enabled --quiet <unit>` |
| `PortListening` | `port`, optional `proto` (tcp/udp) | Read `/proc/net/tcp` and `/proc/net/tcp6` (state `0A`). No root, no `ss` |
| `HttpGet` | `url`, optional `status`, `body_matches`, `header_matches` | A plain HTTP/1.0 request over `std::net::TcpStream`, 2 s timeout. No new crate |
| `HostResolves` | `name`, optional `to` (`self` or an address) | `std::net::ToSocketAddrs` |
| `HostnameMatches` | `pattern` | `/proc/sys/kernel/hostname` |
| `FileContains` and the other path conditions | as today | Paths resolved against the course's `roots` (5.3), not `~/Construct` |
| `Probe` | `run`, optional `expect_status` (default 0), `timeout` (default 2 s) | `bash -c "<run>"` as the student, no stdin. The escape hatch |
| `Confirm` | `prompt` | The student presses Enter in the guide terminal. For "read this output and notice…" steps |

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
| `command` | task | The suggested command, shown in the box |
| `coach` | task | Reactions to commands: `when` is an event condition, `say` is shown under the checklist until the next command |
| `label` | condition | The checklist text |
| `poll` | task | State-check interval for this step |

`setup_actions` in guide courses: only `CreateDir` and `CreateFile` under a root
(for example a starter `~/unit5/site/`), and never over an existing file.
`ResetWorld` and `RemovePath` are refused by `--validate` and at runtime. Guide mode
must never delete a student's work.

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

"First time" is tracked per command word (`ip`, `hostnamectl`) in the guide save, so a
unit that reuses Unit 3's `ip` shows it only as an objective.

---

## 8. Running it in the offline lab

### 8.1 The binary

The Pis are arm64 with no internet. Build one static binary on the Mac:

```bash
cargo zigbuild --release --target aarch64-unknown-linux-musl
```

(`cargo-zigbuild` needs Zig from Homebrew: a download, so it's set up once.)
Serve it next to the checkers, at `router/files/srv/lab/scripts/supershell` in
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
`TcpStream`; the lab has no HTTPS). Lessons update without reflashing a card.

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
  sent anywhere. A later teacher-progress feature (section 11) would collect **progress
  only** (step reached, time per step, hint count), never command history, unless the
  teacher decides otherwise and students are told.
- `CONSTRUCT_UPLINK` keeps its job for game mode. `attach` sets its own variable
  (`SUPERSHELL_ATTACHED=1`) so it doesn't nest.

---

## 10. Milestones

Additive schema and new CLI, so this is a minor bump: **v0.6.0**.

| # | Milestone | Done when |
|---|---|---|
| G0 | Toolchain back on the Mac (`rustup`), quality gate green | `cargo fmt --check && cargo check && cargo test` passes |
| G1 | `hook.bash`, `supershell attach`, event log, a bare guide screen that lists incoming commands | Typing `ls \| grep x`, `sudo true`, `cd /tmp` in an attached terminal shows all three in the guide |
| G2 | Guide engine: `mode`, `roots`, latched `CommandMatches` (+`status`, sudo strip), per-course save, `command`/`reveal`, `coach`, checklist | `mock_guide.yaml` integration tests pass |
| G3 | State conditions: `ServiceActive`, `ServiceEnabled`, `PortListening`, `HttpGet`, `HostResolves`, `HostnameMatches`, `Probe`, `Confirm`; polling | Unit tests per condition; a step completes when `python3 -m http.server` starts, while it's still running |
| G4 | Offline distribution: musl arm64 build, served from `apt.lab`, URL loading | `wget` + `supershell guide http://apt.lab/guide/unit3.yaml` works on one Pi |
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
