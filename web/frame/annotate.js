// The Preview tab's half inside the page: point at an element or select text, and
// the parent hears what it was. Added by `preview.rs` when it serves a page for
// the tab, inline, and to nothing else — the file on disk never carries it.
//
// **It runs in an opaque origin.** The frame is `sandbox="allow-scripts"` without
// `allow-same-origin`, so this cannot read the app, its token or its API; the one
// channel out is `postMessage` to the parent, which checks that the message came
// from this frame. Everything it sends is a description of the page, never an
// instruction: a selector, a label, the selected words and where they are.
//
// Messages in (from the parent): `{orch: 'mode', comment}` turns pointing on or
// off; `{orch: 'pins', pins: [{n, selector}]}` draws the comment numbers;
// `{orch: 'flash', rev}` flashes what one round changed; `{orch: 'where', selector}`
// asks where an element is, for a refinement's picture (`picture.js`), and `{orch:
// 'theme', vars}` dresses a page whose body carries `data-orch-figure`, a diagram
// drawn for a card. Messages out:
// `ready`, `revs` (how many elements each `data-orch-rev` round marks), `target`
// `at`, the answer to `where`, and `size`, how tall a dressed figure is.
(() => {
  const UI = 'data-orch-ui';
  let comment = true;

  const style = document.createElement('style');
  style.setAttribute(UI, '');
  style.textContent = `
    [data-orch-hover]{outline:2px solid #5aa9be !important;outline-offset:3px !important;cursor:crosshair !important}
    [data-orch-pin]{position:absolute;z-index:2147483647;min-width:18px;height:18px;padding:0 5px;border-radius:9px;
      background:#5aa9be;color:#06171c;font:600 11px/18px ui-monospace,monospace;text-align:center;pointer-events:none;
      box-shadow:0 1px 3px rgba(0,0,0,.4)}
    [data-orch-flash]{animation:orchflash 1.1s ease-in-out 2}
    @keyframes orchflash{50%{box-shadow:0 0 0 4px rgba(90,169,190,.6);background-color:rgba(90,169,190,.18)}}`;
  document.head.appendChild(style);

  const post = (/** @type {Record<string, unknown>} */ msg) => parent.postMessage({ orch: true, ...msg }, '*');
  const ours = (/** @type {Element} */ el) => !!el.closest?.(`[${UI}]`);
  /** The element an event happened on, or the text node's parent. */
  const elementOf = (/** @type {EventTarget | null} */ t) =>
    t instanceof Element ? t : t instanceof Node ? t.parentElement : null;

  /** A selector that finds this element again in the same page: its id when it has
   *  a unique one, else the path of `:nth-of-type` steps from the nearest such id
   *  or the body. Stable across reloads of an unchanged file, which is what the
   *  agent needs to find what a comment is about. */
  function selectorOf(/** @type {Element} */ el) {
    const steps = [];
    /** @type {Element | null} */
    let at = el;
    while (at && at !== document.body && at !== document.documentElement) {
      if (at.id && document.querySelectorAll(`#${CSS.escape(at.id)}`).length === 1) {
        steps.unshift(`#${CSS.escape(at.id)}`);
        return steps.join(' > ');
      }
      /** @type {Element} */
      const here = at;
      const tag = here.tagName.toLowerCase();
      const same = here.parentElement ? [...here.parentElement.children].filter((c) => c.tagName === here.tagName) : [];
      steps.unshift(same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(here) + 1})` : tag);
      at = here.parentElement;
    }
    steps.unshift('body');
    return steps.join(' > ');
  }

  /** What a person would call it: the tag and its first few words. */
  function labelOf(/** @type {Element} */ el) {
    const tag = el.tagName.toLowerCase();
    const inner = el instanceof HTMLElement ? el.innerText : el.textContent;
    const text = (inner || el.getAttribute('aria-label') || el.getAttribute('alt') || '').trim().replace(/\s+/g, ' ');
    return text ? `${tag} "${text.length > 40 ? `${text.slice(0, 40)}…` : text}"` : tag;
  }

  const box = (/** @type {DOMRect} */ r) => ({ x: r.left, y: r.top, w: r.width, h: r.height });

  /** @type {Element | null} */
  let hovered = null;
  function hover(/** @type {Element | null} */ el) {
    if (hovered === el) return;
    hovered?.removeAttribute('data-orch-hover');
    hovered = el && comment && !ours(el) && el !== document.body && el !== document.documentElement ? el : null;
    hovered?.setAttribute('data-orch-hover', '');
  }
  document.addEventListener('mouseover', (e) => hover(elementOf(e.target)), true);
  document.addEventListener('mouseleave', () => hover(null), true);

  // A text selection is a comment on those words; a plain click is a comment on
  // the element. Both swallow the click in Comment mode, so a link or a button in
  // the page does not act while you are pointing at it.
  let selecting = false;
  document.addEventListener('mouseup', (e) => {
    const target = elementOf(e.target);
    if (!comment || !target || ours(target)) return;
    const sel = getSelection();
    if (!sel || !sel.rangeCount) return;
    const quote = sel.toString().trim().replace(/\s+/g, ' ');
    if (quote.length < 3) return;
    selecting = true;
    const el = elementOf(sel.anchorNode) ?? document.body;
    post({ type: 'target', selector: selectorOf(el), label: labelOf(el), quote: quote.slice(0, 300), rect: box(sel.getRangeAt(0).getBoundingClientRect()) });
    sel.removeAllRanges();
  }, true);
  document.addEventListener('click', (e) => {
    const el = elementOf(e.target);
    if (!comment || !el || ours(el)) return;
    e.preventDefault();
    e.stopPropagation();
    if (selecting) { selecting = false; return; }
    if (el === document.documentElement) return;
    post({ type: 'target', selector: selectorOf(el), label: labelOf(el), quote: null, rect: box(el.getBoundingClientRect()) });
  }, true);

  function pins(/** @type {{ n: number, selector: string }[]} */ list) {
    document.querySelectorAll('[data-orch-pin]').forEach((p) => p.remove());
    for (const { n, selector } of list) {
      let el = null;
      try { el = document.querySelector(selector); } catch { el = null; }
      if (!el) continue;
      const r = el.getBoundingClientRect();
      const pin = document.createElement('span');
      pin.setAttribute(UI, '');
      pin.setAttribute('data-orch-pin', '');
      pin.textContent = String(n);
      pin.style.left = `${r.right + scrollX - 8}px`;
      pin.style.top = `${r.top + scrollY - 9}px`;
      document.body.appendChild(pin);
    }
  }

  function revs() {
    /** @type {Record<number, number>} */
    const count = {};
    for (const el of document.querySelectorAll('[data-orch-rev]')) {
      const n = Number(el.getAttribute('data-orch-rev'));
      if (Number.isInteger(n) && n > 0) count[n] = (count[n] || 0) + 1;
    }
    return count;
  }

  /** A diagram's own styles: the app's colours, handed over because this origin
   *  cannot read them, and a few classes so an agent names a role and not a colour.
   *  Its width is the card's, so its words come out at the size of the card's. */
  function dress(/** @type {Record<string, string>} */ vars) {
    const sheet = document.createElement('style');
    sheet.setAttribute(UI, '');
    const own = Object.entries(vars).map(([k, v]) => `${k}:${v}`).join(';');
    sheet.textContent = `
      :root{${own}}
      body[data-orch-figure]{margin:0;width:640px;background:var(--bg);color:var(--text);font:14px/1.45 var(--sans)}
      [data-orch-figure] svg{display:block;width:100%;height:auto}
      [data-orch-figure] svg text{font:14px var(--sans);fill:var(--text)}
      [data-orch-figure] svg .dim{fill:var(--dim)}
      [data-orch-figure] svg .box{fill:var(--surface);stroke:var(--line);stroke-width:1.5}
      [data-orch-figure] svg .mark{fill:var(--surface);stroke:var(--work);stroke-width:2}
      [data-orch-figure] svg .bad{fill:var(--surface);stroke:var(--bad);stroke-width:2}
      [data-orch-figure] svg .link{fill:none;stroke:var(--dim);stroke-width:1.5}
      [data-orch-figure] svg .link.mark{stroke:var(--work)}
      [data-orch-figure] svg .link.bad{stroke:var(--bad)}`;
    // First, so the page's own styles still win.
    document.head.prepend(sheet);
    // An arrowhead every link can end in: `marker-end="url(#orch-arrow)"`.
    const NS = 'http://www.w3.org/2000/svg';
    for (const svg of document.querySelectorAll('svg')) {
      const marker = document.createElementNS(NS, 'marker');
      for (const [k, v] of Object.entries({ id: 'orch-arrow', viewBox: '0 0 8 8', refX: '7', refY: '4', markerWidth: '7', markerHeight: '7', orient: 'auto-start-reverse' })) marker.setAttribute(k, v);
      const head = document.createElementNS(NS, 'path');
      head.setAttribute('d', 'M0 0 8 4 0 8z');
      head.setAttribute('fill', 'context-stroke');
      marker.appendChild(head);
      svg.prepend(marker);
    }
    post({ type: 'size', height: document.body.scrollHeight });
  }

  window.addEventListener('message', (e) => {
    // Only the app that framed this page talks to it; anything else is ignored.
    if (e.source !== parent || !e.data || e.data.orch !== true) return;
    const m = e.data;
    if (m.type === 'mode') {
      comment = !!m.comment;
      if (!comment) hover(null);
    } else if (m.type === 'pins' && Array.isArray(m.pins)) {
      pins(m.pins);
    } else if (m.type === 'theme' && m.vars && typeof m.vars === 'object') {
      dress(m.vars);
    } else if (m.type === 'where' && typeof m.selector === 'string') {
      let el = null;
      try { el = document.querySelector(m.selector); } catch { el = null; }
      if (!el) return;
      el.scrollIntoView({ block: 'center', behavior: 'instant' });
      post({ type: 'at', rect: box(el.getBoundingClientRect()) });
    } else if (m.type === 'flash' && Number.isInteger(m.rev)) {
      const marked = document.querySelectorAll(`[data-orch-rev="${m.rev}"]`);
      marked.forEach((el) => el.removeAttribute('data-orch-flash'));
      void document.body.offsetWidth;
      marked.forEach((el) => el.setAttribute('data-orch-flash', ''));
      marked[0]?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    }
  });

  post({ type: 'ready', revs: revs(), figure: !!document.body.hasAttribute('data-orch-figure') });
})();
