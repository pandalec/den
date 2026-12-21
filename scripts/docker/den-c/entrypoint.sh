#!/usr/bin/env bash
set -euo pipefail

install -d -m 700 -o panda -g panda /run/user/1000
runuser -u panda -- env \
    HOME=/home/panda \
    USER=panda \
    LOGNAME=panda \
    SHELL=/bin/bash \
    XDG_RUNTIME_DIR=/run/user/1000 \
    setsid nohup /usr/local/bin/dend >>/home/panda/dend.log 2>&1 </dev/null &
exec /usr/sbin/sshd -D
