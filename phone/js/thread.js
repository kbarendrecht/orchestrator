// A conversation out of the pages the host sends, and how it is folded for reading.
//
// Nothing is imported, so `tools/check-phone.mjs` drives the folding in node.

/** @typedef {import('../types').Block} Block */
/** @typedef {import('../types').Chat} Chat */
/** @typedef {import('../types').Page} Page */
/** @typedef {Extract<Block, { kind: 'tool' }>} Tool */

/** What is drawn. `key` names it for as long as it is there.
 *  @typedef {{ key: string, kind: 'you' | 'agent' | 'note', block: Block }
 *    | { key: string, kind: 'tools', blocks: Tool[] }
 *    | { key: string, kind: 'work', label: string, inside: Item[] }} Item */

/** A page on top of what is here. Another conversation, or a page with no words of ours
 *  before it, replaces it. */
export function merge(/** @type {Chat | null} */ chat, /** @type {string} */ key, /** @type {Page} */ page, /** @type {'newest' | 'after' | 'before'} */ where) {
  /** @type {Record<string, boolean>} */
  const ended = {};
  for (const e of page.ended) ended[e.id] = e.failed;
  if (!chat || chat.of !== page.of || where === 'newest') {
    return { key, of: page.of, blocks: page.blocks, ended, start: page.start, end: page.end };
  }
  const before = where === 'before';
  return {
    ...chat,
    blocks: before ? [...page.blocks, ...chat.blocks] : [...chat.blocks, ...page.blocks],
    ended: { ...chat.ended, ...ended },
    start: before ? page.start : chat.start,
    end: before ? chat.end : page.end,
  };
}

const keyOf = (/** @type {Block} */ b) => `${b.at}.${b.n}`;

/** Tools in a row are one line, because a turn has dozens. */
function grouped(/** @type {Block[]} */ blocks) {
  /** @type {Item[]} */
  const out = [];
  for (const b of blocks) {
    const last = out.at(-1);
    if (b.kind === 'tool' && last?.kind === 'tools') last.blocks.push(b);
    else if (b.kind === 'tool') out.push({ key: keyOf(b), kind: 'tools', blocks: [b] });
    else out.push({ key: keyOf(b), kind: b.kind, block: b });
  }
  return out;
}

export function lasted(/** @type {number} */ ms) {
  const s = Math.round(ms / 1000);
  if (s < 60) return `${Math.max(1, s)}s`;
  const m = Math.round(s / 60);
  return m < 60 ? `${m}m` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** One turn: the steps of a finished one behind "Worked for 6m", with the last thing the
 *  agent said under it. One that still goes on is drawn in full, because that is what you
 *  came to see; so is one that ended with no words, where the steps are all there is. */
function turn(/** @type {Block | null} */ asked, /** @type {Block[]} */ blocks, /** @type {boolean} */ done) {
  const last = blocks.map((b) => b.kind).lastIndexOf('agent');
  // A note after the answer is why it ended, and stays in sight.
  if (!done || last < 1) return grouped(blocks);
  const steps = blocks.slice(0, last);
  const from = Date.parse(asked?.when ?? steps[0]?.when ?? '');
  const to = Date.parse(blocks[last]?.when ?? '');
  const label = to > from ? `Worked for ${lasted(to - from)}` : 'Worked';
  return [
    { key: `work ${keyOf(/** @type {Block} */ (steps[0]))}`, kind: /** @type {const} */ ('work'), label, inside: grouped(steps) },
    ...grouped(blocks.slice(last)),
  ];
}

/** The whole conversation. `going` is whether its last turn still goes on. */
export function items(/** @type {Block[]} */ blocks, /** @type {boolean} */ going) {
  /** @type {Item[]} */
  const out = [];
  /** @type {Block | null} */
  let asked = null;
  /** @type {Block[]} */
  let open = [];
  for (const b of blocks) {
    if (b.kind !== 'you') {
      open.push(b);
      continue;
    }
    out.push(...turn(asked, open, true), { key: keyOf(b), kind: 'you', block: b });
    asked = b;
    open = [];
  }
  return out.concat(turn(asked, open, !going));
}

/** What the agent suggests you answer, when it is your turn. */
export function replies(/** @type {Block[]} */ blocks) {
  const last = blocks.filter((b) => b.kind !== 'note').at(-1);
  return last?.kind === 'agent' ? last.replies.slice(0, 3) : [];
}

const VERBS = /** @type {const} */ ([
  [/^(Read|NotebookRead|view_file)$/, 'read', 'file'],
  [/^(Edit|MultiEdit|Write|NotebookEdit|apply_patch|write_file|replace)$/, 'edited', 'file'],
  [/^(Bash|exec_command|shell|run_command|run_shell_command)$/, 'ran', 'command'],
  [/^(Grep|Glob|WebSearch|grep_search|codebase_search)$/, 'searched', 'time'],
]);

/** "Read 4 files, ran 1 command". */
export function summary(/** @type {Tool[]} */ tools) {
  /** @type {Map<string, number>} */
  const counts = new Map();
  for (const t of tools) {
    const [, verb, what] = VERBS.find(([name]) => name.test(t.name)) ?? [null, 'used', 'tool'];
    counts.set(`${verb} ${what}`, (counts.get(`${verb} ${what}`) ?? 0) + 1);
  }
  const said = [...counts].map(([k, n]) => k.replace(' ', ` ${n} `) + (n === 1 ? '' : 's')).join(', ');
  return said.charAt(0).toUpperCase() + said.slice(1);
}

/** A tool's input as the lines of a change, or `null` for one that changes no file.
 *  @returns {{ file: string, lines: string[] } | null} */
export function change(/** @type {any} */ input) {
  const patch = typeof input === 'string' ? input : input?.patch ?? input?.input;
  if (typeof patch === 'string' && patch.includes('*** Begin Patch')) {
    const file = /\*\*\* (?:Update|Add|Delete) File: (.*)/.exec(patch)?.[1] ?? '';
    return { file, lines: patch.split('\n').filter((l) => !l.startsWith('***')) };
  }
  const file = input?.file_path ?? input?.path ?? '';
  const lines = (/** @type {string} */ mark, /** @type {unknown} */ text) =>
    (typeof text === 'string' && text ? text.replace(/\n$/, '').split('\n').map((l) => mark + l) : []);
  const edits = Array.isArray(input?.edits) ? input.edits : [input];
  if (edits.every((/** @type {any} */ e) => typeof e?.new_string === 'string')) {
    return { file, lines: edits.flatMap((/** @type {any} */ e) => [...lines('-', e.old_string), ...lines('+', e.new_string)]) };
  }
  return typeof input?.content === 'string' && file ? { file, lines: lines('+', input.content) } : null;
}

/** Which of the lines written here the host has by now: in the conversation, or waiting.
 *  The rest stay, and are drawn.
 *  @param {import('../types').Line[]} lines @param {Chat | null} chat @param {import('../types').Waiting[]} queue */
export function unheard(lines, chat, queue) {
  /* What is left of each prompt once a line was found in it. Lines that waited together go
     in as one prompt, and two that say the same are two. */
  const left = new Map();
  const taken = new Set();
  return lines.filter((l) => {
    const text = l.text.trim();
    const words = (/** @type {Block} */ b) => left.get(b) ?? (b.kind === 'you' ? b.text : '');
    const said = chat?.blocks.find((b) => (chat.of !== l.of || b.at >= l.after) && words(b).includes(text));
    if (said) {
      left.set(said, words(said).replace(text, () => ''));
      return false;
    }
    const waits = queue.find((q) => !taken.has(q) && q.text.trim() === text);
    taken.add(waits);
    return !waits;
  });
}
