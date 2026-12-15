#!/bin/sh
set -eu

# Why: Railway volume은 root 소유로 붙는다. root로 시작해 소유자만 바꾸고 바로 uid 10001로 낮춰 서버를 실행한다.
if [ "$(id -u)" = "0" ]; then
    # Why: 빈 값·루트·상대 경로로 `chown -R`을 실행하면 이미지 전체나 엉뚱한 폴더의 소유자가 바뀐다.
    case "${DATA_DIR:-}" in
        "")
            echo "DATA_DIR가 비었습니다" >&2
            exit 1
            ;;
        /*) ;;
        *)
            echo "DATA_DIR는 절대 경로여야 합니다: '${DATA_DIR:-}'" >&2
            exit 1
            ;;
    esac
    data_dir="$(realpath -m -- "$DATA_DIR")"
    if [ "$data_dir" = "/" ]; then
        echo "DATA_DIR가 루트(/)입니다: '$DATA_DIR'" >&2
        exit 1
    fi
    mkdir -p "$data_dir"
    chown -R 10001:10001 "$data_dir"
    exec setpriv --reuid=10001 --regid=10001 --init-groups "$@"
fi

exec "$@"
