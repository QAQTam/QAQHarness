#!/usr/bin/env bash
set -euo pipefail

# Fail-Closed guard ensuring no other cargo/rustc process is running on this host.
# Usage: bash scripts/cargo-guard.sh [--wait <seconds>] [--resources]
# Env:   QAQH_GUARD_PROCS (default: "cargo rustc")

WAIT_SECONDS=0
SHOW_RESOURCES=0
PROCS="${QAQH_GUARD_PROCS:-cargo rustc}"

while [ "$#" -gt 0 ]; do
    case "$1" in
        --wait)
            [ "$#" -ge 2 ] || { echo "[cargo-guard] missing value for --wait" >&2; exit 2; }
            WAIT_SECONDS="$2"
            shift 2
            ;;
        --resources)
            SHOW_RESOURCES=1
            shift
            ;;
        *)
            echo "[cargo-guard] unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [ "$SHOW_RESOURCES" -eq 1 ]; then
    nproc_val="$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo unknown)"
    echo "[cargo-guard] CPU=${nproc_val}"
    if command -v free >/dev/null 2>&1; then
        free -h | sed -n '1,2p'
    fi
    df -h . | sed -n '1,2p'
fi

list_busy() {
    local name pids=""
    for name in $PROCS; do
        if command -v pgrep >/dev/null 2>&1; then
            local found
            found="$(pgrep -x "$name" 2>/dev/null || true)"
            if [ -n "$found" ]; then
                pids="${pids}${pids:+ }${found//$'\n'/ }"
            fi
        elif command -v ps >/dev/null 2>&1; then
            local found
            found="$(ps -eo pid=,comm= | awk -v target="$name" '$2 == target { print $1 }')"
            if [ -n "$found" ]; then
                pids="${pids}${pids:+ }${found//$'\n'/ }"
            fi
        else
            echo "[cargo-guard] neither pgrep nor ps available; failing closed" >&2
            return 2
        fi
    done
    printf '%s' "$pids"
}

DEADLINE=$(( $(date +%s) + WAIT_SECONDS ))
while true; do
    BUSY_PIDS="$(list_busy)" || exit 2
    if [ -z "$BUSY_PIDS" ]; then
        echo "[cargo-guard] idle (checked: $PROCS)"
        exit 0
    fi

    if [ "$WAIT_SECONDS" -le 0 ] || [ "$(date +%s)" -ge "$DEADLINE" ]; then
        echo "[cargo-guard] BUSY: detected active process(es); refusing concurrent cargo run:" >&2
        for pid in $BUSY_PIDS; do
            ps -p "$pid" -o pid=,comm=,args= 2>/dev/null || echo "  PID=$pid"
        done >&2
        exit 1
    fi

    sleep 2
done
