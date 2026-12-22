#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
DOCKER_DIR="$ROOT/scripts/docker/den-c"
IMAGE="den-c-test:latest"
CONTAINER="den-c"
SSH_PORT="${SSH_PORT:-2225}"
PUBLISH="${PUBLISH:-127.0.0.1}"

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
        curl -fsSL "https://github.com/neurosnap/zmx/releases/download/v1.0.2/zmx-1.0.2-linux-$(uname -m).tar.gz" | tar -xz -C "$DOCKER_DIR" zmx
    fi
    command rm -rf "$DOCKER_DIR/den_test"
    cp -R "$ROOT/scripts/den_test" "$DOCKER_DIR/den_test"
    find "$DOCKER_DIR/den_test" -type d -name __pycache__ -prune -exec rm -rf '{}' +
    diff -r --exclude=__pycache__ "$ROOT/scripts/den_test" "$DOCKER_DIR/den_test"
    cp "$ROOT/Cargo.toml" "$DOCKER_DIR/Cargo.toml"
    command rm -rf "$DOCKER_DIR/integrations"
    mkdir -p "$DOCKER_DIR/integrations/nvim"
    cp "$ROOT/integrations/nvim/nvim-open" "$DOCKER_DIR/integrations/nvim/nvim-open"
    docker build -t "$IMAGE" "$DOCKER_DIR"
    say "built $IMAGE"
}

start() {
    if docker ps -a --format '{{.Names}}' | grep -q "^${CONTAINER}$"; then
        docker start "$CONTAINER"
    else
        docker run -d --name "$CONTAINER" \
            -p "${PUBLISH}:${SSH_PORT}:22" \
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

run() {
    docker exec --user panda \
        -e HOME=/home/panda \
        -e USER=panda \
        -e LOGNAME=panda \
        -e SHELL=/bin/bash \
        -e XDG_RUNTIME_DIR=/run/user/1000 \
        -e PATH=/usr/local/bin:/usr/bin:/bin \
        "$CONTAINER" \
        python3 /opt/den-test/scripts/den_test/run.py \
        --headless-local --out /home/panda/test-reports "$@"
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
    run) shift; run "$@" ;;
    stop) stop ;;
    rm) rm ;;
    restart) stop; start ;;
    *)
        say "usage: $0 <build|start|run|stop|rm|restart> [run options]"
        exit 1
        ;;
esac
