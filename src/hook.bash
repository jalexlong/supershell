# Supershell guide hook. Observes commands; never runs, wraps or blocks them.
#
# After every command line, bash runs PROMPT_COMMAND. If a guide is running
# (the session dir's `active` file names a live guide process), this appends
# one record describing the line that just ran to `events`. Otherwise it does
# nothing.
#
# Record: fields split by US (0x1f), ended by RS (0x1e):
#   shell pid, history number, exit status, PIPESTATUS, time entered (epoch
#   seconds, from bash's history), working directory, command text.
#
# Works on bash 3.2+ (macOS) and 5.x (Debian/Parrot). Safe to source twice.

if [ -z "${__ss_loaded-}" ]; then
__ss_loaded=1

if [ -z "${__ss_dir-}" ]; then
  __ss_dir=${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}
  __ss_dir="${__ss_dir%/}/supershell-${USER:-$(id -un)}"
fi
__ss_last=
__ss_started=

# Sets __ss_n, __ss_t and __ss_cmd from the newest history entry.
__ss_entry() {
  local h
  h=$(HISTTIMEFORMAT='%s ' builtin history 1) || return 1
  # "  42  1733300000 the command" (a "*" after the number marks an edited line)
  h=${h#"${h%%[![:space:]]*}"}
  __ss_n=${h%%[!0-9]*}
  [[ -n $__ss_n ]] || return 1
  h=${h#"$__ss_n"}
  h=${h#\*}
  h=${h#"${h%%[![:space:]]*}"}
  __ss_t=${h%% *}
  __ss_cmd=${h#* }
}

__ss_hook() {
  local __ss_st=$? __ss_ps="${PIPESTATUS[*]}" # must be first: the user's status
  if [[ -z $__ss_started ]]; then
    # First prompt: nothing has run in this shell yet. The newest entry came
    # from HISTFILE (an earlier session), so start counting after it.
    __ss_started=1
    __ss_entry && __ss_last=$__ss_n
    return 0
  fi
  [[ -e $__ss_dir/active ]] || return 0
  # The marker holds the guide's pid. A guide whose window was closed can't
  # remove it, so check the guide is still alive (kill -0 is a builtin: no fork).
  local __ss_gpid=
  { read -r __ss_gpid _ < "$__ss_dir/active"; } 2> /dev/null
  kill -0 "$__ss_gpid" 2> /dev/null || return 0
  __ss_entry || return 0
  [[ $__ss_n != "$__ss_last" ]] || return 0 # bare Enter: nothing new ran
  __ss_last=$__ss_n
  printf '%s\037%s\037%s\037%s\037%s\037%s\037%s\036' \
    "$$" "$__ss_n" "$__ss_st" "$__ss_ps" "$__ss_t" "$PWD" "$__ss_cmd" \
    >> "$__ss_dir/events" 2> /dev/null
  return 0
}

# First, so $? is still the status of the user's command. A string prepend
# also works when another tool made PROMPT_COMMAND an array (bash 5.1+).
PROMPT_COMMAND="__ss_hook${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
fi
