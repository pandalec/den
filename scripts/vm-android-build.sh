#!/usr/bin/env bash
set -euo pipefail

SOURCE_DIR=${1:-$HOME/den-android-src}
SDK_ROOT=${SDK_ROOT:-$HOME/android-sdk}
GRADLE_ROOT=${GRADLE_ROOT:-$HOME/gradle-9.9.3}
EVIDENCE_ROOT=${EVIDENCE_ROOT:-$HOME/den-android-target/evidence}
GRADLE_USER_HOME=${GRADLE_USER_HOME:-$HOME/den-android-target/gradle-home}
GRADLE_JVM_XMX=${GRADLE_JVM_XMX:-512m}
KOTLIN_DAEMON_XMX=${KOTLIN_DAEMON_XMX:-192m}
ASSEMBLE_GRADLE_JVM_XMX=${ASSEMBLE_GRADLE_JVM_XMX:-768m}
MAX_WORKERS=${MAX_WORKERS:-1}
EXPECTED_UNIT_TESTS=${EXPECTED_UNIT_TESTS:-278}

die() {
    printf 'vm-android-build: %s\n' "$*" >&2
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
[[ $ASSEMBLE_GRADLE_JVM_XMX =~ ^[1-9][0-9]*[mM]$ ]] || die "invalid assemble Gradle heap"
[[ $MAX_WORKERS =~ ^[1-9][0-9]*$ ]] || die "invalid worker count"
[[ $EXPECTED_UNIT_TESTS =~ ^[1-9][0-9]*$ ]] || die "invalid expected unit test count"
[[ -f $SOURCE_DIR/settings.gradle.kts ]] || die "source directory is not den-android: $SOURCE_DIR"
[[ -x $GRADLE_ROOT/bin/gradle ]] || die "Gradle is not provisioned"
[[ -x $SDK_ROOT/build-tools/37.0.0/aapt2 ]] || die "aapt2 is not provisioned"
[[ -x /usr/lib/jvm/java-21-openjdk/bin/java ]] || die "Java 21 is not provisioned"
mkdir -p "$EVIDENCE_ROOT" "$GRADLE_USER_HOME"
EVIDENCE_DIR=$(mktemp -d "$EVIDENCE_ROOT/run.XXXXXX")
exec > >(tee "$EVIDENCE_DIR/build.log") 2>&1

export JAVA_HOME=/usr/lib/jvm/java-21-openjdk
export ANDROID_HOME="$SDK_ROOT"
export ANDROID_SDK_ROOT="$SDK_ROOT"
export GRADLE_USER_HOME

run_gradle() {
    local heap=${GRADLE_HEAP:-$GRADLE_JVM_XMX}
    GRADLE_OPTS="-Dorg.gradle.jvmargs=-Xmx$heap -Dkotlin.daemon.jvm.options=-Xmx$KOTLIN_DAEMON_XMX" \
        "$GRADLE_ROOT/bin/gradle" \
        --no-daemon \
        --max-workers="$MAX_WORKERS" \
        "-Pkotlin.daemon.jvm.options=-Xmx$KOTLIN_DAEMON_XMX" \
        --init-script ci/maven-central-mirror.init.gradle \
        "$@" \
        --stacktrace
}

trap stop_kotlin_daemons EXIT
cd "$SOURCE_DIR"
printf 'source=%s\n' "$SOURCE_DIR"
if [[ -f $SOURCE_DIR/SOURCE_REVISION ]]; then
    printf 'revision=%s\n' "$(cat "$SOURCE_DIR/SOURCE_REVISION")"
fi
printf 'evidence=%s\n' "$EVIDENCE_DIR"
printf 'heaps=gradle=%s kotlin=%s assemble-gradle=%s\n' \
    "$GRADLE_JVM_XMX" "$KOTLIN_DAEMON_XMX" "$ASSEMBLE_GRADLE_JVM_XMX"
stop_kotlin_daemons
run_gradle :core:test :app:testDebugUnitTest --rerun-tasks
python3 - "$SOURCE_DIR" "$EVIDENCE_DIR" "$EXPECTED_UNIT_TESTS" <<'PY'
import glob
import os
import shutil
import sys
import xml.etree.ElementTree as ET
source, evidence, expected = sys.argv[1], sys.argv[2], int(sys.argv[3])
totals = dict(tests=0, failures=0, errors=0, skipped=0)
files = []
for module, relative in (("core", "core/build/test-results/test"), ("app", "app/build/test-results/testDebugUnitTest")):
    for path in sorted(glob.glob(os.path.join(source, relative, "TEST-*.xml"))):
        suite = ET.parse(path).getroot()
        for key in totals:
            totals[key] += int(suite.attrib.get(key, 0))
        target = os.path.join(evidence, module + "-" + os.path.basename(path))
        shutil.copy2(path, target)
        files.append(target)
print("unit-junit", totals, "files", len(files))
if not files or totals != {"tests": expected, "failures": 0, "errors": 0, "skipped": 0}:
    raise SystemExit("unexpected hermetic test totals")
PY
stop_kotlin_daemons
run_gradle :app:lintDebug
stop_kotlin_daemons
GRADLE_HEAP=$ASSEMBLE_GRADLE_JVM_XMX run_gradle :app:assembleDebug
stop_kotlin_daemons
GRADLE_HEAP=$ASSEMBLE_GRADLE_JVM_XMX run_gradle :app:assembleDebugAndroidTest

APK="$SOURCE_DIR/app/build/outputs/apk/debug/app-debug.apk"
TEST_APK="$SOURCE_DIR/app/build/outputs/apk/androidTest/debug/app-debug-androidTest.apk"
[[ -f $APK ]] || die "assembleDebug did not produce $APK"
[[ -f $TEST_APK ]] || die "assembleDebugAndroidTest did not produce $TEST_APK"
"$SDK_ROOT/build-tools/37.0.0/aapt2" dump badging "$APK" > "$EVIDENCE_DIR/apk-badging.txt"
"$SDK_ROOT/build-tools/37.0.0/aapt2" dump badging "$TEST_APK" > "$EVIDENCE_DIR/androidTest-apk-badging.txt"
grep -F "package: name='de.pandale.den.android'" "$EVIDENCE_DIR/apk-badging.txt"
grep -F "application-label:'Den'" "$EVIDENCE_DIR/apk-badging.txt"
grep -F "uses-permission: name='android.permission.INTERNET'" "$EVIDENCE_DIR/apk-badging.txt"
unzip -l "$APK" > "$EVIDENCE_DIR/apk-contents.txt"
grep -F 'lib/x86_64/libjni_cb_term.so' "$EVIDENCE_DIR/apk-contents.txt"
cp "$APK" "$EVIDENCE_DIR/app-debug.apk"
cp "$TEST_APK" "$EVIDENCE_DIR/app-debug-androidTest.apk"
(cd "$EVIDENCE_DIR" && sha256sum app-debug.apk app-debug-androidTest.apk) | tee "$EVIDENCE_DIR/apk-sha256.txt"
stat -c 'apk-size=%s' "$APK" | tee "$EVIDENCE_DIR/apk-size.txt"
stat -c 'androidTest-apk-size=%s' "$TEST_APK" | tee "$EVIDENCE_DIR/androidTest-apk-size.txt"
stop_kotlin_daemons
trap - EXIT
printf 'evidence-complete=%s\n' "$EVIDENCE_DIR"
