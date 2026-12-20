// MXC Node SDK v1.3.0 ProcessContainer PTY POC (task-2 / mxc-poc) -- S3 evidence.
// Run: node spike/mxc/poc/pty_poc.mjs
// The Node SDK's ProcessContainer PTY path is an executor-backed workaround: it starts
// wxc-exec.exe under node-pty/ConPTY and passes the request via MXC_CONFIG_BASE64.
import { fileURLToPath, pathToFileURL } from 'node:url';
import { dirname, join, resolve } from 'node:path';
import fs from 'node:fs';
import { execFileSync, spawnSync } from 'node:child_process';

const HERE = dirname(fileURLToPath(import.meta.url));
const WORKTREE = resolve(HERE, '..', '..', '..');
const SCRATCH = join(WORKTREE, '.scratch', 'poc-pty');
const WS = join(SCRATCH, 'ws');
const LOGS = join(HERE, 'logs');
const sdkBase = process.env.MXC_NODE_SDK_BASE
  || pathToFileURL(join(WORKTREE, '.scratch', 'mxc-node', 'node_modules', '@microsoft', 'mxc-sdk', 'dist') + '/').href;
const dev = await import(sdkBase + 'v1/dev/index.js');

fs.rmSync(SCRATCH, { recursive: true, force: true });
for (const d of [WS, LOGS]) fs.mkdirSync(d, { recursive: true });
fs.writeFileSync(join(WS, 'readable.txt'), 'pty-ws-readable-ok');

const netDeny = { egress: { default: 'deny' }, ingress: { default: 'deny', hostLoopback: 'deny' } };
const results = [];
function record(name, body, summary) {
  fs.writeFileSync(join(LOGS, `${name}.log`), [`# test: ${name}`, body.trim(), ''].join('\n'));
  results.push({ name, ...summary });
  fs.writeFileSync(join(LOGS, 'summary-pty.json'), JSON.stringify({ results }, null, 1));
  console.log(`[${name}] ${JSON.stringify(summary).slice(0, 500)}`);
}
function procSnapshot() {
  const ps = "Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('wxc-exec.exe','OpenConsole.exe','conhost.exe','node.exe') } | Select-Object ProcessId,ParentProcessId,Name,CommandLine | ConvertTo-Json -Depth 3 -Compress";
  try {
    return execFileSync('powershell.exe', ['-NoProfile', '-Command', ps], { encoding: 'utf8', timeout: 20000 }).trim();
  } catch (e) { return 'snapshot-failed ' + String(e); }
}

// H1: interactive ConPTY session: send commands, read raw bytes, resize, exit cleanly.
try {
  const req = {
    version: '1.0.0', containment: 'processcontainer',
    process: { commandLine: 'cmd.exe', cwd: WS, timeout: 30000 },
    filesystem: { readwritePaths: [WS] }, network: netDeny,
    ui: { disable: false, clipboard: 'none', injection: false },
  };
  const started = Date.now();
  const terminal = await dev.spawnWithPtyJson(JSON.stringify(req), { size: { rows: 24, columns: 100 } });
  const chunks = [];
  let escBytes = 0, chunkIsBuffer = 0;
  terminal.output.on('data', (c) => {
    const b = Buffer.isBuffer(c) ? c : Buffer.from(c);
    chunkIsBuffer += Buffer.isBuffer(c) ? 1 : 0;
    for (const byte of b) if (byte === 0x1b) escBytes += 1;
    chunks.push(b);
  });
  const sent = [];
  const send = (s) => { sent.push(s); terminal.input.write(s); };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  await sleep(700);
  send('echo pty-hello-%RANDOM%\r\n');
  await sleep(400);
  send('cd\r\n');
  await sleep(400);
  send('powershell -NoProfile -Command "Write-Host -ForegroundColor Red COLORED-TEXT"\r\n');
  await sleep(1400);
  send('echo RAWBYTES-ESC-[31m-CHECK\r\n');
  await sleep(500);
  let resized = 'not-attempted';
  try { terminal.resize({ rows: 30, columns: 120 }); resized = 'ok'; } catch (e) { resized = 'ERR ' + String(e); }
  await sleep(400);
  const snapshot = procSnapshot();
  send('exit\r\n');
  let res;
  let waitErr = null;
  try { res = await terminal.wait(); } catch (e) { waitErr = String(e); }
  const elapsedMs = Date.now() - started;
  try { terminal.dispose(); } catch { /* ignore */ }
  const raw = Buffer.concat(chunks);
  const text = raw.toString('utf8');
  const body = [
    `# spawnWithPtyJson process.commandLine=cmd.exe ui.disable=false`,
    `# result: ${JSON.stringify(res)}`,
    `# waitErr: ${waitErr}`,
    `# elapsedMs: ${elapsedMs}`,
    `# rawBytes: ${raw.length}; dataChunks: ${chunks.length}; chunksThatAreBuffer: ${chunkIsBuffer}; ESC(0x1b) bytes: ${escBytes}`,
    `# contains 'pty-hello': ${text.includes('pty-hello')}; contains 'COLORED-TEXT': ${text.includes('COLORED-TEXT')}; contains 'RAWBYTES-ESC': ${text.includes('RAWBYTES-ESC')}`,
    `# contains CSI cursor sequence '\\x1b[': ${text.includes('\x1b[')}`,
    `# resize({rows:30,columns:120}): ${resized}`,
    `# input sent (escaped): ${JSON.stringify(sent)}`,
    `# --- raw terminal output, JSON-escaped, first 2500 chars ---`,
    JSON.stringify(text.slice(0, 2500)),
    `# --- raw hex first 160 bytes ---`,
    raw.subarray(0, 160).toString('hex'),
    `# --- process snapshot while PTY session alive (Win32_Process) ---`,
    snapshot,
  ].join('\n');
  record('H1_pty_interactive_conpty', body, {
    exitCode: res?.exitCode, timedOut: res?.timedOut, rawBytes: raw.length, chunks: chunks.length, escBytes,
    hasPtyHello: text.includes('pty-hello'), hasColored: text.includes('COLORED-TEXT'), hasCsi: text.includes('\x1b['), resize: resized, elapsedMs,
  });
} catch (e) {
  record('H1_pty_interactive_conpty', JSON.stringify({ error: String(e), stack: e?.stack }, null, 1), { error: String(e) });
}

// H2: executor timeout semantics on the PTY route (docs: wait().timedOut stays false).
try {
  const req = {
    version: '1.0.0', containment: 'processcontainer',
    process: { commandLine: 'powershell.exe -NoProfile -Command "Start-Sleep -Seconds 20"', cwd: WS, timeout: 1500 },
    filesystem: { readwritePaths: [WS] }, network: netDeny,
    ui: { disable: false, clipboard: 'none', injection: false },
  };
  const started = Date.now();
  const terminal = await dev.spawnWithPtyJson(JSON.stringify(req), { size: { rows: 24, columns: 100 } });
  let raw = '';
  terminal.output.on('data', (c) => { raw += Buffer.from(c).toString('utf8'); });
  const res = await terminal.wait();
  const elapsedMs = Date.now() - started;
  try { terminal.dispose(); } catch { /* ignore */ }
  record('H2_pty_timeout_semantics', [
    '# spawnWithPtyJson process.commandLine=powershell Start-Sleep 20, process.timeout=1500',
    JSON.stringify({ waitResult: res, elapsedMs, outputTail: raw.slice(-400) }, null, 1),
  ].join('\n'),
    { exitCode: res?.exitCode, timedOut: res?.timedOut, elapsedMs, outputTail: raw.slice(-200) });
} catch (e) {
  record('H2_pty_timeout_semantics', JSON.stringify({ error: String(e) }, null, 1), { error: String(e) });
}
console.log('PTY POC done:', results.length, 'results');
// node-pty keeps its ConPTY worker handles open after dispose(); exit explicitly so the
// POC driver terminates. Any surviving process was already checked via shell manually.
process.exit(0);
