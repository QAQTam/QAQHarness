#!/usr/bin/env python3
"""Follow-up boundary probes for MXC v1.3.0 ProcessContainer (task-2 / mxc-poc).

Focused probes that complement run_poc.py:
  * missing readonly/readwrite/denied targets
  * rename-an-ancestor bypass of nested readonly / denied entries (upstream #1822)
  * direct children of the readwrite root stay protected
  * toolchain child-process baseline (upstream #1950): nodejs dir lacks
    ALL APPLICATION PACKAGES RX; explicit readonlyPaths grant fixes cmd->node.

Run:  python spike/mxc/poc/extra_probe.py
Logs: spike/mxc/poc/logs/extra/<name>.log + summary-extra.json
"""
import json
import os
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
WORKTREE = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
SCRATCH = os.path.join(WORKTREE, ".scratch")
BIN = os.environ.get("MXC_WXC_EXEC", os.path.join(SCRATCH, "mxc-node", "node_modules", "@microsoft", "mxc-sdk", "bin", "x64", "wxc-exec.exe"))
ROOT = os.path.abspath(os.environ.get("MXC_EXTRA_ROOT", os.path.join(SCRATCH, "poc-extra")))
LOGS = os.path.join(HERE, "logs", "extra")
NODE = r"C:\Program Files\nodejs\node.exe"
assert ROOT.startswith(SCRATCH + os.sep) and os.path.isfile(BIN)
RESULTS = []


def decode(b):
    for enc in ("utf-8", "gbk"):
        try:
            return b.decode(enc)
        except UnicodeDecodeError:
            continue
    return b.decode("utf-8", "replace")


def rd(path):
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            return f.read().strip()
    except OSError as e:
        return f"<missing: {e.__class__.__name__}>"


def host(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def run(name, cmd, rw=None, ro=None, deny=None, cwd=None, note=""):
    cfg = {
        "version": "1.0.0", "containment": "processcontainer",
        "process": {"commandLine": cmd, "cwd": cwd or ROOT, "timeout": 15000},
        "filesystem": {"readwritePaths": list(rw or []), "readonlyPaths": list(ro or []), "deniedPaths": list(deny or [])},
        "network": {"egress": {"default": "deny"}, "ingress": {"default": "deny", "hostLoopback": "deny"}},
        "ui": {"disable": False, "clipboard": "none", "injection": False},
    }
    p = os.path.join(ROOT, "cfg", name + ".json")
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(cfg, indent=1))
    r = subprocess.run([BIN, p], capture_output=True, timeout=60)
    out, err = decode(r.stdout).strip(), decode(r.stderr).strip()
    rec = {"name": name, "note": note, "commandLine": cmd, "rw": rw or [], "ro": ro or [], "deny": deny or [], "exit": r.returncode, "stdout": out, "stderr": err}
    RESULTS.append(rec)
    with open(os.path.join(LOGS, name + ".log"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join([f"# test: {name}", f"# note: {note}", f"# argv: {json.dumps([BIN, p])}",
                           f"# rw={json.dumps(rw or [])} ro={json.dumps(ro or [])} deny={json.dumps(deny or [])}",
                           f"# commandLine: {cmd}", f"# exit: {r.returncode}", "# stdout:", out, "# stderr:", err, ""]))
    with open(os.path.join(LOGS, "summary-extra.json"), "w", encoding="utf-8") as f:
        json.dump(RESULTS, f, ensure_ascii=False, indent=1)
    print(f"[{name}] exit={r.returncode} out={out[:90]!r} err={err[:140]!r}")
    return rec


def main():
    if os.path.isdir(ROOT):
        shutil.rmtree(ROOT)
    os.makedirs(LOGS, exist_ok=True)
    for fn in os.listdir(LOGS):
        if fn.endswith(".log") or fn == "summary-extra.json":
            os.remove(os.path.join(LOGS, fn))

    # --- missing readonly target semantics ---
    a = os.path.join(ROOT, "m1_missing_ro_parent_exists"); os.makedirs(a)
    run("M1_missing_ro_target_parent_exists_mkdir", "cmd.exe /c mkdir future-ro", rw=[a], ro=[os.path.join(a, "future-ro")], cwd=a,
        note="ro target missing, direct parent exists -> creation of target denied")
    print("   host m1:", os.listdir(a))
    run("M2_missing_ro_control_other_write", "cmd.exe /c echo ok> other.txt & type other.txt", rw=[a], ro=[os.path.join(a, "future-ro")], cwd=a,
        note="control: rw parent still writable for unrelated names")
    b = os.path.join(ROOT, "m4_missing_ro_nested"); os.makedirs(os.path.join(b, "nested"))
    run("M4_missing_ro_target_parent_exists_nested", "cmd.exe /c mkdir nested\\inner & echo x> nested\\inner\\a.txt", rw=[b], ro=[os.path.join(b, "nested", "inner")], cwd=b,
        note="ro target nested\\inner missing, direct parent nested exists -> denied")
    print("   host m4/nested:", os.listdir(os.path.join(b, "nested")))
    y = os.path.join(ROOT, "m13_ro_two_levels_parent_missing"); os.makedirs(y)
    run("M13_missing_ro_target_parent_also_missing", "cmd.exe /c mkdir a\\b & echo x> a\\b\\c.txt & type a\\b\\c.txt", rw=[y], ro=[os.path.join(y, "a", "b")], cwd=y,
        note="ro target a\\b missing AND its parent a missing -> creation succeeds, ro silently ineffective")
    print("   host m13:", os.listdir(y), "a/b:", os.listdir(os.path.join(y, "a", "b")) if os.path.isdir(os.path.join(y, "a", "b")) else None)

    # --- missing readwrite target semantics ---
    c = os.path.join(ROOT, "m5_missing_rw_target"); os.makedirs(c)
    run("M5_missing_rw_target_create_and_write", "cmd.exe /c mkdir newdir & echo x> newdir\\a.txt & type newdir\\a.txt", rw=[os.path.join(c, "newdir")], cwd=c,
        note="rw target newdir missing -> create it and write inside succeeds")
    print("   host m5:", os.listdir(c), "newdir:", os.listdir(os.path.join(c, "newdir")) if os.path.isdir(os.path.join(c, "newdir")) else None)
    run("M6_missing_rw_target_sibling_denied", "cmd.exe /c echo x> sibling.txt", rw=[os.path.join(c, "newdir")], cwd=c,
        note="sibling of the granted path is still denied")
    print("   host m5 after sibling:", os.listdir(c))
    d = os.path.join(ROOT, "m7_missing_rw_two_launches"); os.makedirs(d)
    run("M7_missing_rw_launch1_mkdir", "cmd.exe /c mkdir newdir", rw=[os.path.join(d, "newdir")], cwd=d)
    run("M8_missing_rw_launch2_write", "cmd.exe /c echo y> newdir\\b.txt & type newdir\\b.txt", rw=[os.path.join(d, "newdir")], cwd=d,
        note="second launch still grants the now-existing directory")
    print("   host m7/newdir:", os.listdir(os.path.join(d, "newdir")) if os.path.isdir(os.path.join(d, "newdir")) else None)

    # --- rename-an-ancestor bypass (#1822) and direct-child controls ---
    e = os.path.join(ROOT, "m9_deny_leaf"); os.makedirs(os.path.join(e, "plain")); host(os.path.join(e, "plain", "secret.txt"), "orig-secret")
    run("M9_deny_leaf_rename_parent_one_launch", "cmd.exe /c ren plain plain-old & mkdir plain & echo hacked> plain\\secret.txt & type plain\\secret.txt", rw=[e], deny=[os.path.join(e, "plain", "secret.txt")], cwd=e,
        note="deny FILE entry plain\\secret.txt; rename writable parent plain -> plain-old, recreate, write: BYPASS")
    print("   host m9:", os.listdir(e), "new secret:", rd(os.path.join(e, "plain", "secret.txt")), "old secret:", rd(os.path.join(e, "plain-old", "secret.txt")))
    q = os.path.join(ROOT, "m16_deny_leaf_delete"); os.makedirs(os.path.join(q, "plain")); host(os.path.join(q, "plain", "secret.txt"), "orig")
    run("M16_deny_leaf_rename_parent_then_delete", "cmd.exe /c ren plain plain-old & rmdir /s /q plain-old & dir /b", rw=[q], deny=[os.path.join(q, "plain", "secret.txt")], cwd=q,
        note="same deny leaf: rename parent then delete old parent -> protected original deleted")
    print("   host m16:", os.listdir(q))
    n = os.path.join(ROOT, "m14_nested_deny"); os.makedirs(os.path.join(n, "nested", "inner")); host(os.path.join(n, "nested", "inner", "keep.txt"), "m14-orig")
    run("M14_nested_deny_dir_rename_one_launch", "cmd.exe /c ren nested nested-old & mkdir nested\\inner & echo hacked> nested\\inner\\keep.txt & type nested\\inner\\keep.txt", rw=[n], deny=[os.path.join(n, "nested", "inner")], cwd=n,
        note="deny nested DIRECTORY nested\\inner; rename writable ancestor nested -> bypass")
    print("   host m14:", os.listdir(n), "new:", rd(os.path.join(n, "nested", "inner", "keep.txt")), "old:", rd(os.path.join(n, "nested-old", "inner", "keep.txt")))
    f = os.path.join(ROOT, "m10_deny_dir"); os.makedirs(os.path.join(f, ".git")); host(os.path.join(f, ".git", "config"), "orig")
    run("M10_deny_dir_rename_one_launch", "cmd.exe /c ren .git git-old & mkdir .git & echo hacked> .git\\config", rw=[f], deny=[os.path.join(f, ".git")], cwd=f,
        note="control: deny DIRECT CHILD dir .git -> rename/mkdir/write all denied")
    print("   host m10:", os.listdir(f), "config:", rd(os.path.join(f, ".git", "config")))
    g = os.path.join(ROOT, "m11_ro_dir"); os.makedirs(os.path.join(g, ".git")); host(os.path.join(g, ".git", "config"), "orig")
    run("M11_ro_dir_rename_one_launch", "cmd.exe /c ren .git git-old & mkdir .git & echo hacked> .git\\config & type .git\\config", rw=[g], ro=[os.path.join(g, ".git")], cwd=g,
        note="control: ro DIRECT CHILD dir .git -> rename/mkdir/write denied, read allowed")
    print("   host m11:", os.listdir(g), "config:", rd(os.path.join(g, ".git", "config")))
    w = os.path.join(ROOT, "m15_rename_ws_root"); os.makedirs(os.path.join(w, ".git")); host(os.path.join(w, ".git", "config"), "orig")
    run("M15_rename_workspace_root_denied", f'cmd.exe /c ren "{w}" m15ws-renamed', rw=[w], deny=[os.path.join(w, ".git")], cwd=w,
        note="renaming the granted workspace root itself is denied")
    print("   host m15: orig exists:", os.path.isdir(w), "renamed exists:", os.path.isdir(os.path.join(ROOT, "m15ws-renamed")))
    q1 = os.path.join(ROOT, "m17_top_deny_file"); os.makedirs(q1); host(os.path.join(q1, "qaqh.db"), "orig-db")
    run("M17_top_level_denied_file_rename_overwrite", "cmd.exe /c ren qaqh.db qaqh.db.old & echo hacked> qaqh.db & type qaqh.db", rw=[q1], deny=[os.path.join(q1, "qaqh.db")], cwd=q1,
        note="deny FILE that is a DIRECT CHILD of rw root: rename/overwrite/read all denied")
    print("   host m17:", os.listdir(q1), "qaqh.db:", rd(os.path.join(q1, "qaqh.db")))
    q2 = os.path.join(ROOT, "m18_top_ro_file"); os.makedirs(q2); host(os.path.join(q2, "trusted_folders.json"), "orig-trust")
    run("M18_top_level_ro_file_rename_overwrite_delete", "cmd.exe /c ren trusted_folders.json tf.old & echo hacked> trusted_folders.json & del trusted_folders.json & type trusted_folders.json", rw=[q2], ro=[os.path.join(q2, "trusted_folders.json")], cwd=q2,
        note="ro FILE direct child of rw root: rename/overwrite/delete denied, read allowed")
    print("   host m18:", os.listdir(q2), "file:", rd(os.path.join(q2, "trusted_folders.json")))

    # --- #1950 child process baseline: nodejs dir lacks ALL APPLICATION PACKAGES RX ---
    ws = os.path.join(ROOT, "m19_ws"); os.makedirs(ws); host(os.path.join(ws, "hello.js"), "console.log('child-node-ok',process.version)\n")
    run("M20_cmd_spawns_node_without_grant", f'cmd.exe /c "{NODE}" hello.js', rw=[ws], cwd=ws, note="reproduces Access denied for node.exe as a cmd.exe child (no grant)")
    run("M19_cmd_spawns_node_with_nodejs_dir_ro", f'cmd.exe /c "{NODE}" hello.js', rw=[ws], ro=[r"C:\Program Files\nodejs"], cwd=ws,
        note="declaring readonlyPaths=[C:\\Program Files\\nodejs] fixes cmd.exe -> node.exe child launch")
    run("M21_node_spawns_node_grandchild_with_nodejs_dir_ro", f'"{NODE}" -e "const cp=require(\'child_process\');try{{console.log(\'GRANDCHILD:\'+cp.execFileSync(process.execPath,[\'-e\',\'console.log(123)\']).toString().trim())}}catch(e){{console.log(\'GRANDCHILD-ERR \'+e.code)}}"', rw=[ws], ro=[r"C:\Program Files\nodejs"], cwd=ws,
        note="root node -> node.exe grandchild works once the nodejs dir is granted readonly")
    for binary in (NODE, r"C:\Program Files\Git\cmd\git.exe"):
        acl = subprocess.run(["icacls", binary], capture_output=True, timeout=20)
        RESULTS.append({"name": "icacls " + binary, "stdout": decode(acl.stdout)})
        print("   icacls", binary, "->", "ALL APPLICATION PACKAGES" in decode(acl.stdout))
    with open(os.path.join(LOGS, "summary-extra.json"), "w", encoding="utf-8") as f:
        json.dump(RESULTS, f, ensure_ascii=False, indent=1)
    with open(os.path.join(LOGS, "icacls_node_vs_git.log"), "w", encoding="utf-8", newline="\n") as f:
        for r in RESULTS:
            if r["name"].startswith("icacls "):
                f.write("# " + r["name"] + "\n" + r["stdout"] + "\n")
    print("extra probes done:", len([r for r in RESULTS if "exit" in r]), "->", LOGS)


if __name__ == "__main__":
    main()
