#!/usr/bin/env bash
# QAQ-Harness 六维硬标准 · HS-01 反腐静态铁闸
#
# 用法：
#   bash scripts/hard-standard-static.sh [--base <git-ref>]
#
# 任一铁闸失败立即累计并以 exit 1 结束（Fail-Closed）；--base 缺省为 main，
# CI 的 pull_request 事件应显式传 origin/main 或 GITHUB_BASE_SHA。
set -uo pipefail

BASE="main"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --base)
            BASE="${2:-}"
            shift 2
            ;;
        --base=*)
            BASE="${1#*=}"
            shift
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

REPO_ROOT="$(git rev-parse --show-toplevel)"
cd "$REPO_ROOT/core"

FAILURES=0
pass() { printf '[ HS-01 ok   ] %s\n' "$1"; }
fail() { printf '[ HS-01 FAIL ] %s\n' "$1"; FAILURES=$((FAILURES + 1)); }
check_zero() {
    local label="$1"
    shift
    local hits
    hits="$("$@" 2>/dev/null)"
    if [ -n "$hits" ]; then
        printf '%s\n' "$hits" | head -20
        fail "$label"
    else
        pass "$label"
    fi
}

RETIRED_CRATES="oauth-core siwc dsaccount sbx-win sbx-cli ringing-runtime marketplace qaqh-runtime qaqh-agent-runtime qaqh-memwatch qaqh-profile qaqh-hooks workspace file-tools process-tools pty permission qaqh-ringing-v3 qaqh-core-vocab qaqh-v3-transport qaqh-gate mutil-ai qaqh-types qaqh-daemon qaqh-acp qaqharness-core"

echo "=== HS-01 反腐结构静态铁闸（base=$BASE） ==="

STALE=""
for crate in $RETIRED_CRATES; do
    if [ -e "crates/$crate" ]; then
        STALE="$STALE crates/$crate"
    fi
done
if [ -z "$STALE" ]; then
    pass "gate-1 全部已合并/删除 crate 目录均不存在"
else
    fail "gate-1 陈旧 crate 目录仍存在:$STALE"
fi

CRATE_COUNT=$(cargo metadata --no-deps --format-version 1 2>/dev/null | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["packages"]))')
if [ "${CRATE_COUNT:-999}" -le 18 ]; then
    pass "gate-1 活跃 crate 数 = $CRATE_COUNT (<= 18)"
else
    fail "gate-1 活跃 crate 数 = $CRATE_COUNT > 18"
fi

GHOST=$(rg -n --no-heading -w $(echo "$RETIRED_CRATES" | sed 's/\([^ ]*\)/qaqh_\1/g') crates Cargo.toml ../.github/workflows 2>/dev/null | rg -v 'Cargo.lock')
check_zero "gate-1 幽灵 crate 引用 0 命中" bash -c "printf '%s' \"\$1\"" _ "$GHOST"
check_zero "gate-1 ts-rs 化石 0 命中" rg -n --no-heading 'ts-rs|ts_rs' crates Cargo.toml

check_zero "gate-2 非排除 crate 零 V2 栈字面量" bash -c "rg -n --no-heading 'axum_server|RINGING_V2|/ringing/v2|/control/v1|/marketplace/v1|v2_stream|qaqh-contract-export' crates --glob '!crates/qaqh-ffi/**' --glob '!crates/qaqh-harmony-napi/**'"
check_zero "gate-2 协议/传输/v3_server/v3 客户端零 JSON 与 V2 逃生词" bash -c "rg -n --no-heading 'serde_json|RINGING_V2|v2_stream|axum_server' crates/qaqh-protocol/src crates/qaqh-transport/src crates/qaqh-core/src/v3_server crates/qaqh-client/src/v3 | rg -v '\"\\s*//!'"
ALPN=$(rg -c 'qaqh-ringing/3' crates/qaqh-protocol/src crates/qaqh-transport/src 2>/dev/null | wc -l)
if [ "$ALPN" -ge 1 ]; then
    pass "gate-2 ALPN b\"qaqh-ringing/3\" 在位"
else
    fail "gate-2 ALPN 字面量丢失"
fi

TREE_OK=1
tree_clean() {
    local label="$1" crate="$2" pattern="$3"
    local hits
    hits=$(cargo tree --locked -e normal,build -p "$crate" 2>/dev/null | rg -c "$pattern")
    if [ "${hits:-0}" -ne 0 ]; then
        echo "  $label: $crate 命中 $pattern"
        TREE_OK=0
    fi
}
tree_clean "protocol 零 serde_json/iroh" qaqh-protocol 'serde_json|iroh'
tree_clean "transport 零 serde_json/iroh" qaqh-transport 'serde_json|iroh'
tree_clean "core 零 iroh" qaqh-core 'iroh'
tree_clean "tool-core 零工具链回边" qaqh-tool-core 'qaqh-tools|qaqh-engine|qaqh-core|rusqlite|reqwest|rmcp|iroh'
tree_clean "sandbox 零 qaqh-tools" qaqh-sandbox 'qaqh-tools'
tree_clean "config 零 qaqh-tools" qaqh-config 'qaqh-tools'
if [ "$TREE_OK" -eq 1 ]; then
    pass "gate-2 cargo tree 依赖纯净度"
else
    fail "gate-2 cargo tree 依赖纯净度"
fi

GATE3=$(python3 - <<'PYFORBID'
import pathlib
import re
import sys

FORBIDDEN = re.compile(
    r"\b(RingingCommand|service_methods|block_on_host|FALLBACK_RUNTIME|fallback_runtime|"
    r"GLOBAL_TRUSTED|ensure_projector|ProjectorTasks|is_control_plane_tool|"
    r"stored_reasoning_kind|memory_usage_estimate)\b|RealBackend::blocking"
)
EXCLUDED = ("crates/qaqh-ffi/", "crates/qaqh-harmony-napi/")


def strip_literals(text):
    out = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "r" and i + 1 < n and text[i + 1] in '#"':
            hashes = 0
            j = i + 1
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                end = text.find('"' + "#" * hashes, j + 1)
                end = n if end == -1 else end + hashes + 1
                newlines = text.count("\n", i, end)
                out.append(" " * (end - i - newlines))
                out.append("\n" * newlines)
                i = end
                continue
        if ch == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] in '"\n':
                    j += 1
                    break
                j += 1
            newlines = text.count("\n", i, j)
            out.append('"')
            out.append(" " * max(0, j - i - 1 - newlines))
            out.append("\n" * newlines)
            i = j
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def test_ranges(masked):
    lines = masked.splitlines()
    ranges = []
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("#[cfg(") and "test" in stripped:
            scan = index
            inner = 0
            opened = False
            while scan < len(lines):
                inner += lines[scan].count("{") - lines[scan].count("}")
                if "{" in lines[scan]:
                    opened = True
                if opened and inner <= 0:
                    break
                scan += 1
            ranges.append((index, scan))
    return ranges


violations = []
for path in sorted(pathlib.Path("crates").rglob("*.rs")):
    rel = path.as_posix()
    if rel.startswith(EXCLUDED) or "/tests/" in rel or "/target/" in rel:
        continue
    if rel.rsplit("/", 1)[-1].endswith(("tests.rs", "_tests.rs")):
        continue
    raw = path.read_text(encoding="utf-8", errors="replace")
    masked = strip_literals(raw)
    skip = test_ranges(masked)
    for index, line in enumerate(masked.splitlines()):
        if any(low <= index <= high for low, high in skip):
            continue
        if FORBIDDEN.search(line):
            violations.append(f"{rel}:{index + 1}: {raw.splitlines()[index].strip()[:100]}")
for item in violations:
    print("  " + item)
sys.exit(1 if violations else 0)
PYFORBID
)
if [ -z "$GATE3" ]; then
    pass "gate-3 同步跳床/幽灵中转 0 命中"
else
    printf '%s\n' "$GATE3"
    fail "gate-3 同步跳床/幽灵中转"
fi
check_zero "gate-3 Mutex<AgentRegistry> 0 命中" bash -c "rg -n --no-heading 'Mutex<AgentRegistry>' crates"

MSG_COUNT=$(rg -n '^pub struct Message\b' crates/qaqh-llm/src/ | wc -l)
if [ "$MSG_COUNT" -eq 1 ]; then
    pass "gate-3 qaqh-llm 唯一 Message 定义"
else
    fail "gate-3 qaqh-llm pub struct Message 计数 = $MSG_COUNT（L0 单消息模型未收口）"
fi
check_zero "gate-3 qaqh-llm 零 serde(alias) 兼容墙" rg -n 'serde\([^)]*alias' crates/qaqh-llm/src

python3 - <<'PY'
import pathlib
import re
import sys

SYMBOLS = [
    "TodoItemView",
    "TodoListSnapshot",
    "WorktreeView",
    "InterAgentEnvelope",
    "InterAgentDelivery",
    "ToolError",
    "UsageInfo",
    "GoalStatus",
    "PermissionGrantScope",
    "InputPurpose",
    "ExecSessionState",
    "SubagentTerminalKind",
    "SandboxMode",
]
files = [
    p
    for p in pathlib.Path("crates").rglob("*.rs")
    if "/target/" not in p.as_posix()
]
bad = []
for symbol in SYMBOLS:
    pattern = re.compile(r"^pub (struct|enum) %s\b" % symbol, re.M)
    hits = [
        f.as_posix()
        for f in files
        if pattern.search(f.read_text(encoding="utf-8", errors="replace"))
    ]
    if len(hits) != 1:
        bad.append(f"{symbol}: {len(hits)} -> {hits}")
if bad:
    for line in bad:
        print("  " + line)
    sys.exit(1)
PY
if [ "$?" -eq 0 ]; then
    pass "gate-4 核心 DTO 全仓唯一定义（13 符号 count == 1）"
else
    fail "gate-4 核心 DTO 唯一定义"
fi

TURN_LINES=$(python3 - <<'PY'
import pathlib
total = 0
biggest = 0
for path in sorted(pathlib.Path("crates/qaqh-engine/src/turn_engine").glob("*.rs")):
    if path.name == "tests.rs":
        continue
    count = len(path.read_text(encoding="utf-8", errors="replace").splitlines())
    total += count
    biggest = max(biggest, count)
print(f"{total} {biggest}")
PY
)
TURN_TOTAL=${TURN_LINES%% *}
TURN_MAX=${TURN_LINES##* }
if [ "$TURN_TOTAL" -le 1500 ] && [ "$TURN_MAX" -lt 450 ]; then
    pass "gate-5 turn_engine 树干防膨胀：非测试 $TURN_TOTAL 行，单文件最大 $TURN_MAX 行"
else
    fail "gate-5 turn_engine 超预算：非测试 $TURN_TOTAL 行（<=1500）、单文件最大 $TURN_MAX 行（<450）"
fi

EFFECT_VARIANTS=$(python3 - <<'PYENUM'
import re
text = open("crates/qaqh-engine/src/turn_engine/effect.rs", encoding="utf-8").read()
body = text.split("pub enum LoopEffect {", 1)[1].rsplit("}", 1)[0]
print(len(re.findall(r"^    [A-Z][A-Za-z0-9]*[ ({,]", body, re.M)))
PYENUM
)
if [ "${EFFECT_VARIANTS:-99}" -le 9 ]; then
    pass "gate-5 LoopEffect 变体数 = $EFFECT_VARIANTS (<= 9)"
else
    fail "gate-5 LoopEffect 变体数 = $EFFECT_VARIANTS > 9"
fi

check_zero "gate-5 turn_engine 零业务禁词" bash -c "rg -n --no-heading '\"handoff\"|\"set_title\"|\"session_title\"|ask_user|<widget-state>|MAX_TURN_RETRIES|is_control_plane_tool' crates/qaqh-engine/src/turn_engine"
check_zero "gate-5 turn_engine 零反向引用" bash -c "rg -n --no-heading 'use crate::(registry|service|actors|shell)' crates/qaqh-engine/src/turn_engine"
check_zero "gate-5 qaqh-engine lib 零公开导出 agent 目录" bash -c "rg -n --no-heading 'pub use .*(agent_catalog|subagent_supervisor|AgentPath)' crates/qaqh-engine/src/lib.rs"

POLICE=$(python3 - <<'PY'
import pathlib
import re
import sys

TEST_MODULES = set()
for source in pathlib.Path("crates").rglob("*.rs"):
    text = source.read_text(encoding="utf-8", errors="replace")
    for match in re.finditer(r"#\[cfg\(test\)\]\s*mod\s+([a-z0-9_]+)\s*;", text):
        TEST_MODULES.add((source.parent.as_posix(), match.group(1)))

violations = []
for path in sorted(pathlib.Path("crates").rglob("*.rs")):
    rel = path.as_posix()
    if "/examples/" in rel:
        continue
    if (path.parent.as_posix(), path.stem) in TEST_MODULES:
        continue
    if (
        "/target/" in rel
        or "/tests/" in rel
        or rel.endswith(("tests.rs", "_tests.rs"))
        or rel.startswith("crates/qaqh-ffi/")
        or rel.startswith("crates/qaqh-harmony-napi/")
    ):
        continue
    lines = path.read_text(encoding="utf-8", errors="replace").splitlines()
    skip = []
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("#[cfg(") and "test" in stripped:
            scan = index
            inner = 0
            opened = False
            while scan < len(lines):
                inner += lines[scan].count("{") - lines[scan].count("}")
                if "{" in lines[scan]:
                    opened = True
                if opened and inner <= 0:
                    break
                scan += 1
            skip.append((index, scan))
    for index, line in enumerate(lines):
        if "thread::sleep" not in line:
            continue
        if any(low <= index <= high for low, high in skip):
            continue
        window = " ".join(lines[max(0, index - 1) : index + 1])
        if "ALLOW-POLL:" not in window:
            violations.append(f"{rel}:{index + 1}")
if violations:
    for item in violations:
        print("  " + item)
    sys.exit(1)
PY
)
if [ -z "$POLICE" ]; then
    pass "gate-6 生产零未登记 thread::sleep 轮询"
else
    printf '%s\n' "$POLICE"
    fail "gate-6 未登记 thread::sleep 轮询"
fi

python3 - <<'PY'
import pathlib
import sys

EXEMPT_A = ("crates/qaqh-protocol/", "crates/qaqh-transport/")
EXCLUDED = ("crates/qaqh-ffi/", "crates/qaqh-harmony-napi/")


def strip_literals(text):
    out = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "r" and i + 1 < n and text[i + 1] in '#"':
            hashes = 0
            j = i + 1
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                terminator = '"' + "#" * hashes
                end = text.find(terminator, j + 1)
                end = n if end == -1 else end + len(terminator)
                newlines = text.count("\n", i, end)
                out.append(" " * (end - i - newlines))
                out.append("\n" * newlines)
                i = end
                continue
        if ch == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] in '"\n':
                    j += 1
                    break
                j += 1
            newlines = text.count("\n", i, j)
            out.append('"')
            out.append(" " * max(0, j - i - 1 - newlines))
            out.append("\n" * newlines)
            i = j
            continue
        if ch == "'":
            j = i + 1
            if j < n and text[j] == "\\":
                end = text.find("'", j + 2)
                j = n if end == -1 else end + 1
                out.append(" ")
                i = j
                continue
            if j + 1 < n and text[j + 1] == "'":
                out.append("   ")
                i = j + 2
                continue
        out.append(ch)
        i += 1
    return "".join(out)


def jsonschema_ranges(text):
    lines = text.splitlines()
    ranges = []
    i = 0
    while i < len(lines):
        line = lines[i]
        if line.strip().startswith(("#[derive", "#[cfg_attr")):
            block = line
            end = i
            while block.count("(") > block.count(")") and end + 1 < len(lines):
                end += 1
                block += lines[end]
            if "JsonSchema" in block:
                back = i - 1
                while back >= 0 and lines[back].strip().startswith(("///", "//!", "#[")):
                    back -= 1
                depth = 0
                seen_open = False
                j = end + 1
                while j < len(lines):
                    depth += lines[j].count("{") - lines[j].count("}")
                    if "{" in lines[j]:
                        seen_open = True
                    if seen_open and depth <= 0:
                        break
                    if not seen_open and lines[j].rstrip().endswith(";"):
                        break
                    j += 1
                ranges.append((back + 2, j + 1))
                i = j + 1
                continue
        i += 1
    return ranges


def find_comments(text):
    masked = strip_literals(text)
    comments = []
    i = 0
    line = 1
    n = len(masked)
    while i < n:
        ch = masked[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if ch == "/" and i + 1 < n and masked[i + 1] == "/":
            end = masked.find("\n", i)
            end = n if end == -1 else end
            comments.append((line, masked[i:end].strip()))
            i = end
            continue
        if ch == "/" and i + 1 < n and masked[i + 1] == "*":
            end = masked.find("*/", i + 2)
            end = n if end == -1 else end + 2
            comments.append((line, masked[i:end].splitlines()[0].strip()))
            line += masked.count("\n", i, end)
            i = end
            continue
        i += 1
    return comments


def main():
    violations = []
    for path in sorted(pathlib.Path("crates").rglob("*.rs")):
        rel = path.as_posix()
        if rel.startswith(EXCLUDED) or "/tests/" in rel or "/target/" in rel:
            continue
        text = path.read_text(encoding="utf-8", errors="replace")
        exempt = jsonschema_ranges(text)
        docs_allowed = rel.startswith(EXEMPT_A)
        for line, body in find_comments(text):
            if body.lstrip("/*").strip().startswith("ALLOW-POLL:"):
                continue
            is_doc = body.startswith(("///", "//!", "/*!"))
            if is_doc and docs_allowed:
                continue
            if is_doc and any(start <= line <= stop for start, stop in exempt):
                continue
            violations.append(f"{rel}:{line}: {body[:100]}")
    for item in violations:
        print("  " + item)
    sys.exit(1 if violations else 0)


main()
PY
if [ "$?" -eq 0 ]; then
    pass "gate-7 ADR-0055 注释清剿零例外"
else
    fail "gate-7 非豁免注释残留"
fi

check_zero "gate-8 replay_ring 零 serde_json" rg -n 'serde_json' crates/qaqh-session/src/replay_ring.rs
check_zero "gate-8 tool_hosts 零无界内存 blob store" bash -c "rg -n 'InMemoryBlobStore|default_blob_store' crates/qaqh-engine/src/tool_hosts.rs"
check_zero "gate-8 blob store 容量 <= 16 MiB" bash -c "rg -n 'const MAX_BLOB_STORE_BYTES: usize = (1[7-9]|[2-9][0-9]|[0-9]{3,}) ' crates/qaqh-core/src/v3_server/blob_store.rs"
GLOBAL_ALLOC=$(rg -ln '#\[global_allocator\]' crates --glob '!crates/qaqh-core/src/main.rs' --glob '!crates/qaqh-core/tests/mimalloc_reclaim.rs' --glob '!crates/*/examples/**')
if [ -z "$GLOBAL_ALLOC" ]; then
    pass "gate-8 global_allocator 仅限 core 入口、独立分配器测试与基准示例"
else
    printf '%s\n' "$GLOBAL_ALLOC"
    fail "gate-8 库 crate 注册全局分配器"
fi
check_zero "gate-8 daemon 零裸 Runtime::new()" rg -n 'tokio::runtime::Runtime::new\(\)' crates/qaqh-core/src/main.rs
if rg -q 'READ_POOL_CAPACITY: usize = 2;' crates/qaqh-session/src/db/read_pool.rs; then
    pass "gate-8 READ_POOL_CAPACITY == 2"
else
    fail "gate-8 READ_POOL_CAPACITY != 2"
fi

UNSAFE_OK=1
for guard in \
    crates/qaqh-auth/src/lib.rs \
    crates/qaqh-llm/src/lib.rs \
    crates/qaqh-engine/src/turn_engine/mod.rs \
    crates/qaqh-tools/src/permission/mod.rs \
    crates/qaqh-tools/src/workspace/mod.rs; do
    if ! rg -q 'forbid\(unsafe_code\)' "$guard" 2>/dev/null; then
        echo "  缺失 forbid(unsafe_code): $guard"
        UNSAFE_OK=0
    fi
done
for spec in \
    "crates/qaqh-protocol/src/lib.rs:crates/qaqh-protocol/src:crates/qaqh-protocol/src/ids.rs" \
    "crates/qaqh-core/src/main.rs:crates/qaqh-core/src:crates/qaqh-core/src/runtime_ops.rs"; do
    IFS=: read -r entry src_dir allow_file <<< "$spec"
    if ! rg -q '(forbid|deny)\(unsafe_code\)' "$entry" 2>/dev/null; then
        echo "  缺失 deny/forbid(unsafe_code): $entry"
        UNSAFE_OK=0
    fi
    leaks=$(rg -n 'allow\(unsafe_code\)' "$src_dir" --glob "!$(basename "$allow_file")" 2>/dev/null || true)
    if [ -n "$leaks" ]; then
        echo "  未授权的 allow(unsafe_code): $leaks"
        UNSAFE_OK=0
    fi
    count=$(rg -c 'allow\(unsafe_code\)' "$allow_file" 2>/dev/null || echo 0)
    if [ "${count:-0}" -gt 1 ]; then
        echo "  单点 unsafe 预算超限 ($count > 1): $allow_file"
        UNSAFE_OK=0
    fi
done
if [ "$UNSAFE_OK" -eq 1 ]; then
    pass "gate-9 6 处 forbid(unsafe_code) + 2 处单点 deny(unsafe_code) 守卫在位（ADR-0061/0063）"
else
    fail "gate-9 unsafe_code 守卫缺失或单点预算越界"
fi

GODFILE=$(python3 - "$BASE" <<'PY'
import subprocess
import sys

base = sys.argv[1]


def production_lines(text):
    count = 0
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("#[cfg(test)]") or stripped.startswith("#[cfg(all(test"):
            break
        count += 1
    return count


def git_show(ref, path):
    for candidate in (path, path[len("core/"):] if path.startswith("core/") else path):
        result = subprocess.run(
            ["git", "show", f"{ref}:{candidate}"], capture_output=True, text=True
        )
        if result.returncode == 0:
            return result.stdout
    return None


changed = subprocess.run(
    ["git", "diff", "--name-only", base, "--", "crates"],
    capture_output=True,
    text=True,
).stdout.split()

renames = {}
status = subprocess.run(
    ["git", "diff", "--name-status", "-M", base, "--", "crates"],
    capture_output=True,
    text=True,
).stdout.splitlines()
for line in status:
    fields = line.split("\t")
    if len(fields) == 3 and fields[0].startswith("R"):
        renames[fields[2]] = fields[1]

problems = []
for repo_path in changed:
    if not repo_path.endswith(".rs") or "/tests/" in repo_path:
        continue
    if repo_path.rsplit("/", 1)[-1].endswith(("tests.rs", "_tests.rs")):
        continue
    local_path = repo_path[len("core/"):] if repo_path.startswith("core/") else repo_path
    try:
        current = open(local_path, encoding="utf-8", errors="replace").read()
    except OSError:
        continue
    now = production_lines(current)
    previous_text = git_show(base, repo_path)
    if previous_text is None:
        previous_path = renames.get(repo_path)
        if previous_path is not None:
            previous_text = git_show(base, previous_path)
    if previous_text is None:
        if now >= 600:
            problems.append(f"{repo_path}: 新增生产文件 {now} 行 (>= 600)")
        continue
    previous = production_lines(previous_text)
    if previous > 1000 and now > previous:
        problems.append(f"{repo_path}: 上帝文件净增 {previous} -> {now}")

for marker in ("#[ignore]", "#[allow(dead_code)]"):
    current = subprocess.run(
        ["git", "grep", "-c", "-F", marker, "--", "crates"],
        capture_output=True,
        text=True,
    ).stdout.count("\n")
    prev_out = subprocess.run(
        ["git", "grep", "-c", "-F", marker, base, "--", ":(top)core/crates"],
        capture_output=True,
        text=True,
    ).stdout
    if not prev_out:
        prev_out = subprocess.run(
            ["git", "grep", "-c", "-F", marker, base, "--", ":(top)crates"],
            capture_output=True,
            text=True,
        ).stdout
    previous = prev_out.count("\n")
    if current > previous:
        problems.append(f"{marker}: {previous} -> {current} 只减不增")

for item in problems:
    print("  " + item)
sys.exit(1 if problems else 0)
PY
)
if [ -z "$GODFILE" ]; then
    pass "gate-10 上帝文件零净增 / 新文件 < 600 行 / ignore 与 dead_code 只减不增"
else
    printf '%s\n' "$GODFILE"
    fail "gate-10 质量预算越界"
fi

echo "=== HS-01 结果：失败门数 = $FAILURES ==="
if [ "$FAILURES" -ne 0 ]; then
    exit 1
fi
echo "HS-01 ALL GREEN"