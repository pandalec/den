#!/usr/bin/env bash
set -euo pipefail

SOURCE_DIR=${1:-$HOME/den-android-src}
SDK_ROOT=${SDK_ROOT:-$HOME/android-sdk}
GRADLE_ROOT=${GRADLE_ROOT:-$HOME/gradle-9.9.3}
EVIDENCE_ROOT=${EVIDENCE_ROOT:-$HOME/den-android-target/evidence}
GRADLE_USER_HOME=${GRADLE_USER_HOME:-$HOME/den-android-target/gradle-home}
GRADLE_JVM_XMX=${GRADLE_JVM_XMX:-1024m}
KOTLIN_DAEMON_XMX=${KOTLIN_DAEMON_XMX:-256m}
MAX_WORKERS=${MAX_WORKERS:-1}
EXPECTED_SSH_TESTS=${EXPECTED_SSH_TESTS:-18}

die() {
    printf 'vm-android-ssh-test: %s\n' "$*" >&2
    exit 1
}

stop_kotlin_daemons() {
    local proc pid cmd alive attempt
    local -a pids=()
    for proc in /proc/[0-9]*/cmdline; do
        [[ -r $proc ]] || continue
        cmd=$(tr '\0' ' ' < "$proc" 2>/dev/null) || continue
        if [[ $cmd == *KotlinCompileDaemon* && $cmd == *"$GRADLE_USER_HOME"* ]]; then
            pid=${proc#/proc/}
            pid=${pid%/cmdline}
            pids+=("$pid")
        fi
    done
    ((${#pids[@]} == 0)) && return 0
    printf 'stopping build Kotlin daemons: %s\n' "${pids[*]}"
    kill -TERM "${pids[@]}" 2>/dev/null || true
    for ((attempt = 0; attempt < 40; attempt++)); do
        alive=0
        for pid in "${pids[@]}"; do
            if [[ -r /proc/$pid/status ]] && ! grep -q '^State:.*Z' "/proc/$pid/status"; then
                alive=1
            fi
        done
        ((alive == 0)) && break
        sleep 0.25
    done
    ((alive == 0)) || die "Kotlin daemon did not stop: ${pids[*]}"
}

[[ $(hostname) == den-d ]] || die "run only inside the den-d test VM"
[[ $GRADLE_JVM_XMX =~ ^[1-9][0-9]*[mM]$ ]] || die "invalid Gradle heap"
[[ $KOTLIN_DAEMON_XMX =~ ^[1-9][0-9]*[mM]$ ]] || die "invalid Kotlin daemon heap"
[[ $MAX_WORKERS =~ ^[1-9][0-9]*$ ]] || die "invalid worker count"
[[ $EXPECTED_SSH_TESTS =~ ^[1-9][0-9]*$ ]] || die "invalid expected test count"
[[ -f $SOURCE_DIR/settings.gradle.kts ]] || die "source directory is not den-android: $SOURCE_DIR"
[[ -x $GRADLE_ROOT/bin/gradle ]] || die "Gradle is not provisioned"
[[ -x /usr/lib/jvm/java-21-openjdk/bin/java ]] || die "Java 21 is not provisioned"
for name in \
    DEN_SSH_TEST_HOST \
    DEN_SSH_TEST_USERNAME \
    DEN_SSH_TEST_KEY \
    DEN_SSH_TEST_WRONG_KEY \
    DEN_SSH_TEST_HOST_KEY_TYPE \
    DEN_SSH_TEST_HOST_KEY \
    DEN_SSH_TEST_RUNTIME \
    DEN_SSH_TEST_BIN; do
    [[ -n ${!name:-} ]] || die "missing $name"
done
[[ -r $DEN_SSH_TEST_KEY ]] || die "unreadable DEN_SSH_TEST_KEY"
[[ -r $DEN_SSH_TEST_WRONG_KEY ]] || die "unreadable DEN_SSH_TEST_WRONG_KEY"
DEN_SSH_TEST_PORT=${DEN_SSH_TEST_PORT:-22}
export DEN_SSH_TEST_HOST DEN_SSH_TEST_PORT DEN_SSH_TEST_USERNAME
export DEN_SSH_TEST_KEY DEN_SSH_TEST_WRONG_KEY
export DEN_SSH_TEST_HOST_KEY_TYPE DEN_SSH_TEST_HOST_KEY
export DEN_SSH_TEST_RUNTIME DEN_SSH_TEST_BIN
export DEN_SSH_TEST_PASSPHRASE="${DEN_SSH_TEST_PASSPHRASE:-}"
mkdir -p "$EVIDENCE_ROOT" "$GRADLE_USER_HOME"
EVIDENCE_DIR=$(mktemp -d "$EVIDENCE_ROOT/ssh-run.XXXXXX")
exec > >(tee "$EVIDENCE_DIR/test.log") 2>&1

export JAVA_HOME=/usr/lib/jvm/java-21-openjdk
export ANDROID_HOME="$SDK_ROOT"
export ANDROID_SDK_ROOT="$SDK_ROOT"
export GRADLE_USER_HOME
export GRADLE_OPTS="-Dorg.gradle.jvmargs=-Xmx$GRADLE_JVM_XMX -Dkotlin.daemon.jvm.options=-Xmx$KOTLIN_DAEMON_XMX"
trap stop_kotlin_daemons EXIT
cd "$SOURCE_DIR"
printf 'source=%s\n' "$SOURCE_DIR"
if [[ -f $SOURCE_DIR/SOURCE_REVISION ]]; then
    printf 'revision=%s\n' "$(cat "$SOURCE_DIR/SOURCE_REVISION")"
fi
printf 'target=%s:%s user=%s\n' \
    "$DEN_SSH_TEST_HOST" "$DEN_SSH_TEST_PORT" "$DEN_SSH_TEST_USERNAME"
printf 'evidence=%s\n' "$EVIDENCE_DIR"
stop_kotlin_daemons
"$GRADLE_ROOT/bin/gradle" \
    --no-daemon \
    --max-workers="$MAX_WORKERS" \
    "-Pkotlin.daemon.jvm.options=-Xmx$KOTLIN_DAEMON_XMX" \
    --init-script ci/maven-central-mirror.init.gradle \
    :app:sshIntegrationTest \
    --stacktrace
cp "$SOURCE_DIR"/app/build/test-results/sshIntegrationTest/TEST-*.xml "$EVIDENCE_DIR/"
python3 - "$SOURCE_DIR/app/build/test-results/sshIntegrationTest" "$EXPECTED_SSH_TESTS" <<'PY'
import glob
import os
import sys
import xml.etree.ElementTree as ET
root = sys.argv[1]
expected = int(sys.argv[2])
files = sorted(glob.glob(os.path.join(root, "TEST-*.xml")))
totals = dict(tests=0, failures=0, errors=0, skipped=0)
for path in files:
    suite = ET.parse(path).getroot()
    for key in totals:
        totals[key] += int(suite.attrib.get(key, 0))
print("ssh-junit", totals, "files", len(files))
if len(files) == 0 or totals != {"tests": expected, "failures": 0, "errors": 0, "skipped": 0}:
    raise SystemExit("unexpected SSH integration test totals")
PY
stop_kotlin_daemons
trap - EXIT
printf 'evidence-complete=%s\n' "$EVIDENCE_DIR"
