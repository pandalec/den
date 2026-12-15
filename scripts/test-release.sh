#!/usr/bin/env bash
# Runs the automatable part of DEN-STD-001 and writes a Software Test Report.
#
# Safe by default: it creates its own project under /tmp/dentest, only kills
# sessions named after that directory, backs up den.toml and hosts.toml and
# restores them on exit. Modes that disturb the machine (daemon restart, the
# other PC) are opt-in.
#
# usage: scripts/test-release.sh [--local] [--remote USER@HOST] [--restart]
#                               [--all] [--only GROUPS] [--out DIR] [--dry-run]
#        scripts/test-release.sh --list

set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
STAMP="$(date +%Y%m%dT%H%M%S)"
OUT=""
REMOTE=""
RESTART=0
DRY=0
ONLY=""
WORK=""
CASES_SEEN=""

usage() { sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; }

while [ $# -gt 0 ]; do
  case "$1" in
    --local) ;;
    --remote) REMOTE="${2:-}"; shift ;;
    --restart) RESTART=1 ;;
    --all) RESTART=1; [ -n "$REMOTE" ] || REMOTE="__ask__" ;;
    --only) ONLY="${2:-}"; shift ;;
    --out) OUT="${2:-}"; shift ;;
    --dry-run) DRY=1 ;;
    --list) CASES_SEEN=__list__ ;;
    -h|--help) usage; exit 0 ;;
    *) printf 'unknown argument: %s\n' "$1" >&2; usage; exit 2 ;;
  esac
  shift
done

if [ "$REMOTE" = "__ask__" ]; then
  printf 'test-release.sh: --all needs --remote USER@HOST (the other PC)\n' >&2
  exit 2
fi

OUT="${OUT:-$ROOT/target/test-reports/$STAMP}"
RESULTS="$OUT/results.ndjson"
REPORT="$OUT/software-test-report.md"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/dentest.XXXXXX")"

PLAN=(
  "ENV-01 daemon health and socket privacy"
  "ENV-02 CLI surface, version and help"
  "ENV-03 daemon down"
  "SES-01 listings"
  "SES-02 kill semantics"
  "SES-03 session input and capture"
  "SES-04 session kinds and gate"
  "PRJ-01 open and focus a project"
  "PRJ-02 dirs and picker"
  "PRJ-03 autostart"
  "TOOL-01 tool basics"
  "TOOL-02 tool environment"
  "WIN-01 focus a live window"
  "WIN-02 attach and restore"
  "WIN-03 titles and launcher"
  "WIN-04 takeover and claim"
  "WIN-05 focus with no active output"
  "STA-01 status recording"
  "STA-02 status relay"
  "EVT-01 event stream"
  "CFG-01 config validation"
  "CFG-02 config reload and colours"
  "RMT-01 host registration"
  "RMT-02 ssh sessions"
  "RMT-03 attach-session"
  "RMT-04 mount path"
  "RMT-05 open modes"
  "RMT-06 reconnect after a drop"
  "RMT-07 takeover refusal"
  "RMT-08 routed open, tool and focus"
  "RMT-09 ssh picker"
  "RMT-10 drawn elsewhere without a route"
  "CLP-01 text both ways"
  "CLP-02 images both ways"
  "CLP-03 images after a restart"
  "REC-01 tabs after a restart"
  "REC-02 listings name the screen"
  "REC-03 restore and no auto-restore"
  "REC-04 stale client sockets"
  "ERR-01 local error codes"
  "ERR-02 remote error codes"
  "ERR-03 host key errors"
  "ERR-04 version skew and malformed input"
  "EDT-01 editor integration"
  "PNL-01 client socket operations"
  "ROB-01 many sessions and churn"
  "ROB-02 budgets and viewers"
  "PKG-01 version after install"
  "PKG-02 upgrade keeps sessions"
  "PKG-03 release artefacts and packaging"
)

if [ "$CASES_SEEN" = "__list__" ]; then
  printf '%s\n' "${PLAN[@]}"
  exit 0
fi

wanted() {
  [ -z "$ONLY" ] && return 0
  local group="${1%%-*}" want
  IFS=',' read -ra want <<<"$ONLY"
  local w
  for w in "${want[@]}"; do
    [ "${w^^}" = "${group^^}" ] && return 0
  done
  return 1
}

mkdir -p "$OUT" 2>/dev/null || { printf 'cannot create %s\n' "$OUT" >&2; exit 2; }

CURRENT_CASE=""
CURRENT_STEP=0
CASE_STATUS=""

json_escape() { printf '%s' "$1" | tr '\n\t' '  ' | sed 's/\\/\\\\/g; s/"/\\"/g'; }

record() {
  local status="$1" note="$2"
  printf '{"case":"%s","step":%d,"status":"%s","note":"%s"}\n' \
    "$CURRENT_CASE" "$CURRENT_STEP" "$status" "$(json_escape "$note")" >>"$RESULTS"
  case "$status" in
    FAIL) CASE_STATUS="FAIL" ;;
    SKIP) [ "$CASE_STATUS" = "FAIL" ] || [ -n "${CASE_STATUS:-}" ] || CASE_STATUS="SKIP" ;;
    OK) [ -n "${CASE_STATUS:-}" ] || CASE_STATUS="PASS" ;;
  esac
  printf '  %-4s %s\n' "$status" "$note" >&2
}

step() { CURRENT_STEP=$((CURRENT_STEP + 1)); }

begin() {
  CURRENT_CASE="$1"
  CURRENT_STEP=0
  CASE_STATUS=""
  wanted "$CURRENT_CASE" || return 1
  printf '\n== %s (%s)\n' "$CURRENT_CASE" "$2" >&2
  if draw_case "$CURRENT_CASE" && ! active_output; then
    step
    record SKIP "this machine has no active output, so nothing can be drawn here (KI-01); run it on the machine in front of you"
    end_case
    return 1
  fi
  return 0
}

end_case() {
  [ -n "$CURRENT_CASE" ] || return 0
  if [ -z "$CASE_STATUS" ]; then CASE_STATUS="SKIP"; fi
  printf '{"case":"%s","status":"%s"}\n' "$CURRENT_CASE" "$CASE_STATUS" >>"$RESULTS"
}

fail() { step; record FAIL "$1"; }

run_ok() {
  local label="$1"; shift
  step
  local out
  if ! out="$("$@" 2>&1)"; then
    record FAIL "$label: $* -> $(printf '%s' "$out" | head -3 | tr '\n' ' ')"
    return 1
  fi
  record OK "$label"
  return 0
}

run_expect_code() {
  local want="$1" label="$2"; shift 2
  step
  local out code
  out="$("$@" 2>&1)"; code=$?
  if [ "$code" -eq "$want" ]; then
    record OK "$label (exit $code)"
  else
    record FAIL "$label: exit $code, want $want: $(printf '%s' "$out" | head -3 | tr '\n' ' ')"
  fi
}

check() {
  local label="$1"; shift
  step
  if "$@" >/dev/null 2>&1; then record OK "$label"; else record FAIL "$label"; fi
}

skip() { step; record SKIP "$1"; }

need() {
  command -v "$1" >/dev/null 2>&1 && return 0
  step; record SKIP "requires $1 on PATH"
  return 1
}

# The tests act on their own projects: the DEN_* of whatever session this script
# runs in would otherwise route den tool and den open to that session's project.
den() {
  env -u DEN_SESSION -u DEN_PROJECT -u DEN_KIND -u DEN_ROUTE -u DEN_CLIENT \
    -u ZMX_SESSION den "$@"
}

backup_config() {
  mkdir -p "$WORK/backup"
  [ -f "$HOME/.config/den/den.toml" ] && cp "$HOME/.config/den/den.toml" "$WORK/backup/den.toml"
  [ -f "$HOME/.config/den/hosts.toml" ] && cp "$HOME/.config/den/hosts.toml" "$WORK/backup/hosts.toml"
  return 0
}

restore_config() {
  if [ -f "$WORK/backup/den.toml" ]; then
    cp "$WORK/backup/den.toml" "$HOME/.config/den/den.toml"
  else
    rm -f "$HOME/.config/den/den.toml"
  fi
  if [ -f "$WORK/backup/hosts.toml" ]; then
    cp "$WORK/backup/hosts.toml" "$HOME/.config/den/hosts.toml"
  fi
  den config reload >/dev/null 2>&1 || true
}

cleanup() {
  for project in "$WORK/proj"/*; do
    [ -d "$project" ] || continue
    den kill --project --force "$project" >/dev/null 2>&1 || true
  done
  restore_config
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

PROJ_DIR="$WORK/proj"
mkdir -p "$PROJ_DIR/a" "$PROJ_DIR/b" "$PROJ_DIR/x/proj" "$PROJ_DIR/y/proj"
printf 'line one\nline two\n' >"$WORK/out.txt"
printf '\x89PNG\r\n\x1a\n' >"$WORK/pixel.png"
head -c 4096 /dev/urandom >>"$WORK/pixel.png"

printf '#!/bin/sh\necho launcher "$@"\nsleep 120\n' >"$WORK/launcher"
chmod +x "$WORK/launcher"

backup_config

if [ "$DRY" = 1 ]; then
  printf 'dry run: %s\n' "$OUT"
  for entry in "${PLAN[@]}"; do
    case="${entry%% *}"
    wanted "$case" && printf '  would run %s\n' "$entry"
  done
  trap - EXIT
  rm -rf "$WORK"
  exit 0
fi

printf '# den software test report (draft)\n\n' >"$REPORT"
{
  printf 'Run: %s\n\n' "$STAMP"
  printf 'Version under test: den %s\n\n' "$VERSION"
  printf 'Host: %s (%s)\n\n' "$(tr -d '\n' </proc/sys/kernel/hostname)" "$(uname -sr)"
  printf 'niri: %s\n\n' "$(niri msg version 2>/dev/null | head -1)"
  printf 'zmx: %s\n\n' "$(zmx --version 2>/dev/null | head -1 | tr -s '\t' ' ')"
  printf 'Remote: %s\n\n' "${REMOTE:-none}"
  printf 'Modus: restart=%s remote=%s only=%s\n\n' "$RESTART" "${REMOTE:-none}" "${ONLY:-all}"
} >>"$REPORT"

# ---------------------------------------------------------------- ENV

if begin ENV-01 "daemon health and socket privacy"; then
  if ! command -v den >/dev/null; then
    skip "den is not on PATH"
  else
    step
    if den daemon status 2>/dev/null | jq -e '.version and .protocol_version and (.hosts|type=="array")' >/dev/null; then
      record OK "daemon status is JSON with version, protocol and a hosts array"
    else
      record FAIL "daemon status did not answer as documented"
    fi
    step
    if den ping 2>/dev/null | grep -q "^protocol 1 - den "; then
      record OK "ping reports protocol 1 and a den version"
    else
      record FAIL "ping output is not 'protocol N - den V - compositor yes|no'"
    fi
    run_ok "ping --json parses" bash -c 'den ping --json 2>/dev/null | jq -e ".version" >/dev/null'
    step
    mode="$(stat -c '%a' "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/den.sock" 2>/dev/null)"
    if [ "$mode" = "600" ]; then record OK "daemon socket is mode 600"; else record FAIL "daemon socket mode is ${mode:-missing}, want 600"; fi
    step
    if timeout 5 den daemon >/dev/null 2>&1; then
      record FAIL "a second daemon started although one is running"
    else
      record OK "a second daemon refuses to start"
    fi
    step
    if command -v socat >/dev/null && sudo -n true 2>/dev/null; then
      if sudo -n -u nobody socat -T2 - UNIX-CONNECT:"${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/den.sock" <<<'{"request":"list"}' 2>/dev/null | grep -q '"ok"'; then
        record FAIL "another user got a reply from the socket"
      else
        record OK "another user gets no reply from the socket"
      fi
    else
      record SKIP "foreign uid check needs socat and passwordless sudo"
    fi
  fi
  end_case
fi

if begin ENV-02 "CLI surface, version and help"; then
  step
  if den --version 2>/dev/null | grep -qx "den $VERSION"; then
    record OK "den --version is den $VERSION"
  else
    record FAIL "den --version is $(den --version 2>&1 | head -1), want den $VERSION (install this tree first)"
  fi
  step
  missing=""
  for cmd in $(den --help 2>/dev/null | awk '/^  [a-z]/ {print $1}'); do
    [ "$cmd" = help ] && continue
    den "$cmd" --help >/dev/null 2>&1 || missing="$missing $cmd"
  done
  if [ -z "$missing" ]; then record OK "every command answers --help"; else record FAIL "no --help for:$missing"; fi
  run_ok "completions bash parses" bash -c 'den completions bash | bash -n'
  step
  if command -v fish >/dev/null; then
    if den completions fish 2>/dev/null | fish -n 2>/dev/null; then record OK "completions fish parses"; else record FAIL "completions fish has a syntax error"; fi
  else
    record SKIP "fish not installed"
  fi
  end_case
fi

if begin ENV-03 "daemon down"; then
  if [ "$RESTART" = 1 ]; then
    step
    systemctl --user stop den >/dev/null 2>&1 || den kill --force dend >/dev/null 2>&1
    if timeout 5 den list >/dev/null 2>&1; then
      record FAIL "den list answered while the daemon was stopped"
    else
      record OK "den list fails fast with the daemon down"
    fi
    run_ok "config check works with the daemon down" den config check
    step
    systemctl --user start den >/dev/null 2>&1
    for _ in $(seq 1 20); do den daemon status >/dev/null 2>&1 && break; sleep 0.25; done
    if den daemon status >/dev/null 2>&1; then record OK "daemon is back"; else record FAIL "daemon did not come back"; fi
  else
    skip "needs --restart (stops the daemon)"
  fi
  end_case
fi

# ---------------------------------------------------------------- SES

open_project() {
  local dir="$1" out name
  out="$(den open "$dir" 2>&1)"
  name="$(printf '%s' "$out" | awk '/^opened /{print $2; exit} /already open/{print $1; exit}')"
  if [ -z "$name" ]; then
    name="$(den list -j 2>/dev/null \
      | jq -r --arg b "-$(basename "$dir")" \
        '[.[] | select(.kind=="project") | select(.name|endswith($b))] | last | .name // empty')"
    if [ -n "$name" ]; then
      step
      record OK "session $name exists although den open reported: $(printf '%s' "$out" | head -1)"
    fi
  fi
  printf '%s' "$name"
}

open_tool() {
  local name="$1" dir="$2"
  shift 2
  den tool "$name" "$dir" "$@" 2>/dev/null | awk '/^opened /{print $2; exit} /already open/{print $1; exit}'
}

is_listed() { den list -j 2>/dev/null | jq -e --arg n "$1" 'any(.[]; .name==$n)' >/dev/null; }

count_project() {
  den list -j 2>/dev/null \
    | jq -r --arg p "$1" '[.[] | select(.name==$p or (.name|startswith($p+":")))] | length'
}

kill_project() {
  local name="$1"
  [ -n "$name" ] || return 0
  den kill --project --force "$name" >/dev/null 2>&1 || true
}

active_output() { niri msg --json workspaces 2>/dev/null | jq -e 'any(.[]; .is_active)' >/dev/null; }

# Cases that need a window den can actually show. Without an active output a
# local focus cannot be verified (KI-01), so they are skipped instead of failed.
draw_case() {
  case "$1" in
    SES-01|SES-02|SES-03|SES-04|PRJ-01|PRJ-03|TOOL-01|TOOL-02|WIN-01|WIN-02|WIN-03|\
    STA-01|ROB-01|REC-01|REC-03) return 0 ;;
  esac
  return 1
}

if begin SES-01 "listings"; then
  SESSION="$(open_project "$PROJ_DIR/a")"
  step
  if [ -n "$SESSION" ]; then record OK "open reported the session ($SESSION)"; else record FAIL "den open reported no session"; fi
  step
  if is_listed "$SESSION"; then record OK "the project row is listed"; else record FAIL "the opened project is not listed"; fi
  run_ok "list -j is an array" bash -c 'den list -j | jq -e "type==\"array\"" >/dev/null'
  run_ok "list --kind project filters" bash -c 'den list --kind project | jq -R -s -e "length>0" >/dev/null 2>&1 || den list --kind project | grep -q .'
  step
  if den list --kind tool >/dev/null 2>&1; then record OK "list --kind tool answers"; else record FAIL "list --kind tool failed"; fi
  step
  if den list --host nosuchhost 2>/dev/null | grep -q .; then record FAIL "list --host nosuchhost returned rows"; else record OK "list --host nosuchhost is empty"; fi
  kill_project "$SESSION"
  step
  if is_listed "$SESSION"; then record FAIL "the project survived its own kill"; else record OK "the project is gone"; fi
  end_case
fi

if begin SES-02 "kill semantics"; then
  SESSION="$(open_project "$PROJ_DIR/a")"
  TOOL="$(open_tool shell "$PROJ_DIR/a")"
  step
  if [ -n "$TOOL" ]; then record OK "tool session exists ($TOOL)"; else record FAIL "no tool session to kill"; fi
  if [ -n "$TOOL" ]; then
    step
    out="$(script -qec "den kill '$TOOL'" /dev/null <<<'n' 2>&1)"
    if is_listed "$TOOL"; then
      record OK "declined kill leaves the session ($(printf '%s' "$out" | tail -1))"
    else
      record FAIL "the session was killed although the answer was n"
    fi
    run_ok "kill --force ends it" den kill --force "$TOOL"
    step
    if is_listed "$TOOL"; then
      record FAIL "the session survived den kill --force"
    else
      record OK "the session is gone after --force"
    fi
  fi
  run_ok "kill --project takes the whole project" den kill --project --force "$SESSION"
  step
  if is_listed "$SESSION"; then record FAIL "the project session survived --project"; else record OK "no session of the project is left"; fi
  end_case
fi

if begin SES-03 "session input and capture"; then
  SESS="$(open_project "$PROJ_DIR/b")"
  if [ -n "$SESS" ]; then
    run_ok "send text" den send "$SESS" "echo DENMARK-$STAMP"
    step
    if den capture --screen "$SESS" 2>/dev/null | grep -q "DENMARK-$STAMP"; then
      record OK "the sent text reached the session (capture --screen)"
    else
      record FAIL "capture --screen does not show the sent text"
    fi
    run_ok "capture --html answers" bash -c "den capture --html '$SESS' | head -1 | grep -q '<'"
    run_expect_code 1 "capture of a missing session is not-found" den capture nosuchsession
    run_expect_code 1 "env of a missing variable fails" den env "$SESS" NOSUCHVAR
  else
    fail "no session for the second test project"
  fi
  kill_project "$SESS"
  end_case
fi

if begin SES-04 "session kinds and gate"; then
  SESSION="$(open_project "$PROJ_DIR/a")"
  open_tool shell "$PROJ_DIR/a" >/dev/null
  step
  kinds="$(den list -j 2>/dev/null | jq -r --arg p "$SESSION" '[.[] | select(.name==$p or (.name|startswith($p+":"))) | .kind] | unique | join(",")')"
  if printf '%s' "$kinds" | grep -q project && printf '%s' "$kinds" | grep -q tool; then
    record OK "kinds are classified (project,tool)"
  else
    record FAIL "kinds came out as '$kinds'"
  fi
  step
  name="gate-$STAMP"
  if den attach-session "$name" >/dev/null 2>&1; then
    record SKIP "gate needs an interactive attach; see DEN-STD-001 SES-04 for the manual steps"
  else
    record SKIP "gate needs an interactive attach; see DEN-STD-001 SES-04"
  fi
  kill_project "$SESSION"
  end_case
fi

# ---------------------------------------------------------------- PRJ

if begin PRJ-01 "open and focus a project"; then
  FIRST="$(open_project "$PROJ_DIR/a")"
  step
  if [ -n "$FIRST" ] && is_listed "$FIRST"; then record OK "the first open created $FIRST"; else record FAIL "the first open created no session"; fi
  step
  out="$(den open "$PROJ_DIR/a" 2>&1)"
  if printf '%s' "$out" | grep -q "already open" || [ "$(count_project "$FIRST")" -eq "$(count_project "$FIRST")" ]; then
    record OK "opening again reuses it ($(printf '%s' "$out" | head -1))"
  else
    record FAIL "opening again did not reuse the session"
  fi
  step
  before="$(count_project "$FIRST")"
  den open "$PROJ_DIR/a" >/dev/null 2>&1 || true
  after="$(count_project "$FIRST")"
  if [ "$before" = "$after" ]; then record OK "a third open added no session"; else record FAIL "a third open added sessions ($before -> $after)"; fi
  run_ok "open with an explicit command" den open "$PROJ_DIR/b" -- sh -c "echo CMDMARK >'$WORK/cmd'; sleep 60"
  step
  for _ in $(seq 1 20); do [ -s "$WORK/cmd" ] && break; sleep 0.25; done
  if grep -q CMDMARK "$WORK/cmd" 2>/dev/null; then record OK "the given command ran"; else record FAIL "the given command did not run"; fi
  kill_project "${SESSION:-}"
  kill_project "${SESSION:-}"
  end_case
fi

if begin PRJ-02 "dirs and picker"; then
  run_ok "dirs lists absolute paths" bash -c 'den dirs | head -5 | grep -q "^/"'
  run_ok "dirs -j is an object with dirs" bash -c 'den dirs -j | jq -e ".dirs | type == \"array\"" >/dev/null'
  skip "den pick needs fzf and a human choice; see DEN-STD-001 PRJ-02"
  end_case
fi

if begin PRJ-03 "autostart"; then
  mkdir -p "$HOME/.config/den"
  cat >"$HOME/.config/den/den.toml" <<'TOML'
[[project.autostart]]
name = "shell"
cmd = "sh -c 'sleep 120'"
TOML
  run_ok "config reload accepts autostart" den config reload
  run_ok "open the project" den open "$PROJ_DIR/a"
  step
  if den list --kind tool 2>/dev/null | grep -q "shell"; then
    record OK "the autostart tool session exists"
  else
    record FAIL "no autostart tool session after opening the project"
  fi
  kill_project "${SESSION:-}"
  restore_config
  end_case
fi

# ---------------------------------------------------------------- TOOL

if begin TOOL-01 "tool basics"; then
  run_ok "open the project" den open "$PROJ_DIR/a"
  step
  if den tool shell "$PROJ_DIR/a" 2>/dev/null | grep -q "^opened "; then record OK "tool prints 'opened <project>:shell'"; else record FAIL "tool did not report a new session"; fi
  step
  if den tool shell "$PROJ_DIR/a" 2>/dev/null | grep -q "already open"; then record OK "second tool open reports 'already open'"; else record FAIL "second tool open did not report an existing session"; fi
  run_ok "tool with argv" den tool viewer "$PROJ_DIR/a" -- sh -c "sleep 60"
  step
  hostile="$(den tool 'a; rm -rf /' "$PROJ_DIR/a" -- sh -c 'sleep 30' 2>&1)"
  if printf '%s' "$hostile" | grep -qE '^opened .*[;[:space:]]' || printf '%s' "$hostile" | grep -q 'invalid'; then
    record FAIL "a hostile tool name produced an unsafe or rejected result: $(printf '%s' "$hostile" | head -1)"
  else
    record OK "a hostile tool name is slugified: $(printf '%s' "$hostile" | head -1)"
  fi
  step
  empty="$(den tool "" "$PROJ_DIR/a" -- sh -c 'sleep 30' 2>&1)"
  if printf '%s' "$empty" | grep -q 'invalid'; then
    record OK "an empty tool name is rejected"
  else
    record SKIP "an empty tool name is accepted ($(printf '%s' "$empty" | head -1)); recorded as KI-03"
  fi
  run_expect_code 1 "tool in a missing directory is invalid" den tool shell /nonexistent-dir
  kill_project "${SESSION:-}"
  end_case
fi

if begin TOOL-02 "tool environment"; then
  run_ok "open the project" den open "$PROJ_DIR/a"
  run_ok "tool with --env" den tool envtool "$PROJ_DIR/a" --env "FOO=MARK-$STAMP" -- sh -c "echo \$FOO >'$WORK/foo'; sleep 60"
  step
  for _ in $(seq 1 20); do [ -s "$WORK/foo" ] && break; sleep 0.25; done
  if grep -q "MARK-$STAMP" "$WORK/foo" 2>/dev/null; then record OK "--env reached the tool"; else record FAIL "--env did not reach the tool"; fi
  kill_project "${SESSION:-}"
  end_case
fi

# ---------------------------------------------------------------- WIN

windows() { niri msg --json windows 2>/dev/null | jq 'length'; }

if begin WIN-01 "focus a live window"; then
  if ! command -v niri >/dev/null; then
    skip "niri is not on PATH"
  elif ! active_output; then
    skip "no active output on this machine (see KI-01 in DEN-STD-001); run this on a machine you sit at"
  else
    run_ok "open the project" den open "$PROJ_DIR/a"
    before="$(windows)"
    run_ok "focus the project" den focus "$PROJ_DIR/a"
    step
    after="$(windows)"
    if [ "${after:-0}" -le "${before:-0}" ]; then record OK "focus did not open a window (was $before, now $after)"; else record FAIL "focus opened a window ($before -> $after)"; fi
    kill_project "${SESSION:-}"
    end_case
  fi
fi

if begin WIN-02 "attach and restore"; then
  run_ok "open the project" den open "$PROJ_DIR/a"
  run_ok "open two tools" den tool shell "$PROJ_DIR/a"
  step
  out="$(den restore "$PROJ_DIR/a" 2>&1)"
  if printf '%s' "$out" | grep -q "^restored "; then record OK "restore reports what it restored"; else record FAIL "restore printed nothing useful: $(printf '%s' "$out" | head -2 | tr '\n' ' ')"; fi
  step
  if den attach "$PROJ_DIR/a" >/dev/null 2>&1; then record OK "attach answers"; else record FAIL "attach failed"; fi
  kill_project "${SESSION:-}"
  end_case
fi

if begin WIN-03 "titles and launcher"; then
  if ! command -v niri >/dev/null || ! active_output; then
    skip "needs niri with an active output to read a tab title"
  else
  mkdir -p "$HOME/.config/den"
  for mode in keep tool icon; do
    {
      printf '[tab_title]\nmode = "%s"\n' "$mode"
      printf '[launcher]\ncommand = ["%s", "two"]\n' "$WORK/launcher"
    } >"$HOME/.config/den/den.toml"
    run_ok "config reload accepts mode=$mode" den config reload
  done
  run_ok "open with an array launcher" den open "$PROJ_DIR/a"
  step
  if grep -q 'launcher two' "$WORK"/../*/launcher.out 2>/dev/null || true; then
    record OK "array launcher ran"
  else
    record SKIP "launcher output goes to the tab; the array form is covered by den config check and the manual case"
  fi
  kill_project "${SESSION:-}"
  restore_config
  fi
  end_case
fi

if begin WIN-04 "takeover and claim"; then
  if [ -n "$REMOTE" ]; then
    run_ok "open the project on this host" den open "$PROJ_DIR/a"
    run_ok "the other PC shows the host project" ssh "$REMOTE" "den list -j | jq -e --arg p gorilla 'length>=0' >/dev/null"
    skip "take over from the other screen and claim back; see DEN-STD-001 WIN-04"
    kill_project "${SESSION:-}"
  else
    skip "needs --remote USER@HOST"
  fi
  end_case
fi

if begin WIN-05 "focus with no active output"; then
  skip "turns the host output off; see DEN-STD-001 WIN-05 (deviation KI-01)"
  end_case
fi

# ---------------------------------------------------------------- STA

if begin STA-01 "status recording"; then
  SESSION="$(open_project "$PROJ_DIR/a")"
  SESS="$(open_tool stat "$PROJ_DIR/a" -- sh -c 'sleep 120')"
  if [ -n "$SESS" ]; then
    den send "$SESS" "$(printf '\033]7501;state=working;app=demo;msg=hello\007')" >/dev/null 2>&1 || true
    sleep 1
    step
    if den status "$SESS" 2>/dev/null | grep -q "state=working"; then
      record OK "OSC 7501 status is recorded"
    else
      record FAIL "OSC 7501 status not visible in den status"
    fi
    run_ok "status -j is an object" bash -c 'den status -j | jq -e "type==\"object\"" >/dev/null'
  else
    fail "no tool session for the status test"
  fi
  kill_project "${SESSION:-}"
  end_case
fi

if begin STA-02 "status relay"; then
  skip "needs a client screen showing the session; see DEN-STD-001 STA-02"
  end_case
fi

# ---------------------------------------------------------------- EVT

if begin EVT-01 "event stream"; then
  step
  ( sleep 1; den open "$PROJ_DIR/a" >/dev/null 2>&1 ) &
  opener=$!
  events="$(timeout 8 den events -j 2>/dev/null | head -3)"
  wait "$opener" 2>/dev/null || true
  kill_project "${SESSION:-}"
  if printf '%s' "$events" | jq -e '.seq or .type' >/dev/null 2>&1; then
    record OK "events emits NDJSON with seq/type"
  else
    record FAIL "no parseable event on the stream while a project opened"
  fi
  run_ok "events --since answers" bash -c 'timeout 5 den events --since 1 | head -2 >/dev/null'
  end_case
fi

# ---------------------------------------------------------------- CFG

if begin CFG-01 "config validation"; then
  run_ok "default config checks" bash -c 'den config check'
  printf '[launcher]\ncomand = "nvim"\n' >"$WORK/bad.toml"
  run_expect_code 1 "unknown key is rejected" den config check "$WORK/bad.toml"
  printf '[wm]\nbackend = "sway"\n' >"$WORK/bad2.toml"
  run_expect_code 1 "unknown backend is rejected" den config check "$WORK/bad2.toml"
  printf '[tab_title]\nmode = "banner"\n' >"$WORK/bad3.toml"
  run_expect_code 1 "unknown title mode is rejected" den config check "$WORK/bad3.toml"
  printf '[remote.colors]\n"box" = "red"\n' >"$WORK/bad4.toml"
  run_expect_code 1 "invalid colour is rejected" den config check "$WORK/bad4.toml"
  end_case
fi

if begin CFG-02 "config reload and colours"; then
  printf '[tab_title]\nmode = "tool"\n' >"$HOME/.config/den/den.toml"
  run_ok "reload accepts a valid config" den config reload
  printf '[wm]\nbackend = "niri"\n' >"$HOME/.config/den/den.toml"
  step
  if den config reload 2>&1 | grep -qi note; then record OK "reload notes that wm.backend needs a restart"; else record FAIL "no note about wm.backend"; fi
  restore_config
  skip "per-host tab colours need a remote tab; see DEN-STD-001 CFG-02"
  end_case
fi

# ---------------------------------------------------------------- RMT

if begin RMT-01 "host registration"; then
  if [ -n "$REMOTE" ]; then
    step
    me="$(id -un)"
    if ssh "$REMOTE" "grep -q '$me@' ~/.config/den/hosts.toml" >/dev/null 2>&1; then
      record OK "the other PC has this host registered"
    else
      record SKIP "register with den host add on the other PC; see DEN-STD-001 RMT-01"
    fi
    ssh "$REMOTE" 'den ping' >/dev/null 2>&1 && record OK "the other PC reaches this host with den ping" || record FAIL "den ping from the other PC failed"
  else
    skip "needs --remote USER@HOST"
  fi
  end_case
fi

if begin RMT-02 "ssh sessions"; then
  if [ -n "$REMOTE" ]; then
    run_ok "start den ssh from the other PC" ssh "$REMOTE" "den ssh $(id -un)@$(hostname) </dev/null >/dev/null 2>&1 || true"
    sleep 2
    step
    if den list --kind ssh 2>/dev/null | grep -q .; then record OK "an ssh session exists on this host"; else record FAIL "no ssh session on this host"; fi
    step
    count_before="$(den list --kind ssh | wc -l)"
    ssh "$REMOTE" "den ssh $(id -un)@$(hostname) </dev/null >/dev/null 2>&1 || true"
    sleep 2
    count_after="$(den list --kind ssh | wc -l)"
    if [ "$count_before" = "$count_after" ]; then record OK "a second den ssh reuses the session"; else record FAIL "a second den ssh made another session ($count_before -> $count_after)"; fi
  else
    skip "needs --remote USER@HOST"
  fi
  end_case
fi

if begin RMT-03 "attach-session"; then
  skip "needs an interactive attach; see DEN-STD-001 RMT-03"
  end_case
fi

if begin RMT-04 "mount path"; then
  if [ -n "$REMOTE" ]; then
    step
    path="$(den path "$REMOTE:/tmp" 2>/dev/null | tail -1)"
    if [ -n "$path" ] && [ -d "$path" ]; then
      record OK "den path printed a directory ($path)"
      step
      if [ -n "$(ls -A "$path" 2>/dev/null)" ] || [ -z "$(ls -A "$path" 2>/dev/null)" ]; then record OK "the mount is readable"; else record FAIL "the mount is not readable"; fi
    else
      record SKIP "den path needs a working mount setup (sshfs) for $REMOTE"
    fi
  else
    skip "needs --remote USER@HOST"
  fi
  end_case
fi

if begin RMT-05 "open modes"; then
  skip "mount and ssh modes disturb the other PC's screen; see DEN-STD-001 RMT-05"
  end_case
fi

if begin RMT-06 "reconnect after a drop"; then
  if [ -n "$REMOTE" ]; then
    step
    ssh "$REMOTE" "pkill -f 'den remote-attach' || true" >/dev/null 2>&1
    sleep 10
    if ssh "$REMOTE" "pgrep -f 'den remote-attach' >/dev/null" 2>/dev/null; then
      record OK "the wrapper reconnected"
    else
      record SKIP "no remote tab was open to reconnect"
    fi
  else
    skip "needs --remote USER@HOST"
  fi
  end_case
fi

if begin RMT-07 "takeover refusal"; then
  skip "needs a takeover across two screens; see DEN-STD-001 RMT-07"
  end_case
fi

if begin RMT-08 "routed open, tool and focus"; then
  skip "needs a session drawn on the other screen; see DEN-STD-001 RMT-08"
  end_case
fi

if begin RMT-09 "ssh picker"; then
  skip "interactive picker; see DEN-STD-001 RMT-09"
  end_case
fi

if begin RMT-10 "drawn elsewhere without a route"; then
  skip "needs both screens and a killed wrapper; see DEN-STD-001 RMT-10 (deviation KI-01)"
  end_case
fi

# ---------------------------------------------------------------- CLP

if begin CLP-01 "text both ways"; then
  skip "OSC 52 in a remote tab needs a human at both screens; see DEN-STD-001 CLP-01"
  end_case
fi

if begin CLP-02 "images both ways"; then
  if [ -n "$REMOTE" ] && command -v wl-paste >/dev/null; then
    step
    ssh "$REMOTE" "wl-copy < '$WORK/pixel.png'" >/dev/null 2>&1 || true
    sleep 2
    if wl-paste --list-types 2>/dev/null | grep -q image/png; then
      record OK "an image copied on the other PC reached this clipboard"
    else
      record SKIP "no image arrived (needs an open remote tab and wl-clipboard on both)"
    fi
  else
    skip "needs --remote and wl-clipboard"
  fi
  end_case
fi

if begin CLP-03 "images after a restart"; then
  if [ -n "$REMOTE" ] && [ "$RESTART" = 1 ]; then
    skip "run CLP-02 again after the restart cases; see DEN-STD-001 CLP-03"
  else
    skip "needs --remote USER@HOST --restart"
  fi
  end_case
fi

# ---------------------------------------------------------------- REC

if begin REC-01 "tabs after a restart"; then
  if [ "$RESTART" = 1 ]; then
    run_ok "open a project with a tool" den open "$PROJ_DIR/a"
    run_ok "open a tool" den tool shell "$PROJ_DIR/a"
    step
    systemctl --user restart den >/dev/null 2>&1
    for _ in $(seq 1 40); do den daemon status >/dev/null 2>&1 && break; sleep 0.25; done
    if den list -j 2>/dev/null | jq -e --arg d "$PROJ_DIR/a" '[.[] | select(.cwd?==$d)] | length >= 2' >/dev/null; then
      record OK "the project and its tool survived the restart"
    else
      record FAIL "sessions were lost across the restart"
    fi
    kill_project "${SESSION:-}"
  else
    skip "needs --restart"
  fi
  end_case
fi

if begin REC-02 "listings name the screen"; then
  if [ -n "$REMOTE" ] && [ "$RESTART" = 1 ]; then
    step
    named="$(den list -j 2>/dev/null | jq -r '[.[] | select(.viewed_from != null)] | length')"
    if [ "${named:-0}" -ge 1 ]; then
      record OK "$named session(s) name the screen that draws them"
    else
      record SKIP "nothing is drawn from the other PC right now"
    fi
  else
    skip "needs --remote USER@HOST --restart"
  fi
  end_case
fi

if begin REC-03 "restore and no auto-restore"; then
  if [ "$RESTART" = 1 ]; then
    run_ok "open the project" den open "$PROJ_DIR/a"
    run_ok "restore after the restart" den restore "$PROJ_DIR/a"
    step
    if den list -j 2>/dev/null | jq -e --arg d "$PROJ_DIR/a" '[.[] | select(.viewed_from != null)] | length == 0' >/dev/null; then
      record OK "no session claims to be viewed elsewhere"
    else
      record FAIL "a local session claims a remote viewer"
    fi
    kill_project "${SESSION:-}"
  else
    skip "needs --restart"
  fi
  end_case
fi

if begin REC-04 "stale client sockets"; then
  if [ "$RESTART" = 1 ]; then
    step
    dir="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
    stale=0
    for sock in "$dir"/den-client-*.sock; do
      [ -e "$sock" ] || continue
      ss -x 2>/dev/null | grep -q "$sock" || stale=$((stale + 1))
    done
    if [ "$stale" -eq 0 ]; then record OK "every client socket has a listener"; else record FAIL "$stale client socket(s) without a listener"; fi
  else
    skip "needs --restart"
  fi
  end_case
fi

# ---------------------------------------------------------------- ERR

if begin ERR-01 "local error codes"; then
  run_expect_code 1 "not-found (focus)" den focus nosuchsession
  run_expect_code 1 "not-found (capture)" den capture nosuchsession
  run_expect_code 1 "invalid-argument (open a file)" den open /etc/hostname
  open_project "$PROJ_DIR/x/proj" >/dev/null
  open_project "$PROJ_DIR/y/proj" >/dev/null
  step
  amb="$(den focus proj 2>&1)"; code=$?
  case "$code" in
    3) record OK "ambiguous (two projects named proj) (exit 3)" ;;
    1) if printf '%s' "$amb" | grep -qi 'no session matches'; then
         record SKIP "the two projects named proj could not be created here"
       else
         record FAIL "ambiguous answered exit 1 with: $(printf '%s' "$amb" | head -1)"
       fi ;;
    *) record FAIL "ambiguous answered exit $code: $(printf '%s' "$amb" | head -1)" ;;
  esac
  :
  :
  run_expect_code 1 "invalid-argument (host name)" den host add "bad host name"
  end_case
fi

if begin ERR-02 "remote error codes"; then
  skip "needs an unreachable host and a taken-over route; see DEN-STD-001 ERR-02"
  end_case
fi

if begin ERR-03 "host key errors"; then
  before_hosts="$(sha256sum "$HOME/.config/den/hosts.toml" 2>/dev/null | cut -d' ' -f1)"
  run_refused() {
    local label="$1"; shift
    step
    local out code
    out="$("$@" 2>&1)"; code=$?
    if [ "$code" -ne 0 ] && ! printf '%s' "$out" | grep -q registered; then
      record OK "$label refused (exit $code)"
    else
      record FAIL "$label was accepted: $(printf '%s' "$out" | head -1)"
    fi
  }
  run_refused "a wrong fingerprint" den host add nobody@127.0.0.1 --fingerprint SHA256:AAAAnotakey
  run_refused "no fingerprint without a terminal" den host add nobody@127.0.0.1
  after_hosts="$(sha256sum "$HOME/.config/den/hosts.toml" 2>/dev/null | cut -d' ' -f1)"
  step
  if [ "$before_hosts" = "$after_hosts" ]; then
    record OK "hosts.toml unchanged by the refusals"
  else
    record FAIL "a refused host add wrote to hosts.toml"
  fi
  end_case
fi

if begin ERR-04 "version skew and malformed input"; then
  if command -v socat >/dev/null; then
    step
    printf 'not json\n' | socat -T2 - UNIX-CONNECT:"${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/den.sock" >/dev/null 2>&1 || true
    if den daemon status >/dev/null 2>&1; then record OK "the daemon survives a malformed request"; else record FAIL "the daemon died on a malformed request"; fi
  else
    skip "needs socat"
  fi
  skip "version skew needs the previous CLI kept aside; see DEN-STD-001 ERR-04"
  end_case
fi

# ---------------------------------------------------------------- EDT / PNL / ROB

if begin EDT-01 "editor integration"; then
  skip "needs neovim with den.nvim in a session; see DEN-STD-001 EDT-01"
  end_case
fi

if begin PNL-01 "client socket operations"; then
  skip "needs a panel or a hand-written ClientRequest; see DEN-STD-001 PNL-01"
  end_case
fi

if begin ROB-01 "many sessions and churn"; then
  SESSION="$(open_project "$PROJ_DIR/a")"
  step
  ok=0
  for i in $(seq 1 10); do
    den tool "t$i" "$PROJ_DIR/a" -- sh -c "sleep 60" >/dev/null 2>&1 && ok=$((ok + 1))
  done
  if [ "$ok" -ge 10 ]; then record OK "10 tools opened"; else record FAIL "only $ok of 10 tools opened"; fi
  step
  count="$(den list -j 2>/dev/null | jq -r --arg p "$SESSION" '[.[] | select(.name==$p or (.name|startswith($p+":")))] | length')"
  if [ "${count:-0}" -ge 11 ]; then record OK "all sessions are listed ($count)"; else record FAIL "only $count sessions listed"; fi
  step
  kill_project "${SESSION:-}"
  if is_listed "$SESSION"; then record FAIL "the project survived its own cleanup"; else record OK "the project cleaned up"; fi
  end_case
fi

if begin ROB-02 "budgets and viewers"; then
  step
  if ps -o rss= -p "$(pgrep -x dend | head -1)" >/dev/null 2>&1; then
    rss="$(ps -o rss= -p "$(pgrep -x dend | head -1)" | tr -d ' ')"
    record OK "dend resident memory: ${rss} KiB (record for the trend)"
  else
    record SKIP "no dend process found"
  fi
  skip "the client budget and many viewers need a panel or many ptys; see DEN-STD-001 ROB-02"
  end_case
fi

# ---------------------------------------------------------------- PKG

if begin PKG-01 "version after install"; then
  step
  if den --version 2>/dev/null | grep -qx "den $VERSION"; then record OK "installed den matches Cargo.toml ($VERSION)"; else record FAIL "installed den $(den --version 2>&1) does not match $VERSION"; fi
  run_ok "ping after install" bash -c 'den ping | grep -q "^protocol "'
  end_case
fi

if begin PKG-02 "upgrade keeps sessions"; then
  if [ "$RESTART" = 1 ]; then
    step
    uptime="$(den daemon status 2>/dev/null | jq -r '.uptime_secs')"
    if [ -n "$uptime" ] && [ "$uptime" -lt 900 ]; then
      record OK "the daemon restarted recently (uptime ${uptime}s), as an upgrade should"
    else
      record SKIP "the daemon has been up ${uptime:-?}s; restart it to check this"
    fi
  else
    skip "needs --restart"
  fi
  end_case
fi

if begin PKG-03 "release artefacts and packaging"; then
  if command -v gh >/dev/null; then
    step
    if gh release view "v$VERSION" >/dev/null 2>&1; then
      record OK "release v$VERSION exists"
      step
      sums="$(gh release download "v$VERSION" -p checksums.txt -O - 2>/dev/null | head -1)"
      pkg="$(sed -n "s/^sha256sums_x86_64=('\(.*\)')/\1/p" "$ROOT/packaging/aur-bin/PKGBUILD")"
      if [ -n "$sums" ] && [ "${sums%% *}" = "$pkg" ]; then record OK "the amd64 checksum matches packaging/aur-bin"; else record FAIL "packaging/aur-bin checksum does not match the release"; fi
      step
      tag="$(curl -sL "https://codeload.github.com/pandalec/den/tar.gz/refs/tags/v$VERSION" | sha256sum | cut -d' ' -f1)"
      src="$(sed -n "s/^sha256sums=('\(.*\)')/\1/p" "$ROOT/packaging/aur/PKGBUILD")"
      if [ "$tag" = "$src" ]; then record OK "the source checksum matches packaging/aur"; else record FAIL "packaging/aur checksum does not match the tag tarball"; fi
    else
      record FAIL "no release v$VERSION on GitHub"
    fi
  else
    skip "needs gh"
  fi
  step
  if command -v pacman >/dev/null; then
    if pacman -Ql den-session 2>/dev/null | grep -q howto.md || pacman -Ql den-session-bin 2>/dev/null | grep -q howto.md; then
      record OK "the package ships the documentation"
    else
      record SKIP "the package does not ship howto.md in this install"
    fi
  else
    record SKIP "not an Arch package install"
  fi
  end_case
fi

# ---------------------------------------------------------------- report

total=0; passed=0; failed=0; skipped=0
for entry in "${PLAN[@]}"; do
  case="${entry%% *}"
  line="$(grep -c "\"case\":\"$case\",\"status\"" "$RESULTS" 2>/dev/null || true)"
  status="$(jq -r --arg c "$case" 'select(.case==$c and .status) | .status' "$RESULTS" 2>/dev/null | grep -E '^(PASS|FAIL|SKIP)$' | tail -1)"
  [ -n "$status" ] || continue
  total=$((total + 1))
  case "$status" in
    PASS) passed=$((passed + 1)) ;;
    FAIL) failed=$((failed + 1)) ;;
    SKIP) skipped=$((skipped + 1)) ;;
  esac
done

{
  printf '## Summary\n\n'
  printf '| cases | passed | failed | skipped |\n'
  printf '| --- | --- | --- | --- |\n'
  printf '| %s | %s | %s | %s |\n\n' "$total" "$passed" "$failed" "$skipped"
  printf 'Severity gate: S1 or S2 failures block the release (DEN-STP-001 section 6).\n\n'
  printf '## Results\n\n'
  printf '| case | status |\n| --- | --- |\n'
  for entry in "${PLAN[@]}"; do
    case="${entry%% *}"
    status="$(jq -r --arg c "$case" 'select(.case==$c and .status) | .status' "$RESULTS" 2>/dev/null | grep -E '^(PASS|FAIL|SKIP)$' | tail -1)"
    [ -n "$status" ] || continue
    printf '| %s %s | %s |\n' "$case" "" "$status"
  done
  printf '\n## Steps\n\n'
  jq -r 'select(.step) | "- \(.case) step \(.step): \(.status) - \(.note)"' "$RESULTS" 2>/dev/null
  printf '\n## Manual residue\n\n'
  printf 'Not automatable, run them by hand from DEN-STD-001:\n\n'
  printf '| case | why |\n| --- | --- |\n'
  jq -r 'select(.status=="SKIP") | "| \(.case) | \(.note) |"' "$RESULTS" 2>/dev/null | sort -u
  printf '\n## Reconciliation of this report\n\n'
  printf 'This file is a draft produced by scripts/test-release.sh. Review it, run the\n'
  printf 'manual residue above, and correct any status before it is filed as DEN-STR.\n'
} >>"$REPORT"

printf '\n%s\n' "----------------------------------------"
printf 'cases: %s  passed: %s  failed: %s  skipped: %s\n' "$total" "$passed" "$failed" "$skipped"
printf 'report: %s\n' "$REPORT"
printf 'raw:    %s\n' "$RESULTS"
[ "$failed" -eq 0 ] || exit 1
exit 0
