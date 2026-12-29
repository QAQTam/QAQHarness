#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BACKEND="${QAQH_BACKEND_DIR:-$REPO_ROOT/core}"
GPUI="${QAQH_GPUI_DIR:-$REPO_ROOT/desktop}"
BACKEND="${BACKEND%/}"
GPUI="${GPUI%/}"
BACKEND_TARGET="${CARGO_TARGET_DIR:-$BACKEND/target}"
GPUI_TARGET="${QAQH_GPUI_TARGET_DIR:-$GPUI/target}"
JOBS="${QAQH_BRIDGE_JOBS:-}"
JOBS_ARGS=()
if [ -n "$JOBS" ]; then
    JOBS_ARGS=(-j"$JOBS")
fi

fail() {
    printf '\n[ HS-05 FAIL ] %s\n' "$1" >&2
    exit 1
}

step() {
    printf '\n[ HS-05 .... ] %s\n' "$1"
}

[ -d "$BACKEND/crates/qaqh-protocol" ] || fail "backend 契约目录不存在: $BACKEND/crates/qaqh-protocol"
[ -f "$GPUI/Cargo.toml" ] || fail "前端仓不存在: $GPUI/Cargo.toml"
[ -f "$GPUI/scripts/check-capabilities.py" ] || fail "缺少能力闸脚本: $GPUI/scripts/check-capabilities.py"

step "1/4 V3 能力闸（protocol_rev / 12 域 / 零旧 crate 幽灵引用）"
QAQH_BACKEND_DIR="$BACKEND" python3 "$GPUI/scripts/check-capabilities.py" \
    || fail "check-capabilities.py 未通过（后端 $BACKEND）"

bash "$REPO_ROOT/scripts/cargo-guard.sh" || fail "检测到本机已有其他 cargo/rustc 在跑，拒绝并发执行 HS-05"

step "2/4 前端 workspace 零错误编译"
CARGO_TARGET_DIR="$GPUI_TARGET" cargo check --locked "${JOBS_ARGS[@]}" \
    --manifest-path "$GPUI/Cargo.toml" --workspace \
    || fail "前端 workspace cargo check 失败"

step "3/4 前端交付语义单测（wire / kit / render / session / shell）"
CARGO_TARGET_DIR="$GPUI_TARGET" cargo test --locked "${JOBS_ARGS[@]}" \
    --manifest-path "$GPUI/Cargo.toml" \
    -p qaqh-gpui-wire -p qaqh-gpui-kit -p qaqh-gpui-render -p qaqh-gpui-session -p qaqh-gpui-shell \
    || fail "前端 wire/kit/render/session/shell 测试失败"

step "4/4 真实跨进程握手联通烟测（独立临时 QAQH_DATA_DIR）"
CARGO_TARGET_DIR="$BACKEND_TARGET" cargo build --locked "${JOBS_ARGS[@]}" \
    --manifest-path "$BACKEND/Cargo.toml" -p qaqh-core --bin qaqh \
    || fail "后端 daemon 构建失败"
DAEMON_BIN="$BACKEND_TARGET/debug/qaqh"
[ -x "$DAEMON_BIN" ] || fail "daemon 可执行文件不存在: $DAEMON_BIN"

SMOKE_ROOT="$(mktemp -d)"
SMOKE_DIR="$SMOKE_ROOT/qaqh"
mkdir -p "$SMOKE_DIR"
DAEMON_LOG="$SMOKE_DIR/daemon.log"
DAEMON_PID=""

cleanup() {
    if [ -n "$DAEMON_PID" ] && kill -0 "$DAEMON_PID" 2>/dev/null; then
        kill -TERM "$DAEMON_PID" 2>/dev/null || true
        for _ in $(seq 1 50); do
            kill -0 "$DAEMON_PID" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL "$DAEMON_PID" 2>/dev/null || true
    fi
    rm -rf "$SMOKE_ROOT"
}
trap cleanup EXIT

QAQH_DATA_DIR="$SMOKE_DIR" "$DAEMON_BIN" serve >"$DAEMON_LOG" 2>&1 &
DAEMON_PID=$!

ENDPOINT="$SMOKE_DIR/daemon.endpoint"
for _ in $(seq 1 200); do
    if [ -f "$ENDPOINT" ]; then
        break
    fi
    kill -0 "$DAEMON_PID" 2>/dev/null || {
        cat "$DAEMON_LOG" >&2
        fail "daemon 启动即退出（见上方日志）"
    }
    sleep 0.1
done
[ -f "$ENDPOINT" ] || {
    cat "$DAEMON_LOG" >&2
    fail "daemon 20s 内未发布 daemon.endpoint"
}

HEALTH="$(QAQH_DATA_DIR="$SMOKE_DIR" timeout 30 "$DAEMON_BIN" status)" || {
    cat "$DAEMON_LOG" >&2
    fail "跨进程 SystemRequest::Health 握手失败: $HEALTH"
}
case "$HEALTH" in
    running\ uptime_ms=*) ;;
    *)
        cat "$DAEMON_LOG" >&2
        fail "健康回执形状不符: $HEALTH"
        ;;
esac

QAQH_DATA_DIR="$SMOKE_DIR" timeout 30 "$DAEMON_BIN" stop || {
    cat "$DAEMON_LOG" >&2
    fail "优雅停机请求未被受理"
}

for _ in $(seq 1 150); do
    if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
        break
    fi
    sleep 0.1
done
kill -0 "$DAEMON_PID" 2>/dev/null && {
    cat "$DAEMON_LOG" >&2
    fail "优雅停机后 daemon 进程仍存活（残留进程）"
}
DAEMON_PID=""

printf '[ HS-05 ok   ] 跨进程握手 -> %s -> 优雅停机零残留\n' "$HEALTH"

printf '\n=== HS-05 结果：4/4 全绿（backend=%s gpui=%s）===\n' "$BACKEND" "$GPUI"
