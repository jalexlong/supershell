# Course replay (draft)

**Status: design agreed 2026-12-09 (the four choices below, as recommended).
Built: the guide log (part 1); the runner and report (`guidelab replay`, in
school-services-infra `scripts/guidelab-replay.py`) and Unit 1's scenario
(offline-lab-infra `lessons/unit-1-key/replay.yaml`), then Units 2 and 3,
which needed several Pis (`pis:` with `setup:` and `hostname:`) and a move to
the arena (`move:`). Runs on 2026-12-09: Unit 1 34 passed, 1 skipped (`man`
crashes under emulation); Unit 2 12 of 12; Unit 3 33 of 33. They found three
course bugs, fixed in offline-lab-infra (docs/guidelab.md in
school-services-infra lists them). Units 4 to 11 followed on 2026-12-10, with
terminal tabs (`tab: N`) and `native:` tools added to the runner: every step of
every unit passes. The runner's scenario format is documented there, not
here.**

Replays a guide course on a throwaway copy of a lab Pi and writes a report of
which steps passed. "Does Unit 2 still work after this supershell change?"
becomes one command, not an hour of typing. It runs on the guide lab VM
(school-services-infra `docs/guidelab.md`), which has the lab Pis' image, its
zones and `apt.lab`.

## Goals

- **Every step, as a student does it:** the command typed into a shell the
  guide watches, editors and password prompts included, reboots included.
- **Coach rules too:** the courses have 112 of them in Units 1 to 3, and most
  only fire on a mistake. A replay makes deliberate mistakes and checks that
  the right coach line appears and the step doesn't pass.
- **A report I can read and you can skim:** one line per step, the reason for
  every failure, and what was on screen when it failed.
- **Watchable:** the runs happen in tmux, so `tmux attach` shows the guide and
  the shell live.
- **No timing guesses:** the runner waits for things the guide reports, not
  for fixed sleeps. Emulation makes timing vary.

Not goals: testing the desktop, `nmcli`, Wi-Fi or hardware (guidelab can't
run them; steps that need them are marked `needs-pi` and skipped), or
replacing supershell's own `cargo test`.

## The pieces

```
offline-lab-infra                    school-services-infra         supershell
lessons/unit-N-key/replay.yaml  -->  guidelab replay (runner)  <--  guide's log (JSON lines)
   (scenario, not served)               on VM 510, in tmux             what the guide saw
                                            |
                                            v
                         /var/lib/guidelab/reports/<course>-<time>/
                              report.md  report.json  screens/
```

### 1. supershell: the guide log, on by default

**This is the one supershell change.** Every guide run appends one JSON
object per line to a log as things happen, in both full-screen and plain
mode. It logs by default (decided 2026-12-09), so every Pi keeps a record of
its guide sessions, not only replays:

- **Default:** `<guide data dir>/<course id>.log.jsonl`, beside the course's
  saved progress (`<course id>.json`), so `~/.local/share/supershell/guide/`
  for a student.
- `--log FILE` writes somewhere else (the runner uses this to get a fresh
  file per run); `--no-log` turns it off.
- **Kept small:** when a guide starts and its log is over 1 MB, the log moves
  to `.log.jsonl.1` (replacing any older one) and a new one begins. `--reset`
  keeps the log and writes a `reset` record, so the history survives.
- **Readable only by the student** (mode 600), like the progress file.

```json
{"t": 1796877100.2, "ev": "start", "course": "unit1", "version": "1.2.0", "supershell": "0.6.0", "step": 0}
{"t": 1796877101.0, "ev": "step", "index": 12, "objective": "Choose an editor"}
{"t": 1796877130.4, "ev": "command", "cmd": "select-editor", "status": 0, "cwd": "/home/pi"}
{"t": 1796877131.1, "ev": "conditions", "index": 12, "results": [{"label": "chose an editor", "ok": true}]}
{"t": 1796877131.1, "ev": "coach", "say": "..."}
{"t": 1796877131.2, "ev": "completed", "index": 12}
{"t": 1796877900.0, "ev": "finished"}
```

A `step` record names the step that is now shown. Several steps can finish
in one check (state already right, say); those get a `completed` record each
but no `step` record, so a runner waits on `completed`, not on `step`. When the
guide goes back to an earlier step, a `rewound` record says which and why. A
`stop` record ends each run that wasn't killed.

Why a log, not reading the screen: the card's layout changes (scrolling,
wrapping, colors), and a runner that scrapes it breaks with every visual
change. The log changes only when its meaning does. It is also what makes
waiting exact: after sending a command, the runner waits for that `command`
record, then for `completed` or a `coach` line, with a time limit.

It follows guide mode's existing rules: plain file I/O, never fatal (a log
that can't be written gives a warning and the guide carries on), and tested
with `tests/fixtures/mock_guide.yaml` like the other guide end-to-end tests.
Students don't see it unless they go looking.

Logging by default has two side effects worth knowing:

- **A teacher can see where a class got stuck.** `collect-bases.sh` could
  gather each Pi's logs: time per step, the steps that needed coaching, and
  the mistakes behind it.
- **It records what students type in the watched shell,** as bash history
  already does. A student who types a password as a command by mistake (a
  common slip at a password prompt that has already closed) leaves it in the
  log as well as in history. Collected logs should be handled like bases:
  kept on school equipment, and not published.

### 2. The scenario: `replay.yaml`, next to each unit's answer key

A scenario says how a student gets through the course. It lives in
offline-lab-infra's `lessons/unit-N-key/`, because it is an answer key: it
must never be under `router/files/srv/lab/guide/`, which `apt.lab` serves.
`guidelab-sync.sh` would send the keys to the VM, outside `/srv/lab`.

Steps are matched by **objective**, not number, so adding a step to a course
doesn't shift every later entry. A step the scenario doesn't mention gets the
course's own `command:` with placeholders filled in, which covers most steps
with no entry at all. (In the examples here, step names, versions and numbers
are illustrative.)

```yaml
course: unit1
course_version: "1.2.0"        # a warning, not a failure, if it differs
pis:
  a: {zone: blue}              # the Pi the guide runs on
  b: {zone: blue, setup: neighbor-ready}   # unit 2/3: a neighbor to visit
vars:
  NEW_HOSTNAME: blue-replay
  YOUR_EDITOR: nano
  YOUR_IP_ADDRESS: {probe: "hostname -I | cut -d' ' -f1"}   # read from the Pi
  NEIGHBOR_HOSTNAME: {pi: b, probe: hostname}
passwords:
  pi: parrot                   # updated when a step changes it
steps:
  "Change your password":
    type: passwd
    answer: ["parrot", "replay-pass-1", "replay-pass-1"]
    password_now: replay-pass-1
  "Edit with nano":
    type: "nano ~/unit1/nano.txt"
    keys: [{text: "hello from nano"}, nano_save_exit]
  "The name in /etc/hosts":
    type: "sudo <YOUR_EDITOR> /etc/hosts"
    keys: [{search: "parrot"}, {replace_word: "<NEW_HOSTNAME>"}, nano_save_exit]
  "Restart":
    reboot: true               # wait for the Pi, reopen guide and attach
  "Join the zone's Wi-Fi":
    skip: needs-pi
mistakes:                      # coach rules, tested on purpose
  "Choose a name":
    - type: "hostnamectl set-hostname blue-replay"   # no sudo
      expect_coach: "needs sudo in front of it"
    - type: "sudo hostnamectl set-hostname red-replay"
      on: {pi: a, zone: blue}
      expect_coach: "doesn't start with your zone's color"
      then_undo: "sudo hostnamectl set-hostname parrot"
```

The building blocks:

| Key | Meaning |
|---|---|
| `type` | A line typed into the watched shell, then Enter. Placeholders are filled from `vars`. Defaults to the step's `command:` |
| `answer` | Lines to send at each prompt the command shows (`passwd`, `adduser`, `sudo`); each waits for a prompt first |
| `keys` | Keystrokes for an editor or pager. Macros (`nano_save_exit`, `vim_wq`, `less_quit`) and `{text}` and `{search}` helpers keep scenarios readable |
| `reboot` | The step restarts the Pi: wait for it, then reopen the guide and `attach` the way `guidelab attach` does, and check that the guide resumed |
| `skip` | Not testable here, with a reason (`needs-pi`, `needs-nmcli`); reported as skipped, never as passed |
| `root` | A setup command run as root outside the guide (for example, giving a neighbor its `seeker` account) |
| `mistakes` | Wrong commands per step, with the coach line expected (a substring) and that the step must not complete |

`sudo` prompts are answered from `passwords`, and a step that changes a
password updates it, as a student's sheet would.

### 3. The runner: `guidelab replay`

A Python 3 program on the VM (Debian's `python3` and `python3-yaml`),
installed by the guidelab role beside `guidelab`. Python rather than bash
because it waits on two streams, the log and the tmux pane, and keeps state
per Pi.

```
guidelab replay unit1                      # lessons/unit-1-key/replay.yaml
guidelab replay unit2 --keep               # leave the Pis up if a step fails
guidelab replay --all                      # every scenario, one after another
guidelab replay unit1 --from "Restart"     # start partway (earlier steps run quickly, unchecked)
```

For each run:

1. **Start the Pis** with `guidelab new none --zone ... --no-attach`, and run
   each `root` setup.
2. **Open a tmux session** named `replay-<course>` with the guide on the left
   (`supershell guide http://apt.lab/guide/<course>.yaml --log ...`) and
   `supershell attach` on the right, as `guidelab new` does. You can
   `tmux -L guidelab attach -t replay-unit1` and watch.
3. **For each step:** wait for the log's `step` record to name it, run the
   step's `mistakes` first (each must give its coach line without
   completing), then the real action. Pass means a `completed` record within
   the time limit (60 s by default, `timeout:` per step). Fail means the time
   ran out, or the guide moved to a step the scenario didn't expect.
4. **On a failure:** save the guide pane, the shell pane and the last
   `conditions` record (which shows which condition is still false) to
   `screens/`, then stop the run (later steps would only fail in a chain)
   unless `--keep-going` was given.
5. **Throw the Pis away**, unless `--keep`.

Waiting reads the log through the instance's overlay
(`/var/lib/guidelab/instances/piN/root/home/pi/...`) on the VM, so nothing
extra runs under emulation. Prompts and editors are watched in the shell
pane with `tmux capture-pane`.

### 4. The report

Written to `/var/lib/guidelab/reports/<course>-<time>/`, and fetched to the
laptop by `guidelab-sync.sh --reports`:

```
# unit1 replay, 2026-12-09 14:02, 31 passed, 1 failed, 2 skipped, 18 min

supershell 0.6.0 (567ccfc) · course unit1 1.2.0 · image f62beb4e · zone blue

| # | Step                    | Result | Time | Notes |
|---|-------------------------|--------|------|-------|
| 1 | Open the guide          | pass   |  3 s |       |
| 9 | Choose a name           | pass   | 12 s | 2 of 2 mistakes coached |
| 14| The name in /etc/hosts  | FAIL   | 60 s | "/etc/hosts has the name on its 127.0.1.1 line" still false |
| 21| Join the zone's Wi-Fi   | skip   |      | needs-pi |

## Failure: step 14, The name in /etc/hosts
Typed: sudo nano /etc/hosts, then the keys ...
Guide said: (coach) The 127.0.1.1 line still says parrot ...
Screens: screens/14-guide.txt, screens/14-shell.txt
```

`report.json` holds the same thing for comparing two runs, for example
before and after a supershell change: same course, same scenario, and the
steps whose result changed.

## Choices (decided 2026-12-09: each as recommended)

1. **A log in supershell, or read the plain output instead?** The plain mode
   already prints cards, results and coach lines, so a runner could read that
   without any supershell change. Decided: the log, on by default with a
   default path; reading the plain output would break every time its wording
   or layout changes.
2. **Where scenarios live:** `lessons/unit-N-key/replay.yaml` in
   offline-lab-infra (recommended: they are answer keys), or a folder of their
   own.
3. **Mistakes per step:** test every coach rule (thorough, and slower: about
   one extra command per rule), or only the ones a scenario lists
   (recommended to start; the report can count the coach rules no scenario
   covers).
4. **The runner's home:** school-services-infra, beside `guidelab`
   (recommended: it drives instances), or supershell's repo as a dev tool.

## Order of work

1. The guide log in supershell (default path, `--log`, `--no-log`, the 1 MB
   roll-over), with an end-to-end test on the mock guide.
2. The runner with `type`, `answer`, `keys`, `skip` and the report, then a
   Unit 1 scenario as the first real test (no neighbor needed).
3. `reboot`, multiple Pis and `root` setup, then Units 2 and 3.
4. `mistakes`, and the coverage count of coach rules.
5. `--all` and the before-and-after comparison.

## Limits

- Under emulation a full Unit 1 replay should take about 15 to 20 minutes.
  That's a guess; the first run will measure it.
- It runs where guidelab runs: on the school network, with the admin key
  loaded (`docs/guidelab.md`).
- A passing replay shows the course works as the scenario plays it. It
  doesn't show a student will understand the step; that still takes a person.
