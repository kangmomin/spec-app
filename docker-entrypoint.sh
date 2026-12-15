#!/bin/sh
set -eu

# Why: Railway volume은 root 소유로 붙는다. root로 시작해 소유자만 바꾸고 바로 uid 10001로 낮춰 서버를 실행한다.
if [ "$(id -u)" = "0" ]; then
    if [ -n "${DATA_DIR:-}" ]; then
        mkdir -p "$DATA_DIR"
        chown -R 10001:10001 "$DATA_DIR"
    fi
    exec setpriv --reuid=10001 --regid=10001 --init-groups "$@"
fi

exec "$@"
