// The part of a refinement's picture that runs inside the page. Added by `preview.rs`
// when it serves a page for a card, inline, and to nothing else: the file on disk
// never carries it.
//
// **It runs in an opaque origin.** The frame is `sandbox="allow-scripts"` without
// `allow-same-origin`, so this cannot read the app, its token or its API; the one
// channel out is `postMessage` to the parent, which checks that the message came
// from this frame. Everything it sends is where something is, never an instruction.
//
// Messages in (from the parent, `web/js/picture.js`): `{orch: true, type: 'where',
// selector}` asks where an element is, and `{type: 'theme', vars}` dresses a page
// whose body carries `data-orch-figure`, a diagram drawn for a card. Messages out:
// `ready`, `at`, the answer to `where`, and `size`, how tall a dressed figure is.
(() => {
  const post = (/** @type {Record<string, unknown>} */ msg) => parent.postMessage({ orch: true, ...msg }, '*');

  /** A diagram's own styles: the app's colours, handed over because this origin
   *  cannot read them, and a few classes so an agent names a role and not a colour.
   *  Its width is the card's, so its words come out at the size of the card's. */
  function dress(/** @type {Record<string, string>} */ vars) {
    const sheet = document.createElement('style');
    const own = Object.entries(vars).map(([k, v]) => `${k}:${v}`).join(';');
    sheet.textContent = `
      :root{${own}}
      html{background:var(--bg);overflow:hidden!important}
      body[data-orch-figure]{margin:0!important;box-sizing:border-box!important;width:640px!important;padding:14px!important;overflow:hidden!important;background:var(--bg);color:var(--text);font:14px/1.45 var(--sans)}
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
    post({ type: 'size', height: Math.ceil(document.body.getBoundingClientRect().height) });
  }

  window.addEventListener('message', (e) => {
    // Only the app that framed this page talks to it; anything else is ignored.
    if (e.source !== parent || !e.data || e.data.orch !== true) return;
    const m = e.data;
    if (m.type === 'theme' && m.vars && typeof m.vars === 'object') {
      dress(m.vars);
    } else if (m.type === 'where' && typeof m.selector === 'string') {
      let el = null;
      try { el = document.querySelector(m.selector); } catch { el = null; }
      if (!el) return;
      el.scrollIntoView({ block: 'center', behavior: 'instant' });
      const r = el.getBoundingClientRect();
      post({ type: 'at', rect: { x: r.left, y: r.top, w: r.width, h: r.height } });
    }
  });

  post({ type: 'ready', figure: document.body.hasAttribute('data-orch-figure') });
})();
