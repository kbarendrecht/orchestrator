// The automations page: rules that start an agent when a pull request or a review
// changes, a story arrives, or at a time. A table of the rules, an editor for one, and that rule's last runs.
//
// **A page beside the rail, not a tab in Settings.** The rail stays up because the
// sessions the rules start are in it.
//
// **Every open project is on it, each with its own rules.** It followed the selected
// session's project once, and a rule in another project looked deleted. A rule still
// belongs to one project, so whatever touches one is told which: `at`, a path.
//
// The page never decides whether a rule may start or be saved: `trigger.rs` does, and
// its refusal is the toast. What is repeated here is only what keeps you from picking
// something that would be refused.

import { badgeKey, checkoutBadge } from './badges.js';
import { leave as fade, turnIn, $, borrowFocus, callOn, CHECKOUTS, chooseBox, closeLegend, el, emptyState, getOn, icon, onSelection, openMenu, reason, returnFocus, selected, setPendingSelect, snapshotOf, toast, unchanged, foldOut, growIn, settle } from './core.js';

/** @typedef {import('../snapshot').Rule} Rule */
/** @typedef {import('../snapshot').RuleRun} Run */
/** @typedef {import('../snapshot').RuleTrigger} Trigger */
/** @typedef {import('../snapshot').RuleCondition} Condition */
/** @typedef {import('../snapshot').RuleAction} Action */
/** @typedef {import('../snapshot').RuleSchedule} Schedule */
/** @typedef {import('../snapshot').RuleChoices} Choices */
/** @typedef {import('../snapshot').TriggerKind} Kind */
/** @typedef {import('../snapshot').RuleWatch} Watch */
/** @typedef {import('../repo').TrackerBoard} Board */
/** @typedef {'pr' | 'clock' | 'story' | 'epic'} Source */
/** @typedef {'when' | 'if' | 'do'} Part */
/** @typedef {{ label: string, key: string, options?: [any, string][], number?: [number, number], long?: boolean, pick?: keyof Board, labels?: boolean, date?: boolean }} Field
 *    One control of a card's settings. `options` is a select of value and word, and `pick`
 *    one of what the tracker has. */
/** @typedef {{ group: string, glyph: string, name: string, about: string, say: (c: any) => string, fields: Field[], make: () => any }} Def */

/** 16px line icons, one path each. @type {Record<string, string>} */
const GLYPH = {
  bolt: 'M9 1.8 3.4 9h4L6.8 14.2 12.6 7h-4z',
  pr: 'M4.5 5.5v5M4.5 5.5a1.6 1.6 0 1 0 0-3.2 1.6 1.6 0 0 0 0 3.2ZM4.5 13.7a1.6 1.6 0 1 0 0-3.2 1.6 1.6 0 0 0 0 3.2ZM11.5 13.7a1.6 1.6 0 1 0 0-3.2 1.6 1.6 0 0 0 0 3.2ZM11.5 10.5V6.2a2 2 0 0 0-2-2H7.7M9.2 2.6 7.6 4.2l1.6 1.6',
  red: 'M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM6 6l4 4M10 6l-4 4',
  msg: 'M2.5 3.5h11v7.5H7l-3 2.5V11H2.5z',
  conflict: 'M8 2.5 14 13H2zM8 6.8v2.8M8 11.4v.1',
  merge: 'M4.5 5.6v4.8M4.5 5.5a1.6 1.6 0 1 0 0-3.2 1.6 1.6 0 0 0 0 3.2ZM4.5 13.7a1.6 1.6 0 1 0 0-3.2 1.6 1.6 0 0 0 0 3.2ZM11.7 9.9a1.6 1.6 0 1 0 0-3.2 1.6 1.6 0 0 0 0 3.2ZM4.6 5.6c.4 2 2.4 2.7 5.4 2.7',
  eye: 'M1.6 8S4 3.8 8 3.8 14.4 8 14.4 8 12 12.2 8 12.2 1.6 8 1.6 8ZM8 9.8a1.8 1.8 0 1 0 0-3.6 1.8 1.8 0 0 0 0 3.6Z',
  page: 'M4 2h5.5L12.5 5v9H4zM6.3 7.5h4M6.3 10.3h4',
  clock: 'M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM8 4.8V8l2.2 1.4',
  branch: 'M2.5 4h11M4.5 8h7M6.5 12h3',
  tag: 'M2.5 2.5H8l5.5 5.5L8 13.5 2.5 8zM5.4 5.4v.1',
  user: 'M8 7.6a2.6 2.6 0 1 0 0-5.2 2.6 2.6 0 0 0 0 5.2ZM3 13.7c.4-2.6 2.3-4 5-4s4.6 1.4 5 4',
  story: 'M4 2.5h8v11L8 10.6 4 13.5z',
  stack: 'M8 2.2 14 5.4 8 8.6 2 5.4zM2.6 8.4 8 11.2l5.4-2.8M2.6 11 8 13.8 13.4 11',
  run: 'M2.5 3h11v10h-11zM5 6.2 7 8l-2 1.8M8.5 10h2.5',
  pen: 'M3 13l.6-2.8L10.8 3 13 5.2 5.8 12.4z',
  ok: 'M3.5 8.5 6.5 11.5 12.5 4.8',
  gauge: 'M2.5 11.5a5.9 5.9 0 1 1 11 0M8 10.2l2.6-3.7M8 10.3v.1',
  dots: 'M8 3.5v.1M8 8v.1M8 12.5v.1',
  plus: 'M8 3v10M3 8h10',
  back: 'M10 3 5 8l5 5',
  x: 'M4 4l8 8M12 4l-8 8',
};

/** @type {Field} */
const BASE = { label: 'Base branch', key: 'base' };
const into = (/** @type {any} */ t) => (t.base ? ` for ${t.base}` : '');

/** The keys every trigger has. All of them, as the daemon writes them back: a rule you just
 *  saved is compared with that. */
const BLANK = { base: null, clock: null, watch: null, tries: null, parent_text: null, over: null, off: false };

/** @type {(kind: Kind, glyph: string, name: string, about: string, fields?: Field[], start?: object) => Def} */
const trigger = (kind, glyph, name, about, fields = [], start = {}) => ({
  group: kind.startsWith('review.') ? 'Reviews' : 'Pull requests',
  glyph, name, about,
  say: (t) => name + into(t),
  fields: [BASE, ...fields],
  make: () => ({ ...BLANK, type: kind, ...start }),
});

/** @type {Field} */
const TRIES = { label: 'Give up after', key: 'tries', options: [1, 2, 3, 5, 10].map((n) => [n, n === 1 ? '1 failed try' : `${n} failed tries in a row`]) };

const WEEK = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];

function daysSay(/** @type {boolean[]} */ days) {
  const on = WEEK.filter((_, i) => days[i]);
  const set = days.map(Number).join('');
  if (set === '1111111') return 'every day';
  if (set === '1111100') return 'on weekdays';
  if (set === '0000011') return 'in the weekend';
  return on.length ? `on ${on.join(', ')}` : 'on no day';
}

/** `2026-12-25`, as the daemon and a date box write it. */
const isoDay = (/** @type {Date} */ d) => [d.getFullYear(), d.getMonth() + 1, d.getDate()].map((n) => String(n).padStart(2, '0')).join('-');

/** @returns {Date | null} */
function dayFrom(/** @type {string} */ iso) {
  const [, y, m, d] = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso) ?? [];
  const at = y ? new Date(Number(y), Number(m) - 1, Number(d)) : null;
  return at && isoDay(at) === iso ? at : null;
}

const weeksSay = (/** @type {Schedule} */ c) => `${daysSay(c.days)}${c.weeks > 1 ? `, every ${c.weeks} weeks` : ''}`;

/** The clock triggers that ask which weekdays. */
const HAS_DAYS = ['clock.at', 'clock.every', 'clock.limit'];

/** @type {(kind: Kind, name: string, about: string, start: object, fields: Field[], say: (c: Schedule) => string) => Def} */
const clock = (kind, name, about, start, fields, say) => ({
  group: 'Clock', glyph: 'clock', name, about, fields,
  say: (t) => (HAS_DAYS.includes(kind) ? `${say(t.clock)} ${weeksSay(t.clock)}` : say(t.clock)),
  make: () => ({
    ...BLANK, type: kind,
    clock: {
      days: WEEK.map((_, i) => i < 5), from: '08:00', to: '', hours: 0,
      weeks: 1, date: isoDay(new Date()), month_day: 0, ...start,
    },
  }),
});

const MONTH_DAYS = /** @type {[any, string][]} */ ([[0, 'the last workday'], ...Array.from({ length: 31 }, (_, i) => [i + 1, `day ${i + 1}`])]);
const WEEKS = /** @type {[any, string][]} */ ([[1, 'every week'], [2, 'every 2 weeks'], [3, 'every 3 weeks'], [4, 'every 4 weeks']]);
const TIME = { label: 'Time', key: 'from' };

const watched = (/** @type {{ watch?: Watch | null }} */ c) => c.watch?.name || '…';

/** @type {(kind: Kind, glyph: string, name: string, about: string, fields: Field[], say: (t: Trigger) => string) => Def} */
const story = (kind, glyph, name, about, fields, say) => ({
  group: 'Stories', glyph, name, about, fields, say,
  make: () => ({ ...BLANK, type: kind, watch: fields.length ? { id: '', name: '', over: 10 } : null }),
});

/** @type {Field} */
const EPIC = { label: 'Epic', key: 'watch', pick: 'epics' };

/** @type {Record<Kind, Def>} */
const TRIGGERS = {
  'pr.opened': trigger('pr.opened', 'pr', 'A pull request opens', 'Also when a draft becomes ready'),
  'pr.checks_red': trigger('pr.checks_red', 'red', 'Checks turn red', 'On a commit they were not red on before', [TRIES], { tries: 3 }),
  'pr.needs_you': trigger('pr.needs_you', 'msg', 'Review threads wait on me', 'A reviewer wrote on my pull request'),
  'pr.conflict': trigger('pr.conflict', 'conflict', 'A conflict appears', 'The pull request no longer merges'),
  'pr.merged': trigger('pr.merged', 'merge', 'A pull request merges', 'One with a worktree or a session here'),
  'pr.parent_merged': trigger('pr.parent_merged', 'stack', 'The pull request under it merges', 'Mine is built on it, directly or further down',
    [{ label: 'Also when the description names it after', key: 'parent_text' }]),
  'review.requested': trigger('review.requested', 'eye', 'My review is requested', 'By name or through a team'),
  'review.waiting': {
    ...trigger('review.waiting', 'stack', 'Reviews wait on me', 'Keeps a few open, and starts the next when I finish one',
      [{ label: 'More reviews than', key: 'over', number: [0, 99] }], { over: 3 }),
    say: (t) => `${t.over === 0 ? 'A review waits on me' : `More than ${t.over ?? 3} reviews wait on me`}${into(t)}`,
  },
  'clock.at': clock('clock.at', 'At a time', 'Once a day, on the days you choose', {},
    [TIME], (c) => `At ${c.from}`),
  'clock.every': clock('clock.every', 'Every few hours', 'Between two times, on the days you choose',
    { from: '09:00', to: '17:00', hours: 2 },
    [{ label: 'Hours between', key: 'hours', number: [1, 12] }, { label: 'From', key: 'from' }, { label: 'Until', key: 'to' }],
    (c) => `Every ${c.hours === 1 ? 'hour' : `${c.hours} hours`} from ${c.from} to ${c.to}`),
  'clock.month': clock('clock.month', 'Once a month', 'On a day of the month, or its last workday', {},
    [{ label: 'Day', key: 'month_day', options: MONTH_DAYS }, TIME], (c) => `At ${c.from} on ${word(MONTH_DAYS, c.month_day)} of the month`),
  'clock.once': clock('clock.once', 'On a date', 'Once, and never again', {},
    [{ label: 'Date', key: 'date', date: true }, TIME],
    (c) => `At ${c.from} on ${dayFrom(c.date)?.toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric' }) ?? '…'}`),
  'clock.limit': clock('clock.limit', 'The Claude limit starts again', 'When a new session limit begins, on the days you choose',
    { days: WEEK.map(() => true) }, [], () => 'The Claude limit starts again'),
  'story.added': story('story.added', 'story', 'A story is added to an epic', 'Starts for each story, one at a time', [EPIC],
    (t) => `A story is added to ${watched(t)}`),
  'story.assigned': story('story.assigned', 'user', 'A story is assigned to me', 'Starts for each story, one at a time', [],
    () => 'A story is assigned to me'),
  'story.state': story('story.state', 'story', 'A story moves to a state', 'Starts for each story, one at a time',
    [{ label: 'State', key: 'watch', pick: 'states' }], (t) => `A story moves to ${watched(t)}`),
  'epic.over': story('epic.over', 'stack', 'An epic holds more than some stories', 'Starts once, for all its open stories together',
    [EPIC, { label: 'More open stories than', key: 'over', number: [0, 9999] }],
    (t) => `${watched(t)} holds more than ${t.watch?.over} open stories`),
};

/** What a trigger is about. A rule listens to one of these. @type {(kind: Kind) => Source} */
const sourceOf = (kind) => (kind.startsWith('clock.') ? 'clock' : kind.startsWith('story.') ? 'story' : kind.startsWith('epic.') ? 'epic' : 'pr');

const LESS_MORE = /** @type {[any, string][]} */ ([['less', 'less than'], ['more', 'more than']]);
const FEWER_MORE = /** @type {[any, string][]} */ ([['less', 'fewer than'], ['more', 'more than']]);
const IS_NOT = /** @type {[any, string][]} */ ([[false, 'is not'], [true, 'is']]);
const word = (/** @type {[any, string][]} */ of, /** @type {any} */ v) => of.find(([x]) => x === v)?.[1] ?? '';

/** @type {(type: string, group: string, glyph: string, name: string, about: string, start: object, fields: Field[], say: (c: any) => string) => [string, Def]} */
const test = (type, group, glyph, name, about, start, fields, say) =>
  [type, { group, glyph, name, about, fields, say, make: () => ({ type, off: false, ...start }) }];

const usage = (/** @type {'claude' | 'codex'} */ agent, /** @type {string} */ name) => test(
  `usage.${agent}`, 'Usage', 'gauge', `${name} usage`, 'How much of the current session limit is used',
  { is: 'less', percent: 80 },
  [{ label: 'Used', key: 'is', options: LESS_MORE }, { label: 'Percent of the session limit', key: 'percent', number: [1, 100] }],
  (c) => `${name} used ${word(LESS_MORE, c.is)} ${c.percent}% of its session`);

const DAYS = /** @type {[any, string][]} */ ([['weekday', 'a weekday'], ['weekend', 'in the weekend']]);
const CHECKS = /** @type {[any, string][]} */ ([['green', 'are green'], ['red', 'are red'], ['running', 'still run']]);
const CHANGES = /** @type {[any, string][]} */ ([[false, 'No reviewer asks'], [true, 'A reviewer asks']]);
const PREFIX = /** @type {[any, string][]} */ ([[true, 'starts with'], [false, 'does not start with']]);
const AGAIN = /** @type {[any, string][]} */ ([[false, 'did not review'], [true, 'reviewed']]);
const AUTHOR = /** @type {[any, string][]} */ ([[true, 'is'], [false, 'is not']]);
const HAS = /** @type {[any, string][]} */ ([[true, 'has'], [false, 'does not have']]);
const OWNER = /** @type {[any, string][]} */ ([['nobody', 'nobody'], ['me', 'me'], ['other', 'somebody else']]);

/** @type {Record<string, Def>} */
const TESTS = Object.fromEntries([
  usage('claude', 'Claude'),
  usage('codex', 'Codex'),
  test('session.none', 'Agents', 'run', 'No session is open for it', 'Your own work on it stays untouched', {}, [], () => 'No session is open for it'),
  test('agents.working', 'Agents', 'run', 'Agents at work', 'How many work at the same time in this project', { below: 3 },
    [{ label: 'Fewer than', key: 'below', number: [1, 99] }], (c) => `Fewer than ${c.below} agents work`),
  test('main.free', 'Agents', 'branch', 'Main is free', 'No session holds the main checkout', {}, [], () => 'Main is free'),
  test('me.away', 'Agents', 'user', 'I am away', 'I did not touch the app for some time', { minutes: 15 },
    [{ label: 'Minutes', key: 'minutes', number: [1, 1440] }], (c) => `I am away for ${c.minutes} minutes`),
  test('clock.time', 'Clock', 'clock', 'Time of day', 'On the clock of this computer', { from: '18:00', to: '08:00' },
    [{ label: 'After', key: 'from' }, { label: 'Before', key: 'to' }], (c) => `The time is between ${c.from} and ${c.to}`),
  test('clock.day', 'Clock', 'clock', 'Day of the week', 'A weekday, or the weekend', { is: 'weekday' },
    [{ label: 'Day', key: 'is', options: DAYS }], (c) => `It is ${word(DAYS, c.is)}`),
  test('pr.draft', 'Pull requests', 'pen', 'Draft', 'Whether it is one', { is: false },
    [{ label: 'It', key: 'is', options: IS_NOT }], (c) => `It ${word(IS_NOT, c.is)} a draft`),
  test('pr.checks', 'Pull requests', 'ok', 'Checks', 'Green, red or running', { is: 'green' },
    [{ label: 'The checks', key: 'is', options: CHECKS }], (c) => `The checks ${word(CHECKS, c.is)}`),
  test('pr.threads', 'Pull requests', 'msg', 'Open review threads', 'How many are not resolved', { is: 'less', count: 5 },
    [{ label: 'It has', key: 'is', options: FEWER_MORE }, { label: 'Threads', key: 'count', number: [0, 999] }],
    (c) => `It has ${word(FEWER_MORE, c.is)} ${c.count} open threads`),
  test('pr.changes_requested', 'Pull requests', 'eye', 'Changes requested', 'What the reviewers decided', { is: false },
    [{ label: 'For changes', key: 'is', options: CHANGES }], (c) => `${word(CHANGES, c.is)} for changes`),
  test('pr.stacked', 'Pull requests', 'merge', 'Stack', 'It builds on another open pull request', { is: false },
    [{ label: 'It', key: 'is', options: IS_NOT }], (c) => `It ${word(IS_NOT, c.is)} part of a stack`),
  test('pr.branch', 'Pull requests', 'tag', 'Branch name', 'How it starts', { is: true, prefix: 'fix/' },
    [{ label: 'The branch', key: 'is', options: PREFIX }, { label: 'Text', key: 'prefix' }], (c) => `The branch ${word(PREFIX, c.is)} ${c.prefix}`),
  test('pr.label', 'Pull requests', 'tag', 'Label', 'Whether it has one, also for a review', { is: true, label: '' },
    [{ label: 'It', key: 'is', options: HAS }, { label: 'Label', key: 'label', labels: true }], (c) => `It ${word(HAS, c.is)} the label ${c.label || '…'}`),
  test('review.size', 'Reviews', 'page', 'Size', 'How many files changed', { is: 'less', files: 20 },
    [{ label: 'It changes', key: 'is', options: FEWER_MORE }, { label: 'Files', key: 'files', number: [1, 9999] }],
    (c) => `It changes ${word(FEWER_MORE, c.is)} ${c.files} files`),
  test('review.author', 'Reviews', 'user', 'Author', 'Who opened it', { is: true, login: '' },
    [{ label: 'The author', key: 'is', options: AUTHOR }, { label: 'Login', key: 'login' }], (c) => `The author ${word(AUTHOR, c.is)} ${c.login || '…'}`),
  test('review.age', 'Reviews', 'clock', 'Waiting time', 'How long the pull request is open', { hours: 24 },
    [{ label: 'Hours', key: 'hours', number: [1, 9999] }], (c) => `It is open for more than ${c.hours} hours`),
  test('review.again', 'Reviews', 'eye', 'Second look', 'I reviewed it before', { is: false },
    [{ label: 'I', key: 'is', options: AGAIN }], (c) => `I ${word(AGAIN, c.is)} it before`),
  test('story.type', 'Stories', 'tag', 'Story type', 'Bug, feature or chore', { is: true, kind: 'bug' },
    [{ label: 'The story', key: 'is', options: AUTHOR }, { label: 'Type', key: 'kind', options: [['bug', 'a bug'], ['feature', 'a feature'], ['chore', 'a chore']] }],
    (c) => `The story ${word(AUTHOR, c.is)} a ${c.kind}`),
  test('story.label', 'Stories', 'tag', 'Label', 'Whether the story has one', { is: true, label: '' },
    [{ label: 'The story', key: 'is', options: HAS }, { label: 'Label', key: 'label' }], (c) => `The story ${word(HAS, c.is)} the label ${c.label || '…'}`),
  test('story.owner', 'Stories', 'user', 'Owner', 'Me, nobody or somebody else', { is: 'nobody' },
    [{ label: 'The owner is', key: 'is', options: OWNER }], (c) => `The owner is ${word(OWNER, c.is)}`),
  test('story.epic', 'Stories', 'stack', 'Epic', 'Which epic the story is in', { is: true, watch: { id: '', name: '', over: 0 } },
    [{ label: 'The story', key: 'is', options: AUTHOR }, EPIC], (c) => `The story ${word(AUTHOR, c.is)} in ${watched(c)}`),
]);

const WALKTHROUGH = 'orchd:walkthrough';

/** The daemon's own skills, and whether each needs an open pull request of yours. */
const BUILT_IN = /** @type {Record<string, { about: string, mine: boolean }>} */ ({
  'orchd:fix-pr': { about: 'Fix what blocks the pull request, and push', mine: true },
  'orchd:handle-review': { about: 'Fix and answer the review threads', mine: true },
  'orchd:review': { about: 'Read a pull request and report to me', mine: false },
  [WALKTHROUGH]: { about: 'Prepare a review on its own Review tab, for me to read', mine: false },
});

/** The skills that work in the pull request's own worktree and nowhere else. */
const inOwnTree = (/** @type {string | null} */ skill) => skill === WALKTHROUGH || !!(skill && BUILT_IN[skill]?.mine);

/** The key of the action without a skill or a prompt; no skill can have this name. */
const RELABEL = '@labels';

/** @typedef {{ name: string, glyph: string, about: string, fits: (c: Choices) => boolean, make: () => Pick<Rule, 'when' | 'if' | 'do'> }} Template */

const LIMIT = () => ({ ...TESTS['usage.claude']?.make(), percent: 80 });
const ACTION = { agent: /** @type {const} */ ('claude'), model: null, effort: null, skill: null, args: '', prompt: '', in: /** @type {Rule['do']['in']} */ ('own-worktree'), labels: null };

/** Whole rules to start from. Nothing runs before you save one. One that needs something
 *  the project does not have is not offered there. @type {Record<string, Template>} */
const TEMPLATES = {
  '@fix': {
    name: 'Fix my pull requests', glyph: 'conflict', about: 'When the checks turn red or a conflict appears',
    fits: () => true,
    make: () => ({
      when: [TRIGGERS['pr.conflict'].make(), { ...TRIGGERS['pr.checks_red'].make(), tries: 5 }],
      if: [LIMIT()],
      do: { ...ACTION, skill: 'orchd:fix-pr', args: '{pr}', in: 'own-worktree' },
    }),
  },
  '@walk': {
    name: 'Prepare a walkthrough', glyph: 'eye', about: 'Always a few ready to read, and the next when I finish one',
    fits: (c) => c.walkthrough,
    make: () => ({
      when: [{ ...TRIGGERS['review.waiting'].make(), over: 0 }],
      if: [LIMIT()],
      do: { ...ACTION, skill: WALKTHROUGH, args: '{pr}', in: 'own-worktree' },
    }),
  },
  '@attack': {
    name: 'Attack scan', glyph: 'clock', about: 'Run attack-scan every day, at 09:00 and 16:00',
    fits: (c) => c.skills.some((s) => s.name === 'attack-scan'),
    make: () => ({
      when: ['09:00', '16:00'].map((from) => {
        const t = TRIGGERS['clock.at'].make();
        return { ...t, clock: { ...t.clock, from, days: WEEK.map(() => true) } };
      }),
      if: [],
      do: { ...ACTION, prompt: '/attack-scan', in: 'new-worktree' },
    }),
  },
};

const HEAD = { when: 'When', if: 'And if', do: 'Then do' };
const NOTE = { when: 'one of these happens', if: 'all of these are true (optional)', do: '' };
const NOUN = { when: 'trigger', if: 'condition', do: 'action' };

const state = {
  /** The project of the rule in the editor. */
  at: '',
  /** The rule in the editor, a copy; `null` is the table. @type {Rule | null} */
  draft: null,
  /** The draft as it was opened, to know whether you changed it. */
  was: '',
  /** The card whose settings are open. @type {{ part: Part, i: number } | null} */
  card: null,
  /** The add dialog. @type {{ part: Part, q: string, group: string } | null} */
  adding: null,
  /** By project. @type {Map<string, Choices>} */
  choices: new Map(),
  /** The epics and states of the tracker, asked for when a card needs them, or why they
   *  could not be read. @type {Board | string | null} */
  board: null,
  saving: false,
  /** The session you opened from a rule's run, and the rule, for the way back.
   *  @type {{ session: string, at: string, rule: string } | null} */
  from: null,
};
const drawnList = { sig: null, name: 'automations' };
const drawnRuns = { sig: null, name: 'automation runs' };

const view = (/** @type {string} */ at) => snapshotOf(at)?.automations ?? null;
/** The open projects, in the rail's order, once their daemon has said what it has. */
const projects = () => CHECKOUTS.filter((c) => view(c.path));
/** Where to send it, looked up at the press: a daemon that restarted has another port. */
function daemonOf(/** @type {string} */ at) {
  const c = CHECKOUTS.find((x) => x.path === at);
  if (!c) throw new Error('that project is not open any more');
  return c;
}
const rulesOf = (/** @type {string} */ at) => view(at)?.rules ?? { revision: 0, rules: [] };
const savedIn = (/** @type {string} */ at, /** @type {string | undefined} */ id) => rulesOf(at).rules.find((r) => r.id === id);
/** The rule in the editor, as its project has it. */
const saved = (/** @type {string | undefined} */ id) => savedIn(state.at, id);
const choicesNow = () => state.choices.get(state.at);
const runsOf = (/** @type {string} */ at, /** @type {string} */ id) => (view(at)?.runs ?? []).filter((r) => r.rule === id);

/** A rule as text to compare, with its keys in one order: the daemon writes them in
 *  another than the page does, so a rule you just saved read as somebody else's edit
 *  and closed the card you were in. */
const same = (/** @type {Rule} */ r) => JSON.stringify(r, (_k, v) =>
  (v && typeof v === 'object' && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1))) : v));
const dirty = () => !!state.draft && same(state.draft) !== state.was;

/** What a rule listens to, by its first trigger that is on. */
const kindOf = (/** @type {Rule} */ r) => (r.when.find((t) => !t.off) ?? r.when[0])?.type;

/** What a rule listens to. All its triggers share one. @returns {Source} */
const source = (/** @type {Rule} */ r) => (r.when[0] ? sourceOf(r.when[0].type) : 'pr');
const onClock = (/** @type {Rule} */ r) => source(r) === 'clock';

const minuteOf = (/** @type {string} */ hhmm) => {
  const [, h, m] = /^(\d{1,2}):(\d{1,2})$/.exec(hhmm) ?? [];
  return h && m && Number(h) < 24 && Number(m) < 60 ? Number(h) * 60 + Number(m) : null;
};

/** The Monday `at` is in the week of, as a number of weeks. */
const weekOf = (/** @type {Date} */ at) => Math.floor((Date.UTC(at.getFullYear(), at.getMonth(), at.getDate()) / DAY + 3) / 7);

/** Whether the trigger starts on `day`, as `Schedule::on_day` has it. */
function onDay(/** @type {Kind} */ kind, /** @type {Schedule} */ c, /** @type {Date} */ day) {
  if (kind === 'clock.once') return isoDay(day) === c.date;
  if (kind === 'clock.month') {
    const last = new Date(day.getFullYear(), day.getMonth() + 1, 0);
    if (c.month_day) return day.getDate() === Math.min(c.month_day, last.getDate());
    while (last.getDay() % 6 === 0) last.setDate(last.getDate() - 1);
    return day.getDate() === last.getDate();
  }
  if (!c.days[(day.getDay() + 6) % 7]) return false;
  if (c.weeks <= 1) return true;
  const from = dayFrom(c.date);
  return !!from && (weekOf(day) - weekOf(from)) % c.weeks === 0;
}

/** The next `n` times a rule on the clock starts. For the eye: the daemon decides, in
 *  `Schedule::minutes`. @returns {Date[]} */
function nextStarts(/** @type {Rule} */ r, /** @type {number} */ n) {
  const now = new Date();
  const out = new Set();
  const single = /** @type {number[]} */ ([]);
  const reset = choicesNow()?.claude?.resets_at;
  for (const t of r.when) {
    const one = t.type === 'clock.limit' && reset ? new Date(reset * 1000)
      : t.type === 'clock.once' && t.clock ? dayFrom(t.clock.date) : null;
    if (!one || !t.clock || t.off) continue;
    if (t.type === 'clock.once') one.setMinutes(minuteOf(t.clock.from) ?? NaN);
    if (one > now && onDay(t.type, t.clock, one)) single.push(one.getTime());
  }
  // Half a year holds five months, and five times four weeks.
  for (let d = 0; d < 185 && out.size < n; d++) {
    const day = new Date(now.getFullYear(), now.getMonth(), now.getDate() + d);
    for (const t of r.when) {
      const c = t.clock;
      if (t.off || !c || t.type === 'clock.once' || t.type === 'clock.limit' || !onDay(t.type, c, day)) continue;
      const from = minuteOf(c.from);
      const to = t.type === 'clock.every' ? minuteOf(c.to) : from;
      if (from === null || to === null) continue;
      for (let m = from; m <= to; m += Math.max(1, c.hours) * 60) {
        const at = new Date(day.getFullYear(), day.getMonth(), day.getDate(), 0, m);
        if (at > now) out.add(at.getTime());
      }
    }
  }
  return [...new Set([...out, ...single])].sort((a, b) => a - b).slice(0, n).map((ms) => new Date(ms));
}

const hhmm = (/** @type {Date} */ at) => at.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });

/** The day of a start that is to come. */
function dayOf(/** @type {Date} */ at) {
  const days = Math.round((new Date(at).setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / DAY);
  if (days < 2) return days ? 'Tomorrow' : 'Today';
  const month = days < 28 ? '' : ` ${at.toLocaleDateString('en', { month: 'short' })}`;
  return `${at.toLocaleDateString('en', { weekday: 'short' })} ${at.getDate()}${month}`;
}

/** Whether the condition `key` can be asked of every trigger. */
function fits(/** @type {Rule} */ r, /** @type {string} */ key) {
  const group = TESTS[key]?.group;
  if (key === 'session.none') return source(r) === 'pr' || source(r) === 'story';
  if (key === 'pr.label') return source(r) === 'pr';
  if (group === 'Stories') return source(r) === 'story';
  if (group !== 'Pull requests' && group !== 'Reviews') return true;
  return r.when.every((t) => t.off || TRIGGERS[t.type].group === group);
}

const pic = (/** @type {string} */ name, cls = 'autoic') => icon(cls, 1.35, GLYPH[name] ?? '');
const tile = (/** @type {string} */ name) => pic(name, 'autotile');

/** @param {string} glyph @param {string} label @param {(e: MouseEvent) => void} run */
function iconButton(glyph, label, run) {
  const b = el('button', 'autoib');
  b.type = 'button';
  b.setAttribute('aria-label', label);
  b.append(pic(glyph));
  b.onclick = (e) => { e.stopPropagation(); run(e); };
  return b;
}

/** @param {string} label @param {() => void} run */
function button(label, run) {
  const b = el('button', 'autob', label);
  b.type = 'button';
  b.onclick = run;
  return b;
}

function toggle(/** @type {string} */ at, /** @type {Rule} */ r) {
  const b = el('button', 'autosw');
  b.type = 'button';
  b.setAttribute('role', 'switch');
  b.setAttribute('aria-checked', String(r.on));
  b.setAttribute('aria-label', `${r.name} on`);
  b.onclick = (e) => {
    e.stopPropagation();
    const on = !savedIn(at, r.id)?.on;
    void save(at, rulesOf(at).rules.map((x) => (x.id === r.id ? { ...x, on } : x))).then((ok) => {
      // Only the switch: an unsaved edit in the same rule stays unsaved.
      if (!ok || state.draft?.id !== r.id) return;
      const was = JSON.parse(state.was);
      state.draft.on = was.on = on;
      state.was = same(was);
    });
  };
  return b;
}

/* ---------- opening, leaving, and the way back ---------- */

export const isOpen = () => !$('autopage').hidden;

export function open() {
  if (!projects().length) return;
  borrowFocus('automations');
  closeLegend();
  // The window's own buttons are drawn over this page's header, which leaves room.
  $('autopage').style.setProperty('--wctl', `${$('wctl').offsetWidth}px`);
  $('autopage').hidden = false;
  document.body.classList.add('autoopen');
  $('autobtn').setAttribute('aria-expanded', 'true');
  for (const c of projects()) void loadChoices(c.path);
  drawnList.sig = null;
  render();
  $('autopage').focus({ preventScroll: true });
}

/** An unsaved rule stays in the editor for when you come back. */
export function close() {
  /* The page has the keyboard itself, and hiding what has it settles the styles there
     and then: gone for that moment, it would play its opening again as it fades. */
  $('autopage').blur();
  $('autopage').hidden = true;
  fade($('autopage'));
  document.body.classList.remove('autoopen');
  $('autobtn').setAttribute('aria-expanded', 'false');
  returnFocus('automations', $('autopage'));
}

/** Escape: the topmost thing goes, and the table is the last of them. */
export function escape() {
  if (state.adding) closeAdd();
  else if (state.card) pickCard(null);
  else if (state.draft) void leave(toList);
  else close();
}

async function loadChoices(/** @type {string} */ at) {
  const inEditor = () => !!state.draft && state.at === at;
  try {
    state.choices.set(at, /** @type {Choices} */ (await getOn(daemonOf(at), '/api/automations/choices')));
    if (!inEditor()) return;
    // The settings on screen show the usage and the branches, unless you are in them.
    if (state.card && !$('autoside').contains(document.activeElement)) drawSide();
    if (state.adding) drawFound();
  } catch (e) {
    // Opening a rule there asks again, and that is when it matters.
    if (inEditor()) toast(reason(e), true);
  }
}

/** Ask the tracker what there is to watch. A failure stays on the card, with a way to
 *  try again, because without it the rule cannot be finished. */
async function loadBoard() {
  const { at } = state;
  let got;
  try {
    got = /** @type {Board} */ (await getOn(daemonOf(at), '/api/automations/board'));
  } catch (e) {
    got = reason(e);
  }
  if (state.at !== at) return;
  state.board = got;
  if (state.card) drawSide();
}

function toList() {
  state.draft = null;
  state.card = null;
  drawnList.sig = null;
  render();
  turnIn($('autolist'), -24);
}

function edit(/** @type {string} */ at, /** @type {Rule} */ r) {
  if (state.at !== at) state.board = null;
  state.at = at;
  state.draft = structuredClone(r);
  state.was = same(state.draft);
  state.card = null;
  drawEditor();
  if (!choicesNow()) void loadChoices(at);
}

/** Go somewhere that drops the draft, asking first when there is something in it. */
async function leave(/** @type {() => void} */ then) {
  const d = state.draft;
  if (!d || !dirty()) return then();
  const keep = await chooseBox(`Keep your changes?\n\nYou changed ${d.name} and did not save.`, { ok: 'Save', other: 'Discard' });
  if (keep === null) return;
  if (keep && !(await saveDraft())) return;
  then();
}

/** Show the session a rule started, and remember the way back to the rule. */
function openSession(/** @type {string} */ at, /** @type {Run} */ run) {
  if (!run.session) return;
  state.from = { session: run.session, at, rule: run.rule };
  close();
  setPendingSelect(run.session);
  drawBack();
}

/** The button in the session's bar that goes back to the rule. */
function drawBack() {
  const f = state.from;
  const rule = f && savedIn(f.at, f.rule);
  const b = $('ctxback');
  b.hidden = !rule || selected !== f?.session;
  if (b.hidden || !rule) return;
  b.title = `Back to ${rule.name}`;
  b.setAttribute('aria-label', b.title);
  $('ctxbackname').textContent = rule.name;
}

function goBack() {
  if (state.from) openRule(state.from.at, state.from.rule);
}

/** Open the page on one rule. */
export function openRule(/** @type {string} */ at, /** @type {string} */ id) {
  open();
  const rule = savedIn(at, id);
  // Still in the editor, with what you typed: that is the page you left.
  if (rule && state.draft?.id !== id) void leave(() => edit(at, rule));
}

/* ---------- the page ---------- */

/** Called with every snapshot. */
export function render() {
  const open = projects();
  $('autobtn').hidden = !open.length;
  drawBack();
  if (state.draft && !open.some((c) => c.path === state.at)) {
    // Said, because words you typed are gone with it.
    if (dirty()) toast('the unsaved rule was dropped: its project was closed', true);
    state.draft = null;
    state.card = null;
    state.adding = null;
    drawnList.sig = null;
    $('autoadding').hidden = true;
  }
  if (!isOpen()) return;
  if (!open.length) return close();
  const d = state.draft;
  if (d) {
    const now = saved(d.id);
    // The rule on screen follows the daemon, unless you are writing in it.
    if (now && !dirty() && same(now) !== state.was) edit(state.at, now);
    else drawSide(true);
    // The answer to the first save can come before the snapshot that has the rule, and the
    // bar was drawn without Run now and the switch. Not under your caret in the name.
    if (now && !document.getElementById('autoswitch') && document.activeElement?.id !== 'autotitle') drawActs();
    drawSwitch();
    return;
  }
  drawList();
}

/** The project in the path. */
const crumb = (/** @type {string} */ at) => el('span', 'autocrumb', CHECKOUTS.find((c) => c.path === at)?.name ?? '');

/** @param {HTMLElement[]} path @param {HTMLElement[]} acts */
function drawTop(path, acts) {
  $('autopath').replaceChildren(
    ...path.flatMap((p, i) => (i ? [el('span', 'autosep', '\u203A'), p] : [p])),
  );
  $('autoacts').replaceChildren(...acts, iconButton('x', 'Close automations', close));
}

const DAY = 86_400_000;
/** The clock today, then the day, then the date. */
function when(/** @type {number} */ ms) {
  const at = new Date(ms);
  const midnight = new Date().setHours(0, 0, 0, 0);
  if (ms >= midnight) return hhmm(at);
  if (ms >= midnight - DAY) return 'Yesterday';
  if (ms >= midnight - 6 * DAY) return at.toLocaleDateString('en', { weekday: 'long' });
  return at.toLocaleDateString('en', { day: 'numeric', month: 'short' });
}

const labelLine = (/** @type {{ remove: string, add: string }} */ { remove, add }) =>
  (remove && add ? `Change the label ${remove} to ${add}` : remove ? `Remove the label ${remove}` : `Add the label ${add || '…'}`);
const actionLine = (/** @type {Rule} */ r) => (r.do.labels ? labelLine(r.do.labels) : r.do.skill ? `Run ${r.do.skill.replace(/^orchd:/, '')}` : r.do.prompt);

const ABOUT = 'A rule starts an agent when a pull request or a review changes, a story arrives, or at a time.';

function drawList() {
  const open = projects();
  const all = open.map((c) => ({ at: c.path, name: c.name, badge: badgeKey(c), rules: rulesOf(c.path).rules, runs: view(c.path)?.runs, trouble: view(c.path)?.trouble }));
  // The day is in it, because "Yesterday" is in the table.
  if (unchanged(drawnList, [all, new Date().toDateString()])) return;
  $('autolist').hidden = false;
  $('autoedit').hidden = true;
  const title = el('span', 'autohere', 'Automations');
  const [only] = all;
  if (only && all.length === 1) {
    const add = () => newRule(only.at);
    drawTop([crumb(only.at), title], only.rules.length ? [button('New rule', add)] : []);
    $('autolist').replaceChildren(...(only.rules.length ? ruleGroups(only.at, 'h2') : [emptyState({
      glyph: [GLYPH.bolt ?? ''],
      title: 'No rules yet',
      text: ABOUT,
      action: { label: 'New rule', run: add },
    })]));
    return;
  }
  drawTop([title], []);
  $('autolist').replaceChildren(
    ...(all.some((p) => p.rules.length) ? [] : [el('p', 'autohint autoabout', ABOUT)]),
    ...open.map((c, i) => {
      const p = /** @type {typeof all[number]} */ (all[i]);
      const box = el('section', 'autoproject');
      box.dataset.project = p.at;
      box.setAttribute('aria-label', p.name);
      const add = button('New rule', () => newRule(p.at));
      add.setAttribute('aria-label', `New rule in ${p.name}`);
      const head = el('div', 'autoprojecthead');
      head.append(checkoutBadge(c), el('h2', null, p.name), add);
      box.append(head, ...(p.rules.length ? ruleGroups(p.at, 'h3') : [el('p', 'autohint', 'No rules yet')]));
      return box;
    }),
  );
}

/** One project's rules, by what they listen to.
 *  @param {string} at @param {'h2' | 'h3'} heading */
function ruleGroups(at, heading) {
  const trouble = view(at)?.trouble;
  const groups = new Map(/** @type {[string, Rule[]][]} */ ([['Pull requests', []], ['Reviews', []], ['Stories', []], ['Clock', []]]));
  for (const r of rulesOf(at).rules) {
    const kind = kindOf(r);
    groups.get(kind ? TRIGGERS[kind].group : 'Pull requests')?.push(r);
  }
  const out = /** @type {HTMLElement[]} */ ([]);
  for (const [name, rules] of groups) {
    if (!rules.length) continue;
    out.push(el(heading, 'autogroup', name));
    if (name === 'Stories' && trouble) out.push(el('p', 'autotrouble', `The stories cannot be read: ${trouble}`));
    out.push(...rules.map((r) => ruleRow(at, r)));
  }
  return out;
}

function ruleRow(/** @type {string} */ at, /** @type {Rule} */ r) {
  const row = el('div', 'autorow' + (r.on ? '' : ' off'));
  row.dataset.rule = r.id;
  const kind = kindOf(r);
  const first = r.when.find((t) => !t.off) ?? r.when[0];
  const more = r.when.length > 1 ? ` or ${r.when.length - 1} more` : '';
  const text = el('button', 'autopick');
  text.type = 'button';
  text.append(
    el('span', 'autoname', r.name),
    el('span', 'autosay', `${first && kind ? TRIGGERS[kind].say(first) : ''}${more} → ${actionLine(r)}`),
  );
  text.onclick = () => edit(at, r);
  // The whole row is the target; the button in it is what the keyboard reaches.
  row.onclick = (e) => { if (e.target === row) edit(at, r); };
  row.append(tile(kind ? TRIGGERS[kind].glyph : 'bolt'), text, lastRun(at, r), toggle(at, r), iconButton('dots', `More for ${r.name}`, (e) => ruleMenu(e, at, r, false)));
  return row;
}

/** What a run is about, or nothing for the clock. */
const aboutOf = (/** @type {Run} */ run) => run.about ?? (run.number === null ? '' : `#${run.number}`);

function lastRun(/** @type {string} */ at, /** @type {Rule} */ r) {
  const run = runsOf(at, r.id)[0];
  if (!run) {
    const [next] = r.on ? nextStarts(r, 1) : [];
    return el('span', 'autolast none', next ? `Next: ${dayOf(next)} ${hhmm(next)}` : 'Did not run yet');
  }
  const b = el(run.session ? 'button' : 'span', 'autolast');
  if (run.session) {
    b.title = 'Open the session';
    b.onclick = (e) => { e.stopPropagation(); openSession(at, run); };
  }
  const text = el('span', 'autoran');
  const of = aboutOf(run);
  if (of) text.append(el('span', 'autonum', of), ' ');
  text.append(run.text);
  text.title = run.text;
  b.append(el('span', `autodot ${run.state}`), text, el('span', 'autoat', when(run.at_ms)));
  return b;
}

/** The same verbs on the row and in the editor's bar, which has two of them already. */
function ruleMenu(/** @type {MouseEvent} */ e, /** @type {string} */ at, /** @type {Rule} */ r, /** @type {boolean} */ inEditor) {
  openMenu(e, [
    ...(inEditor ? [] : /** @type {import('./core.js').MenuItem[]} */ ([
      ['Edit', null, () => edit(at, r)],
      runRowOf(e, at, r),
    ])),
    ['Duplicate', null, () => void leave(() => void duplicate(at, r))],
    ['Delete', 'danger', () => void remove(at, r)],
  ]);
}

/** The menu row that runs a rule. A rule about stories asks the tracker first, so its
 *  choice opens after the press. @returns {import('./core.js').MenuItem} */
function runRowOf(/** @type {MouseEvent} */ e, /** @type {string} */ at, /** @type {Rule} */ r) {
  const of = source(r);
  if (of === 'story') return ['Run now', null, () => void pickStory(e, at, r)];
  return ['Run now', null, of === 'pr' ? targets(at, r) : () => void runNow(at, r, {}, '')];
}

async function pickStory(/** @type {MouseEvent} */ e, /** @type {string} */ at, /** @type {Rule} */ r) {
  // Copied before the wait: the event has no `currentTarget` after it, and the menu
  // marks and measures that one.
  const press = /** @type {MouseEvent} */ (/** @type {unknown} */ ({
    clientX: e.clientX, clientY: e.clientY, currentTarget: e.currentTarget ?? e.target, preventDefault() {},
  }));
  try {
    const found = /** @type {import('../repo').Listed[]} */ (await getOn(daemonOf(at), `/api/automations/rule/${r.id}/stories`));
    if (!found.length) return void toast('there is no story to run it for', true);
    openMenu(press, found.slice(0, 30).map((s) => [`${s.id}  ${s.name}`, null, () => void runNow(at, r, { story: s.id }, s.id)]));
  } catch (err) {
    toast(reason(err), true);
  }
}

/** What a rule about pull requests can be run for now, as menu rows. A rule that listens to reviews is
 *  offered the reviews that ask for you.
 *  @returns {import('./core.js').MenuItem[] | null} */
function targets(/** @type {string} */ at, /** @type {Rule} */ r) {
  const s = snapshotOf(at);
  const groups = new Set(r.when.map((t) => TRIGGERS[t.type].group));
  const found = /** @type {{ number: number, title: string }[]} */ ([]);
  if (groups.has('Pull requests')) found.push(...(s?.prs ?? []));
  if (groups.has('Reviews') && s?.reviews.state === 'ok') {
    found.push(...[...s.reviews.actionable, ...s.reviews.blocked].filter((x) => x.requested !== false));
  }
  if (!found.length) return null;
  return found.slice(0, 30).map((p) => [`#${p.number}  ${p.title}`, null, () => void runNow(at, r, { number: p.number }, `#${p.number}`)]);
}

/** @param {string} at @param {Rule} r @param {{ number?: number, story?: string, run?: string }} pick @param {string} what */
async function runNow(at, r, pick, what) {
  try {
    toast(`${r.name} starts${what ? ` for ${what}` : ''}`);
    await callOn(daemonOf(at), `/api/automations/rule/${r.id}/run`, pick);
  } catch (e) {
    toast(reason(e), true);
  }
}

/** Write a project's whole list. Answers whether it was saved. */
async function save(/** @type {string} */ at, /** @type {Rule[]} */ rules) {
  if (state.saving) return false;
  state.saving = true;
  try {
    await callOn(daemonOf(at), '/api/automations', { revision: rulesOf(at).revision, rules });
    return true;
  } catch (e) {
    toast(reason(e), true);
    return false;
  } finally {
    state.saving = false;
  }
}

async function saveDraft() {
  const { draft: d, at } = state;
  if (!d) return false;
  const all = rulesOf(at).rules;
  // The switch is not part of the edit: it has its own save.
  const next = { ...structuredClone(d), on: saved(d.id)?.on ?? d.on };
  const ok = await save(at, saved(d.id) ? all.map((r) => (r.id === d.id ? next : r)) : [...all, next]);
  if (!ok) return false;
  // What you typed while it was on its way is still a change.
  state.was = same(next);
  toast('Rule saved');
  if (state.draft === d) drawActs();
  return true;
}

async function duplicate(/** @type {string} */ at, /** @type {Rule} */ r) {
  const copy = { ...structuredClone(r), id: crypto.randomUUID(), name: `${r.name} copy`, on: false };
  const all = rulesOf(at).rules;
  const i = all.findIndex((x) => x.id === r.id) + 1;
  if (await save(at, [...all.slice(0, i), copy, ...all.slice(i)])) {
    toast('Rule copied, switched off');
    edit(at, copy);
  }
}

async function remove(/** @type {string} */ at, /** @type {Rule} */ r) {
  const before = rulesOf(at).rules;
  if (!(await save(at, before.filter((x) => x.id !== r.id)))) return;
  if (state.draft?.id === r.id) toList();
  toast(`${r.name} deleted`, false, {
    label: 'Undo',
    run: async () => {
      const now = rulesOf(at).rules;
      if (!now.some((x) => x.id === r.id)) await save(at, [...now, r]);
    },
  });
}

function newRule(/** @type {string} */ at) {
  void leave(() => {
    edit(at, {
      id: crypto.randomUUID(), name: 'New rule', on: true, when: [], if: [],
      do: { agent: 'claude', model: null, effort: null, skill: null, args: '', prompt: '', in: 'own-worktree', labels: null },
    });
    openAdd('when');
  });
}

/* ---------- the editor ---------- */

const hasAction = (/** @type {Rule} */ r) => !!r.do.labels || !!r.do.skill || !!r.do.prompt || state.card?.part === 'do';

function drawEditor() {
  const d = state.draft;
  if (!d) return;
  // Out of the table only: a rule opened with the page comes in with the page.
  const turned = !$('autolist').hidden && !$('autopage').getAnimations().some((a) => a.playState === 'running');
  $('autolist').hidden = true;
  $('autoedit').hidden = false;
  if (turned) turnIn($('autoedit'), 24);
  drawActs();
  drawCards();
  drawSide();
}

/** The bar: the way back, the name, and the verbs. */
function drawActs() {
  const d = state.draft;
  if (!d) return;
  const back = iconButton('back', 'Back to all rules', () => void leave(toList));
  back.id = 'autoback';
  const list = el('button', 'autocrumb link', 'Automations');
  list.type = 'button';
  list.onclick = () => void leave(toList);
  const name = el('input', 'autotitle');
  name.id = 'autotitle';
  name.value = d.name;
  name.setAttribute('aria-label', 'Rule name');
  const fit = () => { name.style.width = `${Math.min(300, Math.max(90, name.value.length * 7 + 26))}px`; };
  fit();
  name.oninput = () => { d.name = name.value; fit(); moved(); };
  const go = button('Save', () => void saveDraft());
  go.id = 'autosave';
  const known = saved(d.id);
  const acts = /** @type {HTMLElement[]} */ ([go]);
  if (known) {
    const run = button('Run now', () => {});
    run.onclick = (e) => {
      if (dirty()) return void toast('save the rule first', true);
      const now = saved(d.id) ?? known;
      if (source(now) === 'story') return void pickStory(e, state.at, now);
      if (source(now) !== 'pr') return void runNow(state.at, now, {}, '');
      const rows = targets(state.at, now);
      if (rows) openMenu(e, rows);
      else toast('there is nothing open to run it for', true);
    };
    const sw = el('span');
    sw.id = 'autoswitch';
    acts.push(run, sw, iconButton('dots', 'More', (e) => ruleMenu(e, state.at, saved(d.id) ?? known, true)));
  }
  // Said between the two once there are more projects, because the list is all of them.
  drawTop(projects().length > 1 ? [list, crumb(state.at), name] : [crumb(state.at), list, name], acts);
  $('autopath').prepend(back);
  drawSwitch();
  moved();
}

function drawSwitch() {
  const at = document.getElementById('autoswitch');
  const r = saved(state.draft?.id);
  if (!at || !r || at.querySelector(`[aria-checked="${r.on}"]`)) return;
  at.replaceChildren(toggle(state.at, r));
}

/** Say that the draft moved. Never rebuilds, so the box you type in keeps its caret. */
function moved() {
  const go = document.getElementById('autosave');
  if (go) go.hidden = !dirty();
}

/** What a card says, and what it is drawn with.
 *  @returns {{ glyph: string, name: string, text: string, sub: string, bad: boolean, off: boolean }} */
function cardOf(/** @type {Rule} */ d, /** @type {Part} */ part, /** @type {number} */ i) {
  if (part === 'do' && d.do.labels) {
    return { glyph: 'tag', name: 'Change labels', text: labelLine(d.do.labels), sub: 'Without an agent', bad: false, off: false };
  }
  if (part === 'do') {
    const text = d.do.skill ? `Run ${d.do.skill.replace(/^orchd:/, '')}` : 'Start with a prompt';
    return { glyph: d.do.skill ? 'run' : 'pen', name: d.do.skill?.replace(/^orchd:/, '') ?? 'Prompt', text, sub: firstLine(d), bad: false, off: false };
  }
  const c = /** @type {Trigger | Condition} */ (d[part][i]);
  const def = /** @type {Def} */ (part === 'when' ? TRIGGERS[/** @type {Kind} */ (c.type)] : TESTS[c.type]);
  const bad = part === 'if' && !c.off && !fits(d, c.type);
  return { glyph: def.glyph, name: def.name, text: def.say(c), sub: c.off ? 'Disabled' : bad ? 'Does not fit these triggers' : '', bad, off: c.off };
}

/** As `trigger::Action::line` types it, with the variable left in. */
function firstLine(/** @type {Rule} */ d) {
  const a = d.do;
  if (!a.skill) return a.prompt.trim();
  const slash = a.agent === 'codex' ? '' : '/';
  return `${slash}${a.skill} ${a.args}`.trim();
}

function drawCards() {
  const d = state.draft;
  if (!d) return;
  const out = /** @type {HTMLElement[]} */ ([]);
  for (const part of /** @type {Part[]} */ (['when', 'if', 'do'])) {
    const h = el('div', 'autosec');
    h.append(el('h2', null, HEAD[part]), el('span', 'autohint', NOTE[part]));
    out.push(h);
    const n = part === 'do' ? Number(hasAction(d)) : d[part].length;
    for (let i = 0; i < n; i++) out.push(card(d, part, i));
    if (part === 'do' && n) continue;
    const add = el('button', 'autoaddbtn');
    add.type = 'button';
    add.dataset.part = part;
    add.append(pic('plus'), `Add ${NOUN[part]}`);
    add.onclick = () => openAdd(part);
    out.push(add);
  }
  if (onClock(d)) out.push(startsBox(d));
  $('autocards').replaceChildren(...out);
}

/** What the clock triggers come to, so you see a wrong day before you save it. */
function startsBox(/** @type {Rule} */ d) {
  const box = el('div', 'autonext');
  box.id = 'autonext';
  const next = nextStarts(d, 5);
  const list = el('div', 'autotimes');
  list.append(...next.map((at) => {
    const t = el('div');
    t.append(el('span', 'autoname', hhmm(at)), el('span', 'autosub', dayOf(at)));
    return t;
  }));
  box.append(el('h2', null, 'Next starts'), next.length ? list : el('p', 'autohint', d.when.every((t) => t.type === 'clock.limit')
    ? 'Not known until Claude answers in a session here.' : 'No start. Choose a day and a time like 08:00.'));
  return box;
}

function card(/** @type {Rule} */ d, /** @type {Part} */ part, /** @type {number} */ i) {
  const c = cardOf(d, part, i);
  const on = state.card?.part === part && state.card.i === i;
  const box = el('div', 'autocard' + (on ? ' on' : '') + (c.off ? ' off' : ''));
  box.id = `autocard-${part}-${i}`;
  cardIs.set(box, part === 'do' ? 'do' : d[part][i]);
  const b = el('button', 'autocardb');
  b.type = 'button';
  b.setAttribute('aria-expanded', String(on));
  const text = el('span', 'autocardt');
  text.append(el('span', 'autoname', c.text), el(part === 'do' ? 'code' : 'span', 'autosub' + (c.bad ? ' bad' : ''), c.sub));
  b.append(tile(c.glyph), text);
  b.onclick = () => pickCard(on ? null : { part, i });
  box.append(b, iconButton('dots', `More for ${c.name}`, (e) => cardMenu(e, part, i)));
  return box;
}

function cardMenu(/** @type {MouseEvent} */ e, /** @type {Part} */ part, /** @type {number} */ i) {
  const d = state.draft;
  if (!d) return;
  if (part === 'do') {
    openMenu(e, [
      ['Change action', null, () => openAdd('do')],
      ['Delete', 'danger', () => {
        d.do = { ...d.do, skill: null, args: '', prompt: '', labels: null };
        reshape();
      }],
    ]);
    return;
  }
  const list = /** @type {{ off: boolean }[]} */ (d[part]);
  const it = list[i];
  if (!it) return;
  const swap = (/** @type {number} */ j) => () => {
    list.splice(j, 0, ...list.splice(i, 1));
    reshape();
  };
  openMenu(e, [
    ['Duplicate', null, () => { list.splice(i + 1, 0, structuredClone(it)); reshape(); }],
    [it.off ? 'Enable' : 'Disable', null, () => { it.off = !it.off; reshape(); }],
    ...(i > 0 ? [/** @type {import('./core.js').MenuItem} */ (['Move up', null, swap(i - 1)])] : []),
    ...(i < list.length - 1 ? [/** @type {import('./core.js').MenuItem} */ (['Move down', null, swap(i + 1)])] : []),
    ['Delete', 'danger', () => { list.splice(i, 1); reshape(); }],
  ]);
}

/** What each card is about, which is what it is known by when its place changes. The
 *  action is one, and is replaced as a whole. @type {WeakMap<Element, unknown>} */
const cardIs = new WeakMap();
const cardNodes = () => /** @type {[unknown, HTMLElement][]} */ (
  [...$('autocards').querySelectorAll('.autocard:not(.leaving)')].map((n) => [cardIs.get(n), n]));

/** Draw the cards after one came, went or moved, and show which. */
function drawMoved() {
  const was = cardNodes();
  const d = state.draft;
  if (!d) return;
  const has = new Set(/** @type {unknown[]} */ ([...d.when, ...d.if, ...(hasAction(d) ? ['do'] : [])]));
  const known = new Set(was.map(([k]) => k));
  if (has.size === known.size && [...has].every((k) => known.has(k))) return settle(cardNodes, drawCards, null);
  drawCards();
  for (const [k, n] of was) {
    if (has.has(k)) continue;
    // Back at its own place, for as long as it takes to fold: over the card that has
    // its number now, or the button under the last one.
    const [, part, i] = n.id.split('-');
    n.removeAttribute('id');
    (document.getElementById(`autocard-${part}-${i}`) ?? $('autocards').querySelector(`.autoaddbtn[data-part="${part}"]`))?.before(n);
    foldOut(n);
  }
  for (const [k, n] of cardNodes()) if (!known.has(k)) growIn(n, 200);
}

/** The cards themselves changed, so an open one may no longer be the one it was. */
function reshape() {
  state.card = null;
  drawMoved();
  drawSide();
  moved();
}

function pickCard(/** @type {{ part: Part, i: number } | null} */ c) {
  state.card = c;
  drawCards();
  drawSide();
  if (c) $('autoside').scrollTop = 0;
}

/** The right side: a card's settings, or the rule's runs while no card is open.
 *  `live` is a snapshot, which redraws the runs and never a form you are in. */
function drawSide(live = false) {
  const d = state.draft;
  if (!d) return;
  const side = $('autoside');
  if (state.card) {
    if (!live) drawSettings(d, state.card, side);
    return;
  }
  const known = !!saved(d.id);
  side.hidden = !known;
  const runs = runsOf(state.at, d.id);
  if (live && unchanged(drawnRuns, [d.id, runs, new Date().toDateString()])) return;
  const list = el('div', 'autoruns');
  list.append(...runs.map(runRow));
  if (!runs.length) list.append(el('p', 'autohint', 'This rule did not run yet.'));
  const head = el('div', 'autosidehead');
  head.append(el('span', 'autosidet', 'Runs'));
  side.replaceChildren(head, list);
}

function runRow(/** @type {Run} */ run) {
  const of = aboutOf(run);
  const b = el(run.session ? 'button' : 'div', 'autorun');
  if (run.session) b.onclick = () => openSession(state.at, run);
  b.append(
    el('span', `autodot ${run.state}`), el('span', 'autoname', of || run.text),
    el('span', 'autoat', when(run.at_ms)),
    el('span', 'autowhy', [of ? run.text : '', run.session ? 'Open session' : ''].filter(Boolean).join(' · ')),
  );
  if (run.again) {
    const go = button('Run now', () => {
      const rule = saved(run.rule);
      if (rule) void runNow(state.at, rule, { run: run.id }, of);
    });
    go.classList.add('autoagain');
    b.append(go);
  }
  return b;
}

/** One control. It writes to the draft and says the card again, and rebuilds nothing.
 *  @param {string} id @param {any} on the object it writes to @param {Field} f @param {() => void} after */
function control(id, on, f, after) {
  const label = el('label', null, f.label);
  label.htmlFor = id;
  if (f.options) {
    const opts = f.options;
    const s = el('select', 'autoin');
    s.id = id;
    opts.forEach(([, text], i) => {
      const o = el('option', null, text);
      o.value = String(i);
      s.append(o);
    });
    s.value = String(Math.max(0, opts.findIndex(([v]) => v === on[f.key])));
    s.onchange = () => { on[f.key] = opts[Number(s.value)]?.[0]; after(); };
    return [label, s];
  }
  const i = f.long ? el('textarea', 'autoin') : el('input', 'autoin');
  i.id = id;
  i.value = String(on[f.key] ?? '');
  i.spellcheck = !!f.long;
  if (f.date && i instanceof HTMLInputElement) i.type = 'date';
  if (f.labels) {
    const known = el('datalist');
    known.id = `${id}-known`;
    known.append(...(choicesNow()?.labels ?? []).map((name) => { const o = el('option'); o.value = name; return o; }));
    i.setAttribute('list', known.id);
    label.append(known);
  }
  if (f.number && i instanceof HTMLInputElement) {
    const [min, max] = f.number;
    i.inputMode = 'numeric';
    // Clamped when you leave the box: while you type, `1` is on its way to `15`.
    i.onchange = () => {
      on[f.key] = Math.min(max, Math.max(min, Math.round(Number(i.value)) || min));
      i.value = String(on[f.key]);
      after();
    };
    i.oninput = () => {
      const n = Number(i.value);
      if (Number.isInteger(n) && n >= min && n <= max) { on[f.key] = n; after(); }
    };
  } else {
    i.oninput = () => { on[f.key] = i.value; after(); };
  }
  return [label, i];
}

/** @param {Rule} d @param {{ part: Part, i: number }} at @param {HTMLElement} side */
function drawSettings(d, at, side) {
  const c = cardOf(d, at.part, at.i);
  side.hidden = false;
  drawnRuns.sig = null;
  const again = () => {
    const now = cardOf(d, at.part, at.i);
    const box = document.getElementById(`autocard-${at.part}-${at.i}`);
    const name = box?.querySelector('.autoname');
    const sub = box?.querySelector('.autosub');
    if (name) name.textContent = now.text;
    if (sub) sub.textContent = now.sub;
    const line = document.getElementById('autoline');
    if (line) line.textContent = firstLine(d);
    if (at.part === 'when' && onClock(d)) document.getElementById('autonext')?.replaceWith(startsBox(d));
    moved();
  };
  const head = el('div', 'autosidehead');
  head.append(tile(c.glyph), el('span', 'autosidet', c.name), iconButton('x', 'Close settings', () => pickCard(null)));
  const form = el('div', 'autoform');
  if (at.part === 'do') {
    form.append(...actionFields(d, again));
  } else {
    const it = /** @type {any} */ (d[at.part][at.i]);
    const def = /** @type {Def} */ (at.part === 'when' ? TRIGGERS[/** @type {Kind} */ (it.type)] : TESTS[it.type]);
    for (const f of def.fields) {
      if (f.pick) {
        form.append(...pickField(it, f.pick, f.label, again));
        continue;
      }
      const bases = [...new Set([...(choicesNow()?.bases ?? []), ...(it.base ? [it.base] : [])])];
      const field = f === BASE
        ? { ...f, options: /** @type {[any, string][]} */ ([[null, 'any branch'], ...bases.map((b) => [b, b])]) }
        : f;
      form.append(...control(`autof-${f.key}`, it.clock ?? (f.key === 'over' && it.watch ? it.watch : it), field, again));
    }
    if (it.clock) form.append(...dayFields(it.type, it.clock, again));
    if (at.part === 'when' && def.group === 'Stories') {
      form.append(el('p', 'autohint', it.type === 'epic.over'
        ? 'The app looks every minute. It starts when the number goes over this, once for all the open stories.'
        : 'The app looks every minute. The stories that are there now do not start it.'));
      if (it.type !== 'story.added') form.append(el('p', 'autohint', 'If the app is closed at that moment, the rule does not start later. You can start it yourself from its runs.'));
      else form.append(el('p', 'autohint', 'It does nothing for a story that came while the app was closed.'));
    }
    if (it.type === 'review.waiting') {
      form.append(
        el('p', 'autohint', 'It starts when more reviews wait than this, and goes on until none does. With 0 there is always one ready. A review that is requested again goes first and does not wait for the number.'),
        el('p', 'autohint', 'It counts what the review pane shows, as set in Settings under Reviews. With the default queue it counts only the reviews that ask for you or your team.'),
        el('p', 'autohint', 'How many are open at once is in Settings, under Reviews. A review you close without posting does not come back until it is requested again.'),
      );
    }
    if (it.type === 'pr.checks_red') form.append(el('p', 'autohint', 'A try is one start of this rule. If the checks are red again on the next commit, that is the next try. Green checks start the count again.'));
    if (it.type === 'pr.parent_merged') form.append(el('p', 'autohint', 'The app sees a stack in git and in the base branch. If only the description says it, type the words before the link or the number there, such as “Slipstream of”.'));
    if (it.type.startsWith('usage.')) form.append(...usageNow(it.type === 'usage.claude' ? 'claude' : 'codex'));
    if (at.part === 'if') form.append(el('p', 'autohint', keepsReviews(d) ? 'If this is not true, the review keeps waiting.' : 'If this is not true, the rule does not start.'));
  }
  side.replaceChildren(head, form);
}

/** An epic or a state of the tracker. It keeps the name beside the id, because the table
 *  says it without asking the tracker.
 *  @param {{ watch: Watch }} it @param {keyof Board} from @param {string} name @param {() => void} again */
function pickField(it, from, name, again) {
  const b = state.board;
  if (typeof b === 'string') {
    return [el('p', 'autotrouble', `The stories cannot be read: ${b}`), button('Try again', () => { state.board = null; drawSide(); })];
  }
  if (!b) void loadBoard();
  const all = b?.[from] ?? [];
  const now = it.watch;
  const rows = [
    ...(now.id ? [] : [{ id: '', name: b ? 'Choose one' : 'Asking the tracker…' }]),
    // One that is done since is still what the rule watches.
    ...(now.id && !all.some((x) => x.id === now.id) ? [now] : []),
    ...all,
  ];
  const pick = { id: now.id };
  return control(`autof-${from}`, pick, { label: name, key: 'id', options: rows.map((x) => [x.id, x.name]) }, () => {
    now.id = pick.id;
    now.name = rows.find((x) => x.id === pick.id)?.name ?? '';
    again();
  });
}

function dayFields(/** @type {Kind} */ kind, /** @type {Schedule} */ c, /** @type {() => void} */ again) {
  const closed = el('p', 'autohint', 'On the clock of this computer. If the app is closed at that time, the rule does not start later.');
  if (!HAS_DAYS.includes(kind)) return [closed];
  const row = el('div', 'autodays');
  row.setAttribute('role', 'group');
  row.setAttribute('aria-label', 'Days');
  row.append(...WEEK.map((name, i) => {
    const b = el('button', null, name.slice(0, 2));
    b.type = 'button';
    b.setAttribute('aria-label', name);
    const show = () => b.setAttribute('aria-pressed', String(c.days[i]));
    b.onclick = () => { c.days[i] = !c.days[i]; show(); again(); };
    show();
    return b;
  }));
  const days = [el('p', 'autohint', 'Days'), row];
  if (kind === 'clock.limit') {
    return [...days, ...usageNow('claude'), el('p', 'autohint', 'A session this rule starts begins the next limit, so on a day with it on this comes back every few hours.'), closed];
  }
  const weeks = control('autof-weeks', c, { label: 'Weeks', key: 'weeks', options: WEEKS }, () => {
    drawSide();
    $('autof-weeks').focus();
    again();
  });
  const from = c.weeks > 1 ? control('autof-date', c, { label: 'Counted from the week of', key: 'date', date: true }, again) : [];
  return [...days, ...weeks, ...from, closed];
}

function usageNow(/** @type {'claude' | 'codex'} */ agent) {
  const name = agent === 'claude' ? 'Claude' : 'Codex';
  const u = choicesNow()?.[agent];
  if (!u) {
    return [el('p', 'autohint', choicesNow()
      ? `${name} did not say its usage here yet, so this is not true. It does after the next answer in a session here, on a subscription.`
      : '')];
  }
  const over = Date.now() / 1000 >= u.resets_at;
  const used = over ? 0 : u.used;
  const bar = el('div', 'autometer');
  const fill = el('i');
  fill.style.width = `${used}%`;
  bar.append(fill);
  const reset = new Date(u.resets_at * 1000);
  const at = reset.getTime() - Date.now() < DAY
    ? reset.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false })
    : reset.toLocaleDateString('en', { day: 'numeric', month: 'long' });
  return [
    el('p', 'autohint', over ? 'Now 0% used: the session reset since the last answer.' : `Now ${used}% used. The session resets at ${at}.`),
    bar,
  ];
}

/** Whether it keeps reviews prepared, which it does in the worktree of each. */
const keepsReviews = (/** @type {Rule} */ d) => d.when.some((t) => t.type === 'review.waiting');

/** Whether what the rule is about has a worktree: a pull request and a story do. */
const hasOwnTree = (/** @type {Rule} */ d) => source(d) === 'pr' || source(d) === 'story';

/** What a new action says, per source. @type {Record<Source, { args: string, prompt: string }>} */
const FIRST = {
  pr: { args: '{pr}', prompt: 'Read pull request {pr} and report' },
  clock: { args: '', prompt: 'Check main for failing checks and report' },
  story: { args: '{story}', prompt: 'Read story {story}, make a plan and start on it' },
  epic: { args: '{stories}', prompt: 'Read stories {stories} of epic {epic} and say which to do first' },
};

/** The aliases of Claude Code, which are always the newest of their kind. */
const MODELS = ['fable', 'opus', 'sonnet', 'haiku'];

/** Codex has no aliases, so its model is typed.
 *  @param {Action} a @param {() => void} again */
function launchFields(a, again) {
  const or = (/** @type {readonly string[]} */ all, /** @type {string | null} */ now) =>
    /** @type {[any, string][]} */ ([[null, 'default'], ...[...new Set([...all, ...(now ? [now] : [])])].map((x) => [x, x])]);
  const model = a.agent === 'claude'
    ? control('autof-model', a, { label: 'Model', key: 'model', options: or(MODELS, a.model) }, again)
    : control('autof-model', a, { label: 'Model, empty for the default', key: 'model' }, () => { a.model = a.model?.trim() || null; again(); });
  const efforts = choicesNow()?.[a.agent === 'claude' ? 'claude_efforts' : 'codex_efforts'] ?? [];
  return [...model, ...control('autof-effort', a, { label: 'Effort', key: 'effort', options: or(efforts, a.effort) }, again),
    el('p', 'autohint', 'For a session this rule starts. One that is there already keeps its own.')];
}

function actionFields(/** @type {Rule} */ d, /** @type {() => void} */ again) {
  const a = d.do;
  if (a.labels) {
    return [
      ...control('autof-remove', a.labels, { label: 'Remove', key: 'remove', labels: true }, again),
      ...control('autof-add', a.labels, { label: 'Add', key: 'add', labels: true }, again),
      el('p', 'autohint', 'One of them is enough. With both, it happens only where the first one is on the pull request.'),
      el('p', 'autohint', 'The app does this itself through gh, with your login. No agent starts.'),
    ];
  }
  const own = a.skill && !BUILT_IN[a.skill];
  const out = /** @type {HTMLElement[]} */ ([]);
  // The daemon writes a walkthrough's own arguments.
  if (a.skill === WALKTHROUGH) out.push(el('p', 'autohint', 'Its language, and the review it runs, are in Settings under Reviews. Nothing is posted before you press Post.'));
  else if (a.skill) out.push(...control('autof-args', a, { label: 'Arguments', key: 'args' }, again));
  else out.push(...control('autof-prompt', a, { label: 'Prompt', key: 'prompt', long: true }, again));
  /** @type {[any, string][]} */
  const agents = [['claude', 'Claude'], ...(own ? [] : /** @type {[any, string][]} */ ([['codex', 'Codex']]))];
  out.push(...control('autof-agent', a, { label: 'Agent', key: 'agent', options: agents }, () => {
    // Each agent has its own models and efforts.
    a.model = a.effort = null;
    drawSide();
    $('autof-agent').focus();
    again();
  }), ...launchFields(a, again));
  /* The two that push rewrite the pull request's own branch, so there is one place
     they can work. */
  const pushes = !!a.skill && !!BUILT_IN[a.skill]?.mine;
  /** @type {[any, string][]} */
  const places = !hasOwnTree(d) ? [['new-worktree', 'a new worktree'], ['main', 'main']] : [['own-worktree', 'its own worktree'], ...(inOwnTree(a.skill) || keepsReviews(d) ? [] : /** @type {[any, string][]} */ ([['new-worktree', 'a new worktree'], ['main', 'main']]))];
  out.push(...control('autof-in', a, { label: 'Runs in', key: 'in', options: places }, again));
  const line = el('p', 'autohint', 'First line in the session:');
  const code = el('code', 'autoline', firstLine(d));
  code.id = 'autoline';
  line.append(code);
  out.push(line, el('p', 'autohint', {
    pr: '{pr} becomes the number of the pull request.',
    clock: 'It does not start while its last session works or waits on you.',
    story: '{story} becomes the number of the story. The next story waits until this one is done.',
    epic: '{epic} becomes the number of the epic, and {stories} the numbers of its open stories.',
  }[source(d)]));
  if (own) out.push(el('p', 'autohint', 'Codex runs only the built-in skills. The skill must be on the branch the session runs on.'));
  if (pushes) out.push(el('p', 'autohint', 'This skill pushes to the pull request without asking you.'));
  return out;
}

/* ---------- the add dialog ---------- */

/** @typedef {{ key: string, group: string, glyph: string, name: string, about: string }} Offer */

function offers(/** @type {Part} */ part) {
  const d = state.draft;
  if (!d) return [];
  const of = (/** @type {[string, Def][]} */ defs) => defs.map(([key, x]) => ({ key, group: x.group, glyph: x.glyph, name: x.name, about: x.about }));
  if (part === 'when') {
    const all = /** @type {[Kind, Def][]} */ (Object.entries(TRIGGERS));
    const c = choicesNow();
    // Only while the rule is empty: a template is a whole one.
    const whole = c && !d.when.length && !d.if.length && !hasAction(d) ? Object.entries(TEMPLATES).filter(([, t]) => t.fits(c)) : [];
    return [
      ...whole.map(([key, t]) => ({ key, group: 'Templates', glyph: t.glyph, name: t.name, about: t.about })),
      ...of(all.filter(([kind, x]) => (d.when.length ? sourceOf(kind) === source(d) : x.group !== 'Stories' || c?.stories !== false))),
    ];
  }
  // Only what fits: a condition about a review means nothing for your own PR.
  if (part === 'if') return of(Object.entries(TESTS).filter(([key]) => fits(d, key)));
  const open = d.when.every((t) => t.off || (t.type !== 'pr.merged' && !t.type.startsWith('review.')));
  return /** @type {Offer[]} */ ([
    ...Object.entries(BUILT_IN).filter(([key, b]) => source(d) === 'pr' && (open || !b.mine) && (key !== WALKTHROUGH || choicesNow()?.walkthrough))
      .map(([key, b]) => ({ key, group: 'Built in', glyph: 'run', name: key.replace(/^orchd:/, ''), about: b.about })),
    ...(choicesNow()?.skills ?? []).map((s) => ({ key: s.name, group: s.owner === 'project' ? 'This project' : 'Yours', glyph: 'run', name: s.name, about: s.about })),
    { key: '', group: 'No skill', glyph: 'pen', name: 'Type a prompt', about: 'Start a session with your own words' },
    ...(source(d) === 'pr' && !keepsReviews(d) && d.when.every((t) => t.off || t.type !== 'pr.merged')
      ? [{ key: RELABEL, group: 'No skill', glyph: 'tag', name: 'Change labels', about: 'On the pull request, without an agent' }] : []),
  ]);
}

function openAdd(/** @type {Part} */ part) {
  state.adding = { part, q: '', group: 'All' };
  const box = $('autoadding');
  const dlg = el('div', 'autodlg');
  dlg.setAttribute('role', 'dialog');
  dlg.setAttribute('aria-modal', 'true');
  dlg.setAttribute('aria-label', `Add ${NOUN[part]}`);
  const head = el('div', 'autodlghead');
  head.append(el('span', null, `Add ${NOUN[part]}`), iconButton('x', 'Close', closeAdd));
  const q = el('input', 'autoin');
  q.id = 'autoq';
  q.type = 'search';
  q.placeholder = part === 'do' ? 'Search skills' : `Search ${NOUN[part]}s`;
  q.setAttribute('aria-label', q.placeholder);
  q.oninput = () => { if (state.adding) { state.adding.q = q.value; drawFound(); } };
  // Enter takes the first, as every search in the app does.
  q.onkeydown = (e) => {
    if (e.key === 'Enter') { e.preventDefault(); /** @type {HTMLElement | null} */ ($('autofound').querySelector('button'))?.click(); }
  };
  const nav = el('div', 'autonav');
  nav.id = 'autonav';
  const found = el('div', 'autofound');
  found.id = 'autofound';
  dlg.append(head, q, nav, found);
  box.replaceChildren(dlg);
  box.hidden = false;
  drawFound();
  q.focus({ preventScroll: true });
}

function closeAdd() {
  state.adding = null;
  $('autoadding').hidden = true;
  // What is in it stays for the fade; the next one that opens replaces it.
  fade($('autoadding'), { opacity: 0 });
  $('autopage').focus({ preventScroll: true });
}

function drawFound() {
  const a = state.adding;
  if (!a) return;
  const all = offers(a.part);
  $('autonav').replaceChildren(...['All', ...new Set(all.map((o) => o.group))].map((g) => {
    const b = el('button', null, g);
    b.type = 'button';
    b.setAttribute('aria-pressed', String(g === a.group));
    b.onclick = () => { a.group = g; drawFound(); };
    return b;
  }));
  const q = a.q.trim().toLowerCase();
  const inName = (/** @type {Offer} */ o) => o.name.toLowerCase().includes(q);
  const hits = all
    .filter((o) => (a.group === 'All' || o.group === a.group) && (inName(o) || o.about.toLowerCase().includes(q)))
    // A name that matches before a description that does.
    .sort((x, y) => Number(inName(y)) - Number(inName(x)));
  $('autofound').replaceChildren(...hits.map((o) => {
    const b = el('button', 'autooffer');
    b.type = 'button';
    b.dataset.key = o.key;
    const t = el('span', 'autocardt');
    t.append(el('span', 'autoname', o.name), el('span', 'autosub', o.about));
    b.append(tile(o.glyph), t);
    b.onclick = () => take(a.part, o.key);
    return b;
  }));
  if (!hits.length) $('autofound').append(el('p', 'autohint', 'Nothing matches.'));
  if (a.part === 'when' && choicesNow()?.stories === false) {
    $('autofound').append(el('p', 'autohint', 'A rule can also listen to stories, when the config of this project names a Shortcut tracker.'));
  }
}

function take(/** @type {Part} */ part, /** @type {string} */ key) {
  const d = state.draft;
  if (!d) return;
  const template = part === 'when' ? TEMPLATES[key] : undefined;
  if (template) {
    Object.assign(d, { name: template.name, ...template.make() });
    closeAdd();
    state.card = null;
    drawEditor();
    moved();
    return;
  }
  if (part === 'do' && key === RELABEL) {
    d.do = { ...d.do, skill: null, args: '', prompt: '', labels: { remove: '', add: '' } };
  } else if (part === 'do') {
    const agent = key && !BUILT_IN[key] ? 'claude' : d.do.agent;
    d.do = {
      agent,
      model: agent === d.do.agent ? d.do.model : null,
      effort: agent === d.do.agent ? d.do.effort : null,
      skill: key || null,
      args: key ? FIRST[source(d)].args : '',
      prompt: key ? '' : FIRST[source(d)].prompt,
      in: inOwnTree(key) || keepsReviews(d) ? 'own-worktree' : d.do.in,
      labels: null,
    };
  } else if (part === 'when') {
    d.when.push(TRIGGERS[/** @type {Kind} */ (key)].make());
    // A place the other kind of rule has.
    if (!hasOwnTree(d) && d.do.in === 'own-worktree') d.do.in = 'new-worktree';
    if (keepsReviews(d)) d.do.in = 'own-worktree';
  }
  else d.if.push(TESTS[key]?.make());
  closeAdd();
  state.card = { part, i: part === 'do' ? 0 : d[part].length - 1 };
  drawMoved();
  drawSide();
  $('autoside').scrollTop = 0;
  $(`autocard-${part}-${state.card?.i}`).scrollIntoView({ block: 'nearest' });
  moved();
}

/* ---------- being here ---------- */

const HERE_EVERY = 30_000;
let toldHere = 0;

/** Tell the daemons that you are at the page, for the "I am away" condition. Only the
 *  page knows: a daemon sees what reaches a session, not that you are reading. Only
 *  where a rule asks, and at most twice a minute. */
function here() {
  if (Date.now() - toldHere < HERE_EVERY) return;
  toldHere = Date.now();
  for (const c of CHECKOUTS) {
    const rules = rulesOf(c.path).rules;
    if (!rules.some((r) => r.if.some((x) => x.type === 'me.away'))) continue;
    // Not worth a word when it fails: the next one is half a minute away.
    callOn(c, '/api/automations/here', {}).catch(() => {});
  }
}

export function setup() {
  $('autobtn').onclick = () => (isOpen() ? close() : open());
  $('ctxback').onclick = goBack;
  $('autoadding').onclick = (e) => { if (e.target === $('autoadding')) closeAdd(); };
  // A session you go to is under this page. Not a selection the page made itself,
  // when the session you were on ended.
  onSelection((id, auto) => {
    if (!auto && isOpen()) close();
    // Gone somewhere else yourself, so there is no way back to offer.
    if (!auto && state.from && id !== state.from.session) state.from = null;
    drawBack();
  });
  for (const type of ['pointerdown', 'keydown', 'wheel']) {
    window.addEventListener(type, here, { capture: true, passive: true });
  }
}
