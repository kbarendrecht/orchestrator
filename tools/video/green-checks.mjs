// `curl`, for the demo host only: while `.argo/checks-green` holds a PR number, GitHub's
// answer says that PR's checks passed. The take removes the file, so the app sees the
// checks turn red on camera and the rule starts by itself. Nothing on GitHub changes.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const args = process.argv.slice(2);
let pr = 0;
try {
  if (args.includes('https://api.github.com/graphql')) {
    pr = Number(readFileSync(new URL('.argo/checks-green', import.meta.url), 'utf8'));
  }
} catch { /* no file: every answer goes through as it came */ }

const r = spawnSync('/usr/bin/curl', args, {
  stdio: ['inherit', pr ? 'pipe' : 'inherit', 'inherit'], encoding: 'utf8', maxBuffer: 1 << 28,
});
if (pr) {
  let text = r.stdout;
  try {
    text = JSON.stringify(JSON.parse(text, (_, v) => {
      const rollup = v?.number === pr && v.commits?.nodes?.[0]?.commit?.statusCheckRollup;
      if (rollup) rollup.state = 'SUCCESS';
      return v;
    }));
  } catch { /* not JSON: the daemon reports that itself */ }
  process.stdout.write(text);
}
process.exitCode = r.status ?? 1;
