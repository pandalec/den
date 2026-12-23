#!/usr/bin/env bash
set -euo pipefail

SDK_ROOT=${SDK_ROOT:-$HOME/android-sdk}
GRADLE_VERSION=9.9.3
GRADLE_ROOT=${GRADLE_ROOT:-$HOME/gradle-$GRADLE_VERSION}
DOWNLOAD_ROOT=${DOWNLOAD_ROOT:-$HOME/den-android-target/downloads}
CMDLINE_URL=https://dl.google.com/android/repository/commandlinetools-linux-17093898_latest.zip
CMDLINE_SIZE=172115615
CMDLINE_SHA1=004febf4fc1c08a429c3a8bb9811ce5b48c69652
GRADLE_URL=https://services.gradle.org/distributions/gradle-9.9.3-bin.zip
TMP_DIR=

cleanup() {
    if [[ -n ${TMP_DIR:-} && -d $TMP_DIR ]]; then
        rm -rf -- "$TMP_DIR"
    fi
}
trap cleanup EXIT

die() {
    printf 'vm-android-provision: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "missing command: $1"
}

make_temp() {
    TMP_DIR=$(mktemp -d "$DOWNLOAD_ROOT/provision.XXXXXX")
}

clean_temp() {
    rm -rf -- "$TMP_DIR"
    TMP_DIR=
}

install_cmdline_tools() {
    local latest="$SDK_ROOT/cmdline-tools/latest"
    if [[ -x $latest/bin/sdkmanager ]]; then
        printf 'cmdline-tools already installed\n'
        return 0
    fi
    [[ ! -e $latest ]] || die "incomplete cmdline-tools directory exists: $latest"
    make_temp
    curl --fail --location --retry 3 --retry-delay 2 --connect-timeout 20 \
        --output "$TMP_DIR/cmdline-tools.zip" "$CMDLINE_URL"
    [[ $(stat -c %s "$TMP_DIR/cmdline-tools.zip") -eq $CMDLINE_SIZE ]] ||
        die "cmdline-tools size mismatch"
    printf '%s  %s\n' "$CMDLINE_SHA1" "$TMP_DIR/cmdline-tools.zip" | sha1sum -c -
    mkdir -p "$TMP_DIR/unpacked"
    unzip -q "$TMP_DIR/cmdline-tools.zip" -d "$TMP_DIR/unpacked"
    [[ -x $TMP_DIR/unpacked/cmdline-tools/bin/sdkmanager ]] ||
        die "cmdline-tools archive has an unexpected layout"
    mv "$TMP_DIR/unpacked/cmdline-tools" "$latest"
    clean_temp
    "$latest/bin/sdkmanager" --version
}

install_sdk_packages() {
    local sdkmanager="$SDK_ROOT/cmdline-tools/latest/bin/sdkmanager"
    "$sdkmanager" --sdk_root="$SDK_ROOT" --licenses < <(printf 'y\n%.0s' {1..50})
    "$sdkmanager" --sdk_root="$SDK_ROOT" \
        platform-tools \
        platforms\;android-37.1 \
        build-tools\;36.0.0 \
        build-tools\;37.0.0
    [[ -x $SDK_ROOT/platform-tools/adb ]] || die "adb was not installed"
    [[ -x $SDK_ROOT/build-tools/36.0.0/aapt2 ]] || die "build-tools 36 aapt2 was not installed"
    [[ -x $SDK_ROOT/build-tools/37.0.0/aapt2 ]] || die "build-tools 37 aapt2 was not installed"
    [[ -f $SDK_ROOT/platforms/android-37.1/android.jar ]] || die "android-37.1 android.jar was not installed"
    "$SDK_ROOT/platform-tools/adb" --version
    "$SDK_ROOT/build-tools/37.0.0/aapt2" version
}

install_gradle() {
    if [[ -x $GRADLE_ROOT/bin/gradle ]]; then
        printf 'Gradle %s already installed\n' "$GRADLE_VERSION"
        return 0
    fi
    [[ ! -e $GRADLE_ROOT ]] || die "incomplete Gradle directory exists: $GRADLE_ROOT"
    make_temp
    curl --fail --location --retry 3 --retry-delay 2 --connect-timeout 20 \
        --output "$TMP_DIR/gradle.zip" "$GRADLE_URL"
    curl --fail --location --retry 3 --retry-delay 2 --connect-timeout 20 \
        --output "$TMP_DIR/gradle.zip.sha256" "$GRADLE_URL.sha256"
    local expected
    expected=$(tr -d '[:space:]' < "$TMP_DIR/gradle.zip.sha256")
    [[ $expected =~ ^[0-9a-fA-F]{64}$ ]] || die "invalid Gradle SHA-256 response"
    printf '%s  %s\n' "$expected" "$TMP_DIR/gradle.zip" | sha256sum -c -
    mkdir -p "$TMP_DIR/unpacked"
    unzip -q "$TMP_DIR/gradle.zip" -d "$TMP_DIR/unpacked"
    [[ -x $TMP_DIR/unpacked/gradle-$GRADLE_VERSION/bin/gradle ]] ||
        die "Gradle archive has an unexpected layout"
    mv "$TMP_DIR/unpacked/gradle-$GRADLE_VERSION" "$GRADLE_ROOT"
    clean_temp
    "$GRADLE_ROOT/bin/gradle" --version
}

[[ $(hostname) == den-d ]] || die "run only inside the den-d test VM"
need_cmd javac
[[ $(javac -version 2>&1) == javac\ 21.* ]] || die "Java 21 is required"
need_cmd curl
need_cmd unzip
need_cmd sha1sum
need_cmd sha256sum
mkdir -p "$SDK_ROOT/cmdline-tools" "$DOWNLOAD_ROOT"
install_cmdline_tools
install_sdk_packages
install_gradle
printf 'SDK_ROOT=%s\nGRADLE_ROOT=%s\n' "$SDK_ROOT" "$GRADLE_ROOT"
printf 'emulator and system images are intentionally not installed by this headless provision\n'
df -h /
