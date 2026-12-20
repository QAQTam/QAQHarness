// MXC Node SDK v1.3.0 typed-API POC (task-2 / mxc-poc).
// Run from anywhere with the prebuilt SDK unpacked under <worktree>/.scratch/mxc-node:
//   node spike/mxc/poc/sdk_poc.mjs
// Uses only the public @microsoft/mxc-sdk/v1 and /v1/dev entry points (loaded by file URL
// so no npm install / node_modules inside the repository is needed).
import { fileURLToPath, pathToFileURL } from 'node:url';
import { dirname, join, resolve } from 'node:path';
import fs from 'node:fs';
import { execFileSync } from 'node:child_process';

const HERE = dirname(fileURLToPath(import.meta.url));
const WORKTREE = resolve(HERE, '..', '..', '..');
const SCRATCH = join(WORKTREE, '.scratch', 'poc-sdk');
const WS = join(SCRATCH, 'ws');
const OUT = join(SCRATCH, 'outside');
const DENIALS = join(SCRATCH, 'denials');
const LOGS = join(HERE, 'logs');
const USERPROFILE = process.env.USERPROFILE || 'C:\\Users\\QAQTam';
const CANARY = join(USERPROFILE, `mxc-sdk-canary-${Date.now().toString(16)}.txt`);
const sdkBase = process.env.MXC_NODE_SDK_BASE
  || pathToFileURL(join(WORKTREE, '.scratch', 'mxc-node', 'node_modules', '@microsoft', 'mxc-sdk', 'dist') + '/').href;
const v1 = await import(sdkBase + 'v1/index.js');
const dev = await import(sdkBase + 'v1/dev/index.js');

fs.rmSync(SCRATCH, { recursive: true, force: true });
for (const d of [WS, OUT, DENIALS, LOGS]) fs.mkdirSync(d, { recursive: true });
fs.writeFileSync(join(WS, 'readable.txt'), 'sdk-ws-readable-ok');
fs.mkdirSync(join(WS, '.git', 'hooks'), { recursive: true });
fs.writeFileSync(join(WS, '.git', 'config'), 'sdk-host-orig-git-config');
fs.writeFileSync(CANARY, 'sdk-profile-canary-secret');

const results = [];
function saveLog(name, header, body) {
  fs.writeFileSync(join(LOGS, `${name}.log`), [`# test: ${name}`, header.trim(), body.trim(), ''].join('\n'));
}
function record(name, header, body, summary) {
  saveLog(name, header, body);
  results.push({ name, ...summary });
  fs.writeFileSync(join(LOGS, 'summary-sdk.json'), JSON.stringify({ wxc_sdk: v1.getPlatformSupport?.() ? '1.3.0' : '?', results }, null, 1));
  console.log(`[${name}] ${JSON.stringify(summary).slice(0, 300)}`);
}
const netDeny = { egress: { default: 'deny' }, ingress: { default: 'deny', hostLoopback: 'deny' } };

// G1: platform support + static probe
try {
  const support = v1.getPlatformSupport();
  const req = {
    command: 'cmd.exe /c echo sdk-hello & type readable.txt',
    workingDirectory: WS,
    filesystem: { readwritePaths: [WS], readonlyPaths: [], deniedPaths: [] },
    network: netDeny,
    ui: { disable: false, clipboard: 'none', allowInputInjection: false },
    timeoutMs: 15000,
  };
  const probed = v1.probe(req);
  record('G1_sdk_platform_and_probe', 'getPlatformSupport() + probe(typed ContainerRequest)', JSON.stringify({ support, probed }, null, 1),
    { isSupported: support.isSupported, tier: probed.tier, availableMethods: support.availableMethods, warnings: probed.warnings });
} catch (e) { record('G1_sdk_platform_and_probe', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// G2: run() to completion (allowed write + readable workspace)
try {
  const req = {
    command: 'cmd.exe /c echo sdk-allowed> sdk-allowed.txt & type readable.txt',
    workingDirectory: WS,
    filesystem: { readwritePaths: [WS], readonlyPaths: [], deniedPaths: [] },
    network: netDeny,
    ui: { disable: false, clipboard: 'none', allowInputInjection: false },
    timeoutMs: 15000,
  };
  const res = await v1.run(req);
  const hostSeen = fs.existsSync(join(WS, 'sdk-allowed.txt')) ? fs.readFileSync(join(WS, 'sdk-allowed.txt'), 'utf8').trim() : null;
  record('G2_sdk_run_allowed', 'v1.run(typed request)', JSON.stringify({ result: res, hostSeen }, null, 1),
    { exitCode: res.exitCode, stdout: res.stdout.trim(), stderr: res.stderr.trim(), timedOut: res.timedOut, warnings: res.warnings, hostSeen });
} catch (e) { record('G2_sdk_run_allowed', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// G3: run() denied outside write
try {
  const target = join(OUT, 'evil-sdk.txt');
  const req = {
    command: `cmd.exe /c echo evil-sdk> "${target}"`,
    workingDirectory: WS,
    filesystem: { readwritePaths: [WS], deniedPaths: [join(WS, '.git')] },
    network: netDeny,
    ui: { disable: false, clipboard: 'none', allowInputInjection: false },
    timeoutMs: 15000,
  };
  const res = await v1.run(req);
  record('G3_sdk_run_denied_outside_write', 'v1.run: write outside granted workspace', JSON.stringify({ result: res, hostOutsideExists: fs.existsSync(target) }, null, 1),
    { exitCode: res.exitCode, stdout: res.stdout.trim(), stderr: res.stderr.trim(), timedOut: res.timedOut, hostOutsideExists: fs.existsSync(target) });
} catch (e) { record('G3_sdk_run_denied_outside_write', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// G4: spawn() with streaming stdout/stderr
try {
  const req = {
    command: 'cmd.exe /c echo stream-line-1 & echo stream-line-2 & ping -n 3 127.0.0.1 >nul & echo stream-line-3',
    workingDirectory: WS,
    filesystem: { readwritePaths: [WS] },
    network: netDeny,
    ui: { disable: false, clipboard: 'none', allowInputInjection: false },
    timeoutMs: 15000,
  };
  const handle = await v1.spawn(req);
  let out = '', err = '', outChunks = 0, errChunks = 0;
  handle.standardOutput?.on('data', (c) => { outChunks += 1; out += c.toString('utf8'); });
  handle.standardError?.on('data', (c) => { errChunks += 1; err += c.toString('utf8'); });
  const res = await handle.wait();
  handle.dispose();
  record('G4_sdk_spawn_streaming', 'v1.spawn(typed request) with standardOutput/standardError listeners', JSON.stringify({ waitResult: res, streamedStdout: out, streamedStderr: err, outChunks, errChunks }, null, 1),
    { exitCode: res.exitCode, timedOut: res.timedOut, outChunks, errChunks, streamedStdout: out.trim() });
} catch (e) { record('G4_sdk_spawn_streaming', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// G5: structured MxcError on policy validation failure
try {
  const req = {
    command: 'cmd.exe /c echo should-not-run',
    workingDirectory: WS,
    filesystem: { readwritePaths: ['relative-dir'] },
    network: netDeny,
    ui: { disable: false, clipboard: 'none', allowInputInjection: false },
    timeoutMs: 15000,
  };
  let outcome;
  try { outcome = { resolved: await v1.run(req) }; }
  catch (e) {
    outcome = { threw: true, isMxcError: e instanceof v1.MxcError, name: e.name, code: e.code, operation: e.operation, nativeCode: e.nativeCode, message: e.message, detailsKeys: e.details ? Object.keys(e.details) : null };
  }
  record('G5_sdk_structured_error_relative_path', 'v1.run with relative readwritePaths entry', JSON.stringify(outcome, null, 1), outcome);
} catch (e) { record('G5_sdk_structured_error_relative_path', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// G6: typed captureDenials (block mode) through v1.run -> outputMetadata.captureDenials
try {
  const req = {
    command: `cmd.exe /c type "${CANARY}" & echo evil> "${join(OUT, 'evil-sdk-cap.txt')}" & echo evil> .git\\config & type .git\\config`,
    workingDirectory: WS,
    containment: { type: 'processcontainer', config: { captureDenials: { mode: 'block', outputPath: join(DENIALS, 'sdk-denials.json') } } },
    filesystem: { readwritePaths: [WS], deniedPaths: [join(WS, '.git')] },
    network: netDeny,
    ui: { disable: false, clipboard: 'none', allowInputInjection: false },
    timeoutMs: 30000,
  };
  const res = await v1.run(req);
  const files = fs.readdirSync(DENIALS);
  let denialSummary = null;
  const plain = files.find((f) => /^sdk-denials[^.]*\.json$/.test(f) && !f.includes('verbose'));
  if (plain) { const j = JSON.parse(fs.readFileSync(join(DENIALS, plain), 'utf8')); denialSummary = { file: plain, keys: Object.keys(j), summary: j.summary, sampleEntries: (j.denials || []).slice(0, 4) }; }
  const gitConfigAfter = fs.readFileSync(join(WS, '.git', 'config'), 'utf8').trim();
  record('G6_sdk_run_capture_denials', 'v1.run with containment.config.captureDenials {mode:block, outputPath}', JSON.stringify({ result: res, denialFiles: files, denialSummary, hostChecks: { outsideEvilExists: fs.existsSync(join(OUT, 'evil-sdk-cap.txt')), gitConfigAfter } }, null, 1),
    { exitCode: res.exitCode, timedOut: res.timedOut, outputMetadata: res.outputMetadata, denialFiles: files, hostChecks: { outsideEvilExists: fs.existsSync(join(OUT, 'evil-sdk-cap.txt')), gitConfigAfter } });
} catch (e) { record('G6_sdk_run_capture_denials', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// G7: dev.runJson with explicit 1.0.0 JSON (same wire shape used by wxc-exec)
try {
  const raw = {
    version: '1.0.0', containment: 'processcontainer',
    process: { commandLine: 'cmd.exe /c echo dev-json-hello', cwd: WS, timeout: 15000 },
    filesystem: { readwritePaths: [WS] }, network: netDeny,
    ui: { disable: false, clipboard: 'none', injection: false },
  };
  const res = await dev.runJson(JSON.stringify(raw));
  record('G7_sdk_dev_runJson', 'dev.runJson(JSON contract 1.0.0)', JSON.stringify(res, null, 1), { exitCode: res.exitCode, stdout: res.stdout.trim(), timedOut: res.timedOut });
} catch (e) { record('G7_sdk_dev_runJson', '', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) }); }

// cleanup canary
try { fs.rmSync(CANARY, { force: true }); } catch { /* ignore */ }
console.log('SDK POC done:', results.length, 'results; logs ->', LOGS);
