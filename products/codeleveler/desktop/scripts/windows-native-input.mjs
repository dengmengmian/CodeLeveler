// R6-B Windows native input acceptance.
//
// Everything here uses the real Windows desktop: the system clipboard (CF_DIB
// from Paint/Snipping Tool), a real Explorer OLE drag, and Microsoft Pinyin
// driven through SendInput. The app is the real Desktop with the real Runtime;
// the provider is a local OpenAI-compatible fixture so the test can inspect the
// exact image bytes and text the model received.
//
// Inputs:
//   LEVELER_BINARY          source-build Runtime (source mode)
//   LEVELER_DESKTOP_EXE     installed CodeLeveler.exe (installed mode)
//   LEVELER_HOME            optional isolated home (must contain real config)
//   LEVELER_ACCEPTANCE_OUTPUT  evidence directory
import { _electron as electron } from 'playwright';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { deflateSync } from 'node:zlib';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const output = process.env.LEVELER_ACCEPTANCE_OUTPUT ?? path.join(root, '../../../test-output/desktop-native');
await mkdir(output, { recursive: true });
const installed = !!process.env.LEVELER_DESKTOP_EXE;
const leveler = installed ? undefined : (process.env.LEVELER_BINARY ?? path.resolve(root, process.platform === 'win32' ? '../../../target/debug/leveler.exe' : '../../../target/debug/leveler'));
const scratch = process.env.LEVELER_NATIVE_ROOT ?? path.join(os.tmpdir(), 'leveler-native-input');
const home = process.env.LEVELER_HOME ?? path.join(scratch, 'home');
const workspace = path.join(scratch, 'workspace');
const profile = path.join(scratch, 'profile');
await mkdir(home, { recursive: true });
await mkdir(workspace, { recursive: true });
await mkdir(profile, { recursive: true });

const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const evidence = {
  scope: 'real Windows clipboard (CF_DIB), Explorer OLE drag, Microsoft Pinyin; real Desktop + Runtime; local OpenAI-compatible vision fixture',
  installed,
  executable: installed ? path.resolve(process.env.LEVELER_DESKTOP_EXE) : null,
  steps: {},
  screenshots: [],
};
let app;
let page;
let server;
const pageErrors = [];
const requests = [];
const consoleLines = [];

// ── fixtures ──────────────────────────────────────────────────────────────
const CRC = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
const crc32 = buffer => { let c = 0xffffffff; for (const byte of buffer) c = CRC[(c ^ byte) & 0xff] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
const chunk = (type, data) => { const length = Buffer.alloc(4); length.writeUInt32BE(data.length); const body = Buffer.concat([Buffer.from(type, 'ascii'), data]); const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(body)); return Buffer.concat([length, body, crc]); };
function png(width, height, [r, g, b]) {
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(width, 0); ihdr.writeUInt32BE(height, 4); ihdr[8] = 8; ihdr[9] = 6;
  const rows = [];
  for (let y = 0; y < height; y += 1) { const row = Buffer.alloc(1 + width * 4); for (let x = 0; x < width; x += 1) { row[1 + x * 4] = r; row[2 + x * 4] = g; row[3 + x * 4] = b; row[4 + x * 4] = 255; } rows.push(row); }
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', deflateSync(Buffer.concat(rows))), chunk('IEND', Buffer.alloc(0))]);
}
// A >20 MiB PNG that is still a real image: level 0 keeps the IDAT near raw.
function oversizedPng(width, height) {
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(width, 0); ihdr.writeUInt32BE(height, 4); ihdr[8] = 8; ihdr[9] = 6;
  const row = Buffer.alloc(1 + width * 4);
  for (let x = 0; x < width; x += 1) { row[1 + x * 4] = x & 0xff; row[2 + x * 4] = (x * 7) & 0xff; row[3 + x * 4] = 200; row[4 + x * 4] = 255; }
  const rows = Buffer.concat(Array.from({ length: height }, () => row));
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk('IHDR', ihdr), chunk('IDAT', deflateSync(rows, { level: 0 })), chunk('IEND', Buffer.alloc(0))]);
}

const fixtureRoot = path.join(scratch, '拖放 测试');
const dirs = {
  single: path.join(fixtureRoot, 'single'),
  multi: path.join(fixtureRoot, 'multi'),
  mixed: path.join(fixtureRoot, 'mixed'),
  bad: path.join(fixtureRoot, 'bad'),
};
for (const dir of Object.values(dirs)) await mkdir(dir, { recursive: true });
const files = {
  red: path.join(dirs.single, '红色 图片.png'),
  green: path.join(dirs.single, '绿色 图片.png'),
  multiRed: path.join(dirs.multi, '红色 图片.png'),
  multiBlue: path.join(dirs.multi, '蓝色 图片.png'),
  text: path.join(dirs.mixed, '说明 文本.txt'),
  folder: path.join(dirs.mixed, '子目录'),
  corrupt: path.join(dirs.bad, '坏图.png'),
  oversized: path.join(dirs.bad, '超大 图片.png'),
  cross: path.join(scratch, 'cross 盘', '跨盘 图片.png'),
};
await mkdir(dirs.mixed + '/子目录', { recursive: true });
await mkdir(path.dirname(files.cross), { recursive: true });
await writeFile(files.red, png(64, 48, [220, 30, 30]));
await writeFile(files.green, png(60, 40, [30, 200, 60]));
await writeFile(files.multiRed, png(40, 30, [220, 30, 30]));
await writeFile(files.multiBlue, png(30, 40, [30, 30, 220]));
await writeFile(files.text, 'not an image');
await writeFile(files.corrupt, 'this is not a PNG');
await writeFile(files.oversized, oversizedPng(2400, 2400));
await writeFile(files.cross, png(21, 22, [200, 120, 30]));

server = createServer(async (request, response) => {
  let raw = '';
  for await (const part of request) raw += part;
  let body = {};
  try { body = JSON.parse(raw || '{}'); } catch { body = {}; }
  const lastUser = [...(body.messages ?? [])].reverse().find(message => message.role === 'user');
  const parts = Array.isArray(lastUser?.content) ? lastUser.content : [];
  const images = parts.filter(part => part.type === 'image_url').map(part => part.image_url?.url ?? '');
  const text = typeof lastUser?.content === 'string' ? lastUser.content : parts.filter(part => part.type === 'text').map(part => part.text).join('\n');
  requests.push({ text, images, parts: parts.map(part => part.type), roles: (body.messages ?? []).map(message => message.role) });
  const answer = /IME_OK_REQUEST/.test(text) ? 'IME_OK' : text.includes('SEED') ? 'SEED_OK' : text.includes('没有标记') ? 'NO' : 'TURN_OK';
  response.writeHead(200, { 'content-type': 'text/event-stream' });
  const send = (delta, finish) => JSON.stringify({ id: 'native', object: 'chat.completion.chunk', created: 1, model: 'm', choices: [{ index: 0, delta, finish_reason: finish }] });
  response.write(`data: ${send({ content: answer }, null)}\n\ndata: ${send({}, 'stop')}\n\ndata: [DONE]\n\n`);
  response.end();
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
if (!process.env.LEVELER_HOME) {
  await writeFile(path.join(home, 'config.toml'), `default_model="fixture/m"\n[providers.fixture]\nprotocol="openai_chat"\nbase_url="http://127.0.0.1:${server.address().port}"\napi_key="test-only"\n[models.m]\nprovider="fixture"\nmodel_id="m"\ncontext_window=131072\nvision=true\n`, { mode: 0o600 });
}

// ── Windows host driver ───────────────────────────────────────────────────
const PS_PRE = `[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type @'
using System; using System.Runtime.InteropServices;
public class D { [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c); }
'@; [void][D]::SetProcessDpiAwarenessContext([IntPtr](-4));`;
const WIN = `Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public class W {
 [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L,T,R,B; }
 [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X,Y; }
 [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
 [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint f);
 [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
 [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
 [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x,int y,int cx,int cy,uint f);
 [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
 [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string n);
 [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int c);
 [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
 [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
 [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
 [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
 [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
 [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
 [DllImport("user32.dll")] public static extern void mouse_event(uint f,uint x,uint y,uint d,UIntPtr e);
 [DllImport("user32.dll")] public static extern void keybd_event(byte vk,byte sc,uint f,UIntPtr e);
 [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
 [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
}
'@;`;
const ps = script => execFileSync('powershell.exe', ['-NoProfile', '-STA', '-Command', `${PS_PRE} ${WIN} ${script}`], { encoding: 'utf8', windowsHide: true, maxBuffer: 32 * 1024 * 1024 }).trim();
const psRaw = script => execFileSync('powershell.exe', ['-NoProfile', '-STA', '-Command', `${PS_PRE} ${script}`], { encoding: 'utf8', windowsHide: true, maxBuffer: 32 * 1024 * 1024 }).trim();

const KEY = {
  enter: [0x0D, 0x1C], esc: [0x1B, 0x01], space: [0x20, 0x39], shift: [0x10, 0x2A], ctrl: [0x11, 0x1D],
  a: [0x41, 0x1E], b: [0x42, 0x30], c: [0x43, 0x2E], d: [0x44, 0x20], e: [0x45, 0x12], f: [0x46, 0x21],
  g: [0x47, 0x22], h: [0x48, 0x23], i: [0x49, 0x17], j: [0x4A, 0x24], k: [0x4B, 0x25], l: [0x4C, 0x26],
  m: [0x4D, 0x32], n: [0x4E, 0x31], o: [0x4F, 0x18], p: [0x50, 0x19], q: [0x51, 0x10], r: [0x52, 0x13],
  s: [0x53, 0x1F], t: [0x54, 0x14], u: [0x55, 0x16], v: [0x56, 0x2F], w: [0x57, 0x11], x: [0x58, 0x2D],
  y: [0x59, 0x15], z: [0x5A, 0x2C], backspace: [0x08, 0x0E], home: [0x24, 0x47], end: [0x23, 0x4F], win: [0x5B, 0x5B], f4: [0x73, 0x3E],
  left: [0x25, 0x4B], right: [0x27, 0x4D], slash: [0xBF, 0x35], tab: [0x09, 0x0F],
};
function osKeys(steps) {
  let script = '';
  for (const step of steps) {
    if (step.down) { const [vk, sc] = KEY[step.down]; script += ` [W]::keybd_event(${vk},${sc},0,[UIntPtr]::Zero);`; }
    if (step.up) { const [vk, sc] = KEY[step.up]; script += ` [W]::keybd_event(${vk},${sc},2,[UIntPtr]::Zero);`; }
    if (step.tap) { const [vk, sc] = KEY[step.tap]; script += ` [W]::keybd_event(${vk},${sc},0,[UIntPtr]::Zero); [W]::keybd_event(${vk},${sc},2,[UIntPtr]::Zero);`; }
    if (step.sleep) script += ` Start-Sleep -Milliseconds ${step.sleep};`;
  }
  return script;
}
async function typeAscii(text) {
  const steps = [];
  for (const character of text) {
    if (character === ' ') steps.push({ tap: 'space' });
    else if (character === '/') steps.push({ tap: 'slash' });
    else if (character === '\n') steps.push({ tap: 'enter' });
    else if (/[a-z]/.test(character)) steps.push({ tap: character });
    else throw new Error(`no OS key for ${JSON.stringify(character)}`);
    steps.push({ sleep: 90 });
  }
  await ps(osKeys(steps));
}
async function ctrlKey(key) { await ps(osKeys([{ down: 'ctrl' }, { tap: key }, { up: 'ctrl' }, { sleep: 150 }])); }
async function tapKey(key) { await ps(osKeys([{ tap: key }, { sleep: 200 }])); }

const foreground = () => ps(`$f=[W]::GetForegroundWindow(); $s=New-Object System.Text.StringBuilder 256; [void][W]::GetWindowTextW($f,$s,256); $c=New-Object System.Text.StringBuilder 256; [void][W]::GetClassName($f,$c,256); $f.ToString() + "|" + $s.ToString() + "|" + $c.ToString()`);
async function minimizeForeground() {
  return ps(`$h=[W]::GetForegroundWindow(); $wasIconic=[W]::IsIconic($h); if(-not $wasIconic){[void][W]::ShowWindow($h,6)}; $h.ToString() + "|" + $wasIconic`);
}
async function restoreWindow(handle) { await ps(`[void][W]::ShowWindow([IntPtr]${handle},9)`); }
async function placeWindow(handle, x, y, width, height, topmost = true) {
  await ps(`[void][W]::ShowWindow([IntPtr]${handle},9); Start-Sleep -Milliseconds 200; [void][W]::SetWindowPos([IntPtr]${handle},[IntPtr]${topmost ? '-1' : '0'},${x},${y},${width},${height},0x0040); Start-Sleep -Milliseconds 200;`);
}
async function placeApp(px, py, width, height) {
  // Resize through Electron, not SetWindowPos: Chromium keeps a native child
  // window at the old size if the host frame is moved externally, which would
  // make invisible pixels elsewhere on the desktop swallow the mouse.
  const scale = await app.evaluate(({ screen }) => screen.getPrimaryDisplay().scaleFactor);
  const bounds = { x: Math.round(px / scale), y: Math.round(py / scale), width: Math.round(width / scale), height: Math.round(height / scale) };
  await app.evaluate(({ BrowserWindow }, value) => BrowserWindow.getAllWindows()[0].setBounds(value), bounds);
  await delay(600);
  await ps(`[void][W]::SetWindowPos([IntPtr]${await appWindowHandle()},[IntPtr](-1),0,0,0,0,0x0043);`);
  await delay(300);
}
async function appContentBounds() {
  const { bounds, scale } = await app.evaluate(({ BrowserWindow, screen }) => ({ bounds: BrowserWindow.getAllWindows()[0].getContentBounds(), scale: screen.getPrimaryDisplay().scaleFactor }));
  return { x: Math.round(bounds.x * scale), y: Math.round(bounds.y * scale), width: Math.round(bounds.width * scale), height: Math.round(bounds.height * scale) };
}
async function appWindowHandle() { return app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].getNativeWindowHandle().readBigUInt64LE(0).toString()); }
async function activateWindow(handle, clickX, clickY, titleNeedle, { leaveApp = false } = {}) {
  for (let attempt = 0; attempt < 8; attempt += 1) {
    // An unrelated maximized terminal can own the foreground (and sit above a
    // non-topmost Explorer). Minimize only that window, remember it, and
    // restore it after the run. The test must not fight the user's desktop.
    const currentForeground = await foreground();
    const foregroundHandle = currentForeground.split('|')[0];
    if (foregroundHandle && foregroundHandle !== `${handle}` && foregroundHandle !== `${appHwnd}`) {
      const minimized = await ps(`$h=[IntPtr]${foregroundHandle}; $was=[W]::IsIconic($h); if(-not $was){[void][W]::ShowWindow($h,6)}; $was.ToString()`);
      if (minimized === 'False') minimizedExtras.add(foregroundHandle);
    }
    await ps(`[void][W]::ShowWindow([IntPtr]${handle},9); Start-Sleep -Milliseconds 300; [void][W]::SetWindowPos([IntPtr]${handle},[IntPtr](-1),0,0,0,0,0x0043); Start-Sleep -Milliseconds 300;
      $fg=[W]::GetForegroundWindow(); if($fg -ne [IntPtr]${handle}){ [W]::keybd_event(18,56,0,[UIntPtr]::Zero); [W]::keybd_event(18,56,2,[UIntPtr]::Zero); Start-Sleep -Milliseconds 150; $tp=0; [void][W]::GetWindowThreadProcessId([IntPtr]${handle},[ref]$tp); $ft=[W]::GetWindowThreadProcessId($fg,[ref]$tp); $my=[W]::GetCurrentThreadId(); [void][W]::AttachThreadInput($my,$ft,$true); [void][W]::SetForegroundWindow([IntPtr]${handle}); [void][W]::AttachThreadInput($my,$ft,$false) }
      Start-Sleep -Milliseconds 200; [void][W]::SetCursorPos(${clickX},${clickY}); Start-Sleep -Milliseconds 80; [W]::mouse_event(2,0,0,0,[UIntPtr]::Zero); [W]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 250;`);
    const current = await foreground();
    const appFocused = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].isFocused());
    if (leaveApp ? (!appFocused && current.includes('|CabinetWClass|')) : (current.startsWith(`${appHwnd}|`) || appFocused)) return current;
    if (current.startsWith(`${handle}|`) && (!titleNeedle || current.includes(titleNeedle))) return current;
  }
  await screenShot('native-activate-failure');
  const rect = await ps(`$r=New-Object W+RECT; [void][W]::GetWindowRect([IntPtr]${handle},[ref]$r); $p=New-Object W+POINT; $p.X=${clickX}; $p.Y=${clickY}; $w=[W]::WindowFromPoint($p); $c=New-Object System.Text.StringBuilder 256; [void][W]::GetClassName($w,$c,256); $t=New-Object System.Text.StringBuilder 256; [void][W]::GetWindowText($w,$t,256); $wp=0; [void][W]::GetWindowThreadProcessId($w,[ref]$wp); $pn=''; try{$pn=(Get-Process -Id $wp).ProcessName}catch{}; $root=[W]::GetAncestor($w,2); $rr=New-Object W+RECT; [void][W]::GetWindowRect($root,[ref]$rr); $rt=New-Object System.Text.StringBuilder 256; [void][W]::GetWindowText($root,$rt,256); $line1="$($r.L),$($r.T),$($r.R),$($r.B) iconic=$([W]::IsIconic([IntPtr]${handle}))"; $line2="atpoint=$w/$($c.ToString())/$($t.ToString())/pid=$wp/$pn root=$root/$($rr.L),$($rr.T),$($rr.R),$($rr.B)/$($rt.ToString())"; $line1 + ' ' + $line2`);
  const appBounds = await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].getBounds());
  throw new Error(`window ${handle} did not become foreground: ${await foreground()} appFocused=${await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].isFocused())} rect=${rect} appBounds=${JSON.stringify(appBounds)}`);
}
async function screenShot(name) {
  const file = path.join(output, `${name}.png`);
  await psRaw(`Add-Type @'
using System; using System.Runtime.InteropServices;
public class D2 { [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c); }
'@; [void][D2]::SetProcessDpiAwarenessContext([IntPtr](-4)); Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; $bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height; $g=[System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Location,[System.Drawing.Point]::Empty,$b.Size); $bmp.Save('${file.replaceAll("'", "''")}',[System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose();`);
  evidence.screenshots.push(file);
  return file;
}
async function pageShot(name) {
  const file = path.join(output, `${name}.png`);
  await page.screenshot({ path: file });
  evidence.screenshots.push(file);
  return file;
}
async function setClipboardImage(file) {
  // Paint/Snipping Tool put CF_DIB on the Windows clipboard; System.Drawing
  // writes exactly that native format, not an Electron ClipboardItem.
  await psRaw(`Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $i=[System.Drawing.Image]::FromFile('${file.replaceAll("'", "''")}'); [System.Windows.Forms.Clipboard]::SetImage($i); $i.Dispose();`);
}
async function setClipboardText(text) {
  await app.evaluate(async ({ clipboard }, value) => { await clipboard.writeText(value); }, text);
}
async function focusComposer() {
  const content = await appContentBounds();
  const scale = await app.evaluate(({ screen }) => screen.getPrimaryDisplay().scaleFactor);
  const box = await page.locator('#message').boundingBox();
  assert.ok(box, 'the composer textarea must be laid out');
  const clickX = Math.round(content.x + box.x * scale + 40);
  const clickY = Math.round(content.y + box.y * scale + 20);
  await activateWindow(appHwnd, clickX, clickY, 'CodeLeveler');
  await page.locator('#message').click();
  await page.waitForTimeout(150);
}
async function waitIdle() {
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled, null, { timeout: 60000 });
}
async function settleReply(marker, countBefore, timeout = 120000) {
  await page.waitForFunction(({ marker, countBefore }) => {
    const rows = [...document.querySelectorAll('.message.assistant .markdown')];
    return rows.length > countBefore && rows.some(row => row.textContent.includes(marker));
  }, { marker, countBefore }, { timeout });
  await waitIdle();
}
function imageDimensions(url) {
  assert.match(url, /^data:image\/png;base64,/, `runtime exposed a PNG: ${String(url).slice(0, 32)}`);
  const bytes = Buffer.from(url.slice(url.indexOf(',') + 1), 'base64');
  assert.equal(bytes.subarray(1, 4).toString('ascii'), 'PNG');
  return [bytes.readUInt32BE(16), bytes.readUInt32BE(20)];
}
// Memory capture is a separate model call whose prompt embeds the turn text;
// it is not the conversation request under test.
const turnRequest = marker => [...requests].reverse().find(item => !item.text.startsWith('session_id=') && item.text.includes(marker));
const userCount = () => page.locator('.message.user').count();
const assistantCount = () => page.locator('.message.assistant .markdown').count();

// ── Explorer driver ───────────────────────────────────────────────────────
// One Explorer window is opened once on the test desktop and navigated by its
// address bar. Opening a fresh window per folder raced on virtual desktops and
// left overlapping tab groups; a single stable HWND keeps the OLE drag source
// real without fighting the shell's window placement.
let explorerHandle = null;
async function closeTestExplorers() {
  try { psRaw(`Add-Type @'
using System; using System.Runtime.InteropServices;
public class C { [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h,uint m,IntPtr w,IntPtr l); }
'@; Add-Type -AssemblyName UIAutomationClient; Add-Type -AssemblyName UIAutomationTypes; $root=[System.Windows.Automation.AutomationElement]::RootElement; $kids=$root.FindAll([System.Windows.Automation.TreeScope]::Children,[System.Windows.Automation.Condition]::TrueCondition); foreach($k in $kids){ if($k.Current.ClassName -eq 'CabinetWClass' -and ($k.Current.Name -like '*drag 测试*' -or $k.Current.Name -like '*拖放 测试*' -or $k.Current.Name -like 'single*' -or $k.Current.Name -like 'multi*' -or $k.Current.Name -like 'mixed*' -or $k.Current.Name -like 'bad*' -or $k.Current.Name -like 'X:*' -or $k.Current.Name -like '*本地磁盘 (X:)*')){ [void][C]::PostMessage([IntPtr]$k.Current.NativeWindowHandle,0x0010,[IntPtr]::Zero,[IntPtr]::Zero) } }`); } catch { /* best effort */ }
  await delay(800);
}
function findExplorerWindows() {
  const raw = psRaw(`Add-Type -AssemblyName UIAutomationClient; Add-Type -AssemblyName UIAutomationTypes; $root=[System.Windows.Automation.AutomationElement]::RootElement; $kids=$root.FindAll([System.Windows.Automation.TreeScope]::Children,[System.Windows.Automation.Condition]::TrueCondition); $out=@(); foreach($k in $kids){ if($k.Current.ClassName -eq 'CabinetWClass'){ $out += [ordered]@{handle=$k.Current.NativeWindowHandle; name=$k.Current.Name; pid=$k.Current.ProcessId} } }; ConvertTo-Json -InputObject @($out) -Compress`);
  if (!raw) return [];
  const parsed = JSON.parse(raw);
  return Array.isArray(parsed) ? parsed : [parsed];
}
function explorerHasItems(handle) {
  return psRaw(`Add-Type -AssemblyName UIAutomationClient; Add-Type -AssemblyName UIAutomationTypes; $root=[System.Windows.Automation.AutomationElement]::RootElement; $kids=$root.FindAll([System.Windows.Automation.TreeScope]::Children,[System.Windows.Automation.Condition]::TrueCondition); $win=$null; foreach($k in $kids){ if([int64]$k.Current.NativeWindowHandle -eq [int64]${handle}){$win=$k} }; if(-not $win){'0'; exit}; $items=$win.FindAll([System.Windows.Automation.TreeScope]::Descendants,(New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty,[System.Windows.Automation.ControlType]::ListItem))); $items.Count`);
}
function explorerItem(handle, displayName) {
  const raw = psRaw(`Add-Type -AssemblyName UIAutomationClient; Add-Type -AssemblyName UIAutomationTypes; $root=[System.Windows.Automation.AutomationElement]::RootElement; $kids=$root.FindAll([System.Windows.Automation.TreeScope]::Children,[System.Windows.Automation.Condition]::TrueCondition); $win=$null; foreach($k in $kids){ if([int64]$k.Current.NativeWindowHandle -eq [int64]${handle}){$win=$k} }; if(-not $win){exit 2}; $all=$win.FindAll([System.Windows.Automation.TreeScope]::Descendants,[System.Windows.Automation.Condition]::TrueCondition); foreach($e in $all){ if($e.Current.Name -eq '${displayName.replaceAll("'", "''")}' -or $e.Current.Name -like '${displayName.replaceAll("'", "''")}.*'){ [ordered]@{l=[int]$e.Current.BoundingRectangle.Left; t=[int]$e.Current.BoundingRectangle.Top; w=[int]$e.Current.BoundingRectangle.Width; h=[int]$e.Current.BoundingRectangle.Height} | ConvertTo-Json -Compress; break } }`);
  if (!raw) throw new Error(`Explorer item ${displayName} not found`);
  return JSON.parse(raw);
}
async function waitExplorerItem(displayName) {
  let lastError = null;
  for (let attempt = 0; attempt < 40; attempt += 1) {
    if (explorerHandle) {
      try { return explorerItem(explorerHandle, displayName); } catch (error) { lastError = error; }
    }
    await delay(250);
  }
  await screenShot('native-explorer-missing');
  throw new Error(`${lastError?.message}; windows=${JSON.stringify(findExplorerWindows())}`);
}
async function openExplorerWindow(folder) {
  await closeTestExplorers();
  const trimmed = folder.replace(/[\/]+$/, '');
  const name = path.basename(trimmed) || trimmed;
  execFileSync('powershell.exe', ['-NoProfile', '-STA', '-Command',
    `Add-Type -AssemblyName System.Windows.Forms; Start-Process explorer.exe -ArgumentList '/separate,\"${folder.replaceAll("'", "''")}\"'`], { encoding: 'utf8', windowsHide: true });
  for (let attempt = 0; attempt < 60; attempt += 1) {
    const windows = findExplorerWindows();
    const candidate = windows.find(item => item.name.includes(name)) ?? windows.find(item => item.name.includes('文件资源管理器')) ?? windows[0];
    if (candidate?.handle) {
      await placeWindow(candidate.handle, 1150, 40, 760, 900);
      const count = Number(explorerHasItems(candidate.handle));
      if (count > 0 && await explorerWindowUsable(candidate.handle)) { explorerHandle = candidate.handle; return; }
    }
    await delay(300);
  }
  throw new Error(`Explorer window for ${folder} did not become usable: ${JSON.stringify(findExplorerWindows())}`);
}
async function explorerWindowUsable(handle) {
  const value = await ps(`$r=New-Object W+RECT; [void][W]::GetWindowRect([IntPtr]${handle},[ref]$r); "$([W]::IsWindow([IntPtr]${handle}))|$([W]::IsWindowVisible([IntPtr]${handle}))|$([W]::IsIconic([IntPtr]${handle}))|$($r.R-$r.L)"`);
  const [exists, visible, iconic, width] = value.split('|');
  return exists === 'True' && visible === 'True' && Number(width) > 0;
}
async function navigateExplorer(folder) {
  // A fresh /separate window per folder avoids tab reuse and keeps the OLE
  // source on the test desktop. The previous test window is no longer needed.
  await openExplorerWindow(folder);
}
async function explorerSelect(itemName, { all = false } = {}) {
  const item = await waitExplorerItem(itemName);
  await activateWindow(explorerHandle, Math.round(item.l + item.w / 2), Math.round(item.t + item.h / 2), null, { leaveApp: true });
  if (all) await ctrlKey('a');
  await delay(250);
}
async function dragExplorerItem(itemName, target, { all = false, cancel = false, name } = {}) {
  const item = await waitExplorerItem(itemName);
  await activateWindow(explorerHandle, Math.round(item.l + item.w / 2), Math.round(item.t + item.h / 2), null, { leaveApp: true });
  if (all) await ctrlKey('a');
  const sx = Math.round(item.l + item.w / 2); const sy = Math.round(item.t + item.h / 2);
  await ps(`[void][W]::SetCursorPos(${sx},${sy}); Start-Sleep -Milliseconds 150; [W]::mouse_event(2,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 150;`);
  for (let index = 1; index <= 28; index += 1) {
    const x = Math.round(sx + (target.x - sx) * index / 28);
    const y = Math.round(sy + (target.y - sy) * index / 28);
    await ps(`[void][W]::SetCursorPos(${x},${y}); Start-Sleep -Milliseconds 35;`);
  }
  await delay(300);
  if (name) await screenShot(name);
  if (cancel) { await tapKey('esc'); await delay(200); }
  await ps(`[W]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 300;`);
  await delay(500);
}
async function composerTarget() {
  const content = await appContentBounds();
  const scale = await app.evaluate(({ screen }) => screen.getPrimaryDisplay().scaleFactor);
  const box = await page.locator('#composer-card').boundingBox();
  assert.ok(box, 'the composer card must be laid out');
  return { x: Math.round(content.x + (box.x + box.width * 0.25) * scale), y: Math.round(content.y + (box.y + box.height / 2) * scale) };
}
async function chipCount() { return page.locator('.attachment-chip').count(); }
async function waitChips(count, timeout = 20000) {
  await page.waitForFunction(value => document.querySelectorAll('.attachment-chip').length === value, count, { timeout });
  await page.waitForFunction(() => [...document.querySelectorAll('.attachment-chip')].every(chip => chip.dataset.attachmentStatus === 'ready'), null, { timeout: 30000 });
}
async function removeChips() {
  for (let count = await chipCount(); count > 0; count = await chipCount()) {
    await page.locator('.attachment-chip .attachment-remove').first().click();
    await page.waitForFunction(value => document.querySelectorAll('.attachment-chip').length < value, count);
  }
}
const composerError = () => page.locator('#composer-error').innerText().catch(() => '');
async function sendText(text) {
  await waitIdle();
  const before = await assistantCount();
  await page.locator('#message').fill(text);
  await page.locator('#send').click();
  return before;
}
async function launch() {
  const env = { ...process.env, LEVELER_HOME: home, LEVELER_DAEMON_IDLE_TIMEOUT_SECS: '45' };
  delete env.LEVELER_CONFIG_DIR;
  if (!installed) env.LEVELER_BINARY = leveler;
  const options = { env, timeout: 60000 };
  if (installed) {
    options.executablePath = path.resolve(process.env.LEVELER_DESKTOP_EXE);
    options.args = [`--user-data-dir=${profile}`];
  } else {
    options.args = [root];
  }
  app = await electron.launch(options);
  page = await app.firstWindow();
  page.setDefaultTimeout(60000);
  page.on('pageerror', error => pageErrors.push(error.message));
  page.on('console', message => consoleLines.push(message.text()));
  await page.waitForFunction(() => window.desktop && document.querySelector('#new-session') && document.querySelector('#brand-version')?.textContent.startsWith('v'));
  await page.waitForFunction(async () => (await window.desktop.connectionStatus()).state === 'connected', null, { timeout: 60000 });
  await page.waitForFunction(() => !document.querySelector('#model-picker')?.disabled, null, { timeout: 60000 });
}
let appHwnd;
let desktopCreated = false;
let minimizedForeground = null;
const minimizedExtras = new Set();
let paintPid = null;
let substDrive = null;

try {
  minimizedForeground = await minimizeForeground();
  await launch();
  appHwnd = await appWindowHandle();
  evidence.app = {
    installed,
    version: (await page.locator('#brand-version').innerText()).trim(),
    app_version: await app.evaluate(({ app: electronApp }) => electronApp.getVersion()),
    runtime: null,
    executable: installed ? process.env.LEVELER_DESKTOP_EXE : null,
  };
  await page.evaluate(() => { const area = document.querySelector('#message'); window.__imeEvents = []; for (const type of ['compositionstart', 'compositionupdate', 'compositionend', 'keydown']) area.addEventListener(type, event => window.__imeEvents.push({ type, data: event.data, key: event.key, isComposing: event.isComposing, value: area.value })); });

  // Seed one real Runtime session (fixture model, no tools needed).
  await app.evaluate(({ dialog }, folder) => { dialog.showOpenDialog = async () => ({ canceled: false, filePaths: [folder] }); }, workspace);
  await page.locator('#add-workspace').click();
  await page.waitForFunction(name => (document.querySelector('#workspace-picker')?.textContent ?? '').includes(name), path.basename(workspace));
  const seedBefore = await assistantCount();
  await page.locator('#message').fill('SEED native input session');
  await page.locator('#send').click();
  await page.waitForFunction(() => document.querySelector('.session-row[aria-selected="true"]'));
  await settleReply('SEED_OK', seedBefore);
  evidence.app.runtime = await page.evaluate(() => window.desktop.runtimeInfo());
  await placeApp(0, 20, 1140, 900);
  evidence.steps.seed = { state: 'PASS', session: await page.locator('.session-row[aria-selected="true"]').getAttribute('data-session-id') };

  // ── A. native clipboard: CF_DIB (Paint/Snipping Tool payload) ────────────
  await focusComposer();
  await setClipboardImage(files.red);
  await ctrlKey('v');
  await waitChips(1);
  const clipChip = (await page.locator('.attachment-chip').first().innerText()).trim();
  assert.match(clipChip, /已上传/);
  await screenShot('native-01-clipboard-chip');
  let before = await sendText('CLIP_DIB 测试');
  await settleReply('TURN_OK', before);
  const clipRequest = turnRequest('CLIP_DIB');
  assert.equal(clipRequest.images.length, 1, 'the pasted CF_DIB image must reach the model');
  const clipDimensions = imageDimensions(clipRequest.images[0]);
  assert.deepEqual(clipDimensions, [64, 48]);
  evidence.steps.clipboard_cf_dib = { state: 'PASS', chip: clipChip, dimensions: clipDimensions, requests: requests.length };

  // ── B. Paint copy → native Ctrl+V ────────────────────────────────────────
  const paint = spawnSync('powershell.exe', ['-NoProfile', '-STA', '-Command',
    `$p=Start-Process mspaint.exe -ArgumentList '\"${files.green.replaceAll("'", "''")}\"' -PassThru; $p.Id`], { encoding: 'utf8', windowsHide: true });
  paintPid = Number(paint.stdout.trim());
  await delay(2500);
  const paintWindow = psRaw(`Add-Type @'
using System; using System.Runtime.InteropServices;
public class P { [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h,IntPtr a,int x,int y,int cx,int cy,uint f); [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f,uint x,uint y,uint d,UIntPtr e); [DllImport("user32.dll")] public static extern void keybd_event(byte vk,byte sc,uint f,UIntPtr e); [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r); [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L,T,R,B; } }
'@; $p=Get-Process -Id ${paintPid} -ErrorAction Stop; $h=$p.MainWindowHandle; [void][P]::SetWindowPos($h,[IntPtr](-1),320,60,900,700,0x0040); Start-Sleep -Milliseconds 400; $r=New-Object P+RECT; [void][P]::GetWindowRect($h,[ref]$r); [void][P]::SetForegroundWindow($h); [void][P]::SetCursorPos([int](($r.L+$r.R)/2),[int](($r.T+$r.B)/2)); [P]::mouse_event(2,0,0,0,[UIntPtr]::Zero); [P]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 300; [P]::keybd_event(17,29,0,[UIntPtr]::Zero); [P]::keybd_event(65,30,0,[UIntPtr]::Zero); [P]::keybd_event(65,30,2,[UIntPtr]::Zero); [P]::keybd_event(67,46,0,[UIntPtr]::Zero); [P]::keybd_event(67,46,2,[UIntPtr]::Zero); [P]::keybd_event(17,29,2,[UIntPtr]::Zero); Start-Sleep -Milliseconds 500; $h.ToString()`);
  assert.ok(paintWindow, 'Paint must expose a window');
  await focusComposer();
  await ctrlKey('v');
  await waitChips(1);
  const paintChip = (await page.locator('.attachment-chip').first().innerText()).trim();
  await screenShot('native-02-paint-copy');
  before = await sendText('CLIP_PAINT 测试');
  await settleReply('TURN_OK', before);
  const paintRequest = turnRequest('CLIP_PAINT');
  assert.equal(paintRequest.images.length, 1);
  assert.deepEqual(imageDimensions(paintRequest.images[0]), [60, 40]);
  evidence.steps.clipboard_paint = { state: 'PASS', chip: paintChip, dimensions: [60, 40] };
  if (paintPid) { try { process.kill(paintPid); } catch { /* closed */ } paintPid = null; await delay(1200); }

  // ── C. Explorer file copy → Ctrl+V (CF_HDROP becomes a renderer File) ────
  await navigateExplorer(dirs.single);
  await explorerSelect('红色 图片');
  await ctrlKey('c');
  await focusComposer();
  await ctrlKey('v');
  await waitChips(1);
  const fileChip = (await page.locator('.attachment-chip').first().innerText()).trim();
  assert.match(fileChip, /红色 图片/);
  await screenShot('native-03-file-paste');
  evidence.steps.clipboard_file = { state: 'PASS', chip: fileChip };
  await removeChips();

  // ── D. Real Explorer OLE drag: single image ──────────────────────────────
  await navigateExplorer(dirs.single);
  let target = await composerTarget();
  await dragExplorerItem('绿色 图片', target, { name: 'native-04-drag-hover' });
  await waitChips(1);
  assert.match((await page.locator('.attachment-chip').first().innerText()).trim(), /绿色 图片/);
  await pageShot('native-05-drag-after');
  before = await sendText('DRAG_SINGLE 测试');
  await settleReply('TURN_OK', before);
  const dragRequest = turnRequest('DRAG_SINGLE');
  assert.equal(dragRequest.images.length, 1);
  assert.deepEqual(imageDimensions(dragRequest.images[0]), [60, 40]);
  evidence.steps.drag_single = {
    state: 'PASS',
    chip: (await page.locator('.attachment-chip').count()) === 0 ? 'sent' : 'unexpected chip',
    dimensions: [60, 40],
    foreground_during_drag: await foreground(),
  };

  // ── E. Multi-file drag, remove one, send once ────────────────────────────
  await navigateExplorer(dirs.multi);
  target = await composerTarget();
  await dragExplorerItem('红色 图片', target, { all: true, name: 'native-06-multi-hover' });
  await waitChips(2);
  const multiChips = await page.locator('.attachment-chip').allInnerTexts();
  assert.ok(multiChips.some(text => /红色 图片/.test(text)) && multiChips.some(text => /蓝色 图片/.test(text)), JSON.stringify(multiChips));
  await page.locator('.attachment-chip').nth(1).locator('.attachment-remove').click();
  await waitChips(1);
  before = await sendText('DRAG_MULTI 测试');
  await settleReply('TURN_OK', before);
  const multiRequest = turnRequest('DRAG_MULTI');
  assert.equal(multiRequest.images.length, 1);
  assert.deepEqual(imageDimensions(multiRequest.images[0]), [40, 30], 'the remaining multi image must be the first one');
  evidence.steps.drag_multi = { state: 'PASS', initial_chips: multiChips.length, sent_images: 1, dimensions: [40, 30] };

  // ── F. Cross-drive drag through a subst drive ────────────────────────────
  const drive = 'X:';
  spawnSync('subst.exe', [drive, '/D']);
  const subst = spawnSync('subst.exe', [drive, path.dirname(files.cross)], { encoding: 'utf8' });
  if (subst.status !== 0) throw new Error(`subst ${drive} failed: ${subst.stderr}`);
  substDrive = drive;
  await navigateExplorer(`${drive}\\`);
  target = await composerTarget();
  await dragExplorerItem('跨盘 图片', target, { name: 'native-07-cross-drive-hover' });
  await waitChips(1);
  assert.match((await page.locator('.attachment-chip').first().innerText()).trim(), /跨盘 图片/);
  await pageShot('native-08-cross-drive-after');
  evidence.steps.drag_cross_drive = { state: 'PASS', drive, chip: true };
  await removeChips();

  // ── G. Directory and unsupported file drop are refused with feedback ─────
  await navigateExplorer(dirs.mixed);
  target = await composerTarget();
  await dragExplorerItem('子目录', target);
  await delay(1000);
  assert.equal(await chipCount(), 0, 'a directory must not become an attachment');
  assert.match(await composerError(), /文件夹|仅支持/);
  await dragExplorerItem('说明 文本', target);
  await delay(800);
  assert.equal(await chipCount(), 0, 'a text file must not become an attachment');
  assert.match(await composerError(), /仅支持拖入|工作区文件/);
  evidence.steps.drag_refusals = { state: 'PASS', directory: true, text: true };

  // ── H. Corrupt and oversized images fail closed ──────────────────────────
  await navigateExplorer(dirs.bad);
  target = await composerTarget();
  await dragExplorerItem('坏图', target);
  await delay(1500);
  assert.equal(await chipCount(), 0, 'corrupt image bytes must not be accepted');
  assert.match(await composerError(), /图片|附件|无效/);
  await dragExplorerItem('超大 图片', target);
  await delay(2000);
  assert.equal(await chipCount(), 0, 'an oversized image must not be accepted');
  assert.match(await composerError(), /20 MiB|超过/);
  evidence.steps.drag_invalid = { state: 'PASS', corrupt: true, oversized: true };

  // ── I. Cancelling a drag (Esc) clears the hint without a drop ────────────
  await navigateExplorer(dirs.single);
  target = await composerTarget();
  await dragExplorerItem('红色 图片', target, { cancel: true });
  await page.waitForFunction(() => document.querySelector('#drop-hint')?.getAttribute('aria-hidden') === 'true');
  assert.equal(await chipCount(), 0);
  evidence.steps.drag_cancel = { state: 'PASS', no_attachment: true, hint_hidden: true };

  // ── J. Microsoft Pinyin: composition, candidate, Space, Enter ────────────
  await focusComposer();
  await page.evaluate(() => { window.__imeEvents.length = 0; });
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate' && event.data === 'nihao'), null, { timeout: 10000 });
  const composing = await page.evaluate(() => ({ value: document.querySelector('#message').value, selection: document.querySelector('#message').selectionStart, events: window.__imeEvents.slice(-5) }));
  assert.match(composing.value, /nihao/i, 'the IME composition must be visible in the composer');
  await screenShot('native-09-ime-candidate');
  await tapKey('space');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionend'), null, { timeout: 10000 });
  const committed = await page.locator('#message').inputValue();
  assert.ok(committed.includes('你好'), `Space must commit the first candidate: ${committed}`);
  const usersBeforeIme = await userCount();
  const assistantsBeforeIme = await assistantCount();
  await tapKey('enter');
  await page.waitForFunction(count => document.querySelectorAll('.message.user').length === count + 1, usersBeforeIme, { timeout: 30000 });
  await settleReply('IME_OK', assistantsBeforeIme);
  const imeRequest = turnRequest('你好');
  assert.ok(imeRequest, 'the Runtime request must carry the composed Chinese text');
  assert.equal(await userCount(), usersBeforeIme + 1, 'one Enter after composition creates exactly one user message');
  evidence.steps.ime_send = { state: 'PASS', committed, user_messages_added: 1, request_text: imeRequest.text.slice(0, 80) };

  // Enter during composition must commit, never submit.
  await focusComposer();
  await page.evaluate(() => { document.querySelector('#message').value = ''; window.__imeEvents.length = 0; });
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate'), null, { timeout: 10000 });
  const beforeCompositionEnter = await userCount();
  await tapKey('enter');
  await delay(800);
  assert.equal(await userCount(), beforeCompositionEnter, 'Enter while composing must not send');
  assert.ok((await page.locator('#message').inputValue()).length > 0, 'the composition must commit text');
  evidence.steps.ime_enter_guard = { state: 'PASS', sent: false, value: await page.locator('#message').inputValue() };
  await page.locator('#message').fill('');

  // Escape cancels the composition without sending.
  await focusComposer();
  await page.evaluate(() => { window.__imeEvents.length = 0; });
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate'), null, { timeout: 10000 });
  const beforeEscape = await userCount();
  await tapKey('esc');
  await delay(600);
  assert.equal(await userCount(), beforeEscape, 'Escape while composing must not send');
  assert.equal((await page.locator('#message').inputValue()).trim(), '', 'Escape must cancel the composition');
  evidence.steps.ime_escape = { state: 'PASS', sent: false, value: '' };

  // Slash menu while composing: the menu may appear for the raw pinyin, but
  // the composed Chinese must remain intact and must not submit on its own.
  await focusComposer();
  await page.locator('#message').fill('/');
  await page.waitForSelector('#command-popover');
  await page.evaluate(() => { window.__imeEvents.length = 0; });
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate'), null, { timeout: 10000 });
  await tapKey('space');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionend'), null, { timeout: 10000 });
  assert.equal(await page.locator('#message').inputValue(), '/你好');
  assert.equal(await page.locator('#command-popover').count(), 0, 'a non-command value must close the slash menu');
  assert.equal(await userCount(), usersBeforeIme + 1, 'slash composition must not submit');
  evidence.steps.ime_slash = { state: 'PASS', value: '/你好', menu_closed: true };
  await page.locator('#message').fill('');

  // /remember with a Chinese argument (the command itself is ASCII, the
  // argument is composed); this writes memory in the throwaway profile.
  await focusComposer();
  await page.locator('#message').fill('');
  await typeAscii('/remember ');
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate'), null, { timeout: 10000 });
  await tapKey('space');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionend'), null, { timeout: 10000 });
  const rememberText = await page.locator('#message').inputValue();
  assert.equal(rememberText, '/remember 你好');
  await page.locator('#send').click();
  await page.waitForFunction(() => [...document.querySelectorAll('.message.user')].some(node => node.textContent.includes('/remember 你好')), null, { timeout: 30000 });
  await waitIdle();
  evidence.steps.ime_remember = { state: 'PASS', text: rememberText };
  await page.locator('#message').fill('');

  // Multiline Chinese: Shift+Enter inserts a newline, Enter still sends.
  await focusComposer();
  await page.evaluate(() => { window.__imeEvents.length = 0; });
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate'), null, { timeout: 10000 });
  await tapKey('space');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionend'), null, { timeout: 10000 });
  await ps(osKeys([{ down: 'shift' }, { tap: 'enter' }, { up: 'shift' }, { sleep: 200 }]));
  await typeAscii('shijie');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate' && event.data === 'shijie'), null, { timeout: 10000 });
  await tapKey('space');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionend'), null, { timeout: 10000 });
  const multiline = await page.locator('#message').inputValue();
  assert.ok(multiline.includes('\n') && multiline.includes('你好') && multiline.includes('世界'), JSON.stringify(multiline));
  assert.equal(await userCount(), usersBeforeIme + 2, 'Shift+Enter must not send');
  evidence.steps.ime_multiline = { state: 'PASS', value: multiline };
  await page.locator('#message').fill('');

  // Chinese paste through the real clipboard.
  await setClipboardText('中文粘贴内容');
  await focusComposer();
  await ctrlKey('v');
  await page.waitForFunction(() => document.querySelector('#message').value.includes('中文粘贴内容'), null, { timeout: 10000 });
  assert.equal(await chipCount(), 0, 'text paste must not create an attachment');
  evidence.steps.ime_paste = { state: 'PASS', value: await page.locator('#message').inputValue() };
  await page.locator('#message').fill('');

  // Focus loss during composition: opening a real product menu must not send.
  await focusComposer();
  await page.evaluate(() => { window.__imeEvents.length = 0; });
  await typeAscii('nihao');
  await page.waitForFunction(() => window.__imeEvents.some(event => event.type === 'compositionupdate'), null, { timeout: 10000 });
  const beforeBlur = await userCount();
  await page.locator('#model-picker').click();
  await page.waitForSelector('.menu');
  await delay(500);
  assert.equal(await userCount(), beforeBlur, 'focus loss while composing must not send');
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => !document.querySelector('.menu'));
  evidence.steps.ime_focus_loss = { state: 'PASS', sent: false };
  await page.locator('#message').fill('');

  // Cursor movement in Chinese text: Home/End and arrow insertion.
  await page.locator('#message').fill('你好世界');
  await focusComposer();
  await page.locator('#message').evaluate(node => node.setSelectionRange(node.value.length, node.value.length));
  await tapKey('home');
  const homeCaret = await page.locator('#message').evaluate(node => node.selectionStart);
  await tapKey('right');
  const rightCaret = await page.locator('#message').evaluate(node => node.selectionStart);
  assert.equal(homeCaret, 0);
  assert.equal(rightCaret, 1);
  evidence.steps.ime_cursor = { state: 'PASS', home: homeCaret, right: rightCaret };
  await page.locator('#message').fill('');

  assert.deepEqual(pageErrors, []);
  evidence.page_errors = pageErrors;
  evidence.requests = requests.map(item => ({ text: item.text.slice(0, 160), images: item.images.length }));
  evidence.passed = Object.values(evidence.steps).every(step => step.state === 'PASS');
  await writeFile(path.join(output, 'windows-native-input-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.log(JSON.stringify({ passed: evidence.passed, steps: Object.fromEntries(Object.entries(evidence.steps).map(([key, value]) => [key, value.state])) }, null, 2));
} catch (error) {
  evidence.passed = false;
  evidence.error = error.message;
  if (page && !page.isClosed()) await pageShot('native-failure').catch(() => {});
  await writeFile(path.join(output, 'windows-native-input-evidence.json'), `${JSON.stringify(evidence, null, 2)}\n`);
  console.error(JSON.stringify({ passed: false, error: error.message, steps: evidence.steps }, null, 2));
} finally {
  if (paintPid) { try { process.kill(paintPid); } catch { /* closed */ } }
  if (substDrive) { try { spawnSync('subst.exe', [substDrive, '/D']); } catch { /* absent */ } }
  try { await closeTestExplorers(); } catch { /* best effort */ }
  if (minimizedForeground && minimizedForeground.endsWith('|False')) {
    await restoreWindow(minimizedForeground.split('|')[0]).catch(() => {});
  }
  for (const handle of minimizedExtras) await restoreWindow(handle).catch(() => {});
  if (app) {
    const child = app.process();
    const exited = new Promise(resolve => { if (child.exitCode !== null) { resolve(); return; } child.once('exit', resolve); setTimeout(resolve, 20000); });
    await Promise.race([app.evaluate(({ app: electronApp }) => { setTimeout(() => electronApp.exit(0), 100); return 'scheduled'; }).catch(() => {}), delay(3000)]);
    await exited;
    if (child.exitCode === null) { try { child.kill(); } catch { /* gone */ } }
    await Promise.race([app.close().catch(() => {}), delay(5000)]);
  }
  if (server) await new Promise(resolve => server.close(resolve));
  if (!process.env.LEVELER_HOME) await rm(home, { recursive: true, force: true }).catch(() => {});
}
process.exit(evidence.passed ? 0 : 1);
