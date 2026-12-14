#!/usr/bin/env bash
# Checks packaging/den-session.install against a fake /proc, and that the
# copies next to the PKGBUILDs are identical to it.
set -euo pipefail
cd "$(dirname "$0")/.."

fail=0
check() { # description expected actual
    if [[ $2 == "$3" ]]; then
        echo "ok   $1"
    else
        echo "FAIL $1: expected '$2', got '$3'" >&2
        fail=1
    fi
}

for copy in packaging/aur/den-session.install packaging/aur-bin/den-session.install; do
    cmp -s packaging/den-session.install "$copy" || {
        echo "FAIL $copy differs from packaging/den-session.install" >&2
        fail=1
    }
done

proc=$(mktemp -d)
trap 'rm -rf "$proc"' EXIT
mkdir -p "$proc/100" "$proc/200" "$proc/300"
echo '0::/user.slice/user-1000.slice/user@1000.service/app.slice/den.service' >"$proc/100/cgroup"
echo '0::/user.slice/user-1000.slice/user@1000.service/app.slice/niri.service' >"$proc/200/cgroup"
echo '0::/user.slice/user-1000.slice/user@1000.service/app.slice/xden.service' >"$proc/300/cgroup"

export DEN_HOOK_PROC=$proc
# shellcheck source=../packaging/den-session.install
source packaging/den-session.install

check "den.service cgroup is systemd" systemd "$(_den_started_by 100)"
check "niri-spawned dend is spawned" spawned "$(_den_started_by 200)"
check "a unit that only ends in den.service is spawned" spawned "$(_den_started_by 300)"
check "unknown pid is spawned" spawned "$(_den_started_by 999)"

# Only a dend that runs /usr/bin/dend is touched: nothing here does.
printf 'dend\n' >"$proc/200/comm"
out=$(_den_restart_all 2>&1)
check "a dend that is not /usr/bin/dend is left alone" "" "$out"

# post_upgrade never fails the transaction.
check "post_upgrade succeeds" 0 "$(post_upgrade >/dev/null 2>&1; echo $?)"

exit "$fail"
