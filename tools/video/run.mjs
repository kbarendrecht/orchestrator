// Record the README video: the splash and captions rendered, the take recorded and
// exported by Argo, then the captions laid over the export.
//
//   mise run video -- --port <host page port>                 # target/video/orchd.mp4
//   mise run video -- --port <port> --out somewhere.mp4
//   mise run video -- --port <port> --captions-only           # re-caption the last take
//
// **It drives real agents**, so it is a tool you point at a prepared host and not a
// gate: `stage.mjs` sets the stage before every take, and `docs/demo.md` says the rest.
//
// **Captions are laid on after the export, not drawn by Argo.** Its overlays are a
// fixed grey box, and a caption that is a separate layer can be reworded without a
// new take: `--captions-only` re-runs this last step on the take already on disk.
import { chromium } from 'playwright';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '../..');
const args = process.argv.slice(2);
const flag = (name, fallback) => {
  const i = args.indexOf(name);
  return i === -1 ? fallback : args[i + 1];
};
const has = (name) => args.includes(name);
const die = (msg) => {
  console.error(msg);
  process.exit(1);
};

const port = flag('--port', null) ?? die('--port <the host page port> is required; docs/demo.md says how to read it');
const out = resolve(root, flag('--out', 'target/video/orchd.mp4'));
const scratch = join(here, '.argo');
mkdirSync(scratch, { recursive: true });
mkdirSync(dirname(out), { recursive: true });

/** Run a command to completion, output passed through, and stop on a failure. */
function run(cmd, argv, opts = {}) {
  const r = spawnSync(cmd, argv, { stdio: 'inherit', cwd: here, ...opts });
  if (r.status !== 0) die(`${cmd} ${argv.join(' ')} failed (${r.status ?? r.signal})`);
}

/* **ffmpeg 5.1 or newer**, because Argo's stitcher passes `-fps_mode`, and 4.4 —
   what Ubuntu 22.04 ships — refuses it with "Unrecognized option". Checked here
   rather than discovered at the end of a take that already spent its tokens. */
const ff = spawnSync('ffmpeg', ['-version'], { encoding: 'utf8' });
const major = Number(ff.stdout?.match(/ffmpeg version n?(\d+)/)?.[1] ?? 0);
if (major < 5) {
  die(`ffmpeg ${major || 'not found'} is too old for Argo; 5.1 or newer is needed. `
    + '`mise run video` carries one (conda:ffmpeg); run it through that.');
}

const base = `http://127.0.0.1:${port}`;
const page = await fetch(`${base}/`, { signal: AbortSignal.timeout(5000) }).then((r) => r.text())
  .catch(() => die(`no host on ${base}; start one with --host (docs/demo.md)`));
const token = page.match(/token:\s*"([^"]+)"/)?.[1] ?? die(`no token in ${base}/; is that a host?`);
const { checkouts } = await fetch(`${base}/api/host/checkouts`, { headers: { 'x-orch-token': token } })
  .then((r) => r.json());
if (!Array.isArray(checkouts) || checkouts.length < 2) {
  die(`the host on ${base} has ${checkouts?.length ?? 0} checkout(s); the video wants two (docs/demo.md)`);
}

/* **The splash, from the desktop app's own source.** It is a `data:` page the app
   builds in `splash_html()`, and the board's landing starts from its last frame,
   so a copy kept here would drift from the real one the first time either moved.
   The template is lifted out of the Rust and filled the way `format!` would. */
function splash() {
  const src = readFileSync(join(root, 'desktop/src/main.rs'), 'utf8');
  const body = src.slice(src.indexOf('fn splash_html()'));
  const open = body.indexOf('r##"');
  const close = body.indexOf('"##');
  if (open < 0 || close < open) die('could not find splash_html() in desktop/src/main.rs; did it move?');
  const wordmark = readFileSync(join(root, 'web/wordmark.svg'), 'utf8').trim();
  const letters = Array.from({ length: wordmark.split('<path').length - 1 }, (_, i) =>
    `.wordmark path:nth-child(${i + 1}){animation-delay:${760 + 32 * i}ms}`).join('');
  const version = readFileSync(join(root, 'Cargo.toml'), 'utf8').match(/^version\s*=\s*"([^"]+)"/m)?.[1] ?? '';
  return body.slice(open + 4, close)
    .replace('{letters}', '\0L').replace('{version}', '\0V').replace('{wordmark}', '\0W')
    .replaceAll('{{', '{').replaceAll('}}', '}')
    .replace('\0L', letters).replace('\0V', version).replace('\0W', wordmark);
}

const face = readFileSync(join(root, 'web/vendor/fonts/geist.woff2')).toString('base64');
const GEIST = `@font-face{font-family:Geist;src:url(data:font/woff2;base64,${face});font-weight:100 900}`;

/** The last picture: the mark, what the app is for, and how to get it. */
function card() {
  const mark = readFileSync(join(root, 'docs/logo-dark.svg'), 'utf8');
  return `<!doctype html><html><head><style>${GEIST}
html,body{margin:0;height:100%;background:#0b0b0c}
body{display:grid;place-content:center;justify-items:center;gap:44px;font-family:Geist;color:#f3f3f1;animation:in .6s ease-out both}
svg{width:560px;height:auto}
h1{margin:0;font:600 66px/1.15 Geist;letter-spacing:-.03em}h1 em{font-style:normal;color:#c9a878}
code{font:500 26px/1 ui-monospace,Menlo,monospace;color:#b9b9bf;padding:20px 28px;border-radius:12px;background:#17171a;box-shadow:0 0 0 1px #ffffff1c}
@keyframes in{from{opacity:0;transform:translateY(10px)}}</style></head>
<body>${mark}<h1>From prompt <em>to merged PR.</em></h1><code>brew install --cask kbarendrecht/tap/orchestrator</code></body></html>`;
}

/* The picture around the take: the app as a window on a warm glow, with a headline
   over it. The app is 1920 wide in the take and `app.w` here. */
const canvas = { w: 1920, h: 1230 };
const app = { x: 60, y: 150, w: 1800, h: 1012, r: 14 };

/** The backdrop with a hole where the app goes, and each caption as a transparent PNG
 *  in the app's own interface face: what it is about in white, the rest in amber. */
async function renderLook(captions) {
  const b = await chromium.launch();
  const p = await b.newPage({ viewport: { width: canvas.w, height: canvas.h } });
  await p.setContent(`<!doctype html><style>html,body{margin:0;background:transparent}canvas{display:block}</style>
<canvas width="${canvas.w}" height="${canvas.h}"></canvas>`);
  await p.evaluate(([c, a]) => {
    const g = document.querySelector('canvas').getContext('2d');
    g.fillStyle = '#111012';
    g.fillRect(0, 0, c.w, c.h);
    g.save();
    g.translate(c.w / 2, -80);
    g.scale(1200 / 520, 1);
    const glow = g.createRadialGradient(0, 0, 0, 0, 0, 640);
    glow.addColorStop(0, '#5a3d17');
    glow.addColorStop(0.45, '#231a10');
    glow.addColorStop(1, '#111012');
    g.fillStyle = glow;
    g.fillRect(-c.w, 0, c.w * 2, 720);
    g.restore();
    // A little noise, because a dark gradient in 8 bits shows its bands once it is compressed.
    const px = g.getImageData(0, 0, c.w, c.h);
    for (let i = 0; i < px.data.length; i += 4) {
      const n = Math.random() * 4 - 2;
      px.data[i] += n; px.data[i + 1] += n; px.data[i + 2] += n;
    }
    g.putImageData(px, 0, 0);
    const box = () => { g.beginPath(); g.roundRect(a.x, a.y, a.w, a.h, a.r); };
    g.shadowColor = 'rgba(0,0,0,.65)'; g.shadowBlur = 80; g.shadowOffsetY = 26;
    g.fillStyle = '#000'; box(); g.fill();
    g.shadowColor = 'transparent';
    g.globalCompositeOperation = 'destination-out'; box(); g.fill();
    g.globalCompositeOperation = 'source-over';
    g.strokeStyle = 'rgba(255,255,255,.16)'; g.lineWidth = 2; box(); g.stroke();
  }, [canvas, app]);
  await p.locator('canvas').screenshot({ path: join(scratch, 'frame.png'), omitBackground: true });

  const safe = (t) => t.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' })[c]);
  for (const [scene, { lead, rest }] of Object.entries(captions)) {
    await p.setContent(`<!doctype html><html><head><style>
${GEIST}
html,body{margin:0;background:transparent}
.cap{display:inline-block;padding:10px 12px;font:600 54px/1.2 Geist;letter-spacing:-.025em;color:#f3f3f1;white-space:nowrap}
.cap em{font-style:normal;color:#c9a878}</style></head>
<body><div class="cap">${safe(lead)} <em>${safe(rest)}</em></div></body></html>`);
    await p.evaluate(() => document.fonts.ready);
    await p.locator('.cap').screenshot({ path: join(scratch, `cap-${scene}.png`), omitBackground: true });
  }
  await b.close();
}

const captions = JSON.parse(readFileSync(join(here, 'captions.json'), 'utf8'));
await renderLook(captions);
const take = join(here, 'videos/readme.mp4');

if (!has('--captions-only')) {
  writeFileSync(join(scratch, 'splash.html'), splash());
  writeFileSync(join(scratch, 'card.html'), card());
  const env = {
    ...process.env,
    ORCHD_VIDEO_BASE: base,
    HOST_TOKEN: token,
    SPLASH: join(scratch, 'splash.html'),
    CARD: join(scratch, 'card.html'),
    GREEN: join(scratch, 'checks-green'),
    CHECKOUTS: JSON.stringify(checkouts.map(({ port, token: t }) => ({ port, token: t }))),
  };
  run('npx', ['argo', 'record', 'readme'], { env });
  run('npx', ['argo', 'export', 'readme'], { env });
}
if (!existsSync(take)) die(`no take at ${take}; record one first`);

/* **Caption times come from the take's own chapters**, which Argo writes from the
   scene marks — so a scene that ran long moves its caption with it, where times
   typed in by hand would drift on every take. */
const probe = spawnSync('ffprobe', ['-v', 'error', '-show_chapters', '-show_format', '-of', 'json', take],
  { encoding: 'utf8' });
const { chapters, format } = JSON.parse(probe.stdout);
/* A scene can run faster than it was recorded (`speed` in `captions.json`): three agents
   starting is worth seeing, and the wait for each prompt is not. */
let at = 0;
const parts = chapters.map((ch, i) => {
  const scene = ch.tags?.title;
  const from = i ? Number(ch.start_time) : 0;
  const to = i + 1 < chapters.length ? Number(chapters[i + 1].start_time) : Number(format.duration);
  const speed = captions[scene]?.speed ?? 1;
  const start = at;
  at += (to - from) / speed;
  return { scene, from, to, speed, start, end: at };
});
const duration = at;
// The card at the end stands still, and the recorder writes no frames of what stands still.
const HOLD = 2.5;
const inputs = ['-i', take, '-loop', '1', '-framerate', '30', '-i', join(scratch, 'frame.png')];
let filter = `[0:v]fps=30,split=${parts.length}${parts.map((_, i) => `[s${i}]`).join('')};`
  + parts.map((x, i) => `[s${i}]trim=${x.from}:${x.to},setpts=(PTS-STARTPTS)/${x.speed}[p${i}];`).join('')
  + `${parts.map((_, i) => `[p${i}]`).join('')}concat=n=${parts.length}[cut];[cut]fps=30,tpad=stop_mode=clone:stop_duration=${HOLD},scale=${app.w}:${app.h}:flags=lanczos,`
  + `pad=${canvas.w}:${canvas.h}:${app.x}:${app.y}[app];[app][1:v]overlay=shortest=1[v0]`;
let last = 'v0';
let n = 2;
for (const { scene, start, end } of parts) {
  const cap = captions[scene];
  if (!cap) continue;
  const from = start + 0.25;
  const until = end - 0.25;
  const len = until - from;
  inputs.push('-loop', '1', '-t', len.toFixed(2), '-framerate', '30', '-i', join(scratch, `cap-${scene}.png`));
  filter += `;[${n}:v]format=rgba,fade=in:st=0:d=0.3:alpha=1,fade=out:st=${(len - 0.3).toFixed(2)}:d=0.3:alpha=1,`
    + `setpts=PTS-STARTPTS+${from.toFixed(2)}/TB[c${n}];[${last}][c${n}]overlay=x=(W-w)/2:`
    // Up into place over a third of a second, slowing down.
    + `y='(${app.y}-h)/2+16*pow(1-min((t-${from.toFixed(2)})/0.35,1),2)':eof_action=pass[v${n}]`;
  last = `v${n}`;
  n += 1;
}
/* **The first frame is the team, not the empty splash**, because a README shows it until
   somebody presses play. One frame of the finished picture, laid over frame 0. */
const cover = join(scratch, 'cover.png');
const coverAt = (parts.find((x) => x.scene === 'team')?.start ?? 0) + 1;
run('ffmpeg', ['-v', 'error', '-y', ...inputs, '-filter_complex', filter, '-map', `[${last}]`,
  '-ss', coverAt.toFixed(2), '-frames:v', '1', cover]);
inputs.push('-i', cover);
filter += `;[${last}][${n}:v]overlay=enable='eq(n,0)'[out]`;
run('ffmpeg', ['-v', 'error', '-y', ...inputs, '-filter_complex', filter, '-map', '[out]', '-an',
  '-map_chapters', '-1', '-map_metadata', '-1', '-c:v', 'libx264', '-preset', 'slow', '-crf', '21',
  '-pix_fmt', 'yuv420p', '-movflags', '+faststart', '-r', '30', out]);
console.log(`${out}: ${(duration + HOLD).toFixed(1)} s, ${chapters.length} scenes`);
