// The paths and URLs inside a line of terminal output, as offsets.
//
// **Its own module because it is the part with cases**, and a pure string
// function is one a node script can drive without a browser: `tools/check-pathlink.mjs`
// is the test that `term.js` could not have. Nothing in here knows about xterm,
// a workspace or a viewer — the caller turns an offset into a cell and a path
// into a file.
//
// What it is reading is an agent's prose, not a machine format. Claude Code
// writes `web/js/find.js:123`, `src/Foo.php:12:34`, a bare `Cargo.toml`, and any
// of them inside backticks, quotes, parentheses or at the end of a sentence. So
// the rule is a wide scan followed by a narrow accept: take every run that could
// be a path, strip what punctuation put around it, and then refuse what does not
// look like one.

/** A character a path can be made of. Deliberately no `:` — that is the line
 *  separator, and a path containing one is rarer than a sentence ending in one.
 *  `-` is in the set for the sake of file names and of the `124-129` range. */
const PATH_CHAR = /[A-Za-z0-9_./~@+\-\\]/;
/** Punctuation prose wraps a path in. Stripped from both ends, repeatedly. */
const AROUND = /^[`'"([{<]+|[`'"),.;:!?\]}>]+$/g;

/** Every path-like run in `text`, with where it sits and what it points at.
 *
 *  `start` and `end` are offsets into `text`, `end` exclusive, and they cover the
 *  path *and* its suffix — the whole thing is what you click. `last` is the end of
 *  a `:124-129` range and 0 when there is not one.
 *
 *  A URL is not a path and never comes back from here — [`urlsIn`] is the other
 *  half, and [`linksIn`] is what a caller offering both wants.
 *
 *  @param {string} text
 *  @returns {{ kind: 'path', start: number, end: number, path: string, line: number,
 *              last: number, col: number }[]}
 */
export function pathsIn(text) {
  /** @type {{ kind: 'path', start: number, end: number, path: string, line: number, last: number, col: number }[]} */
  const out = [];
  let i = 0;
  while (i < text.length) {
    if (!isRun(text[i] ?? '')) { i++; continue; }
    let j = i;
    while (j < text.length && isRun(text[j] ?? '')) j++;
    const found = read(text.slice(i, j));
    if (found) out.push({ ...found, kind: 'path', start: i + found.start, end: i + found.end });
    i = j;
  }
  return out;
}

/** The absolute paths in `text` that may have a space in them, as candidates:
 *  the caller asks which exist, and [`settle`] drops the rest.
 *
 *  **Prose does not say where such a path ends**, and `/tmp/a web/b.js` is two
 *  paths as often as one. So nothing here decides: [`pathsIn`] still offers the
 *  pieces, this offers them joined, and the one that is there wins.
 *
 *  Three spellings. Between quotes, everything up to the closing one. Escaped as
 *  a shell does (`Application\ Support`), the backslash taken out of `path`. Bare,
 *  a space is crossed only into a piece with a slash of its own, so a sentence
 *  after a path is not asked about word by word. The cost: a bare
 *  `/tmp/my notes.md` stays text.
 *
 *  Absolute (or `~/`) only, because that start is what says a path began.
 *
 *  @param {string} text
 *  @returns {{ kind: 'path', start: number, end: number, path: string, line: number,
 *              last: number, col: number, spaced: true }[]} */
export function spacedPathsIn(text) {
  /** @type {ReturnType<typeof spacedPathsIn>} */
  const out = [];
  const offer = (/** @type {number} */ start, /** @type {string} */ run) => {
    const found = read(run);
    if (!found || !found.path.includes(' ')) return;
    if (out.some((o) => o.start === start + found.start && o.end === start + found.end)) return;
    out.push({
      ...found, kind: 'path', spaced: true, path: found.path.replaceAll('\\ ', ' '),
      start: start + found.start, end: start + found.end,
    });
  };
  for (const m of text.matchAll(QUOTED)) offer((m.index ?? 0) + 1, m[2] ?? '');
  for (const m of text.matchAll(ABSOLUTE)) {
    const start = m.index ?? 0;
    let end = start + m[0].length;
    for (let joins = 0; joins < MAX_JOINS && text[end] === ' '; joins++) {
      const escaped = text[end - 1] === '\\';
      // A full stop or a line number is where a path ended.
      if (!escaped && /[.:]$|:\d/.test(text.slice(start, end))) break;
      let to = end + 1;
      while (to < text.length && isRun(text[to] ?? '')) to++;
      const piece = text.slice(end + 1, to);
      if (!piece || (!escaped && !/^[^/~].*\//.test(piece))) break;
      end = to;
      offer(start, text.slice(start, end));
    }
  }
  return out;
}

/** A quoted absolute path with a space in it, as `shell_quote` in `voice.rs` and
 *  most prose write one. */
const QUOTED = /(?<!\w)(['"`])((?:~\/|\/)[^'"`\n]* [^'"`\n]*)\1(?!\w)/g;
/** The run that starts an absolute path. */
const ABSOLUTE = /(?<![\w./~@+\-\\:])(?:~\/|\/)[\w./~@+\-\\:]*/g;
/** How many spaces one path may cross, since each is a question to the daemon. */
const MAX_JOINS = 4;

/** `hits` once it is known which exist: a joined path that is there replaces what
 *  it covers, the longest first, and one that is not leaves its pieces standing.
 *
 *  @template {{ start: number, end: number, spaced?: boolean }} H
 *  @param {H[]} hits
 *  @param {(h: H) => boolean} exists
 *  @returns {H[]} */
export function settle(hits, exists) {
  const over = (/** @type {H} */ a, /** @type {H} */ b) => a.start < b.end && b.start < a.end;
  /** @type {H[]} */
  const won = [];
  const joined = hits.filter((h) => h.spaced && exists(h));
  for (const h of joined.sort((a, b) => (b.end - b.start) - (a.end - a.start))) {
    if (!won.some((w) => over(w, h))) won.push(h);
  }
  return hits.filter((h) => won.includes(h) || (!h.spaced && !won.some((w) => over(w, h))));
}

/** A run is path characters plus the colons that may carry a line number. The
 *  colons are taken here and judged in `read`, because `foo.js:12` is one run to
 *  the eye and two to a scanner that stops at punctuation. */
const isRun = (/** @type {string} */ ch) => PATH_CHAR.test(ch) || ch === ':';

/** One candidate run, judged and split.
 *
 *  @param {string} run
 *  @returns {{ start: number, end: number, path: string, line: number, last: number,
 *              col: number } | null} */
function read(run) {
  const trimmed = run.replace(AROUND, '');
  if (!trimmed) return null;
  const start = run.indexOf(trimmed);
  /* The suffix, if the run ends in one. Taken from the right, so a Windows-style
     `C:` or a `http://` prefix cannot be mistaken for one.
     **Three shapes, because agents write all three**: `:12`, `:12:34` and the
     range `:124-129`, which is what Claude Code writes when it quotes a block. A
     range and a column cannot both follow, and nothing writes both. */
  const m = /^(.*?)(?::(\d+)(?:-(\d+))?)?(?::(\d+))?$/.exec(trimmed);
  if (!m) return null;
  const path = m[1] ?? '';
  const line = Number(m[2] ?? 0);
  const last = Number(m[3] ?? 0);
  const col = Number(m[4] ?? 0);
  if (!looksLikeAPath(path)) return null;
  return { start, end: start + trimmed.length, path, line, last, col };
}

/** Whether a string is worth offering as a file.
 *
 *  **The refusals are the useful half.** A URL is not this app's to open, a bare
 *  number pair is a time or a range, and `...` is an ellipsis somebody typed. A
 *  run with a slash in it is a path; one without needs an extension, or every
 *  ordinary word in a sentence would underline.
 *
 *  @param {string} s */
function looksLikeAPath(s) {
  if (!s || s.length > 512) return false;
  // A scheme means somebody meant the web, and this opens files.
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(s)) return false;
  // Nothing but dots and separators: `.`, `..`, `...`, `/`.
  if (/^[./\\]+$/.test(s)) return false;
  /* **A home path is the daemon's to expand.** The page has no `$HOME`, and
     joining `~` onto the pty's directory makes `<cwd>/~/.bashrc`, a file that
     does not exist; so `~/` is taken here and `locate` in `app.js` leaves it to
     the daemon (`api::absolute_or_home`). `~user/` stays refused: nothing here
     knows another user's home. A trailing `~` is an editor's backup and a real
     file. */
  if (s.startsWith('~') && !s.startsWith('~/')) return false;
  /* A slash is enough to be *asked about*, not to be a link: a branch
     (`chore/bump-deps`) and a slash command (`/implement`) have one too. The
     workspace's file list decides those, in [`matching`], because no rule over the
     text tells `chore/bump-deps` from `bin/orchd`. */
  if (s.includes('/')) return true;
  // No directory, so it has to name itself: a dot, then an extension of letters
  // and digits. `find.js` yes, `v1.2` no, `Makefile` no — a path with neither a
  // slash nor an extension is indistinguishable from a word.
  const named = /^([^.][^/\\]*)\.([A-Za-z][A-Za-z0-9]{0,15})$/.exec(s);
  if (!named) return false;
  /* **`e.g` is the one that gets through everything above**, and `i.e` with it:
     one letter, a dot, one letter is the shape of an abbreviation and of nothing
     anybody names a file. So a single-letter extension needs a real stem in front
     of it — `main.c` keeps working, `a.c` is lost, and losing `a.c` is cheaper
     than underlining every "e.g." an agent writes. */
  return (named[1] ?? '').length > 1 || (named[2] ?? '').length > 1;
}

/** A URL the daemon will hand to the browser, and where it sits.
 *
 *  **`http` and `https` only, because `/api/open` accepts nothing else.** Offering
 *  `ftp://` or `mailto:` would draw an underline the daemon then refuses, and a
 *  link that does nothing is worse than text that never looked like one.
 *
 *  **Its own scan rather than the run scanner above**, and that is the whole
 *  reason this is not three lines inside [`pathsIn`]. A run stops at the first
 *  character `PATH_CHAR` does not hold, so `?`, `=`, `&`, `#` and `%` all end it —
 *  and a URL truncated at its query string is not a shorter URL, it is a different
 *  page. This takes everything up to whitespace and then gives the punctuation
 *  back.
 *
 *  **A bare host is a URL too, when it ends in one of a few TLDs.** Agents and
 *  logs print `doi-janky.infosiftr.net` with no scheme, and it opens as `https://`.
 *  The TLDs are a short list rather than any word, because `.md`, `.rs`, `.sh` and
 *  `.py` are all real ones and every file name would turn into a website. `bare`
 *  marks these, so the caller can still let a real file of that name win.
 *
 *  @param {string} text
 *  @returns {{ kind: 'url', start: number, end: number, url: string, bare?: boolean }[]}
 */
export function urlsIn(text) {
  /** @type {{ kind: 'url', start: number, end: number, url: string, bare?: boolean }[]} */
  const out = [];
  for (const m of text.matchAll(URL_RUN)) {
    const url = trimTail(m[0]);
    // A scheme and nothing after it is not somewhere to go.
    if (!/^https?:\/\/[^\s/]/i.test(url)) continue;
    out.push({ kind: 'url', url, start: m.index ?? 0, end: (m.index ?? 0) + url.length });
  }
  for (const m of text.matchAll(BARE_RUN)) {
    const run = trimTail(m[0]);
    const start = m.index ?? 0;
    if (out.some((u) => start < u.end && u.start < start + run.length)) continue;
    out.push({ kind: 'url', url: `https://${run}`, start, end: start + run.length, bare: true });
  }
  return out.sort((a, b) => a.start - b.start);
}

/** A host with no scheme, and whatever path follows it. Not after `/`, `.`, `@`
 *  or `:`, so the middle of a URL, a longer name or an email address is not one,
 *  and not followed by more name, so `site.com.bak` is not one either. */
const BARE_RUN =
  /(?<![\w.@/:-])(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+(?:com|net|org|io|dev|nl)(?![\w-]|\.\w)(?:\/[^\s<>"'`]*)?/gi;

/** Whitespace and the few characters that can only be markup around a URL, never
 *  in one. The brackets and quotes are left to [`trimTail`], which knows which end
 *  they are on. */
const URL_RUN = /https?:\/\/[^\s<>"'`]+/gi;
/** Punctuation a sentence puts after a URL. Stripped repeatedly, from the end
 *  only — a leading `(` is never in the match, because the scan starts at `http`. */
const URL_TAIL = /[.,;:!?'"`>\]}]+$/;

/** A matched run with the sentence's own punctuation given back.
 *
 *  **The closing parenthesis is the one that needs counting.** `(see https://x/a)`
 *  ends in a `)` that belongs to the prose, and
 *  `https://en.wikipedia.org/wiki/Bar_(unit)` ends in one that belongs to the URL.
 *  The rule that tells them apart is whether the URL opened a parenthesis of its
 *  own, which is what every linkifier worth copying does.
 */
function trimTail(/** @type {string} */ run) {
  let url = run.replace(URL_TAIL, '');
  const count = (/** @type {string} */ ch) => url.split(ch).length - 1;
  while (url.endsWith(')') && count(')') > count('(')) {
    // Again after the bracket, for `(https://x/a).` — the dot was behind the `)`.
    url = url.slice(0, -1).replace(URL_TAIL, '');
  }
  return url;
}

/** A `! command` that takes the rest of its line: the lead before the bang, the
 *  bang, the command. Read by `commandsIn`. */
const LINE_COMMAND = /^([\s⏺●]*(?:(?:\d+\.|[-*])\s+)?|[^\n]*?:\s+(?=!\s))(!\s?)([\w./~$-][^\n]*?)\s*$/;

/** The shell commands in `text` that Claude Code's `!` prefix would run, as an
 *  agent writes them when it wants you to run one.
 *
 *  **Two forms, because the pane never shows the one the agent typed.** It writes
 *  `` `! gcloud auth login` ``, or the command alone in a code block, and Claude
 *  Code draws the markdown away before the terminal sees it: inline code is a
 *  colour and a code block is an indent, so what reaches this is a line that
 *  starts with `! `. The backticks are kept for raw text (a log, a pane that does
 *  not render), and the line form is what an agent pane actually shows. A command
 *  on a line of its own takes the rest of the line.
 *
 *  **Not the footer hint**: "! for bash mode" is also a line that starts with a
 *  bang, and would underline as a command called `for`. Nor a bang inside a
 *  sentence ("Done! ..."): only the start of a line, after the indent and the
 *  bullet Claude Code puts before a reply, or a list marker, or a colon and a
 *  space ("1. Log in again: ! aws sso login"), which is how an agent introduces
 *  one mid-line.
 *
 *  **Anywhere in a sentence when the colour marks it.** "To watch it, type ! open
 *  a.mp4." has a command the line form cannot take, because nothing in the text
 *  says where it ends and a click runs it. Claude Code draws inline code in one
 *  colour, so a run of it that starts at the bang is the command, whole and
 *  without the prose behind it. The space after the bang is required there, so
 *  `!important` and `!event.ctrlKey` stay code.
 *
 *  @param {string} text
 *  @param {(number | null)[]} [ink] each character's own colour, null for the
 *         terminal's default
 *  @returns {{ kind: 'cmd', start: number, end: number, cmd: string }[]} */
export function commandsIn(text, ink = []) {
  /** @type {{ kind: 'cmd', start: number, end: number, cmd: string }[]} */
  const out = [];
  for (const m of text.matchAll(/`!\s?([^`]+)`/g)) {
    const cmd = (m[1] ?? '').trim();
    if (!cmd) continue;
    const start = m.index ?? 0;
    out.push({ kind: 'cmd', start, end: start + m[0].length, cmd });
  }
  for (const m of text.matchAll(/!\s(?=[\w./~$-])/g)) {
    const start = m.index ?? 0;
    const colour = ink[start] ?? null;
    if (colour === null || ink[start - 1] === colour) continue;
    let end = start;
    while (end < text.length && ink[end] === colour) end++;
    const run = text.slice(start, end).trimEnd();
    const cmd = run.slice(m[0].length);
    // A bang coloured on its own is a highlighted operator, not inline code.
    if (!cmd || /^for bash mode\b/.test(cmd)) continue;
    out.push({ kind: 'cmd', start, end: start + run.length, cmd });
  }
  if (out.length) return out;
  const line = LINE_COMMAND.exec(text);
  if (line && !/^for bash mode\b/.test(line[3] ?? '')) {
    const [, lead = '', bang = '', said = ''] = line;
    // A sentence's own full stop, `...: ! aws sso login.`, but never `cd ..`.
    const cmd = said.replace(/(?<=[^\s.])\.$/, '');
    const start = (line.index ?? 0) + lead.length;
    out.push({ kind: 'cmd', start, end: start + bang.length + cmd.length, cmd });
  }
  return out;
}

/** The slash commands in `text`, `/research` or `/orchd:review`, as candidates:
 *  the daemon says which ones the session could run, through the caller.
 *
 *  One segment only, so `/tmp/x` stays a path. Not glued to a word, a path or a
 *  URL before it, and not followed by more of a path.
 *
 *  @param {string} text
 *  @returns {{ kind: 'slash', start: number, end: number, name: string }[]} */
export function slashCommandsIn(text) {
  /** @type {{ kind: 'slash', start: number, end: number, name: string }[]} */
  const out = [];
  for (const m of text.matchAll(/(?<![\w./:~@-])\/([A-Za-z0-9][\w-]*(?::[A-Za-z0-9][\w-]*)?)(?![\w/.:-])/g)) {
    const start = m.index ?? 0;
    out.push({ kind: 'slash', start, end: start + m[0].length, name: m[1] ?? '' });
  }
  return out;
}

/** Everything in `text` worth offering as a link, in the order it is written.
 *
 *  **A URL wins every overlap, and that is not a tie-breaker — it is the fix for a
 *  real defect.** The run scanner sees `v` and `a.js` inside
 *  `https://x/y?file=a.js`, and `a.js` passes every path test there is: without
 *  this the middle of a URL underlines as a file that does not exist, while the
 *  URL around it does not underline at all.
 *
 *  Refs come last and give way to both: `#3` inside `…/pull/3#issuecomment` is
 *  the URL's, and a path never has a `#` to lose. A sha gives way to all three.
 *
 *  **A `! command` comes before all of them**: the path or URL inside it is an
 *  argument, and the click you meant was the command.
 *
 *  **A slash command comes before a path, and only where `slash` asks for it**: an
 *  agent's pane, where `/research` is a skill. A root folder named alone, `/tmp`,
 *  is then not a path link there; it is rare in prose, and `/tmp/x` still is one.
 *
 *  @param {string} text
 *  @param {{ story?: string | null, slash?: boolean, spaced?: boolean,
 *            ink?: (number | null)[] }} [opts] the
 *    story ref prefix, see [`refsIn`]; whether slash commands are candidates;
 *    whether [`spacedPathsIn`] is, which overlap their pieces until [`settle`];
 *    and the text's colours, see [`commandsIn`]
 *  @returns {({ kind: 'path', start: number, end: number, path: string, line: number,
 *               last: number, col: number, spaced?: boolean }
 *           | { kind: 'url', start: number, end: number, url: string, bare?: boolean }
 *           | { kind: 'ref', start: number, end: number, ref: string }
 *           | { kind: 'git', start: number, end: number, name: string, sha: boolean }
 *           | { kind: 'cmd', start: number, end: number, cmd: string }
 *           | { kind: 'slash', start: number, end: number, name: string })[]}
 */
export function linksIn(text, opts = {}) {
  /** @typedef {{ start: number, end: number }} Span */
  const free = (/** @type {Span[]} */ taken) => (/** @type {Span} */ p) =>
    !taken.some((u) => p.start < u.end && u.start < p.end);
  const cmds = commandsIn(text, opts.ink);
  const urls = urlsIn(text).filter(free(cmds));
  const slashes = opts.slash ? slashCommandsIn(text).filter(free([...cmds, ...urls])) : [];
  const first = [...cmds, ...urls, ...slashes];
  const taken = [...first, ...pathsIn(text).filter(free(first))];
  const all = [...taken, ...refsIn(text, opts.story).filter(free(taken))];
  const spaced = opts.spaced ? spacedPathsIn(text).filter(free(first)) : [];
  return [...all, ...shasIn(text).filter(free(all)), ...spaced].sort((a, b) => a.start - b.start);
}

/** The commit shas in `text`, as candidates: git decides, through the caller.
 *
 *  **A letter and a digit both**, because `1234567` is a number and `deadbeef` is
 *  a word, and neither is worth a question to git. Not glued to a word, a path,
 *  a `#` or a `-`, so a colour, a hash in a URL and a UUID's pieces stay text.
 *
 *  @param {string} text
 *  @returns {{ kind: 'git', start: number, end: number, name: string, sha: boolean }[]} */
export function shasIn(text) {
  /** @type {{ kind: 'git', start: number, end: number, name: string, sha: boolean }[]} */
  const out = [];
  for (const m of text.matchAll(/(?<![\w./#-])[0-9a-f]{7,40}(?![\w-])/g)) {
    if (!/\d/.test(m[0]) || !/[a-f]/.test(m[0])) continue;
    const start = m.index ?? 0;
    out.push({ kind: 'git', start, end: start + m[0].length, name: m[0], sha: true });
  }
  return out;
}

/** Whether a path the file list refused may still be a branch, `origin/x`: a
 *  slash, no line suffix, and only what a plain branch name holds.
 *
 *  @param {{ path: string, line: number }} h */
export const branchy = (h) => !h.line && /^[A-Za-z0-9_-][A-Za-z0-9._-]*\/[A-Za-z0-9._/-]*[A-Za-z0-9_-]$/.test(h.path);

/** The refs in `text`: `#36356`, and `sc-54841` when `story` is the prefix a
 *  story link is set up for.
 *
 *  **The daemon makes the URL** (`/api/open/ref`), so this only has to say where a
 *  ref is. What it refuses is the useful half again: `#` after a word character,
 *  `&` or `/` is an anchor, an entity or a path (`a#b`, `&#38;`, `/#/x`); a run
 *  of digits that keeps going into letters is a colour or a hash (`#fff`,
 *  `#1a2b`); and a prefix glued onto a word (`misc-12`) is not one. Up to twelve
 *  digits, the same bound the daemon checks.
 *
 *  @param {string} text
 *  @param {string | null} [story]
 *  @returns {{ kind: 'ref', start: number, end: number, ref: string }[]} */
export function refsIn(text, story = null) {
  /** @type {{ kind: 'ref', start: number, end: number, ref: string }[]} */
  const out = [];
  const push = (/** @type {RegExpMatchArray} */ m) => {
    const start = m.index ?? 0;
    out.push({ kind: 'ref', start, end: start + m[0].length, ref: m[0] });
  };
  for (const m of text.matchAll(/(?<![\w&/#])#\d{1,12}(?![\w-])/g)) push(m);
  const re = storyRe((story ?? '').trim());
  if (re) for (const m of text.matchAll(re)) push(m);
  return out.sort((a, b) => a.start - b.start);
}

/** The story ref pattern for `prefix`, built once per prefix: a terminal asks for
 *  it on every row it links. `matchAll` copies a global regex, so sharing one is safe. */
const storyRe = (() => {
  /** @type {{ prefix: string, re: RegExp | null }} */
  let last = { prefix: '', re: null };
  return (/** @type {string} */ prefix) => {
    if (prefix !== last.prefix) {
      const escaped = prefix.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      last = { prefix, re: prefix ? new RegExp(`(?<![\\w-])${escaped}\\d{1,12}(?![\\w-])`, 'gi') : null };
    }
    return last.re;
  };
})();

/** Whether a row carries on a link the row above ran out of room for, when the
 *  break between them is a real line break rather than the terminal's own wrap.
 *
 *  **Claude Code never lets the terminal wrap.** It draws each row with a cursor
 *  move, so a URL that reaches the right edge carries on at the next row's indent
 *  and xterm has no `isWrapped` to join them by: recorded at 60 columns, the URL
 *  fills row 12 to the last cell and row 13 goes on after two spaces. Both halves
 *  then matched nothing, or a shorter URL that is a different page.
 *
 *  So the rule is the shape that leaves: the row above is full to its last cell,
 *  or to the one before it, which is where the echo of your own prompt stops, and
 *  this one starts, after its indent, with no space. **ASCII on both sides**,
 *  because that is what a URL or a path is made of and a box border is not;
 *  without it every row of a `│ … │` dialog is one line. A word that fits the row
 *  exactly is joined to the next one as well, and nothing in the text tells those
 *  apart. That costs a link only when it is the word at the edge.
 *
 *  **A row that stops short carries on too, when it was a word wrap.** A command
 *  has spaces, so Claude Code breaks it at one and the row above ends a word
 *  early: `kubectl … rollout restart` with `deploy/…` on the next row, and only
 *  the first half ran. The test is the wrapper's own: this row's first word
 *  would not have fitted in what was left. A short line followed by a new one
 *  fails it, which is what keeps two separate lines apart.
 *
 *  @param {string} above that row's cells, untrimmed
 *  @param {string} row this row's, untrimmed
 *  @returns {number} how many cells of indent to drop from `row`, or -1 when it
 *           does not carry on */
export function continues(above, row) {
  const indent = row.search(/\S/);
  const full = above.trimEnd();
  if (indent < 0 || !EDGE.test(full.slice(-1)) || !EDGE.test(row.charAt(indent))) return -1;
  if (full.length >= above.length - 1) return indent;
  const word = row.slice(indent).split(' ', 1)[0] ?? '';
  return full.length + 1 + word.length > above.length - 1 ? indent : -1;
}

/** Printable ASCII, the space excluded. */
const EDGE = /[\x21-\x7e]/;

/** The files in `list` that `path` names, best first. `list` is a workspace's
 *  files, relative to its root, as `/api/paths` answers.
 *
 *  **An agent names a file, not a path**, so this matches on the tail: a bare name
 *  and a partial path are one rule. Several matches are the normal shape of a
 *  large repo rather than an error, and the caller asks which one was meant.
 *
 *  Here rather than in the viewer because the underline asks it too: a link is
 *  drawn only where the click would find something, and one function for both is
 *  what keeps the two from disagreeing.
 *
 *  @param {string[]} list
 *  @param {string} path workspace-relative
 *  @returns {string[]} */
export function matching(list, path) {
  if (list.includes(path)) return [path];
  const tail = `/${path}`;
  return list
    .filter((p) => p.endsWith(tail))
    // Shortest first: a path with less in it that the name did not ask for is the
    // likelier answer, and it is the tie-break the name ranking already uses.
    .sort((a, b) => a.length - b.length || a.localeCompare(b));
}

/** The folders in `list` that `path` names, each with every file under it,
 *  relative to that folder. Nearest the root first, as [`matching`] ranks files.
 *
 *  **The same tail rule as a file**, so `pages/` and
 *  `apps/editor/pages/` both find `resources/script/angular/apps/editor/pages`,
 *  and a name two folders share answers with both, the way a file name does.
 *  `list` holds files only, so a folder is known by the files under it, and an
 *  empty one is not found.
 *
 *  @param {string[]} list
 *  @param {string} path workspace-relative, with or without its trailing slash
 *  @returns {{ folder: string, files: string[] }[]} */
export function folders(list, path) {
  const dir = path.replace(/\/+$/, '');
  if (!dir) return [];
  /** @type {Map<string, string[]>} */
  const found = new Map();
  for (const p of list) {
    let end = dir.length;
    if (!p.startsWith(`${dir}/`)) {
      const inside = p.indexOf(`/${dir}/`);
      if (inside < 0) continue;
      end += inside + 1;
    }
    const folder = p.slice(0, end);
    const files = found.get(folder) ?? [];
    files.push(p.slice(end + 1));
    found.set(folder, files);
  }
  return [...found]
    .map(([folder, files]) => ({ folder, files: files.sort() }))
    .sort((a, b) => a.folder.length - b.folder.length || a.folder.localeCompare(b.folder));
}

/** What hovering a printed path says it opens: the path from the workspace root,
 *  or how many there are to pick from. Files before folders, because that is the
 *  order a click tries them in.
 *
 *  @param {string[]} files what [`matching`] found
 *  @param {string[]} dirs the folders [`folders`] found
 *  @returns {string | null} */
export function hoverText(files, dirs) {
  const all = files.length ? files : dirs.map((d) => `${d}/`);
  if (all.length < 2) return all[0] ?? null;
  const SHOWN = 8;
  const more = all.length > SHOWN ? [`and ${all.length - SHOWN} more`] : [];
  return [`${all.length} matches, a click lets you pick:`, ...all.slice(0, SHOWN), ...more].join('\n');
}

/** One level of a folder, as a menu draws it: the subfolders, each with the files
 *  under it relative to that subfolder, and then the files directly in it.
 *
 *  @param {string[]} files relative to the folder
 *  @returns {{ dirs: [string, string[]][], files: string[] }} */
export function level(files) {
  /** @type {Map<string, string[]>} */
  const dirs = new Map();
  const here = [];
  for (const f of files) {
    const cut = f.indexOf('/');
    if (cut < 0) { here.push(f); continue; }
    const name = f.slice(0, cut);
    const under = dirs.get(name) ?? [];
    under.push(f.slice(cut + 1));
    dirs.set(name, under);
  }
  return { dirs: [...dirs].sort(([a], [b]) => a.localeCompare(b)), files: here.sort() };
}
