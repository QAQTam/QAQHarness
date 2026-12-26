#!/usr/bin/env bash
# ADR-0080 / audit B12 static guard for the Windows MXC execution layer.
#
# Run from the repository root. Test-only sources are excluded from the symbol
# and fail-open scans; they remain part of the normal cargo test targets.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

fail() {
  printf 'sandbox-b12-guard: FAIL: %s\n' "$*" >&2
  exit 1
}

# 1. The legacy Windows backend implementation must be physically gone.
for removed in \
  core/crates/qaqh-sandbox/src/win \
  core/crates/qaqh-sandbox/src/sbx_map.rs \
  core/crates/qaqh-tools/src/process/exec/sbx_bypass.rs \
  core/crates/qaqh-tools/src/process/exec/redirect_guard.rs \
  core/crates/qaqh-tool-exec/src/exec/sbx_bypass.rs \
  core/crates/qaqh-tool-exec/src/exec/redirect_guard.rs
do
  if [ -e "$removed" ]; then
    fail "legacy path still exists: $removed"
  fi
done

prod_roots=(
  core/crates/qaqh-sandbox/src
  core/crates/qaqh-tools/src
  core/crates/qaqh-tool-pty/src
  core/crates/qaqh-tool-ptc/src
  core/crates/qaqh-tool-explore/src
  core/crates/qaqh-tool-web/src
  core/crates/qaqh-tool-fs/src
  core/crates/qaqh-tool-exec/src
  core/crates/qaqh-engine/src
  core/crates/qaqh-core/src
  core/crates/qaqh-protocol/src
  core/crates/qaqh-config-schema/src
  core/crates/qaqh-config/src
  desktop/crates/qaqh-gpui-shell/src
)

prod_files() {
  find "${prod_roots[@]}" -name '*.rs' \
    ! -path '*/tests/*' ! -name 'tests.rs' ! -name '*_tests.rs' -print
}

# 2. Old backend vocabulary must not survive in production Rust sources.
if legacy="$(prod_files | xargs grep -nE \
  'WindowsToken|WindowsRedirect|TokenPlane|RedirectPlane|sbx_bypass|sbx_map|qaqh_sandbox::win([^a-zA-Z0-9_]|$)|SbxInteractiveSession|RedirectTurnGuard|ProjFS|projfs' \
  || true)" && [ -n "$legacy" ]; then
  printf '%s\n' "$legacy" >&2
  fail "legacy Windows backend symbols remain in production sources"
fi

# 3. mxc-sdk is pinned exactly, disabled by default, and only a Windows target
#    dependency of qaqh-sandbox.
manifest=core/crates/qaqh-sandbox/Cargo.toml
pin_count="$(grep -cF 'mxc-sdk = { version = "=1.3.0", default-features = false }' "$manifest" || true)"
[ "$pin_count" -eq 1 ] || fail "mxc-sdk exact 1.3.0 default-features=false pin must occur exactly once"
if ! awk '
  /^\[target\.\x27cfg\(windows\)\x27\.dependencies\]/ { in_windows=1; next }
  /^\[/ { in_windows=0 }
  in_windows && /^mxc-sdk =/ { found=1 }
  END { exit(found ? 0 : 1) }
' "$manifest"; then
  fail "mxc-sdk is not declared under [target.'cfg(windows)'.dependencies]"
fi
if git grep -nE 'mxc-sdk|mxc_sdk' -- 'core/**/Cargo.toml' | grep -vF 'core/crates/qaqh-sandbox/Cargo.toml' >/dev/null; then
  fail "mxc-sdk must only be declared by qaqh-sandbox"
fi

# 4. Only the sealed policy module may name mxc_sdk in production code.
mxc_users="$(grep -RIl --include='*.rs' 'mxc_sdk' \
  core/crates/qaqh-sandbox/src core/crates/qaqh-tools/src \
  core/crates/qaqh-tool-pty/src core/crates/qaqh-tool-ptc/src \
  core/crates/qaqh-tool-explore/src core/crates/qaqh-tool-web/src \
  core/crates/qaqh-tool-fs/src core/crates/qaqh-tool-exec/src \
  core/crates/qaqh-engine/src core/crates/qaqh-core/src desktop/crates/qaqh-gpui-shell/src \
  | grep -vE '(/tests/|/tests\.rs$|_tests\.rs$)' | sort || true)"
[ "$mxc_users" = "core/crates/qaqh-sandbox/src/mxc/policy.rs" ] \
  || fail "mxc_sdk may only be named in core/crates/qaqh-sandbox/src/mxc/policy.rs (got: ${mxc_users:-none})"

# 5. MXC escape hatches and fail-open proof/fake-boundary helpers are banned
#    from qaqh-sandbox production code.
if banned="$(find core/crates/qaqh-sandbox/src -name '*.rs' \
    ! -path '*/tests/*' ! -name 'tests.rs' ! -name '*_tests.rs' -print0 \
  | xargs -0 grep -nE \
    'CaptureDenialsMode::Allow|permissiveLearningMode|SpawnStdio::Inherit|available_tools_policy|user_profile_policy|temporary_files_policy|Containment::Process([^C]|$)|v1::dev|learning_mode: true|unwrap_or\(true\)' \
    || true)" && [ -n "$banned" ]; then
  printf '%s\n' "$banned" >&2
  fail "banned MXC toggle or fail-open construct in qaqh-sandbox production code"
fi

# 6. Linux B3/B4/B12 static guards: no bare "bwrap", no --ro-bind / /, no set_var in lib.rs.
if bare_bwrap="$(find core/crates/qaqh-sandbox/src -name '*.rs' \
    ! -path '*/tests/*' ! -name 'tests.rs' ! -name '*_tests.rs' -print0 \
  | xargs -0 grep -nE 'Command::new\("bwrap"\)|"bwrap"\.into\(\)|"--ro-bind",[[:space:]]*"/",[[:space:]]*"/"|"--ro-bind"\.into\(\),[[:space:]]*"/"\.into\(\)' \
  || true)" && [ -n "$bare_bwrap" ]; then
  printf '%s\n' "$bare_bwrap" >&2
  fail "bare bwrap invocation or full-root --ro-bind / / found in qaqh-sandbox production code"
fi
if grep -nE 'std::env::set_var\(' core/crates/qaqh-sandbox/src/lib.rs >/dev/null 2>&1; then
  fail "std::env::set_var must not be used in qaqh-sandbox/src/lib.rs (use OnceLock set_helper_path)"
fi

# 7. ADR-0090 M2-3 guards:
#    - WinRT IsolationSession Preview & direct processmodel.dll FFI are sealed
#      strictly inside core/crates/qaqh-sandbox/src/win_iso/.
#    - Production Rust code must never shell out to icacls.exe (use Win32 SetSecurityInfo).
iso_users="$(grep -RIlE --include='*.rs' 'Windows\.AI\.IsolationSession|processmodel\.dll' \
  core/crates/qaqh-sandbox/src core/crates/qaqh-tools/src \
  core/crates/qaqh-tool-pty/src core/crates/qaqh-tool-ptc/src \
  core/crates/qaqh-tool-explore/src core/crates/qaqh-tool-web/src \
  core/crates/qaqh-tool-fs/src core/crates/qaqh-tool-exec/src \
  core/crates/qaqh-engine/src core/crates/qaqh-core/src desktop/crates/qaqh-gpui-shell/src \
  | grep -vE '(/tests/|/tests\.rs$|_tests\.rs$)' \
  | grep -v '^core/crates/qaqh-sandbox/src/win_iso/' | sort || true)"
if [ -n "$iso_users" ]; then
  printf '%s\n' "$iso_users" >&2
  fail "Windows.AI.IsolationSession / processmodel.dll must remain sealed inside core/crates/qaqh-sandbox/src/win_iso/"
fi
if icacls_hits="$(prod_files | xargs grep -nE 'Command::new\("icacls(\.exe)?"\)|"icacls(\.exe)?"' || true)" && [ -n "$icacls_hits" ]; then
  printf '%s\n' "$icacls_hits" >&2
  fail "icacls.exe subprocess invocation is banned in production code (use Win32 SetSecurityInfo)"
fi

printf 'sandbox-b12-guard: OK (MXC pin, sealed SDK/win_iso facades, no legacy Windows backend, no icacls, Linux bwrap/env guards, no fail-open/banned toggles)\n'
