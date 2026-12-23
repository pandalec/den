#!/usr/bin/env bash
set -euo pipefail

SDK_ROOT=${SDK_ROOT:-$HOME/android-sdk}
DOWNLOAD_ROOT=${DOWNLOAD_ROOT:-$HOME/den-android-emulator-target/downloads}
AVD_NAME=${AVD_NAME:-den-e-api37}
SYSTEM_IMAGE="${SYSTEM_IMAGE:-system-images;android-37.0;google_apis;x86_64}"
CMDLINE_URL=https://dl.google.com/android/repository/commandlinetools-linux-17093898_latest.zip
CMDLINE_SIZE=172115615
CMDLINE_SHA1=004febf4fc1c08a429c3a8bb9811ce5b48c69652
TMP_DIR=

cleanup() {
    if [[ -n ${TMP_DIR:-} && -d $TMP_DIR ]]; then
        rm -rf -- "$TMP_DIR"
    fi
}
trap cleanup EXIT

die() {
    printf 'vm-android-emulator-provision: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "missing command: $1"
}

[[ $(hostname) == den-e ]] || die "run only inside the den-e emulator VM"
[[ -n $SYSTEM_IMAGE ]] || die "set SYSTEM_IMAGE to the exact sdkmanager system-image package"
need_cmd javac
[[ $(javac -version 2>&1) == javac\ 21.* ]] || die "Java 21 is required"
need_cmd curl
need_cmd unzip
need_cmd sha1sum
need_cmd ip
need_cmd sudo
export JAVA_HOME=${JAVA_HOME:-/usr/lib/jvm/java-21-openjdk}
export PATH="$JAVA_HOME/bin:$PATH"

if ! ip -brief address show eth0 | grep -q '10\.10\.10\.14/24'; then
    if [[ -f /etc/systemd/network/10-cloud-init-eth0.network ]]; then
        sudo rm -- /etc/systemd/network/10-cloud-init-eth0.network
    fi
    printf '%s\n' '[Match]' 'MACAddress=52:54:00:00:00:0e' '[Network]' 'Address=10.10.10.14/24' |
        sudo tee /etc/systemd/network/10-lan-e.network >/dev/null
    sudo systemctl restart systemd-networkd.service
    sleep 3
fi
ip -brief address show eth0 | grep -q '10\.10\.10\.14/24' || die "static LAN address is missing"

mkdir -p "$SDK_ROOT/cmdline-tools" "$DOWNLOAD_ROOT"
if [[ ! -x $SDK_ROOT/cmdline-tools/latest/bin/sdkmanager ]]; then
    [[ ! -e $SDK_ROOT/cmdline-tools/latest ]] || die "incomplete cmdline-tools directory exists"
    TMP_DIR=$(mktemp -d "$DOWNLOAD_ROOT/provision.XXXXXX")
    curl --fail --location --retry 3 --retry-delay 2 --connect-timeout 20 \
        --output "$TMP_DIR/cmdline-tools.zip" "$CMDLINE_URL"
    [[ $(stat -c %s "$TMP_DIR/cmdline-tools.zip") -eq $CMDLINE_SIZE ]] ||
        die "cmdline-tools size mismatch"
    printf '%s  %s\n' "$CMDLINE_SHA1" "$TMP_DIR/cmdline-tools.zip" | sha1sum -c -
    mkdir -p "$TMP_DIR/unpacked"
    unzip -q "$TMP_DIR/cmdline-tools.zip" -d "$TMP_DIR/unpacked"
    [[ -x $TMP_DIR/unpacked/cmdline-tools/bin/sdkmanager ]] ||
        die "cmdline-tools archive has an unexpected layout"
    mv "$TMP_DIR/unpacked/cmdline-tools" "$SDK_ROOT/cmdline-tools/latest"
    rm -rf -- "$TMP_DIR"
    TMP_DIR=
fi

SDKMANAGER="$SDK_ROOT/cmdline-tools/latest/bin/sdkmanager"
AVDMANAGER="$SDK_ROOT/cmdline-tools/latest/bin/avdmanager"
"$SDKMANAGER" --sdk_root="$SDK_ROOT" --licenses < <(printf 'y\n%.0s' {1..50})
"$SDKMANAGER" --sdk_root="$SDK_ROOT" platform-tools emulator "$SYSTEM_IMAGE"
[[ -x $SDK_ROOT/platform-tools/adb ]] || die "adb was not installed"
[[ -x $SDK_ROOT/emulator/emulator ]] || die "emulator was not installed"

if [[ ! -d $HOME/.android/avd/$AVD_NAME.avd ]]; then
    printf 'no\n' | "$AVDMANAGER" create avd --name "$AVD_NAME" --package "$SYSTEM_IMAGE" --force
fi
[[ -d $HOME/.android/avd/$AVD_NAME.avd ]] || die "AVD was not created"
"$SDK_ROOT/emulator/emulator" -accel-check
"$SDK_ROOT/emulator/emulator" -list-avds
"$SDK_ROOT/platform-tools/adb" --version
printf 'SDK_ROOT=%s\nAVD_NAME=%s\nSYSTEM_IMAGE=%s\n' "$SDK_ROOT" "$AVD_NAME" "$SYSTEM_IMAGE"
df -h /
