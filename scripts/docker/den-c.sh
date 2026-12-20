#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
DOCKER_DIR="$ROOT/scripts/docker/den-c"
IMAGE="den-c-test:latest"
CONTAINER="den-c"
SSH_PORT="${SSH_PORT:-2224}"

say() { printf '%s\n' "$*" >&2; }
die() { say "docker-den-c: $*"; exit 1; }

build() {
    say "building $IMAGE..."
    cp "$ROOT/images/vm/id_den_test" "$DOCKER_DIR/id_den_test"
    cp "$ROOT/images/vm/id_den_test.pub" "$DOCKER_DIR/id_den_test.pub"
    cp "$ROOT/target/release/den" "$DOCKER_DIR/den"
    cp "$ROOT/target/release/dend" "$DOCKER_DIR/dend"
    if [[ -f "$ROOT/target/release/zmx" ]]; then
        cp "$ROOT/target/release/zmx" "$DOCKER_DIR/zmx"
    else
        say "zmx not in target/release, downloading..."
        curl -fsSL "https://github.com/neurosnap/zmx/releases/download/v1.0.2/zmx-v1.0.2-linux-$(uname -m | sed 's/x86_64/amd64/;s/aarch64/arm64/').tar.gz" | tar -xz -C "$DOCKER_DIR" zmx
    fi
    docker build -t "$IMAGE" "$DOCKER_DIR"
    say "built $IMAGE"
}

start() {
    if docker ps -a --format '{{.Names}}' | grep -q "^${CONTAINER}$"; then
        docker start "$CONTAINER"
    else
        docker run -d --name "$CONTAINER" \
            -p "127.0.0.1:${SSH_PORT}:22" \
            --hostname den-c \
            "$IMAGE"
    fi
    say "waiting for sshd..."
    local waited=0
    while ((waited < 30)); do
        if ssh -i "$ROOT/images/vm/id_den_test" -p "$SSH_PORT" \
            -o User=panda -o IdentitiesOnly=yes \
            -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null \
            -o LogLevel=ERROR -o BatchMode=yes -o ConnectTimeout=2 \
            127.0.0.1 'hostname' 2>/dev/null; then
            say "den-c container up on port $SSH_PORT"
            return 0
        fi
        sleep 1
        waited=$((waited + 1))
    done
    die "container did not start"
}

stop() {
    docker stop "$CONTAINER" 2>/dev/null || true
    say "stopped $CONTAINER"
}

rm() {
    docker rm -f "$CONTAINER" 2>/dev/null || true
    say "removed $CONTAINER"
}

case "${1:-}" in
    build) build ;;
    start) start ;;
    stop) stop ;;
    rm) rm ;;
    restart) stop; start ;;
    *) 
        say "usage: $0 <build|start|stop|rm|restart>"
        exit 1
        ;;
esac
