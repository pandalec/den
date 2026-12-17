#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
VM=${VM:-$ROOT/images/vm}
CLOUDIMG=${CLOUDIMG:-$ROOT/images/Arch-Linux-x86_64-cloudimg.qcow2}
KEY=$VM/id_den_test
DISK_GB=${DISK_GB:-20}
MEM=${MEM:-3072}
SMP=${SMP:-2}
GL=${GL:-gl}
MCAST=${MCAST:-230.10.10.1:10101}
PORT_A=${PORT_A:-2222}
PORT_B=${PORT_B:-2223}
RUN_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
WAYLAND=${WAYLAND_DISPLAY:-wayland-1}
USER_NAME=panda

say() { printf '%s\n' "$*" >&2; }
die() { say "vm-den-test: $*"; exit 1; }

guest_ssh() { # port command...
    local port=$1
    shift
    ssh -i "$KEY" -p "$port" -o User="$USER_NAME" -o IdentitiesOnly=yes \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
        -o LogLevel=ERROR -o BatchMode=yes 127.0.0.1 "$@"
}

guest_scp() { # port source... dest
    local port=$1
    shift
    scp -i "$KEY" -P "$port" -o User="$USER_NAME" -o IdentitiesOnly=yes \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
        -o LogLevel=ERROR -o BatchMode=yes "$@"
}

guest_up() { # port
    guest_ssh "$1" true >/dev/null 2>&1
}

wait_guest() { # port seconds
    local port=$1 limit=$2 waited=0
    while ((waited < limit)); do
        guest_up "$port" && return 0
        sleep 3
        waited=$((waited + 3))
    done
    return 1
}

ensure_key() {
    mkdir -p "$VM"
    [[ -f $KEY ]] || ssh-keygen -q -t ed25519 -N '' -C den-vm-test -f "$KEY"
    chmod 600 "$KEY"
}

write_seed() { # path hostname instance-id
    local out=$1 name=$2 instance=$3 dir
    dir=$(mktemp -d)
    cat >"$dir/meta-data" <<EOF
instance-id: $instance
local-hostname: $name
EOF
    cat >"$dir/user-data" <<EOF
#cloud-config
hostname: $name
preserve_hostname: false
disable_root: true
ssh_pwauth: false
users:
  - name: $USER_NAME
    groups: [wheel]
    shell: /bin/bash
    sudo: ALL=(ALL) NOPASSWD:ALL
    lock_passwd: true
    ssh_authorized_keys:
      - $(cat "$KEY".pub)
# A ghostty that asks before closing a surface with a running process turns
# every close in a test into a dialog nobody answers.
write_files:
  - path: /home/$USER_NAME/.config/ghostty/config
    owner: $USER_NAME:$USER_NAME
    permissions: '0644'
    content: |
      confirm-close-surface = false
runcmd:
  - [systemctl, enable, --now, sshd.service]
  - [chown, panda:panda, /home/panda, /home/panda/.config]
EOF
    rm -f "$out"
    mformat -i "$out" -C -v CIDATA -T 4096 ::
    mcopy -i "$out" "$dir/meta-data" "$dir/user-data" ::
    rm -rf "$dir"
}

guest_mac() { # name
    case $1 in
        a) printf '%s' 52:54:00:00:00:0a ;;
        b) printf '%s' 52:54:00:00:00:0b ;;
        *) die "unknown machine $1" ;;
    esac
}

guest_inet_mac() {
    case $1 in
        a) printf '%s' 52:54:00:00:01:0a ;;
        b) printf '%s' 52:54:00:00:01:0b ;;
        *) die "unknown machine $1" ;;
    esac
}

guest_port() {
    case $1 in
        a) printf '%s' "$PORT_A" ;;
        b) printf '%s' "$PORT_B" ;;
        *) die "unknown machine $1" ;;
    esac
}

guest_display_args() {
    if [[ $GL == none ]]; then
        printf '%s\n' -device virtio-vga -display gtk
    else
        printf '%s\n' -device virtio-vga-gl -display "gtk,gl=on"
    fi
}

launch() { # name netdevs...
    local name=$1 disk=$VM/den-$1.qcow2 seed=$VM/den-$1-seed.img log=$VM/den-$1.qemu.log
    shift
    local args=()
    mapfile -t args < <(guest_display_args)
    env WAYLAND_DISPLAY="$WAYLAND" XDG_RUNTIME_DIR="$RUN_DIR" \
        qemu-system-x86_64 \
        -name "den-$name" \
        -enable-kvm -cpu host -smp "$SMP" -m "$MEM" \
        -drive "file=$disk,if=virtio,cache=writeback" \
        -drive "file=$seed,if=virtio,format=raw,readonly=on" \
        "${args[@]}" \
        "$@" \
        -device qemu-xhci -device usb-kbd -device usb-tablet \
        -daemonize -pidfile "$VM/den-$name.pid" -D "$log"
}

start_machine() { # name
    local name=$1 port pid
    port=$(guest_port "$name")
    [[ -f $VM/den-$name.qcow2 ]] || die "no disk for $name, run: $0 clones"
    if [[ -f $VM/den-$name.pid ]] && kill -0 "$(cat "$VM/den-$name.pid")" 2>/dev/null; then
        say "den-$name already running"
        return 0
    fi
    launch "$name" \
        -netdev "user,id=inet,hostfwd=tcp:127.0.0.1:$port-:22" \
        -device "virtio-net-pci,netdev=inet,mac=$(guest_inet_mac "$name")" \
        -netdev "socket,id=lan,mcast=$MCAST" \
        -device "virtio-net-pci,netdev=lan,mac=$(guest_mac "$name")"
    pid=$(cat "$VM/den-$name.pid")
    say "den-$name started, pid $pid, ssh port $port"
    if ! wait_guest "$port" 120; then
        say "den-$name did not answer on port $port, see $VM/den-$name.qemu.log"
        return 1
    fi
    say "den-$name up"
}

peer_fingerprint() { # name peer
    guest_ssh "$(guest_port "$1")" \
        "ssh-keyscan -t ed25519 $2 2>/dev/null | ssh-keygen -lf - | awk '{print \$2}'" 2>/dev/null |
        tr -d '\r' | tail -1
}

pair_one() { # name peer
    local name=$1 peer=$2 port fingerprint
    port=$(guest_port "$name")
    fingerprint=$(peer_fingerprint "$name" "$peer")
    if [[ -z $fingerprint ]]; then
        say "den-$name: no host key from $peer"
        return 1
    fi
    guest_ssh "$port" "
        ssh-keygen -R $peer -f ~/.ssh/known_hosts >/dev/null 2>&1 || true
        den host add $USER_NAME@$peer --fingerprint '$fingerprint' >/dev/null
        rm -f ~/.ssh/known_hosts.old" >/dev/null 2>&1
    say "den-$name: $peer registered"
}

cmd_pair() { # both machines up: each trusts the other's key
    pair_one a den-b || return 1
    pair_one b den-a || return 1
    say "both machines trust each other; the remote passes can run"
}

stop_machine() { # name
    local name=$1 pid
    [[ -f $VM/den-$name.pid ]] || { say "den-$name not running"; return 0; }
    pid=$(cat "$VM/den-$name.pid")
    guest_ssh "$(guest_port "$name")" "sudo systemctl poweroff" >/dev/null 2>&1 || true
    for _ in $(seq 1 40); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.5
    done
    kill -0 "$pid" 2>/dev/null && kill -TERM "$pid" 2>/dev/null || true
    sleep 1
    kill -0 "$pid" 2>/dev/null && kill -KILL "$pid" 2>/dev/null || true
    rm -f "$VM/den-$name.pid"
    say "den-$name stopped"
}

provision_script() {
    cat <<'GUEST'
set -euo pipefail
pacman -Syu --noconfirm --needed \
    niri ghostty fzf jq wl-clipboard neovim openssh sshfs mesa curl fish grim \
    tesseract tesseract-data-eng \
    cloud-guest-utils systemd inetutils socat iproute2 procps-ng util-linux
growpart /dev/vda 3 || true
resize2fs /dev/vda3 || true
systemctl enable sshd.service systemd-networkd.service
loginctl enable-linger panda
cat >/etc/systemd/network/10-lan-a.network <<'EON'
[Match]
MACAddress=52:54:00:00:00:0a
[Network]
Address=10.10.10.10/24
EON
cat >/etc/systemd/network/10-lan-b.network <<'EON'
[Match]
MACAddress=52:54:00:00:00:0b
[Network]
Address=10.10.10.11/24
EON
cat >/etc/systemd/network/90-inet.network <<'EON'
[Match]
Name=en*
[Network]
DHCP=yes
EON
grep -q '^10.10.10.10' /etc/hosts || cat >>/etc/hosts <<'EOH'
10.10.10.10 den-a
10.10.10.11 den-b
EOH
install -d /etc/systemd/system/getty@tty1.service.d
cat >/etc/systemd/system/getty@tty1.service.d/autologin.conf <<'EOC'
[Service]
ExecStart=
ExecStart=-/sbin/agetty -o '-p -f -- \\u' --noclear --autologin panda %I $TERM
EOC
install -d -o panda -g panda /home/panda/.config/niri /home/panda/.config/den
chown panda:panda /home/panda /home/panda/.config
cat >/home/panda/.bash_profile <<'EOB'
if [ -z "${WAYLAND_DISPLAY:-}" ] && [ "$(tty)" = /dev/tty1 ]; then
    exec dbus-run-session niri --session
fi
EOB
cat >/home/panda/.config/niri/config.kdl <<'EOK'
environment {
    ZMX_TRACK_ENV "GHOSTTY_SURFACE_ID,WAYLAND_DISPLAY,DISPLAY,SSH_AUTH_SOCK"
}

spawn-at-startup "den" "daemon"
spawn-at-startup "den-vm-pair"
spawn-at-startup "ghostty"

hotkey-overlay {
    skip-at-startup
}

binds {
    Mod+Return { spawn "ghostty"; }
    Mod+D { spawn "ghostty"; }
    Mod+Q { close-window; }
}
EOK
chown panda:panda /home/panda/.bash_profile /home/panda/.config/niri/config.kdl
cat >/usr/local/bin/den-vm-pair <<'EOP'
#!/bin/sh
# Each clone gets a fresh host key at first boot, so the two test machines
# have to learn each other's key after boot, not while the base is built.
set -u
case "$(hostname)" in
    den-a) peer=den-b ;;
    den-b) peer=den-a ;;
    *) exit 0 ;;
esac
user=$(id -un)
key=/tmp/den-vm-pair.key
tries=0
while [ "$tries" -lt 180 ]; do
    if den ping >/dev/null 2>&1 &&
        ssh-keyscan -T 2 -t ed25519 "$peer" >"$key" 2>/dev/null && [ -s "$key" ]; then
        break
    fi
    tries=$((tries + 1))
    sleep 1
done
[ -s "$key" ] || exit 1
# A clone keeps the entry of an older key: drop it, `den host add` pins the
# one this boot's peer offers.
ssh-keygen -R "$peer" -f "$HOME/.ssh/known_hosts" >/dev/null 2>&1 || true
den host add "$user@$peer" --fingerprint "$(ssh-keygen -lf "$key" | awk '{print $2}')"
rm -f "$key" "$HOME/.ssh/known_hosts.old"
EOP
chmod 755 /usr/local/bin/den-vm-pair
install -m755 /tmp/den-vm/zmx /usr/bin/zmx
install -m755 /tmp/den-vm/den /usr/bin/den
install -m755 /tmp/den-vm/dend /usr/bin/dend
install -Dm644 /tmp/den-vm/den.service /usr/lib/systemd/user/den.service
install -d -o panda -g panda /home/panda/.ssh
install -m600 -o panda -g panda /tmp/den-vm/id_den_test /home/panda/.ssh/id_ed25519
install -m644 -o panda -g panda /tmp/den-vm/id_den_test.pub /home/panda/.ssh/id_ed25519.pub
rm -rf /tmp/den-vm
sync
GUEST
}

cmd_base() {
    [[ -f $CLOUDIMG ]] || die "no cloud image at $CLOUDIMG"
    ensure_key
    mkdir -p "$VM"
    if [[ -f $VM/base-provisioned ]]; then
        say "base already provisioned, remove $VM/base-provisioned to redo"
        return 0
    fi
    say "creating $VM/base.qcow2 from $CLOUDIMG"
    rm -f "$VM/base.qcow2"
    cp --reflink=auto --sparse=always "$CLOUDIMG" "$VM/base.qcow2"
    qemu-img resize "$VM/base.qcow2" "${DISK_GB}G"
    write_seed "$VM/base-seed.img" den-base den-base-1
    say "booting den-base for provisioning (serial log $VM/base-console.log)"
    qemu-system-x86_64 \
        -name den-base \
        -enable-kvm -cpu host -smp "$SMP" -m "$MEM" \
        -drive "file=$VM/base.qcow2,if=virtio,cache=writeback" \
        -drive "file=$VM/base-seed.img,if=virtio,format=raw,readonly=on" \
        -display none -serial "file:$VM/base-console.log" \
        -netdev "user,id=inet,hostfwd=tcp:127.0.0.1:$PORT_A-:22" \
        -device "virtio-net-pci,netdev=inet,mac=$(guest_inet_mac a)" \
        -daemonize -pidfile "$VM/base.pid" -D "$VM/base.qemu.log"
    if ! wait_guest "$PORT_A" 300; then
        say "den-base never answered, serial log:"
        tail -40 "$VM/base-console.log" >&2 || true
        die "provisioning failed"
    fi
    say "base is up, provisioning"
    guest_ssh "$PORT_A" 'mkdir -p /tmp/den-vm && chmod 777 /tmp/den-vm'
    guest_scp "$PORT_A" /usr/bin/zmx "$ROOT/target/release/den" \
        "$ROOT/target/release/dend" "$ROOT/packaging/den.service" \
        "$KEY" "$KEY".pub "127.0.0.1:/tmp/den-vm/"
    provision_script | guest_ssh "$PORT_A" 'sudo bash -s'
    say "clearing cloud-init state so the clones boot as their own instance"
    guest_ssh "$PORT_A" 'sudo cloud-init clean --logs --seed || sudo cloud-init clean --logs || true
        sudo truncate -s 0 /etc/machine-id
        sudo rm -f /var/lib/dbus/machine-id /etc/ssh/ssh_host_* /var/lib/systemd/random-seed'
    guest_ssh "$PORT_A" 'den --version; zmx version | head -1; systemctl is-enabled sshd' || true
    stop_machine_base
    touch "$VM/base-provisioned"
    say "base image ready at $VM/base.qcow2"
}

stop_machine_base() {
    local pid
    [[ -f $VM/base.pid ]] || return 0
    pid=$(cat "$VM/base.pid")
    guest_ssh "$PORT_A" 'sudo systemctl poweroff' >/dev/null 2>&1 || true
    for _ in $(seq 1 60); do
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.5
    done
    kill -0 "$pid" 2>/dev/null && kill -TERM "$pid" 2>/dev/null || true
    rm -f "$VM/base.pid"
}

running_pid() { # name
    local pidfile=$VM/den-$1.pid pid
    [[ -f $pidfile ]] || return 1
    pid=$(cat "$pidfile")
    kill -0 "$pid" 2>/dev/null || return 1
    printf '%s' "$pid"
}

require_stopped() {
    local name pid
    for name in a b; do
        pid=$(running_pid "$name") || continue
        die "den-$name is running (pid $pid); run: $0 stop all"
    done
}

cmd_snapshot() { # tag
    local tag=${1:-clean} name
    require_stopped
    for name in a b; do
        [[ -f $VM/den-$name.qcow2 ]] || die "no disk for $name, run: $0 clones"
        qemu-img snapshot -l "$VM/den-$name.qcow2" 2>/dev/null | grep -qw "$tag" &&
            qemu-img snapshot -d "$tag" "$VM/den-$name.qcow2"
        qemu-img snapshot -c "$tag" "$VM/den-$name.qcow2"
        say "den-$name: snapshot $tag saved"
    done
}

cmd_restore() { # tag
    local tag=${1:-clean} name
    require_stopped
    for name in a b; do
        qemu-img snapshot -l "$VM/den-$name.qcow2" | grep -qw "$tag" ||
            die "den-$name has no snapshot $tag, see: $0 snapshots"
        qemu-img snapshot -a "$tag" "$VM/den-$name.qcow2"
        say "den-$name: restored to $tag"
    done
}

cmd_snapshots() {
    local name
    for name in a b; do
        printf 'den-%s %s\n' "$name" "$VM/den-$name.qcow2"
        if running_pid "$name" >/dev/null; then
            printf '  running, snapshots are unreadable until it stops\n'
            continue
        fi
        qemu-img snapshot -l "$VM/den-$name.qcow2" 2>/dev/null | sed 's/^/  /' ||
            printf '  none\n'
    done
}

cmd_clones() {
    [[ -f $VM/base-provisioned ]] || die "provision the base first: $0 base"
    require_stopped
    ensure_key
    for name in a b; do
        rm -f "$VM/den-$name.qcow2" "$VM/den-$name.pid"
        qemu-img create -q -f qcow2 -b "$VM/base.qcow2" -F qcow2 "$VM/den-$name.qcow2"
        write_seed "$VM/den-$name-seed.img" "den-$name" "den-$name-1"
        say "den-$name: overlay + seed ready"
    done
}

cmd_status() {
    local name pidfile port info
    for name in a b; do
        pidfile=$VM/den-$name.pid
        port=$(guest_port "$name")
        if [[ -f $pidfile ]] && kill -0 "$(cat "$pidfile")" 2>/dev/null; then
            info=$(guest_ssh "$port" 'printf "%s niri:%s zmx:%s den:%s" "$(uname -n)" "$(pgrep -c niri || true)" "$(zmx version 2>/dev/null | head -1 | cut -f3)" "$(den --version | cut -d" " -f2)"' 2>/dev/null) || info="ssh unreachable"
            printf 'den-%s running pid %s port %s  %s\n' "$name" "$(cat "$pidfile")" "$port" "$info"
        else
            printf 'den-%s stopped\n' "$name"
        fi
    done
}

cmd_sync() { # a|b|all
    local targets=() name
    case ${1:-all} in
        all) targets=(a b) ;;
        a | b) targets=("$1") ;;
        *) die "sync takes a, b or all" ;;
    esac
    for name in "${targets[@]}"; do
        tar -C "$ROOT" -cf - scripts docs packaging integrations .github README.md LICENSE Cargo.toml Cargo.lock deny.toml target/release/den target/release/dend target/prev/den |
            guest_ssh "$(guest_port "$name")" 'mkdir -p ~/den && tar -C ~/den -xf -'
        say "den-$name: repo copied to ~/den"
    done
}

# The guests share no clipboard with this machine: qemu runs them headless and
# nothing bridges Wayland selections. These two move text across by hand.
cmd_clip() { # get|put a|b
    local op=${1:-} name=${2:-}
    [[ $op == get || $op == put ]] || die "clip takes get or put, then a or b"
    [[ $name == a || $name == b ]] || die "clip needs a or b"
    local port
    port=$(guest_port "$name")
    local env='export XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY=wayland-1;'
    if [[ $op == get ]]; then
        guest_ssh "$port" "$env wl-paste --no-newline 2>/dev/null"
    else
        # A selection lives only while its owner runs: wl-copy has to survive
        # the ssh session that fed it.
        guest_ssh "$port" "$env cat >/tmp/den-clip.in; setsid nohup wl-copy --foreground </tmp/den-clip.in >/dev/null 2>&1 & sleep 0.5"
    fi
}

cmd_exec() { # a|b command...
    local name=$1
    shift
    guest_ssh "$(guest_port "$name")" \
        "export XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY=wayland-1
         export NIRI_SOCKET=\$(ls /run/user/1000 | grep '^niri\.' | head -1 | sed 's|^|/run/user/1000/|')
         $*"
}

cmd_destroy() {
    [[ ${1:-} == --yes ]] || die "this removes $VM (overlays, seeds, key); pass --yes"
    for name in a b; do
        [[ -f $VM/den-$name.pid ]] && kill -KILL "$(cat "$VM/den-$name.pid")" 2>/dev/null || true
    done
    rm -rf "$VM"
    say "removed $VM"
}

usage() {
    cat <<EOF
usage: $(basename "$0") <command>

  base            create images/vm/base.qcow2 from the cloud image and provision it
  clones          create den-a and den-b as overlays of the base, with their own seeds
  start [a|b|all] start machines (default all, a first)
  stop [a|b|all]  stop machines (default all)
  ssh <a|b> [cmd] ssh into a machine, no command gives a shell
  exec <a|b> cmd  run a command with the wayland session environment
  pair            each machine registers the other (after clones, before --remote)
  sync [a|b|all]  copy scripts, docs, packaging and the built binaries into ~/den
  snapshot [tag]  save a disk snapshot of both stopped machines (default tag: clean)
  restore [tag]   go back to a snapshot, both machines stopped
  snapshots       list the snapshots of both disks
  status          what is running
  destroy --yes   remove images/vm entirely

env: GL=none for a VM without virgl, MEM=$MEM SMP=$SMP DISK_GB=$DISK_GB
     MCAST=$MCAST PORT_A=$PORT_A PORT_B=$PORT_B
EOF
}

case ${1:-} in
    base) cmd_base ;;
    clones) cmd_clones ;;
    start)
        case ${2:-all} in
            all) start_machine a && start_machine b && cmd_pair ;;
            a | b) start_machine "$2" ;;
            *) die "start takes a, b or all" ;;
        esac
        ;;
    stop)
        case ${2:-all} in
            all) stop_machine b; stop_machine a ;;
            a | b) stop_machine "$2" ;;
            *) die "stop takes a, b or all" ;;
        esac
        ;;
    ssh)
        [[ -n ${2:-} ]] || die "ssh needs a or b"
        port=$(guest_port "$2")
        shift 2
        if (($#)); then guest_ssh "$port" "$@"; else exec ssh -i "$KEY" -p "$port" \
            -o User="$USER_NAME" -o IdentitiesOnly=yes -o StrictHostKeyChecking=no \
            -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR 127.0.0.1; fi
        ;;
    clip)
        shift
        cmd_clip "${1:-}" "${2:-}"
        ;;
    status) cmd_status ;;
    pair) cmd_pair ;;
    sync) shift; cmd_sync "${1:-all}" ;;
    snapshot) shift; cmd_snapshot "${1:-clean}" ;;
    restore) shift; cmd_restore "${1:-clean}" ;;
    snapshots) cmd_snapshots ;;
    exec)
        shift
        [[ -n ${1:-} ]] || die "exec needs a or b"
        (($# >= 2)) || die "exec needs a command"
        cmd_exec "$@"
        ;;
    destroy) shift; cmd_destroy "${1:-}" ;;
    '' | -h | --help | help) usage ;;
    *) die "unknown command ${1}" ;;
esac
