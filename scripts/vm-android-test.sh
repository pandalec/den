#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
VM_DIR="$ROOT/images/vm-android"
BASE_SRC="$ROOT/images/vm/base.qcow2"
BASE="$VM_DIR/base.qcow2"
OVERLAY="$VM_DIR/den-d.qcow2"
SEED="$VM_DIR/den-d-seed.img"
KEY="$VM_DIR/id_den_android_test"
PUB="$KEY.pub"
KNOWN_HOSTS="$VM_DIR/known_hosts"
PID_FILE="$VM_DIR/den-d.pid"
CONSOLE_LOG="$VM_DIR/den-d-console.log"
CONSOLE_SOCK="$VM_DIR/den-d-console.sock"
MONITOR="$VM_DIR/den-d-monitor.sock"
PORT=2226
MAC_LAN=52:54:00:00:00:0d
MAC_INET=52:54:00:00:01:0d
NAME=den-d
MEM=${MEM:-6144}
SMP=${SMP:-4}
DISK_GB=${DISK_GB:-40}
HOST_RESERVE_MB=${HOST_RESERVE_MB:-1024}
GL=${GL:-gl}
ANDROID_SRC=${ANDROID_SRC:-$ROOT/../den-android}
ANDROID_REMOTE_DIR=/home/panda/den-android-src
TMP_DIR=

cleanup() {
    if [[ -n ${TMP_DIR:-} && -d $TMP_DIR ]]; then
        rm -rf -- "$TMP_DIR"
    fi
}
trap cleanup EXIT

die() {
    printf 'vm-android-test: %s\n' "$*" >&2
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "missing command: $1"
}

usage() {
    cat <<'EOF'
usage: scripts/vm-android-test.sh prepare|boot|console|trust|ssh|sync|stop|recreate|status [args]

recreate requires --yes and a stopped guest; it preserves the base and SSH key.

env:
  MEM=6144 SMP=4 DISK_GB=40 HOST_RESERVE_MB=1024 GL=gl|none
  ANDROID_SRC=/path/to/den-android
  EXPECTED_FINGERPRINT=SHA256:... (manual console verification for trust)
EOF
}

is_running() {
    [[ -r $PID_FILE ]] || return 1
    local pid cmdline
    pid=$(cat "$PID_FILE")
    [[ $pid =~ ^[0-9]+$ ]] || return 1
    kill -0 "$pid" 2>/dev/null || return 1
    [[ -r /proc/$pid/cmdline ]] || return 1
    cmdline=$(tr '\0' ' ' < "/proc/$pid/cmdline")
    [[ $cmdline == *qemu-system* && $cmdline == *"$OVERLAY"* ]]
}

validate_resources() {
    [[ $MEM =~ ^[1-9][0-9]*$ ]] || die "MEM must be a positive integer in MiB"
    [[ $SMP =~ ^[1-9][0-9]*$ ]] || die "SMP must be a positive integer"
    [[ $DISK_GB =~ ^[1-9][0-9]*$ ]] || die "DISK_GB must be a positive integer"
    [[ $HOST_RESERVE_MB =~ ^[0-9]+$ ]] || die "HOST_RESERVE_MB must be a non-negative integer"
    (( MEM <= 1048576 && SMP <= 256 && DISK_GB <= 4096 && HOST_RESERVE_MB <= 1048576 )) ||
        die "requested resources exceed the accepted limits"
    [[ $GL == gl || $GL == none ]] || die "GL must be gl or none"
}

write_seed() {
    local out=$1
    local pub=$2
    local work="$TMP_DIR/seed-files"
    mkdir -p "$work"
    cat > "$work/meta-data" <<'EOF'
instance-id: den-d-1
local-hostname: den-d
EOF
    cat > "$work/user-data" <<EOF
#cloud-config
hostname: den-d
preserve_hostname: false
manage_etc_hosts: true
users:
  - name: panda
    gecos: Panda
    groups: [wheel, adm, systemd-journal]
    shell: /bin/bash
    sudo: ALL=(ALL) NOPASSWD:ALL
    lock_passwd: true
    ssh_authorized_keys:
      - $(cat "$pub")
ssh_pwauth: false
disable_root: true
runcmd:
  - [systemctl, enable, --now, sshd.service]
EOF
    mformat -i "$out" -C -v CIDATA -T 4096 ::
    mcopy -o -i "$out" "$work/user-data" ::user-data
    mcopy -o -i "$out" "$work/meta-data" ::meta-data
}

prepare() {
    validate_resources
    need_cmd qemu-img
    need_cmd ssh-keygen
    need_cmd mformat
    need_cmd mcopy
    [[ -f $BASE_SRC ]] || die "missing base image: $BASE_SRC"
    mkdir -p "$VM_DIR"
    chmod 700 "$VM_DIR"
    TMP_DIR=$(mktemp -d "$VM_DIR/.prepare.XXXXXX")

    if [[ ! -f $BASE ]]; then
        cp --reflink=auto --sparse=always "$BASE_SRC" "$TMP_DIR/base.qcow2"
        mv "$TMP_DIR/base.qcow2" "$BASE"
    fi
    if [[ ! -f $OVERLAY ]]; then
        qemu-img create -q -f qcow2 -b "$BASE" -F qcow2 "$TMP_DIR/den-d.qcow2"
        qemu-img resize -q "$TMP_DIR/den-d.qcow2" "${DISK_GB}G"
        mv "$TMP_DIR/den-d.qcow2" "$OVERLAY"
    fi
    if [[ ! -f $KEY || ! -f $PUB ]]; then
        [[ ! -e $KEY && ! -e $PUB ]] || die "only one SSH key file exists; refusing to replace it"
        ssh-keygen -q -t ed25519 -N '' -C den-d-android-test -f "$TMP_DIR/id_den_android_test"
        mv "$TMP_DIR/id_den_android_test" "$KEY"
        mv "$TMP_DIR/id_den_android_test.pub" "$PUB"
        chmod 600 "$KEY"
    fi
    if [[ ! -f $SEED ]]; then
        write_seed "$TMP_DIR/den-d-seed.img" "$PUB"
        chmod 600 "$TMP_DIR/den-d-seed.img"
        mv "$TMP_DIR/den-d-seed.img" "$SEED"
    fi

    rm -rf -- "$TMP_DIR"
    TMP_DIR=
    [[ -f $BASE && -f $OVERLAY && -f $SEED && -f $KEY && -f $PUB ]] ||
        die "preparation did not produce every required file"
    printf 'prepared %s\n' "$VM_DIR"
    printf 'overlay virtual size: '
    qemu-img info "$OVERLAY" | awk -F': *' '/virtual size/ {print $2}'
    printf 'next: MEM/SMP must fit MemAvailable plus HOST_RESERVE_MB before boot\n'
}

boot() {
    validate_resources
    need_cmd qemu-system-x86_64
    need_cmd ss
    if is_running; then
        printf '%s is already running on 127.0.0.1:%s\n' "$NAME" "$PORT"
        return 0
    fi
    [[ -f $BASE && -f $OVERLAY && -f $SEED && -f $KEY ]] ||
        die "run prepare first"

    local available_kb required_kb listeners
    available_kb=$(awk '/MemAvailable/ {print $2}' /proc/meminfo)
    [[ $available_kb =~ ^[0-9]+$ ]] || die "cannot read MemAvailable"
    required_kb=$(( (MEM + HOST_RESERVE_MB) * 1024 ))
    (( available_kb >= required_kb )) ||
        die "MemAvailable is ${available_kb} KiB; MEM=$MEM MiB plus HOST_RESERVE_MB=$HOST_RESERVE_MB MiB requires $required_kb KiB"
    listeners=$(ss -ltnH "sport = :$PORT")
    [[ -z $listeners ]] || die "TCP port $PORT is already in use"

    local display=()
    if [[ $GL == gl ]]; then
        display=(-device virtio-vga-gl -display gtk,gl=on)
    else
        display=(-display none)
    fi
    rm -f "$PID_FILE" "$MONITOR" "$CONSOLE_SOCK"
    if ! env \
        DISPLAY="${DISPLAY:-:0}" \
        WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-1}" \
        XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}" \
        qemu-system-x86_64 \
        -name "$NAME" \
        -enable-kvm -cpu host -m "${MEM}M" -smp "$SMP" \
        -drive "file=$OVERLAY,if=virtio,format=qcow2" \
        -drive "file=$SEED,if=virtio,format=raw,readonly=on" \
        -boot order=c,menu=off \
        -netdev socket,id=lan,mcast=230.10.10.1:10101 \
        -device "virtio-net-pci,netdev=lan,mac=$MAC_LAN" \
        -netdev user,id=inet,hostfwd="tcp:127.0.0.1:$PORT-:22" \
        -device "virtio-net-pci,netdev=inet,mac=$MAC_INET" \
        "${display[@]}" \
        -chardev "socket,id=console,path=$CONSOLE_SOCK,server=on,wait=off,logfile=$CONSOLE_LOG,logappend=on" \
        -serial chardev:console \
        -monitor "unix:$MONITOR,server=on,wait=off" \
        -pidfile "$PID_FILE" \
        -daemonize; then
        die "QEMU failed to start"
    fi
    sleep 1
    is_running || die "QEMU exited; inspect $CONSOLE_LOG"
    printf '%s started on 127.0.0.1:%s; verify the console fingerprint before trust\n' "$NAME" "$PORT"
}

guest_ssh() {
    [[ -s $KNOWN_HOSTS ]] || die "no verified known_hosts; run trust after console verification"
    [[ -f $KEY ]] || die "missing SSH key; run prepare"
    ssh -i "$KEY" \
        -p "$PORT" \
        -o User=panda \
        -o IdentitiesOnly=yes \
        -o "UserKnownHostsFile=$KNOWN_HOSTS" \
        -o StrictHostKeyChecking=yes \
        -o HostKeyAlgorithms=ssh-ed25519 \
        -o BatchMode=yes \
        127.0.0.1 "$@"
}

console() {
    is_running || die "guest is not running"
    [[ -S $CONSOLE_SOCK ]] || die "serial console socket is missing"
    need_cmd python3
    python3 - "$CONSOLE_SOCK" <<'PY'
import os
import select
import socket
import sys

channel = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
channel.connect(sys.argv[1])
stdin_fd = sys.stdin.fileno()
stdout_fd = sys.stdout.fileno()
channel_fd = channel.fileno()
while True:
    readable, _, _ = select.select([stdin_fd, channel_fd], [], [])
    if channel_fd in readable:
        data = channel.recv(65536)
        if not data:
            break
        os.write(stdout_fd, data)
    if stdin_fd in readable:
        data = os.read(stdin_fd, 4096)
        if not data:
            break
        channel.sendall(data)
channel.close()
PY
}

sync_source() {
    is_running || die "guest is not running"
    [[ -s $KNOWN_HOSTS ]] || die "no verified known_hosts; run trust after console verification"
    [[ -f $ANDROID_SRC/settings.gradle.kts ]] || die "source directory is not den-android: $ANDROID_SRC"
    need_cmd git
    need_cmd rsync
    need_cmd sha256sum
    local base worktree_hash changes ssh_command
    local -a excludes=(
        --exclude=.git
        --exclude=.gradle
        --exclude=build
        --exclude=local.properties
        --exclude=.idea
        '--exclude=*.iml'
        --exclude=SOURCE_REVISION
    )
    local -a ssh_argv=(
        ssh
        -i "$KEY"
        -p "$PORT"
        -o User=panda
        -o IdentitiesOnly=yes
        -o "UserKnownHostsFile=$KNOWN_HOSTS"
        -o StrictHostKeyChecking=yes
        -o HostKeyAlgorithms=ssh-ed25519
        -o BatchMode=yes
    )
    base=$(git -C "$ANDROID_SRC" rev-parse HEAD)
    worktree_hash=$(
        cd "$ANDROID_SRC"
        {
            git diff --binary HEAD
            git ls-files --others --exclude-standard -z | LC_ALL=C sort -z | xargs -0 -r sha256sum
        } | sha256sum | awk '{print $1}'
    )
    printf -v ssh_command '%q ' "${ssh_argv[@]}"
    rsync -az --delete -e "$ssh_command" "${excludes[@]}" \
        "$ANDROID_SRC"/ "127.0.0.1:$ANDROID_REMOTE_DIR/"
    printf 'base=%s\nworktree-sha256=%s\n' "$base" "$worktree_hash" |
        guest_ssh "cat > $ANDROID_REMOTE_DIR/SOURCE_REVISION"
    changes=$(rsync -aznicO --delete -e "$ssh_command" "${excludes[@]}" \
        "$ANDROID_SRC"/ "127.0.0.1:$ANDROID_REMOTE_DIR/")
    [[ -z $changes ]] || {
        printf '%s\n' "$changes" >&2
        die "source mirror mismatch"
    }
    printf 'base=%s\nworktree-sha256=%s\nsource mirror verified\n' "$base" "$worktree_hash"
}

trust() {
    is_running || die "guest is not running"
    need_cmd ssh-keyscan
    need_cmd ssh-keygen
    TMP_DIR=$(mktemp -d "$VM_DIR/.trust.XXXXXX")
    local attempt
    for ((attempt = 0; attempt < 30; attempt++)); do
        if ssh-keyscan -T 2 -p "$PORT" -t ed25519 127.0.0.1 \
            > "$TMP_DIR/scan" 2> "$TMP_DIR/scan.err"; then
            awk '!/^[[:space:]]*(#|$)/' "$TMP_DIR/scan" > "$TMP_DIR/scan_keys"
            [[ -s $TMP_DIR/scan_keys ]] && break
        fi
        sleep 2
    done
    [[ -s $TMP_DIR/scan_keys ]] || die "ssh-keyscan returned no ED25519 key"
    [[ $(wc -l < "$TMP_DIR/scan_keys") -eq 1 ]] || die "expected exactly one scanned ED25519 key"
    local fingerprint
    fingerprint=$(ssh-keygen -lf "$TMP_DIR/scan_keys" | awk 'NR == 1 {print $2}')
    [[ $fingerprint == SHA256:* ]] || die "cannot parse scanned fingerprint"
    if [[ -n ${EXPECTED_FINGERPRINT:-} ]]; then
        [[ $fingerprint == "$EXPECTED_FINGERPRINT" ]] ||
            die "scanned fingerprint $fingerprint does not match EXPECTED_FINGERPRINT"
    else
        [[ -f $CONSOLE_LOG ]] || die "missing serial console log; set EXPECTED_FINGERPRINT only after independent console verification"
        grep -Fq "$fingerprint" "$CONSOLE_LOG" ||
            die "scanned fingerprint $fingerprint is absent from the serial console log; refusing trust"
    fi
    cp "$TMP_DIR/scan_keys" "$TMP_DIR/known_hosts"
    chmod 600 "$TMP_DIR/known_hosts"
    mv "$TMP_DIR/known_hosts" "$KNOWN_HOSTS"
    rm -rf -- "$TMP_DIR"
    TMP_DIR=
    printf 'verified and pinned %s in %s\n' "$fingerprint" "$KNOWN_HOSTS"
}

stop() {
    if ! is_running; then
        rm -f "$PID_FILE" "$MONITOR" "$CONSOLE_SOCK"
        printf '%s is stopped\n' "$NAME"
        return 0
    fi
    local pid attempt
    pid=$(cat "$PID_FILE")
    if [[ -s $KNOWN_HOSTS ]]; then
        guest_ssh sudo systemctl poweroff || true
    fi
    for ((attempt = 0; attempt < 20; attempt++)); do
        is_running || break
        sleep 0.5
    done
    if is_running; then
        kill -TERM "$pid" 2>/dev/null || true
        for ((attempt = 0; attempt < 20; attempt++)); do
            is_running || break
            sleep 0.5
        done
    fi
    if is_running; then
        kill -KILL "$pid" 2>/dev/null || true
    fi
    for ((attempt = 0; attempt < 20; attempt++)); do
        is_running || break
        sleep 0.5
    done
    is_running && die "could not stop QEMU pid $pid"
    rm -f "$PID_FILE" "$MONITOR" "$CONSOLE_SOCK"
    printf '%s stopped; overlay, seed, and trust state preserved\n' "$NAME"
}

recreate() {
    [[ ${1:-} == --yes ]] || die "recreate requires --yes"
    is_running && die "stop the guest before recreate"
    local users
    users=$(ps -eo comm=,args= | awk -v overlay="$OVERLAY" '$1 ~ /^qemu-system/ && index($0, overlay) {print}')
    [[ -z $users ]] || die "QEMU still uses $OVERLAY"
    rm -f -- "$OVERLAY" "$SEED" "$KNOWN_HOSTS" "$PID_FILE" "$MONITOR" "$CONSOLE_LOG" "$CONSOLE_SOCK"
    prepare
}

status() {
    local file
    printf 'state: %s\n' "$VM_DIR"
    if is_running; then
        printf 'guest: running pid=%s ssh=127.0.0.1:%s\n' "$(cat "$PID_FILE")" "$PORT"
    else
        printf 'guest: stopped\n'
    fi
    awk '/MemAvailable/ {printf "MemAvailable: %s MiB\n", $2 / 1024}' /proc/meminfo
    printf 'requested: MEM=%s MiB SMP=%s DISK_GB=%s HOST_RESERVE_MB=%s GL=%s\n' \
        "$MEM" "$SMP" "$DISK_GB" "$HOST_RESERVE_MB" "$GL"
    for file in "$BASE" "$OVERLAY" "$SEED" "$KEY" "$KNOWN_HOSTS"; do
        if [[ -f $file ]]; then
            printf 'present: %s\n' "$file"
        else
            printf 'missing: %s\n' "$file"
        fi
    done
    if [[ -f $OVERLAY ]]; then
        qemu-img info --force-share --backing-chain "$OVERLAY"
    fi
}

case ${1:-} in
    prepare)
        prepare
        ;;
    boot)
        boot
        ;;
    console)
        console
        ;;
    trust)
        trust
        ;;
    ssh)
        shift
        guest_ssh "$@"
        ;;
    sync)
        sync_source
        ;;
    stop)
        stop
        ;;
    recreate)
        shift
        recreate "$@"
        ;;
    status)
        status
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac
