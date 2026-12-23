#!/usr/bin/env bash
set -euo pipefail

SOURCE_DIR=${1:-$HOME/den-android-src}
SDK_ROOT=${SDK_ROOT:-$HOME/android-sdk}
GRADLE_ROOT=${GRADLE_ROOT:-$HOME/gradle-9.9.3}
EVIDENCE_ROOT=${EVIDENCE_ROOT:-$HOME/den-android-target/evidence}
GRADLE_USER_HOME=${GRADLE_USER_HOME:-$HOME/den-android-target/gradle-home}
GRADLE_JVM_XMX=${GRADLE_JVM_XMX:-512m}
KOTLIN_DAEMON_XMX=${KOTLIN_DAEMON_XMX:-256m}
MAX_WORKERS=${MAX_WORKERS:-1}

die() {
    printf 'vm-android-build: %s\n' "$*" >&2
    exit 1
}

[[ $(hostname) == den-d ]] || die "run only inside the den-d test VM"
[[ $GRADLE_JVM_XMX =~ ^[1-9][0-9]*[mM]$ ]] || die "invalid Gradle heap"
[[ $KOTLIN_DAEMON_XMX =~ ^[1-9][0-9]*[mM]$ ]] || die "invalid Kotlin daemon heap"
[[ $MAX_WORKERS =~ ^[1-9][0-9]*$ ]] || die "invalid worker count"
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
export GRADLE_OPTS="-Dorg.gradle.jvmargs=-Xmx$GRADLE_JVM_XMX -Dkotlin.daemon.jvm.options=-Xmx$KOTLIN_DAEMON_XMX"

cd "$SOURCE_DIR"
printf 'source=%s\n' "$SOURCE_DIR"
if [[ -f $SOURCE_DIR/SOURCE_REVISION ]]; then
    printf 'revision=%s\n' "$(cat "$SOURCE_DIR/SOURCE_REVISION")"
fi
printf 'evidence=%s\n' "$EVIDENCE_DIR"
"$GRADLE_ROOT/bin/gradle" \
    --no-daemon \
    --max-workers="$MAX_WORKERS" \
    "-Pkotlin.daemon.jvm.options=-Xmx$KOTLIN_DAEMON_XMX" \
    --init-script ci/maven-central-mirror.init.gradle \
    :core:test \
    :app:testDebugUnitTest \
    :app:lintDebug \
    :app:assembleDebug \
    --stacktrace

APK="$SOURCE_DIR/app/build/outputs/apk/debug/app-debug.apk"
[[ -f $APK ]] || die "assembleDebug did not produce $APK"
"$SDK_ROOT/build-tools/37.0.0/aapt2" dump badging "$APK" > "$EVIDENCE_DIR/apk-badging.txt"
grep -F "package: name='de.pandale.den.android'" "$EVIDENCE_DIR/apk-badging.txt"
grep -F "application-label:'Den'" "$EVIDENCE_DIR/apk-badging.txt"
sha256sum "$APK" | tee "$EVIDENCE_DIR/apk-sha256.txt"
stat -c 'apk-size=%s' "$APK" | tee "$EVIDENCE_DIR/apk-size.txt"
printf 'evidence-complete=%s\n' "$EVIDENCE_DIR"
