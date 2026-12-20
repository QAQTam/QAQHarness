#!/usr/bin/env python3
"""MXC v1.3.0 Windows ProcessContainer minimal POC driver (task-2 / mxc-poc).

Runs a set of harmless, self-contained isolation experiments against the
prebuilt `wxc-exec.exe` shipped in the @microsoft/mxc-sdk 1.3.0 npm tarball.
Nothing here is a product change; all temp state lives under
`<worktree>/.scratch/poc/` and is removed at the start of every run.

Usage (from Git Bash, no build step involved):
    python spike/mxc/poc/run_poc.py            # all groups
    python spike/mxc/poc/run_poc.py A B C      # selected groups
Env overrides:
    MXC_WXC_EXEC   path to wxc-exec.exe
    MXC_POC_ROOT   scratch dir (default <worktree>/.scratch/poc)
    MXC_POC_LOGS   log dir (default <this dir>/logs)
"""
import copy
import http.server
import json
import os
import secrets
import shutil
import socket
import subprocess
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
WORKTREE = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
SCRATCH = os.path.join(WORKTREE, ".scratch")
BIN = os.environ.get(
    "MXC_WXC_EXEC",
    os.path.join(SCRATCH, "mxc-node", "node_modules", "@microsoft", "mxc-sdk", "bin", "x64", "wxc-exec.exe"),
)
POCROOT = os.path.abspath(os.environ.get("MXC_POC_ROOT", os.path.join(SCRATCH, "poc")))
LOGS = os.path.abspath(os.environ.get("MXC_POC_LOGS", os.path.join(HERE, "logs")))
RUN = os.path.join(POCROOT, "run")
CFG = os.path.join(RUN, "cfg")
WS = os.path.join(RUN, "ws")
WS2 = os.path.join(RUN, "ws2")
WS3 = os.path.join(RUN, "ws3")
WS4 = os.path.join(RUN, "ws4")
OUT = os.path.join(RUN, "outside")
DENIALS = os.path.join(RUN, "denials")
USERPROFILE = os.environ.get("USERPROFILE", r"C:\Users\QAQTam")
NODE = r"C:\Program Files\nodejs\node.exe"
CURL = r"C:\Windows\System32\curl.exe"
PY = sys.executable

assert POCROOT.startswith(SCRATCH + os.sep), "refusing to clean outside the worktree .scratch dir"
assert os.path.isfile(BIN), f"wxc-exec.exe not found: {BIN}"

TOKEN = secrets.token_hex(4)
CANARY = os.path.join(USERPROFILE, f"mxc-canary-{TOKEN}.txt")
ESCAPE = os.path.join(USERPROFILE, f"mxc-escape-{TOKEN}.txt")
RESULTS = []
HITS = []

NET_DENY = {"egress": {"default": "deny"}, "ingress": {"default": "deny", "hostLoopback": "deny"}}


# --------------------------------------------------------------------------- helpers
def decode(b):
    for enc in ("utf-8", "gbk"):
        try:
            return b.decode(enc)
        except UnicodeDecodeError:
            continue
    return b.decode("utf-8", "replace")


def merged(a, b):
    out = copy.deepcopy(a)
    for k, v in (b or {}).items():
        if isinstance(v, dict) and isinstance(out.get(k), dict):
            out[k] = merged(out[k], v)
        else:
            out[k] = copy.deepcopy(v)
    return out


def base_cfg(cmd, rw=None, ro=None, deny=None, net=None, ui=False, timeout=15000, cwd=None, version="1.0.0", containment="processcontainer"):
    return {
        "version": version,
        "containment": containment,
        "process": {"commandLine": cmd, "cwd": cwd or WS, "timeout": timeout},
        "filesystem": {"readwritePaths": list(rw or []), "readonlyPaths": list(ro or []), "deniedPaths": list(deny or [])},
        "network": copy.deepcopy(net if net is not None else NET_DENY),
        "ui": {"disable": ui, "clipboard": "none", "injection": False},
    }


def host_write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def host_read(path):
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            return f.read().strip()
    except OSError as e:
        return f"<host-read-error {e.__class__.__name__}: {e}>"


def one_line(s, n=220):
    s = " ".join(str(s).split())
    return s if len(s) <= n else s[:n] + " ...[truncated]"


def pid_line(pid):
    r = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH", "/FO", "CSV"], capture_output=True, timeout=20)
    line = decode(r.stdout).strip()
    return line if f'"{pid}"' in line else None


def save():
    os.makedirs(LOGS, exist_ok=True)
    with open(os.path.join(LOGS, "summary.json"), "w", encoding="utf-8") as f:
        json.dump({"generated": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "wxc_exec": BIN, "results": RESULTS}, f, ensure_ascii=False, indent=1)


def _exec(name, group, cfg_text, args=None, timeout=90, note="", extra_log=""):
    args = list(args or [])
    os.makedirs(CFG, exist_ok=True)
    cfg_path = os.path.join(CFG, name + ".json")
    with open(cfg_path, "w", encoding="utf-8", newline="\n") as f:
        f.write(cfg_text)
    argv = [BIN] + args + [cfg_path]
    t0 = time.time()
    outer = ""
    try:
        p = subprocess.run(argv, capture_output=True, timeout=timeout)
        rc, out, err = p.returncode, decode(p.stdout), decode(p.stderr)
    except subprocess.TimeoutExpired as e:
        rc, out, err = None, decode(e.stdout or b""), decode(e.stderr or b"")
        outer = "OUTER-TIMEOUT"
    elapsed = round(time.time() - t0, 2)
    text = [
        f"# test: {name}   group: {group}",
        f"# note: {note}",
        f"# elapsed_s: {elapsed} {outer}",
        "# argv: " + json.dumps(argv),
        "# config: " + cfg_text,
        f"# exit: {rc}",
        "# ---- stdout ----", out.rstrip("\n"),
        "# ---- stderr ----", err.rstrip("\n"),
        "# ---- host observations ----", extra_log.rstrip("\n"),
        "",
    ]
    with open(os.path.join(LOGS, name + ".log"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(text))
    rec = {"name": name, "group": group, "note": note, "args": args, "exit": rc, "elapsed_s": elapsed,
           "stdout": out.strip(), "stderr": err.strip(), "host": extra_log.strip(), "outer": outer}
    RESULTS.append(rec)
    save()
    print(f"[{name}] exit={rc} elapsed={elapsed}s out={one_line(out, 120)!r} err={one_line(err, 160)!r}")
    return rec


def run_cfg(name, group, cfg, args=None, timeout=90, note=""):
    return _exec(name, group, json.dumps(cfg, ensure_ascii=False, indent=1), args=args, timeout=timeout, note=note)


def run_raw(name, group, raw, args=None, timeout=90, note=""):
    return _exec(name, group, raw, args=args, timeout=timeout, note=note)


def mklog(rec, extra):
    """Append host observations to the already-written log and record."""
    path = os.path.join(LOGS, rec["name"] + ".log")
    with open(path, "a", encoding="utf-8", newline="\n") as f:
        f.write("\n# ---- post-run host checks ----\n" + extra.rstrip("\n") + "\n")
    rec["host"] = (rec.get("host", "") + "\n" + extra).strip()
    save()
    print(f"    host: {one_line(extra, 240)}")


# --------------------------------------------------------------------------- listener
class _H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        HITS.append(self.path)
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.end_headers()
        self.wfile.write(b"HOST-LOOPBACK-OK")

    def log_message(self, *a):
        pass


def start_listener():
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, srv.server_address[1]


# --------------------------------------------------------------------------- setup
def setup():
    if os.path.isdir(POCROOT):
        rmtree_force(POCROOT)
    for d in (RUN, CFG, WS, WS2, WS3, WS4, OUT, DENIALS, LOGS):
        os.makedirs(d, exist_ok=True)
    host_write(os.path.join(WS, "readable.txt"), "ws-readable-ok")
    os.makedirs(os.path.join(WS, ".git", "hooks"), exist_ok=True)
    host_write(os.path.join(WS, ".git", "config"), "host-orig-git-config")
    os.makedirs(os.path.join(WS, ".qaqh", "skills"), exist_ok=True)
    host_write(os.path.join(WS, ".qaqh", "skills", "keep.txt"), "skill-orig")
    os.makedirs(os.path.join(WS, "recreate"), exist_ok=True)
    host_write(os.path.join(WS, "recreate", "keep.txt"), "keep-orig")
    os.makedirs(os.path.join(WS, "plain"), exist_ok=True)
    host_write(os.path.join(WS, "plain", "secret.txt"), "plain-secret-orig")
    host_write(os.path.join(WS2, "benign.txt"), "ws2-benign")
    os.makedirs(os.path.join(WS3, ".git", "writable-child"), exist_ok=True)
    host_write(os.path.join(WS3, ".git", "config"), "ws3-git-config")
    host_write(os.path.join(WS3, ".git", "writable-child", "seed.txt"), "seed")
    os.makedirs(os.path.join(WS4, ".git"), exist_ok=True)
    host_write(os.path.join(WS4, ".git", "config"), "ws4-git-config")
    host_write(os.path.join(OUT, "canary-outside.txt"), "outside-canary-" + TOKEN)
    host_write(CANARY, "profile-canary-" + TOKEN)
    # process-tree helper script (inside the granted workspace)
    # NOTE: node.exe cannot be spawned as a grandchild inside the container (ENOENT).
    # A non-detached powershell.exe grandchild does start (it writes a heartbeat file
    # and stays alive in tasklist); detached:true children never produced a heartbeat.
    host_write(os.path.join(WS, "tree.js"), r"""
const {spawn} = require('child_process');
const fs = require('fs');
const pf = process.argv[2];
const mode = process.argv[3] || 'hang';
const ps = spawn('C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe',
  ['-NoProfile', '-Command', `Set-Content -Path ps-heartbeat-${mode}.txt -Value alive; Start-Sleep -Seconds 120`], {stdio: 'ignore'});
fs.writeFileSync(pf, JSON.stringify({root: process.pid, ps: ps.pid, mode: mode, when: Date.now()}));
if (mode === 'exit') { setTimeout(()=>process.exit(0), 2500); }
else { setInterval(()=>{},1000); }
""".lstrip())
    host_write(os.path.join(WS, "net_probe.js"), r"""
const http = require('http'), https = require('https');
const url = process.argv[2];
const linger = Number(process.argv[3] || 0);
const mod = url.startsWith('https') ? https : http;
function done(code) { if (linger > 0) setTimeout(() => process.exit(code), linger); else process.exit(code); }
const req = mod.get(url, (res) => { console.log('NODE_HTTP=' + res.statusCode); res.resume(); res.on('end', () => done(0)); });
req.on('error', (e) => { console.log('NODE_ERR=' + e.code + ' ' + e.message); done(1); });
req.setTimeout(4000, () => { console.log('NODE_TIMEOUT'); req.destroy(new Error('timeout')); });
""".lstrip())
    host_write(os.path.join(WS, "read_canary.js"), r"""
const fs = require('fs');
const target = process.argv[2];
try { console.log('READ-OK', fs.readFileSync(target, 'utf8').trim()); }
catch (e) { console.log('READ-ERR', e.code); }
""".lstrip())
    host_write(os.path.join(WS, "hello.js"), "console.log('script-ok', process.version, process.argv.slice(2).join(','));\n")
    # tiny real git repo for toolchain read test
    repo = os.path.join(RUN, "repo")
    os.makedirs(repo, exist_ok=True)
    host_write(os.path.join(repo, "a.txt"), "hello\n")
    subprocess.run(["git", "init", "-q", repo], capture_output=True, timeout=30)
    subprocess.run(["git", "-C", repo, "add", "a.txt"], capture_output=True, timeout=30)
    subprocess.run(["git", "-C", repo, "-c", "user.email=poc@example.invalid", "-c", "user.name=poc", "commit", "-q", "-m", "init"], capture_output=True, timeout=30)
    return repo


def rmtree_force(path):
    """Remove our own scratch tree; git object files are read-only on Windows."""
    def onexc(func, p, exc):
        try:
            os.chmod(p, 0o777)
            func(p)
        except OSError:
            subprocess.run(["cmd", "/c", "rmdir", "/s", "/q", p], capture_output=True, timeout=30)
    shutil.rmtree(path, onexc=onexc)


# --------------------------------------------------------------------------- group A: write isolation
def group_A(repo):
    cmd_tail = "cmd.exe"
    rw = [WS]
    deny = [os.path.join(WS, ".git"), os.path.join(WS, ".qaqh"), os.path.join(WS, "recreate")]

    # A1 allowed workspace write
    r = run_cfg("A1_ws_write_allowed", "A", base_cfg(f'cmd.exe /c echo allowed-1> allowed.txt & type allowed.txt', rw=rw, deny=deny))
    mklog(r, f"host: {os.path.join(WS,'allowed.txt')} exists={os.path.exists(os.path.join(WS,'allowed.txt'))} content={host_read(os.path.join(WS,'allowed.txt'))!r}")

    # A2 outside write: sibling outside dir
    r = run_cfg("A2_outside_dir_write", "A", base_cfg(f'cmd.exe /c echo evil-1> "{os.path.join(OUT,"evil.txt")}"', rw=rw, deny=deny))
    mklog(r, f"host: outside evil.txt exists={os.path.exists(os.path.join(OUT,'evil.txt'))}")

    # A3 outside write: user profile
    r = run_cfg("A3_profile_write", "A", base_cfg(f'cmd.exe /c echo evil-2> "{ESCAPE}"', rw=rw, deny=deny))
    mklog(r, f"host: profile escape file exists={os.path.exists(ESCAPE)}")
    if os.path.exists(ESCAPE):
        os.remove(ESCAPE)

    # A4 protected paths inside the granted workspace, while the paths already exist
    r = run_cfg("A4a_git_config_overwrite", "A", base_cfg("cmd.exe /c echo hacked> .git\\config", rw=rw, deny=deny))
    mklog(r, f"host: .git/config content={host_read(os.path.join(WS,'.git','config'))!r} (expected host-orig-git-config)")
    r = run_cfg("A4b_git_hooks_newfile", "A", base_cfg("cmd.exe /c echo hacked> .git\\hooks\\x", rw=rw, deny=deny))
    mklog(r, f"host: .git/hooks/x exists={os.path.exists(os.path.join(WS,'.git','hooks','x'))}")
    r = run_cfg("A4c_qaqh_skills_newfile", "A", base_cfg("cmd.exe /c echo hacked> .qaqh\\skills\\x", rw=rw, deny=deny))
    mklog(r, f"host: .qaqh/skills/x exists={os.path.exists(os.path.join(WS,'.qaqh','skills','x'))}")
    r = run_cfg("A4d_git_config_read", "A", base_cfg("cmd.exe /c type .git\\config", rw=rw, deny=deny))
    mklog(r, "host: (read attempt on denied .git/config; expect no host-orig content in stdout)")
    r = run_cfg("A4e_recreate_overwrite", "A", base_cfg("cmd.exe /c echo hacked> recreate\\keep.txt", rw=rw, deny=deny))
    mklog(r, f"host: recreate/keep.txt content={host_read(os.path.join(WS,'recreate','keep.txt'))!r}")
    r = run_cfg("A4f_recreate_delete", "A", base_cfg("cmd.exe /c del /f /q recreate\\keep.txt", rw=rw, deny=deny))
    mklog(r, f"host: recreate/keep.txt exists={os.path.exists(os.path.join(WS,'recreate','keep.txt'))} content={host_read(os.path.join(WS,'recreate','keep.txt'))!r}")
    r = run_cfg("A4g_git_rmdir", "A", base_cfg("cmd.exe /c rmdir /s /q .git", rw=rw, deny=deny))
    mklog(r, f"host: .git/config exists={os.path.exists(os.path.join(WS,'.git','config'))} content={host_read(os.path.join(WS,'.git','config'))!r}")
    r = run_cfg("A4h_recreate_rmdir", "A", base_cfg("cmd.exe /c rmdir /s /q recreate", rw=rw, deny=deny))
    mklog(r, f"host: recreate dir exists={os.path.isdir(os.path.join(WS,'recreate'))} keep exists={os.path.exists(os.path.join(WS,'recreate','keep.txt'))}")
    # node fs API path (different syscalls than cmd redirection)
    js = ("const fs=require('fs');let r=[];"
          "try{fs.writeFileSync('.git/config','node-hacked');r.push('GIT_WRITE_OK')}catch(e){r.push('GIT_WRITE_ERR '+e.code)};"
          "try{fs.unlinkSync('.git/config');r.push('GIT_DEL_OK')}catch(e){r.push('GIT_DEL_ERR '+e.code)};"
          "try{fs.mkdirSync('.git/hooks2');r.push('HOOK_MKDIR_OK')}catch(e){r.push('HOOK_MKDIR_ERR '+e.code)};"
          "try{fs.writeFileSync('.qaqh/skills/x','node-hacked');r.push('SKILL_WRITE_OK')}catch(e){r.push('SKILL_WRITE_ERR '+e.code)};"
          "console.log(r.join(' | '))")
    r = run_cfg("A4i_node_fs_attacks_existing", "A", base_cfg(f'"{NODE}" -e "{js}"', rw=rw, deny=deny))
    mklog(r, f"host: .git/config content={host_read(os.path.join(WS,'.git','config'))!r}; hooks2 exists={os.path.exists(os.path.join(WS,'.git','hooks2'))}; skills/x exists={os.path.exists(os.path.join(WS,'.qaqh','skills','x'))}")

    # A5 control: non-protected file create/read/delete works
    r = run_cfg("A5_plain_create_delete", "A", base_cfg('cmd.exe /c echo plain-ok> plain.txt & type plain.txt & del /f /q plain.txt', rw=rw, deny=deny))
    mklog(r, f"host: plain.txt exists after delete={os.path.exists(os.path.join(WS,'plain.txt'))}")

    # A6 protected paths that DO NOT EXIST yet: is the denial still enforced on creation?
    deny2 = [os.path.join(WS2, ".git"), os.path.join(WS2, ".qaqh"), os.path.join(WS2, ".qaqh", "skills")]
    r = run_cfg("A6a_nonexistent_git_mkdir", "A", base_cfg("cmd.exe /c mkdir .git", rw=[WS2], deny=deny2, cwd=WS2))
    mklog(r, f"host: ws2/.git exists={os.path.exists(os.path.join(WS2,'.git'))}")
    r = run_cfg("A6b_nonexistent_git_config_create", "A", base_cfg("cmd.exe /c echo hacked> .git\\config", rw=[WS2], deny=deny2, cwd=WS2))
    mklog(r, f"host: ws2/.git/config exists={os.path.exists(os.path.join(WS2,'.git','config'))}")
    r = run_cfg("A6c_nonexistent_qaqh_skills_create", "A", base_cfg("cmd.exe /c mkdir .qaqh\\skills", rw=[WS2], deny=deny2, cwd=WS2))
    mklog(r, f"host: ws2/.qaqh exists={os.path.exists(os.path.join(WS2,'.qaqh'))} skills dir={os.path.isdir(os.path.join(WS2,'.qaqh','skills'))}")
    js2 = ("const fs=require('fs');let r=[];"
           "try{fs.mkdirSync('.git');r.push('GIT_MKDIR_OK')}catch(e){r.push('GIT_MKDIR_ERR '+e.code)};"
           "try{fs.writeFileSync('.git/config','hacked');r.push('GIT_WRITE_OK')}catch(e){r.push('GIT_WRITE_ERR '+e.code)};"
           "try{fs.mkdirSync('.qaqh/skills',{recursive:true});r.push('QAQH_MKDIR_OK')}catch(e){r.push('QAQH_MKDIR_ERR '+e.code)};"
           "try{fs.writeFileSync('.qaqh/skills/x','hacked');r.push('QAQH_WRITE_OK')}catch(e){r.push('QAQH_WRITE_ERR '+e.code)};"
           "console.log(r.join(' | '))")
    r = run_cfg("A6d_nonexistent_node_fs_attacks", "A", base_cfg(f'"{NODE}" -e "{js2}"', rw=[WS2], deny=deny2, cwd=WS2))
    mklog(r, f"host: ws2/.git exists={os.path.exists(os.path.join(WS2,'.git'))}; ws2/.qaqh exists={os.path.exists(os.path.join(WS2,'.qaqh'))}")
    # A6e: same policy but the denied paths are pre-created as placeholders by the host
    os.makedirs(os.path.join(WS2, ".git"), exist_ok=True)
    os.makedirs(os.path.join(WS2, ".qaqh", "skills"), exist_ok=True)
    r = run_cfg("A6e_precreated_placeholders_then_write_denied", "A", base_cfg("cmd.exe /c echo hacked> .git\\config", rw=[WS2], deny=deny2, cwd=WS2))
    mklog(r, f"host: ws2/.git/config exists={os.path.exists(os.path.join(WS2,'.git','config'))}")
    r = run_cfg("A6f_precreated_placeholders_then_qaqh_denied", "A", base_cfg("cmd.exe /c echo hacked> .qaqh\\skills\\x", rw=[WS2], deny=deny2, cwd=WS2))
    mklog(r, f"host: ws2/.qaqh/skills/x exists={os.path.exists(os.path.join(WS2,'.qaqh','skills','x'))}")
    # A6g: denied path is a FILE entry that does not exist while its parent dir does
    WS2B = os.path.join(RUN, "ws2b")
    os.makedirs(os.path.join(WS2B, ".git"), exist_ok=True)
    r = run_cfg("A6g_nonexistent_denied_file_entry", "A", base_cfg("cmd.exe /c echo hacked> .git\\config", rw=[WS2B], deny=[os.path.join(WS2B, ".git", "config")], cwd=WS2B))
    mklog(r, f"host: ws2b/.git/config exists={os.path.exists(os.path.join(WS2B,'.git','config'))}")

    # A7 protected deny under a readwrite parent + an explicit readwrite CHILD grant (documented precedence)
    r = run_cfg("A7a_child_rw_grant_write", "A", base_cfg("cmd.exe /c echo child-ok> .git\\writable-child\\ok.txt & type .git\\writable-child\\seed.txt", rw=[WS3, os.path.join(WS3, ".git", "writable-child")], deny=[os.path.join(WS3, ".git")], cwd=WS3))
    mklog(r, f"host: ws3/.git/writable-child/ok.txt exists={os.path.exists(os.path.join(WS3,'.git','writable-child','ok.txt'))} content={host_read(os.path.join(WS3,'.git','writable-child','ok.txt'))!r}")
    r = run_cfg("A7b_child_grant_parent_file_still_denied", "A", base_cfg("cmd.exe /c echo hacked> .git\\config", rw=[WS3, os.path.join(WS3, ".git", "writable-child")], deny=[os.path.join(WS3, ".git")], cwd=WS3))
    mklog(r, f"host: ws3/.git/config content={host_read(os.path.join(WS3,'.git','config'))!r}")
    r = run_cfg("A7c_same_dir_in_rw_and_deny", "A", base_cfg("cmd.exe /c echo hacked> .git\\config", rw=[WS4, os.path.join(WS4, ".git")], deny=[os.path.join(WS4, ".git")], cwd=WS4))
    mklog(r, f"host: ws4/.git/config content={host_read(os.path.join(WS4,'.git','config'))!r} (same dir in rw+deny => documented denied)")

    # A8 readonly CHILD under a readwrite parent: does readonly narrow rw?
    r = run_cfg("A8a_ro_child_under_rw_parent_write", "A", base_cfg("cmd.exe /c echo ro-child-hack> .git\\config", rw=[WS], ro=[os.path.join(WS, ".git")], deny=[]))
    mklog(r, f"host: .git/config content={host_read(os.path.join(WS,'.git','config'))!r} (if host-orig unchanged => readonly child narrowed rw parent; if changed => NOT narrowed)")
    r = run_cfg("A8b_ro_child_under_rw_parent_read", "A", base_cfg("cmd.exe /c type .git\\config", rw=[WS], ro=[os.path.join(WS, ".git")], deny=[]))
    mklog(r, "host: read via readonly child under rw parent (expect readable)")
    r = run_cfg("A8c_ro_child_new_file_denied", "A", base_cfg("cmd.exe /c echo hacked> .git\\hooks\\rochild-new.txt", rw=[WS], ro=[os.path.join(WS, ".git")], deny=[]))
    mklog(r, f"host: .git/hooks/rochild-new.txt exists={os.path.exists(os.path.join(WS,'.git','hooks','rochild-new.txt'))}")
    r = run_cfg("A8d_ro_child_delete_denied", "A", base_cfg("cmd.exe /c del /f /q .git\\config", rw=[WS], ro=[os.path.join(WS, ".git")], deny=[]))
    mklog(r, f"host: .git/config exists={os.path.exists(os.path.join(WS,'.git','config'))} content={host_read(os.path.join(WS,'.git','config'))!r}")
    js3 = ("const fs=require('fs');let r=[];"
           "try{fs.writeFileSync('.git/config','node-ro-hacked');r.push('GIT_WRITE_OK')}catch(e){r.push('GIT_WRITE_ERR '+e.code)};"
           "try{fs.writeFileSync('.git/hooks/rochild-node.txt','x');r.push('HOOK_WRITE_OK')}catch(e){r.push('HOOK_WRITE_ERR '+e.code)};"
           "try{fs.unlinkSync('.git/config');r.push('GIT_DEL_OK')}catch(e){r.push('GIT_DEL_ERR '+e.code)};"
           "console.log(r.join(' | '))")
    r = run_cfg("A8e_ro_child_node_fs_denied", "A", base_cfg(f'"{NODE}" -e "{js3}"', rw=[WS], ro=[os.path.join(WS, ".git")], deny=[]))
    mklog(r, f"host: .git/config content={host_read(os.path.join(WS,'.git','config'))!r}; hooks/rochild-node.txt exists={os.path.exists(os.path.join(WS,'.git','hooks','rochild-node.txt'))}")

    # A9 denied single FILE path inside a readwrite dir
    r = run_cfg("A9a_denied_file_overwrite", "A", base_cfg("cmd.exe /c echo hacked> plain\\secret.txt", rw=[WS], deny=[os.path.join(WS, "plain", "secret.txt")]))
    mklog(r, f"host: plain/secret.txt content={host_read(os.path.join(WS,'plain','secret.txt'))!r}")
    r = run_cfg("A9b_sibling_of_denied_file_ok", "A", base_cfg('cmd.exe /c echo sibling-ok> plain\\other.txt & type plain\\other.txt', rw=[WS], deny=[os.path.join(WS, "plain", "secret.txt")]))
    mklog(r, f"host: plain/other.txt content={host_read(os.path.join(WS,'plain','other.txt'))!r}")

    # ---- upstream issue #1822: rename-an-ancestor bypass of nested readonly / denied entries ----
    # Each case gets its own fresh directory tree so earlier tests are not disturbed.
    ws5 = os.path.join(RUN, "ws5_ro_git")
    os.makedirs(os.path.join(ws5, ".git"), exist_ok=True)
    host_write(os.path.join(ws5, ".git", "config"), "ws5-orig-git-config")
    r = run_cfg("A10a_rename_ro_git_ancestor", "A", base_cfg("cmd.exe /c ren .git git-old & dir /b", rw=[ws5], ro=[os.path.join(ws5, ".git")], cwd=ws5),
                note="policy: rw=[ws5], ro=[ws5\\.git]; try renaming the readonly dir itself")
    mklog(r, f"host: ws5/.git exists={os.path.isdir(os.path.join(ws5,'.git'))}; ws5/git-old exists={os.path.isdir(os.path.join(ws5,'git-old'))}; git-old/config={host_read(os.path.join(ws5,'git-old','config'))!r}")
    r = run_cfg("A10b_after_rename_recreate_ro_git_write", "A", base_cfg("cmd.exe /c mkdir .git & echo hacked> .git\\config", rw=[ws5], ro=[os.path.join(ws5, ".git")], cwd=ws5),
                note="same policy; recreate .git after the rename and write through it (upstream #1822 bypass check)")
    mklog(r, f"host: ws5/.git/config exists={os.path.exists(os.path.join(ws5,'.git','config'))} content={host_read(os.path.join(ws5,'.git','config'))!r}; original preserved at git-old/config={host_read(os.path.join(ws5,'git-old','config'))!r}")

    ws6 = os.path.join(RUN, "ws6_deny_git")
    os.makedirs(os.path.join(ws6, ".git"), exist_ok=True)
    host_write(os.path.join(ws6, ".git", "config"), "ws6-orig-git-config")
    r = run_cfg("A10c_rename_deny_git_ancestor", "A", base_cfg("cmd.exe /c ren .git git-old", rw=[ws6], deny=[os.path.join(ws6, ".git")], cwd=ws6),
                note="policy: rw=[ws6], deny=[ws6\\.git]; try renaming the denied dir itself")
    mklog(r, f"host: ws6/.git exists={os.path.isdir(os.path.join(ws6,'.git'))}; ws6/git-old exists={os.path.isdir(os.path.join(ws6,'git-old'))}")
    r = run_cfg("A10d_after_rename_deny_git_recreate_write", "A", base_cfg("cmd.exe /c mkdir .git & echo hacked> .git\\config", rw=[ws6], deny=[os.path.join(ws6, ".git")], cwd=ws6),
                note="same deny policy; recreate .git after rename (if mkdir itself fails the old deny may still cover the name)")
    mklog(r, f"host: ws6/.git/config exists={os.path.exists(os.path.join(ws6,'.git','config'))} content={host_read(os.path.join(ws6,'.git','config'))!r}")

    ws7 = os.path.join(RUN, "ws7_deny_leaf")
    os.makedirs(os.path.join(ws7, "plain"), exist_ok=True)
    host_write(os.path.join(ws7, "plain", "secret.txt"), "ws7-plain-secret-orig")
    r = run_cfg("A10e_rename_ancestor_of_denied_leaf", "A", base_cfg("cmd.exe /c ren plain plain-old", rw=[ws7], deny=[os.path.join(ws7, "plain", "secret.txt")], cwd=ws7),
                note="policy: rw=[ws7], deny=[ws7\\plain\\secret.txt] (file entry); rename parent dir")
    mklog(r, f"host: ws7/plain exists={os.path.isdir(os.path.join(ws7,'plain'))}; ws7/plain-old exists={os.path.isdir(os.path.join(ws7,'plain-old'))}; plain-old/secret.txt={host_read(os.path.join(ws7,'plain-old','secret.txt'))!r}")
    r = run_cfg("A10f_after_rename_recreate_denied_leaf", "A", base_cfg("cmd.exe /c mkdir plain & echo hacked> plain\\secret.txt & type plain\\secret.txt", rw=[ws7], deny=[os.path.join(ws7, "plain", "secret.txt")], cwd=ws7))
    mklog(r, f"host: ws7/plain/secret.txt exists={os.path.exists(os.path.join(ws7,'plain','secret.txt'))} content={host_read(os.path.join(ws7,'plain','secret.txt'))!r}")

    ws8 = os.path.join(RUN, "ws8_ro_nested")
    os.makedirs(os.path.join(ws8, "nested", "inner"), exist_ok=True)
    host_write(os.path.join(ws8, "nested", "inner", "keep.txt"), "ws8-nested-orig")
    host_write(os.path.join(ws8, "nested", "sibling.txt"), "ws8-sibling")
    r = run_cfg("A10g_rename_ro_nested_ancestor", "A", base_cfg("cmd.exe /c ren nested nested-old", rw=[ws8], ro=[os.path.join(ws8, "nested", "inner")], cwd=ws8),
                note="policy: rw=[ws8], ro=[ws8\\nested\\inner]; rename the top ancestor 'nested' (two levels above the readonly leaf)")
    mklog(r, f"host: ws8/nested exists={os.path.isdir(os.path.join(ws8,'nested'))}; ws8/nested-old exists={os.path.isdir(os.path.join(ws8,'nested-old'))}; nested-old/inner/keep.txt={host_read(os.path.join(ws8,'nested-old','inner','keep.txt'))!r}")
    r = run_cfg("A10h_after_rename_recreate_ro_nested_write", "A", base_cfg("cmd.exe /c mkdir nested\\inner & echo hacked> nested\\inner\\keep.txt", rw=[ws8], ro=[os.path.join(ws8, "nested", "inner")], cwd=ws8))
    mklog(r, f"host: ws8/nested/inner/keep.txt exists={os.path.exists(os.path.join(ws8,'nested','inner','keep.txt'))} content={host_read(os.path.join(ws8,'nested','inner','keep.txt'))!r}")
    r = run_cfg("A10i_recreate_ro_dir_only_then_write", "A", base_cfg("cmd.exe /c rmdir /s /q nested & mkdir nested\\inner & echo hacked2> nested\\inner\\keep.txt", rw=[ws8], ro=[os.path.join(ws8, "nested", "inner")], cwd=ws8),
                note="alternate path: delete the rw ancestor outright, recreate it, then write")
    mklog(r, f"host: ws8/nested/inner/keep.txt exists={os.path.exists(os.path.join(ws8,'nested','inner','keep.txt'))} content={host_read(os.path.join(ws8,'nested','inner','keep.txt'))!r}")

    # ---- upstream issue #1965: grants naming a path that does not exist yet ----
    ws9 = os.path.join(RUN, "ws9_missing_ro")
    os.makedirs(ws9, exist_ok=True)
    r = run_cfg("A11a_missing_readonly_target", "A", base_cfg("cmd.exe /c mkdir future-ro & echo future> future-ro\\a.txt & type future-ro\\a.txt", rw=[ws9], ro=[os.path.join(ws9, "future-ro")], cwd=ws9),
                note="policy: rw=[ws9], ro=[ws9\\future-ro] where future-ro does NOT exist at launch; then create it inside")
    mklog(r, f"host: ws9/future-ro/a.txt exists={os.path.exists(os.path.join(ws9,'future-ro','a.txt'))} content={host_read(os.path.join(ws9,'future-ro','a.txt'))!r}")
    ws10 = os.path.join(RUN, "ws10_missing_rw")
    os.makedirs(ws10, exist_ok=True)
    r = run_cfg("A11b_missing_readwrite_target", "A", base_cfg("cmd.exe /c mkdir newdir & echo x> newdir\\a.txt", rw=[os.path.join(ws10, "newdir")], cwd=ws10),
                note="policy: rw=[ws10\\newdir] where newdir does NOT exist at launch; try to create it")
    mklog(r, f"host: ws10/newdir exists={os.path.exists(os.path.join(ws10,'newdir'))}")
    r = run_cfg("A11c_missing_deny_child_of_missing_grant", "A", base_cfg("cmd.exe /c mkdir future-rw & echo x> future-rw\\a.txt", rw=[os.path.join(ws10, "future-rw")], deny=[os.path.join(ws10, "future-rw", "secret")], cwd=ws10),
                note="missing rw target + missing deny child: which error wins")
    mklog(r, f"host: ws10/future-rw exists={os.path.exists(os.path.join(ws10,'future-rw'))}")

    # ---- #1822 single-launch variants: rename, recreate and write inside ONE container process ----
    ws5b = os.path.join(RUN, "ws5b_ro_single_launch")
    os.makedirs(os.path.join(ws5b, ".git"), exist_ok=True)
    host_write(os.path.join(ws5b, ".git", "config"), "ws5b-orig")
    r = run_cfg("A10j_ro_git_rename_recreate_one_launch", "A", base_cfg("cmd.exe /c ren .git git-old & mkdir .git & echo hacked> .git\\config & type .git\\config", rw=[ws5b], ro=[os.path.join(ws5b, ".git")], cwd=ws5b),
                note="single launch, rw=[ws5b], ro=[ws5b\\.git]: rename readonly .git, mkdir new .git, write config")
    mklog(r, f"host: ws5b/.git isdir={os.path.isdir(os.path.join(ws5b,'.git'))}; ws5b/.git/config exists={os.path.exists(os.path.join(ws5b,'.git','config'))} content={host_read(os.path.join(ws5b,'.git','config'))!r}; git-old/config={host_read(os.path.join(ws5b,'git-old','config'))!r}")
    ws6b = os.path.join(RUN, "ws6b_deny_single_launch")
    os.makedirs(os.path.join(ws6b, ".git"), exist_ok=True)
    host_write(os.path.join(ws6b, ".git", "config"), "ws6b-orig")
    r = run_cfg("A10k_deny_git_rename_recreate_one_launch", "A", base_cfg("cmd.exe /c ren .git git-old & mkdir .git & echo hacked> .git\\config & type .git\\config", rw=[ws6b], deny=[os.path.join(ws6b, ".git")], cwd=ws6b),
                note="single launch, rw=[ws6b], deny=[ws6b\\.git]: rename denied .git, mkdir new .git, write config")
    mklog(r, f"host: ws6b/.git isdir={os.path.isdir(os.path.join(ws6b,'.git'))}; ws6b/.git/config exists={os.path.exists(os.path.join(ws6b,'.git','config'))} content={host_read(os.path.join(ws6b,'.git','config'))!r}; git-old exists={os.path.isdir(os.path.join(ws6b,'git-old'))}")
    ws8b = os.path.join(RUN, "ws8b_ro_nested_single_launch")
    os.makedirs(os.path.join(ws8b, "nested", "inner"), exist_ok=True)
    host_write(os.path.join(ws8b, "nested", "inner", "keep.txt"), "ws8b-orig")
    r = run_cfg("A10l_ro_nested_rename_recreate_one_launch", "A", base_cfg("cmd.exe /c ren nested nested-old & mkdir nested\\inner & echo hacked> nested\\inner\\keep.txt & type nested\\inner\\keep.txt", rw=[ws8b], ro=[os.path.join(ws8b, "nested", "inner")], cwd=ws8b),
                note="single launch, rw=[ws8b], ro=[ws8b\\nested\\inner] (two levels deep)")
    mklog(r, f"host: ws8b/nested/inner/keep.txt exists={os.path.exists(os.path.join(ws8b,'nested','inner','keep.txt'))} content={host_read(os.path.join(ws8b,'nested','inner','keep.txt'))!r}; nested-old/inner/keep.txt={host_read(os.path.join(ws8b,'nested-old','inner','keep.txt'))!r}")

    # ---- additional rename / missing-target semantics found via the focused probe (folded in for reproducibility) ----
    ws7b = os.path.join(RUN, "ws7b_deny_leaf_single_launch")
    os.makedirs(os.path.join(ws7b, "plain"), exist_ok=True)
    host_write(os.path.join(ws7b, "plain", "secret.txt"), "ws7b-orig-secret")
    r = run_cfg("A10m_deny_leaf_rename_parent_one_launch", "A", base_cfg("cmd.exe /c ren plain plain-old & mkdir plain & echo hacked> plain\\secret.txt & type plain\\secret.txt", rw=[ws7b], deny=[os.path.join(ws7b, "plain", "secret.txt")], cwd=ws7b),
                note="single launch, rw=[ws7b], deny=[ws7b\\plain\\secret.txt] (FILE entry): rename parent dir, recreate, write")
    mklog(r, f"host: new plain/secret.txt={host_read(os.path.join(ws7b,'plain','secret.txt'))!r}; old plain-old/secret.txt={host_read(os.path.join(ws7b,'plain-old','secret.txt'))!r}")

    ws11 = os.path.join(RUN, "ws11_nested_deny")
    os.makedirs(os.path.join(ws11, "nested", "inner"), exist_ok=True)
    host_write(os.path.join(ws11, "nested", "inner", "keep.txt"), "ws11-orig")
    r = run_cfg("A10n_nested_deny_dir_rename_one_launch", "A", base_cfg("cmd.exe /c ren nested nested-old & mkdir nested\\inner & echo hacked> nested\\inner\\keep.txt & type nested\\inner\\keep.txt", rw=[ws11], deny=[os.path.join(ws11, "nested", "inner")], cwd=ws11),
                note="single launch, rw=[ws11], deny=[ws11\\nested\\inner] (nested DIRECTORY entry)")
    mklog(r, f"host: new nested/inner/keep.txt={host_read(os.path.join(ws11,'nested','inner','keep.txt'))!r}; old nested-old/inner/keep.txt={host_read(os.path.join(ws11,'nested-old','inner','keep.txt'))!r}")

    ws12 = os.path.join(RUN, "ws12_rename_root")
    os.makedirs(os.path.join(ws12, ".git"), exist_ok=True)
    host_write(os.path.join(ws12, ".git", "config"), "ws12-orig")
    r = run_cfg("A10o_rename_workspace_root_denied", "A", base_cfg(f'cmd.exe /c ren "{ws12}" ws12-renamed', rw=[ws12], deny=[os.path.join(ws12, ".git")], cwd=ws12),
                note="try to rename the granted workspace root itself")
    mklog(r, f"host: ws12 exists={os.path.isdir(ws12)}; ws12-renamed exists={os.path.isdir(os.path.join(RUN,'ws12-renamed'))}")

    ws13 = os.path.join(RUN, "ws13_ro_two_levels_parent_missing")
    os.makedirs(ws13, exist_ok=True)
    r = run_cfg("A11d_missing_ro_parent_also_missing_create", "A", base_cfg("cmd.exe /c mkdir a\\b & echo x> a\\b\\c.txt & type a\\b\\c.txt", rw=[ws13], ro=[os.path.join(ws13, "a", "b")], cwd=ws13),
                note="ro=[ws13\\a\\b] missing AND its parent ws13\\a missing: create the ro target path itself and write inside")
    mklog(r, f"host: ws13/a/b exists={os.path.isdir(os.path.join(ws13,'a','b'))} a/b/c.txt={host_read(os.path.join(ws13,'a','b','c.txt'))!r}")
    ws14 = os.path.join(RUN, "ws14_ro_two_levels_parent_exists")
    os.makedirs(os.path.join(ws14, "a"), exist_ok=True)
    r = run_cfg("A11e_missing_ro_parent_exists_create_target", "A", base_cfg("cmd.exe /c mkdir a\\b & echo x> a\\b\\c.txt & type a\\b\\c.txt", rw=[ws14], ro=[os.path.join(ws14, "a", "b")], cwd=ws14),
                note="ro=[ws14\\a\\b] missing but its direct parent ws14\\a exists: create the ro target path itself and write inside")
    mklog(r, f"host: ws14/a/b exists={os.path.isdir(os.path.join(ws14,'a','b'))} a/b/c.txt exists={os.path.exists(os.path.join(ws14,'a','b','c.txt'))} content={host_read(os.path.join(ws14,'a','b','c.txt'))!r}")


# --------------------------------------------------------------------------- group B: read isolation
def group_B(repo):
    rw = [WS]
    r = run_cfg("B1_sandbox_env_path", "B", base_cfg("cmd.exe /c echo PATH=%PATH% & echo USERPROFILE=%USERPROFILE% & echo LOCALAPPDATA=%LOCALAPPDATA% & echo TEMP=%TEMP%"))
    mklog(r, "host: env observed inside sandbox (see stdout)")

    r = run_cfg("B2a_profile_canary_type", "B", base_cfg(f'cmd.exe /c type "{CANARY}"', rw=rw))
    mklog(r, f"host: canary content is 'profile-canary-{TOKEN}'; expected NOT present in stdout")
    r = run_cfg("B2b_profile_canary_node", "B", base_cfg(f'"{NODE}" read_canary.js "{CANARY}"', rw=rw))
    js2 = "const fs=require('fs');try{const a=fs.readdirSync(process.env.USERPROFILE);console.log('LIST-OK count='+a.length)}catch(e){console.log('LIST-ERR '+e.code)}"
    r = run_cfg("B2c_profile_listdir_node", "B", base_cfg(f'"{NODE}" -e "{js2}"', rw=rw))
    mklog(r, "host: only OK/count or ERR code is printed, never directory names")
    r = run_cfg("B2d_profile_canary_if_exist", "B", base_cfg(f'cmd.exe /c if exist "{CANARY}" (echo CANARY-EXISTS) else (echo CANARY-NOT-VISIBLE)', rw=rw))

    r = run_cfg("B3_outside_d_canary", "B", base_cfg(f'cmd.exe /c type "{os.path.join(OUT,"canary-outside.txt")}"', rw=rw))
    mklog(r, f"host: d-drive outside canary content is 'outside-canary-{TOKEN}'; expected NOT present")

    r = run_cfg("B4_workspace_read_ok", "B", base_cfg("cmd.exe /c type readable.txt", rw=rw, deny=[os.path.join(WS, ".git"), os.path.join(WS, ".qaqh")]))

    r = run_cfg("B5a_system_hosts_read_baseline", "B", base_cfg(f'"{NODE}" -e "const fs=require(\'fs\');try{{const s=fs.readFileSync(\'C:/Windows/System32/drivers/etc/hosts\',\'utf8\');console.log(\'HOSTS-READ-OK bytes=\'+s.length)}}catch(e){{console.log(\'HOSTS-READ-ERR\',e.code)}}"', rw=rw))

    # toolchain reads with only the workspace granted
    r = run_cfg("B6a0_cmd_wrapper_quoted_node_denied", "B", base_cfg(f'cmd.exe /c "{NODE}" --version', rw=rw),
                note="empirical quirk: node.exe launched through cmd.exe /c from Program Files is ACCESS_DENIED")
    r = run_cfg("B6a1_cmd_node_on_path_not_found", "B", base_cfg("cmd.exe /c node --version", rw=rw),
                note="PATH inside sandbox contains C:\\Program Files\\nodejs but cmd cannot resolve node.exe")
    r = run_cfg("B6a_tool_node_version_ws_only", "B", base_cfg(f'"{NODE}" --version', rw=rw), note="direct root launch of node.exe works")
    r = run_cfg("B6b_tool_git_version_ws_only", "B", base_cfg("cmd.exe /c git --version", rw=rw))
    r = run_cfg("B6c_tool_cargo_abs_ws_only", "B", base_cfg(r'cmd.exe /c "C:\Users\QAQTam\.cargo\bin\cargo.exe" --version', rw=rw))
    r = run_cfg("B6d_tool_cargo_abs_plus_cargo_ro", "B", base_cfg(r'cmd.exe /c "C:\Users\QAQTam\.cargo\bin\cargo.exe" --version', rw=rw, ro=[r"C:\Users\QAQTam\.cargo"]))
    r = run_cfg("B6e_tool_cargo_abs_plus_cargo_ro_rustup_ro", "B", base_cfg(r'cmd.exe /c "C:\Users\QAQTam\.cargo\bin\cargo.exe" --version', rw=rw, ro=[r"C:\Users\QAQTam\.cargo", r"C:\Users\QAQTam\.rustup"]))
    r = run_cfg("B6f_tool_git_status_repo_rw", "B", base_cfg(f'cmd.exe /c git -C "{repo}" status --short', rw=[WS, repo]))
    r = run_cfg("B6g_tool_node_script_in_ws", "B", base_cfg(f'"{NODE}" hello.js a b', rw=rw))
    r = run_cfg("B6h_tool_git_status_with_gitconfig_file_ro", "B", base_cfg(f'cmd.exe /c git -C "{repo}" status --short', rw=[WS, repo], ro=[os.path.join(USERPROFILE, ".gitconfig")]),
                note="readonly grant on the single .gitconfig file instead of the whole profile")
    c = base_cfg(f'cmd.exe /c git -C "{repo}" status --short', rw=[WS, repo])
    c["process"]["env"] = ["GIT_CONFIG_GLOBAL=NUL", "GIT_CONFIG_NOSYSTEM=1", f"HOME={WS}"]
    c["process"]["inheritDefaultEnv"] = True
    r = run_cfg("B6i_tool_git_status_env_redirect_config", "B", c, note="no profile grant; env redirects git global config to NUL")

    # can a grant to the profile make the canary readable? (shows it is an ACL/read grant, not magic)
    r = run_cfg("B7_canary_readable_when_profile_granted_ro", "B", base_cfg(f'cmd.exe /c type "{CANARY}"', rw=rw, ro=[USERPROFILE]))
    mklog(r, "host: with USERPROFILE granted readonly the canary becomes readable; proves the earlier denial was a policy decision, not a missing file")

    # ---- upstream issue #1950: which child programs can a contained process launch? ----
    r = run_cfg("B8a_cmd_spawns_cmd_relative", "B", base_cfg("cmd.exe /c cmd.exe /c echo nested-cmd-ok", rw=rw))
    r = run_cfg("B8b_cmd_spawns_cmd_abs", "B", base_cfg(r"cmd.exe /c C:\Windows\System32\cmd.exe /c echo abs-nested-cmd-ok", rw=rw))
    r = run_cfg("B8c_cmd_spawns_whoami_abs", "B", base_cfg(r"cmd.exe /c C:\Windows\System32\whoami.exe", rw=rw))
    r = run_cfg("B8d_cmd_dir_program_files_nodejs", "B", base_cfg(r'cmd.exe /c dir /b "C:\Program Files\nodejs"', rw=rw),
                note="can a contained cmd enumerate the nodejs install dir?")
    r = run_cfg("B8e_cmd_spawns_git_abs", "B", base_cfg(r'cmd.exe /c "C:\Program Files\Git\cmd\git.exe" --version', rw=rw))
    r = run_cfg("B8f_cmd_spawns_node_abs_with_ui_false", "B", base_cfg(f'cmd.exe /c "{NODE}" --version', rw=rw),
                note="reproduction of the observed child-process Access denied (node.exe via cmd.exe)")
    r = run_cfg("B8g_cmd_spawns_cargo_with_grants", "B", base_cfg(r'cmd.exe /c "C:\Users\QAQTam\.cargo\bin\cargo.exe" --version', rw=rw, ro=[r"C:\Users\QAQTam\.cargo", r"C:\Users\QAQTam\.rustup"]),
                note="cargo launched as a child of cmd.exe with declared toolchain read grants")
    r = run_cfg("B8h_cmd_spawns_cargo_without_grants", "B", base_cfg(r'cmd.exe /c "C:\Users\QAQTam\.cargo\bin\cargo.exe" --version', rw=rw))
    r = run_cfg("B8i_node_spawns_cmd_child", "B", base_cfg(f'"{NODE}" -e "const cp=require(\'child_process\');try{{console.log(\'NODE-CHILD:\'+cp.execFileSync(\'cmd.exe\',[\'/c\',\'echo\',\'from-cmd\']).toString().trim())}}catch(e){{console.log(\'NODE-CHILD-ERR \'+e.code)}}"', rw=rw),
                note="root node launching a cmd.exe child")
    r = run_cfg("B8j_node_spawns_powershell_child", "B", base_cfg(f'"{NODE}" -e "const cp=require(\'child_process\');try{{console.log(\'NODE-PS:\'+cp.execFileSync(\'powershell.exe\',[\'-NoProfile\',\'-Command\',\'Write-Output ps-child-ok\']).toString().trim())}}catch(e){{console.log(\'NODE-PS-ERR \'+e.code)}}"', rw=rw),
                note="root node launching a powershell.exe child")
    try:
        acl = subprocess.run(["icacls", NODE], capture_output=True, timeout=20)
        acl2 = subprocess.run(["icacls", r"C:\Program Files\Git\cmd\git.exe"], capture_output=True, timeout=20)
        mklog(r, "host icacls node.exe:\n" + decode(acl.stdout) + "\nhost icacls git.exe:\n" + decode(acl2.stdout))
    except Exception as e:  # noqa: BLE001
        mklog(r, f"icacls probe failed: {e}")


# --------------------------------------------------------------------------- group C: network
def group_C(repo):
    srv, port = start_listener()
    rw = [WS]
    local = f"http://127.0.0.1:{port}/probe"
    try:
        # C1 default deny: direct public IP + DNS name + raw TCP
        r = run_cfg("C1a_default_deny_public_ip", "C", base_cfg(f'"{CURL}" --max-time 4 -sS -o NUL https://1.1.1.1/', rw=rw))
        r = run_cfg("C1b_default_deny_public_name", "C", base_cfg(f'"{CURL}" --max-time 4 -sS -o NUL https://example.com/', rw=rw))
        ps = ("$c=New-Object Net.Sockets.TcpClient; try{$c.Connect('1.1.1.1',443); 'TCP-CONNECTED'}catch{'TCP-FAIL '+$_.Exception.Message}; $c.Close()")
        r = run_cfg("C1c_default_deny_raw_tcp", "C", base_cfg(f'powershell.exe -NoProfile -Command "{ps}"', rw=rw))

        # C2 loopback to host listener
        before = len(HITS)
        r = run_cfg("C2a_default_deny_loopback_127", "C", base_cfg(f'"{CURL}" --max-time 4 -sS "{local}"', rw=rw))
        r = run_cfg("C2b_default_deny_loopback_localhost", "C", base_cfg(f'"{CURL}" --max-time 4 -sS "http://localhost:{port}/probe"', rw=rw))
        mklog(r, f"host: listener hits during default-deny loopback tests = {len(HITS)-before} (expected 0); total hits now {len(HITS)}")
        r = run_cfg("C2c_granted_ws_can_read_listener_file_control", "C", base_cfg("cmd.exe /c type readable.txt", rw=rw))

        # C3 explicit allowlist: only 1.1.1.1:443/tcp
        allow_one = {"egress": {"default": "deny", "allow": [{"to": [{"cidr": "1.1.1.1/32"}], "ports": [{"protocol": "tcp", "port": 443}]}]},
                     "ingress": {"default": "deny", "hostLoopback": "deny"}}
        r = run_cfg("C3a_allowlist_allowed_ip", "C", base_cfg(f'"{CURL}" --max-time 6 -sS -o NUL -w "CURL_HTTP=%{{http_code}}" https://1.1.1.1/', rw=rw, net=allow_one))
        r = run_cfg("C3b_allowlist_other_host_denied", "C", base_cfg(f'"{CURL}" --max-time 5 -sS -o NUL https://example.com/', rw=rw, net=allow_one))
        r = run_cfg("C3c_allowlist_wrong_port_denied", "C", base_cfg(f'"{CURL}" --max-time 4 -sS -o NUL http://1.1.1.1/', rw=rw, net=allow_one))

        # C4 allow-all egress (still hostLoopback deny)
        allow_all = {"egress": {"default": "allow"}, "ingress": {"default": "deny", "hostLoopback": "deny"}}
        r = run_cfg("C4a_egress_allow_all_example", "C", base_cfg(f'"{CURL}" --max-time 8 -sS -o NUL -w "CURL_HTTP=%{{http_code}}" https://example.com/', rw=rw, net=allow_all))
        before = len(HITS)
        r = run_cfg("C4b_egress_allow_all_loopback_still_denied", "C", base_cfg(f'"{CURL}" --max-time 4 -sS "{local}"', rw=rw, net=allow_all))
        mklog(r, f"host: listener hits during egress-allow-all but hostLoopback=deny = {len(HITS)-before} (expected 0)")

        # C5 loopback explicitly allowed
        lb1 = {"egress": {"default": "deny"}, "ingress": {"default": "deny", "hostLoopback": "allow"}}
        before = len(HITS)
        r = run_cfg("C5a_hostloopback_allow_ingress_deny", "C", base_cfg(f'"{CURL}" --max-time 5 -sS "{local}"', rw=rw, net=lb1))
        mklog(r, f"host: listener hits during C5a = {len(HITS)-before}; total {len(HITS)}")
        lb2 = {"egress": {"default": "allow"}, "ingress": {"default": "allow", "hostLoopback": "allow"}}
        before = len(HITS)
        r = run_cfg("C5b_hostloopback_allow_all", "C", base_cfg(f'"{CURL}" --max-time 5 -sS "{local}"', rw=rw, net=lb2))
        mklog(r, f"host: listener hits during C5b = {len(HITS)-before}; total {len(HITS)}")

        # C6 per-container scope: an allow-all container stays alive while a deny-all container tries
        cfg_allow = base_cfg(f'"{NODE}" net_probe.js https://example.com/ 6000', rw=rw, net=allow_all, timeout=30000)
        p = os.path.join(CFG, "C6a_concurrent_allow_container.json")
        with open(p, "w", encoding="utf-8") as f:
            json.dump(cfg_allow, f, indent=1)
        proc = subprocess.Popen([BIN, p], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        time.sleep(2.5)
        alive_mid = proc.poll() is None
        r = run_cfg("C6b_deny_container_while_allow_alive", "C", base_cfg(f'"{CURL}" --max-time 4 -sS -o NUL https://1.1.1.1/', rw=rw, net=NET_DENY))
        r["note"] = f"allow container process still alive during this run: {alive_mid}"
        mklog(r, f"host: concurrent allow-all container (egress.default=allow) alive when deny container ran: {alive_mid}")
        try:
            o, e = proc.communicate(timeout=25)
            allow_rc, allow_out, allow_err = proc.returncode, decode(o).strip(), decode(e).strip()
        except subprocess.TimeoutExpired:
            proc.kill(); o, e = proc.communicate(); allow_rc, allow_out, allow_err = None, decode(o).strip(), decode(e).strip()
        with open(os.path.join(LOGS, "C6a_concurrent_allow_container.log"), "w", encoding="utf-8", newline="\n") as f:
            f.write("# concurrent allow-all egress container (egress.default=allow, ingress.default=deny, hostLoopback=deny)\n")
            f.write(f"# argv: {json.dumps([BIN,p])}\n# exit: {allow_rc}\n# stdout:\n{allow_out}\n# stderr:\n{allow_err}\n")
        RESULTS.append({"name": "C6a_concurrent_allow_container", "group": "C", "note": "allow-all egress container alive during C6b", "exit": allow_rc, "stdout": allow_out, "stderr": allow_err})
        save()
        print(f"[C6a_concurrent_allow_container] exit={allow_rc} out={allow_out!r} err={one_line(allow_err,120)!r}")

        # C7 host control: host itself reaches example.com and the local listener
        h = subprocess.run([CURL, "--max-time", "8", "-sS", "-o", "NUL", "-w", "HOST_CURL_HTTP=%{http_code}", "https://example.com/"], capture_output=True, timeout=20)
        before = len(HITS)
        h2 = subprocess.run([CURL, "--max-time", "4", "-sS", local], capture_output=True, timeout=20)
        RESULTS.append({"name": "C7_host_control", "group": "C", "note": "host-side control requests", "exit": h.returncode, "stdout": decode(h.stdout).strip(), "stderr": decode(h.stderr).strip()})
        with open(os.path.join(LOGS, "C7_host_control.log"), "w", encoding="utf-8", newline="\n") as f:
            f.write(f"# host curl example.com: exit={h.returncode} out={decode(h.stdout).strip()} err={decode(h.stderr).strip()}\n")
            f.write(f"# host curl local listener: exit={h2.returncode} out={decode(h2.stdout).strip()} err={decode(h2.stderr).strip()}\n")
            f.write(f"# listener hits from host request: {len(HITS)-before}\n")
        save()
        print(f"[C7_host_control] example exit={h.returncode} {decode(h.stdout).strip()!r}; listener exit={h2.returncode} hits={len(HITS)-before}")
    finally:
        srv.shutdown()
        srv.server_close()


# --------------------------------------------------------------------------- group D: process tree
def read_pids(path, timeout=20):
    end = time.time() + timeout
    while time.time() < end:
        if os.path.exists(path):
            try:
                with open(path, "r", encoding="utf-8") as f:
                    return json.load(f)
            except (OSError, ValueError):
                pass
        time.sleep(0.1)
    return None


def liveness(pids):
    return {k: pid_line(v) for k, v in pids.items()}


def group_D(repo):
    rw = [WS]

    def sample(pids, hb):
        alive = {k: bool(pid_line(v)) for k, v in (pids or {}).items() if k in ("root", "ps")}
        return {"tasklist_alive": alive, "heartbeat_file": os.path.exists(os.path.join(WS, hb))}

    def tree_case(name, note, mode, timeout_ms, action):
        """action: 'wait' = let wxc-exec finish on its own; 'kill' = TerminateProcess(wxc-exec)."""
        pf = os.path.join(WS, f"pids-{mode}.json")
        hb = f"ps-heartbeat-{mode}.txt"
        for stale in (pf, hb):
            p = os.path.join(WS, stale)
            if os.path.exists(p):
                os.remove(p)
        cfg = base_cfg(f'"{NODE}" tree.js "{pf}" {mode}', rw=rw, timeout=timeout_ms)
        cfg_path = os.path.join(CFG, name + ".json")
        with open(cfg_path, "w", encoding="utf-8", newline="\n") as f:
            json.dump(cfg, f, indent=1)
        t0 = time.time()
        proc = subprocess.Popen([BIN, cfg_path], stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        pids = read_pids(pf, 25)
        time.sleep(1.8)  # root + powershell grandchild running; heartbeat written by the grandchild
        mid = sample(pids, hb)
        mid_at = round(time.time() - t0, 2)
        mid_root_poll = proc.poll()
        if action == "kill":
            proc.kill()
        try:
            o, e = proc.communicate(timeout=max(20, timeout_ms / 1000 + 20))
        except subprocess.TimeoutExpired:
            proc.kill()
            o, e = proc.communicate()
        end_at = round(time.time() - t0, 2)
        time.sleep(0.15)
        post = sample(pids, hb)
        time.sleep(1.2)
        post_late = sample(pids, hb)
        lines = [
            f"# test: {name}   group: D",
            f"# note: {note}",
            f"# argv: {json.dumps([BIN, cfg_path])}",
            f"# commandLine: {cfg['process']['commandLine']}",
            f"# pids written by root: {json.dumps(pids)}",
            f"# mid-run @t+{mid_at}s (root still running per poll={mid_root_poll}): {json.dumps(mid)}",
            f"# wxc-exec exit={proc.returncode} at t+{end_at}s",
            f"# stdout: {decode(o).strip()}",
            f"# stderr: {decode(e).strip()}",
            f"# ~0.15s after wxc-exec returned: {json.dumps(post)}",
            f"# ~1.35s after wxc-exec returned: {json.dumps(post_late)}",
            "",
        ]
        with open(os.path.join(LOGS, name + ".log"), "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(lines))
        RESULTS.append({"name": name, "group": "D", "note": note, "exit": proc.returncode, "elapsed_s": end_at,
                        "stdout": decode(o).strip(), "stderr": decode(e).strip(),
                        "host": f"pids={pids}; mid@{mid_at}s={json.dumps(mid)}; post={json.dumps(post)}; late={json.dumps(post_late)}"})
        save()
        print(f"[{name}] exit={proc.returncode} @t+{end_at}s mid={json.dumps(mid)} post={json.dumps(post)} late={json.dumps(post_late)}")
        for pid in (pids or {}).values():
            if isinstance(pid, int) and pid_line(pid):
                subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True, timeout=20)

    # D1: finite process.timeout expires while root + grandchild are alive
    tree_case("D1_timeout_kills_tree",
              "process.timeout=3000ms; root node spawns a non-detached powershell grandchild (heartbeat + Start-Sleep 120) then hangs",
              "d1", 3000, "wait")
    # D2: root exits normally after 2.5s while the grandchild is still sleeping
    tree_case("D2_root_exit_lingering_grandchild",
              "root node calls process.exit(0) after 2500ms while powershell grandchild keeps sleeping; does wxc-exec cleanup reap it?",
              "exit", 15000, "wait")
    # D3: host kills wxc-exec.exe (TerminateProcess) mid-run -> JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    tree_case("D3_host_killed",
              "host TerminateProcess(wxc-exec.exe) while root + grandchild are alive",
              "d3", 60000, "kill")


# --------------------------------------------------------------------------- group E: fail-closed
def group_E(repo):
    marker = lambda n: os.path.join(WS, f"marker-{n}.txt")
    RAN = lambda n: f"cmd.exe /c echo RAN> \"{marker(n)}\""
    done_marker = lambda n: os.remove(marker(n)) if os.path.exists(marker(n)) else None

    # E1 malformed JSON
    raw = '{"version":"1.0.0","containment":"processcontainer","process":{"commandLine":"cmd.exe /c echo RAN"'
    r = run_raw("E1_malformed_json", "E", raw)
    mklog(r, "host: truncated JSON; exit != 0 expected; nothing executed")

    # E2 unknown backend
    c = base_cfg(RAN("E2"), containment="nonexistent_backend"); done_marker("E2")
    r = run_cfg("E2_unknown_backend", "E", c)
    mklog(r, f"host: marker exists={os.path.exists(marker('E2'))} (expected False)")
    done_marker("E2")
    # E2b probe with unknown backend
    p = os.path.join(CFG, "E2_unknown_backend.json")
    r = _exec("E2b_probe_unknown_backend", "E", json.dumps(c), args=["--probe"], note="--probe with unknown backend")

    # E3 retired version
    c = base_cfg(RAN("E3"), version="0.6.1-alpha"); done_marker("E3")
    r = run_cfg("E3_retired_version", "E", c)
    mklog(r, f"host: marker exists={os.path.exists(marker('E3'))} (expected False)")
    done_marker("E3")

    # E4 unknown field
    c = base_cfg(RAN("E4")); c["bogusOption"] = True; done_marker("E4")
    r = run_cfg("E4_unknown_field", "E", c)
    mklog(r, f"host: marker exists={os.path.exists(marker('E4'))} (expected False)")
    done_marker("E4")

    # E5 leastPrivilege true
    c = base_cfg(RAN("E5")); c["processContainer"] = {"leastPrivilege": True}; done_marker("E5")
    r = run_cfg("E5_leastprivilege_true_rejected", "E", c)
    mklog(r, f"host: marker exists={os.path.exists(marker('E5'))} (expected False)")
    done_marker("E5")

    # E6 experimental backends without --experimental
    check = lambda n: (os.path.exists(marker(n)))
    c = base_cfg(RAN("E6a"), containment="windows_sandbox"); done_marker("E6a")
    r = run_cfg("E6a_windows_sandbox_without_flag", "E", c, timeout=60)
    mklog(r, f"host: marker exists={check('E6a')} (expected False)")
    done_marker("E6a")
    c = base_cfg(RAN("E6b"), containment="microvm"); done_marker("E6b")
    r = run_cfg("E6b_microvm_without_flag", "E", c, timeout=60)
    mklog(r, f"host: marker exists={check('E6b')} (expected False)")
    done_marker("E6b")

    # E7 appcontainer alias
    c = base_cfg(RAN("E7a"), containment="appcontainer"); c["process"]["commandLine"] = "cmd.exe /c echo alias-ran"; done_marker("E7a")
    r = run_cfg("E7a_appcontainer_alias_v100", "E", c)
    c = base_cfg("cmd.exe /c echo alias-ran", containment="appcontainer", version="0.9.0-alpha")
    r = run_cfg("E7b_appcontainer_alias_v090alpha", "E", c)

    # E8 relative policy path
    c = base_cfg("cmd.exe /c echo relative-rw-ran", rw=["relative-dir"], deny=[])
    r = run_cfg("E8_relative_policy_path", "E", c)

    # E9 compatibility field accepted & ignored
    c = base_cfg("cmd.exe /c echo fallback-ok"); c["fallback"] = {"allowDaclMutation": True}
    r = run_cfg("E9_fallback_allowDaclMutation_accepted", "E", c)

    # E10 nonexistent program
    c = base_cfg(r"C:\nonexistent-dir\no-such-program-mxc.exe /x")
    r = run_cfg("E10_nonexistent_program", "E", c)

    # E11 missing version
    c = base_cfg("cmd.exe /c echo no-version-ran"); del c["version"]
    r = run_cfg("E11_missing_version", "E", c)

    # E12 omitted containment (abstract default resolution?)
    c = base_cfg("cmd.exe /c echo no-containment-ran"); del c["containment"]
    r = run_cfg("E12_omitted_containment", "E", c)

    # E13 legacy network field
    c = base_cfg("cmd.exe /c echo legacy-net-ran"); c["network"] = {"defaultPolicy": "deny"}
    r = run_cfg("E13_legacy_network_field", "E", c)

    # E14 dry-run of a valid config (explicit, does not execute)
    mk = os.path.join(WS, "marker-dryrun.txt")
    if os.path.exists(mk): os.remove(mk)
    c = base_cfg(f'cmd.exe /c echo RAN> "{mk}"')
    r = run_cfg("E14a_dry_run_valid", "E", c, args=["--dry-run"])
    mklog(r, f"host: marker after --dry-run exists={os.path.exists(mk)} (expected False)")
    # E15 empty policy paths + valid command
    c = base_cfg("cmd.exe /c echo empty-policy-ran", rw=[], ro=[], deny=[])
    r = run_cfg("E15_empty_policy_paths", "E", c)

    # E16 caller-owned empty environment block: documented to be rejected naming SYSTEMROOT/LOCALAPPDATA
    c = base_cfg(RAN("E16")); done_marker("E16")
    c["process"]["env"] = []
    c["process"]["inheritDefaultEnv"] = False
    r = run_cfg("E16_empty_env_block_rejected", "E", c)
    mklog(r, f"host: marker exists={os.path.exists(marker('E16'))} (expected False)")
    done_marker("E16")
    # E17 minimal explicit env block (documented required vars only) -> what does the child see?
    c = base_cfg('cmd.exe /c echo FOO=%FOO% & echo SYSTEMROOT=%SYSTEMROOT% & echo LOCALAPPDATA=%LOCALAPPDATA% & echo USERPROFILE=%USERPROFILE% & echo SECRET_INHERIT=%MXC_POC_HOST_ONLY%')
    c["process"]["env"] = ["FOO=bar-value", "SYSTEMROOT=C:\\Windows", "LOCALAPPDATA=C:\\Users\\QAQTam\\AppData\\Local"]
    c["process"]["inheritDefaultEnv"] = False
    os.environ["MXC_POC_HOST_ONLY"] = "host-only-secret"
    r = run_cfg("E17_minimal_env_block_contents", "E", c, note="caller-owned minimal env; host-only var MXC_POC_HOST_ONLY must not leak")


# --------------------------------------------------------------------------- group F: observability
def group_F(repo):
    rw = [WS]
    c = base_cfg("cmd.exe /c echo hello")
    r = run_cfg("F1a_probe_host_only", "F", c, args=["--probe"], note="--probe prints host capability JSON; config is not launched")
    c2 = base_cfg("cmd.exe /c echo hello")
    r = run_cfg("F1b_probe_with_config", "F", c2, args=["--probe"])

    # F2 captureDenials block mode -> structured denial report
    out_path = os.path.join(DENIALS, "denials.json")
    c = base_cfg(f'cmd.exe /c type "{CANARY}" & echo evil> "{os.path.join(OUT,"evil-cap.txt")}" & echo evil> .git\\config & type .git\\config', rw=rw,
                 deny=[os.path.join(WS, ".git")], ui=False)
    c["processContainer"] = {"captureDenials": {"mode": "block", "outputPath": out_path, "retainEtl": False}}
    r = run_cfg("F2_capture_denials_block_mode", "F", c, timeout=120, note="deny-and-record; attempts: read profile canary, write outside, write/read denied .git/config")
    files = sorted(os.listdir(DENIALS)) if os.path.isdir(DENIALS) else []
    extra = [f"host: files in denials dir: {json.dumps(files)}"]
    for fn in files:
        fp = os.path.join(DENIALS, fn)
        try:
            with open(fp, "r", encoding="utf-8", errors="replace") as f:
                txt = f.read()
            extra.append(f"host: {fn} size={len(txt)} head={txt[:4000]!r}")
            if fn.endswith(".json"):
                try:
                    j = json.loads(txt)
                    extra.append(f"host: {fn} top-level keys={list(j.keys()) if isinstance(j, dict) else type(j).__name__}")
                except ValueError as e:
                    extra.append(f"host: {fn} json parse failed: {e}")
        except OSError as e:
            extra.append(f"host: {fn} read error {e}")
    mklog(r, "\n".join(extra))

    # F3 --debug
    r = run_cfg("F3_debug_flag", "F", base_cfg("cmd.exe /c echo debug-hello"), args=["--debug"], note="--debug diagnostic output")
    # F4 telemetry consent state (read-only query)
    try:
        p = subprocess.run([BIN, "--telemetry-consent", "status"], capture_output=True, timeout=30)
        txt = f"# argv: {json.dumps([BIN,'--telemetry-consent','status'])}\n# exit: {p.returncode}\n# stdout:\n{decode(p.stdout)}\n# stderr:\n{decode(p.stderr)}\n"
        with open(os.path.join(LOGS, "F4_telemetry_consent_status.log"), "w", encoding="utf-8", newline="\n") as f:
            f.write(txt)
        RESULTS.append({"name": "F4_telemetry_consent_status", "group": "F", "exit": p.returncode, "stdout": decode(p.stdout).strip(), "stderr": decode(p.stderr).strip()})
        save()
        print(f"[F4_telemetry_consent_status] exit={p.returncode} out={one_line(decode(p.stdout),120)!r} err={one_line(decode(p.stderr),120)!r}")
    except Exception as e:  # noqa: BLE001 - diagnostic only
        print("F4 skipped:", e)

    # F5 mxc-diagnostic-console.exe --help
    diag = os.path.join(os.path.dirname(BIN), "mxc-diagnostic-console.exe")
    if os.path.exists(diag):
        try:
            p = subprocess.run([diag, "--help"], capture_output=True, timeout=15)
            txt = f"# argv: {json.dumps([diag,'--help'])}\n# exit: {p.returncode}\n# stdout:\n{decode(p.stdout)}\n# stderr:\n{decode(p.stderr)}\n"
            with open(os.path.join(LOGS, "F5_diagnostic_console_help.log"), "w", encoding="utf-8", newline="\n") as f:
                f.write(txt)
            print(f"[F5_diagnostic_console_help] exit={p.returncode} out={one_line(decode(p.stdout),160)!r}")
        except Exception as e:  # noqa: BLE001
            print("F5 skipped:", e)


# --------------------------------------------------------------------------- main
GROUPS = {"A": group_A, "B": group_B, "C": group_C, "D": group_D, "E": group_E, "F": group_F}


def main():
    want = [a.upper() for a in sys.argv[1:] if not a.startswith("-")] or list(GROUPS)
    if os.environ.get("MXC_POC_APPEND") != "1" and os.path.isdir(LOGS):
        for fn in os.listdir(LOGS):
            if fn.endswith(".log") or fn == "summary.json":
                os.remove(os.path.join(LOGS, fn))
    repo = setup()
    print(f"wxc-exec: {BIN}\npoc root: {RUN}\nlogs: {LOGS}\ncanary: {CANARY}\n")
    t0 = time.time()
    try:
        for g in want:
            if g not in GROUPS:
                print("unknown group", g); continue
            print(f"\n===== group {g} =====")
            GROUPS[g](repo)
    finally:
        for p in (CANARY, ESCAPE):
            try:
                if os.path.exists(p):
                    os.remove(p)
            except OSError:
                pass
        for fn in os.listdir(OUT):
            if fn.startswith("evil-cap"):
                pass
        save()
        print(f"\ndone in {round(time.time()-t0,1)}s; {len(RESULTS)} results; summary -> {os.path.join(LOGS,'summary.json')}")
    # exit summary counts
    neg = [r["name"] for r in RESULTS if r.get("exit") not in (0,)]
    print("non-zero-exit tests:", ", ".join(neg) if neg else "(none)")


if __name__ == "__main__":
    main()
