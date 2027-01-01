// What `tsc` cannot answer about the SPA.
//
// `tsc --checkJs` answers "does this name exist, and what is its type". It has
// nothing to say about a promise nobody awaited — which is how
// `if (Diff.edit.on && !Diff.closeEditor())` shipped: `closeEditor` became
// `async` in the native-dialog migration, `!promise` is always `false`, and the
// split-mode toggle went ahead while the confirm box was still on screen.
// `no-misused-promises` reports that line and nothing else.
//
// Typed rules, so this needs the same `tsconfig.json` the type check uses —
// one definition of "the SPA", and a file added to `web/js/` is linted the
// moment it is served.

import tseslint from 'typescript-eslint';

export default tseslint.config(
  // `web/vendor/` is other people's code, shipped as it was downloaded.
  { ignores: ['web/vendor/**', 'phone/vendor/**'] },
  {
    files: ['web/**/*.js', 'phone/**/*.js'],
    extends: [tseslint.configs.recommendedTypeChecked],
    languageOptions: {
      parserOptions: {
        project: './tsconfig.json',
        tsconfigRootDir: import.meta.dirname,
      },
    },
    linterOptions: {
      // A rule this file turns off is turned off here, not at the site.
      reportUnusedDisableDirectives: true,
    },
    rules: {
      // The `any` that is left is deliberate and argued at each site: `ctl`,
      // xterm's own objects, and the two API payloads with no struct behind them.
      // These rules would report every read through one of those, which is noise
      // about a decision already made in writing.
      '@typescript-eslint/no-unsafe-argument': 'off',
      '@typescript-eslint/no-unsafe-assignment': 'off',
      '@typescript-eslint/no-unsafe-call': 'off',
      '@typescript-eslint/no-unsafe-member-access': 'off',
      '@typescript-eslint/no-unsafe-return': 'off',
      '@typescript-eslint/no-explicit-any': 'off',
      // `ctl(id)` is the one deliberate `any`, and it is argued in CLAUDE.md.
      '@typescript-eslint/no-redundant-type-constituents': 'off',
      // Hand-written JavaScript: `require` and `namespace` cannot appear.
      '@typescript-eslint/no-require-imports': 'off',
      // An import that is never used is a name somebody assumed was wired:
      // `term.js` imported `onThemeChange` and `toast` and called neither.
      // `catch (e) {}` and an unused parameter are not that — half the reads in
      // `core.js` are deliberately allowed to fail — so neither is reported.
      '@typescript-eslint/no-unused-vars': [
        'error',
        { args: 'none', caughtErrors: 'none', varsIgnorePattern: '^_' },
      ],

      // The two that pay for this file.
      //
      // A promise in a boolean position, or an `async` function handed to
      // something that wants `void`. The first is the bug above; the second is
      // an `onclick` whose rejection nobody catches, which is why
      // `checksVoidReturn` stays on for attributes and off for plain properties
      // — `el.onclick = async () => …` is how every handler here is written.
      '@typescript-eslint/no-misused-promises': [
        'error',
        { checksVoidReturn: { attributes: true, properties: false, variables: false } },
      ],
      // Its reach is every boolean position, measured against all three shapes:
      // `a && !p()`, a bare `if (!p())` and `const x = !p()` are each reported.
      // An earlier note here claimed the bare form slipped through; it does not,
      // and believing that would mean writing a guard for a case already covered.
      //
      // `ignoreVoid` is the escape hatch: `void f()` says "fire and forget, on
      // purpose" once, and the rule then catches the calls that were not.
      '@typescript-eslint/no-floating-promises': ['error', { ignoreVoid: true }],

      // CLAUDE.md: "Never reach for the native three again." WKWebView shows a
      // script dialog only if the host implements the matching `WKUIDelegate`
      // method, and wry implements none of them — so `confirm()` returns false,
      // `prompt()` returns null and `alert()` does nothing, on macOS only.
      // `core.confirmBox` / `core.promptBox` are the replacements.
      'no-restricted-globals': [
        'error',
        { name: 'confirm', message: 'no-op in WKWebView — use core.confirmBox (async).' },
        { name: 'prompt', message: 'no-op in WKWebView — use core.promptBox (async).' },
        { name: 'alert', message: 'no-op in WKWebView — use core.toast.' },
      ],
      'no-restricted-properties': [
        'error',
        { object: 'window', property: 'confirm', message: 'no-op in WKWebView — use core.confirmBox (async).' },
        { object: 'window', property: 'prompt', message: 'no-op in WKWebView — use core.promptBox (async).' },
        { object: 'window', property: 'alert', message: 'no-op in WKWebView — use core.toast.' },
      ],

      // **The host's routes must go to the host.** `call` aims at the active
      // checkout's daemon, which answers `200 {}` to a route it does not have —
      // so every titlebar button once shipped silently dead under the app:
      // minimise, close, drag, resize and restart all succeeded at nothing.
      // `src/host.rs` owns `/api/window/*` and `/api/host/*`; `callHost` is the
      // seam. Both spellings, because these are built as template literals as
      // often as they are written out.
      'no-restricted-syntax': [
        'error',
        {
          selector: "CallExpression[callee.name='call'] > Literal[value=/^\\/api\\/(window|host)\\//]",
          message: 'a host route must go through callHost — `call` reaches the checkout daemon, which answers {} and looks like nothing happened.',
        },
        {
          selector: "CallExpression[callee.name='call'] > TemplateLiteral > TemplateElement[value.raw=/^\\/api\\/(window|host)\\//]",
          message: 'a host route must go through callHost — `call` reaches the checkout daemon, which answers {} and looks like nothing happened.',
        },
        {
          /* **Zero sites, and it stays zero.** A checkout's identity is its path;
             its address is not. A daemon that dies and starts again keeps the path
             and gets a fresh port and token, so anything that reads an address off
             a *captured* checkout dials a dead one for the life of the page. Both
             sockets have now been bitten by this — `app.js`'s events socket, then
             `term.js`'s pty socket, which stuck on `reconnecting…` for ever while
             the rail drew the checkout as live. Read the row out of `CHECKOUTS` at
             the moment of the dial instead; `term.js`'s `address()` is the shape. */
          selector: "MemberExpression[object.property.name='checkout'][property.name=/^(token|port|wsBase|base)$/]",
          message: 'read the address out of CHECKOUTS at dial time, not off a captured checkout — a restarted daemon keeps its path and changes its port and token (see term.js `address`).',
        },
        {
          /* The shape the real defect had, and the one the member-expression
             selector above does not see: `const { wsBase, token } = entry.checkout`
             is an ObjectPattern, not a `.token` access. Checked by reverting the
             fix — without this arm the revert lints clean. */
          selector: "VariableDeclarator[init.property.name='checkout'] > ObjectPattern > Property[key.name=/^(token|port|wsBase|base)$/]",
          message: 'read the address out of CHECKOUTS at dial time, not off a captured checkout — a restarted daemon keeps its path and changes its port and token (see term.js `address`).',
        },
        {
          /* **Zero HTML sinks, and it stays zero.** This page renders PR titles,
             review-thread bodies and diff text that came from GitHub, and it holds
             the app token on `window.__ORCH__` — so one sink is a token read away
             from local code execution. There is no Content-Security-Policy behind
             the rule either, and there cannot easily be: the window loads the
             daemon over `http://127.0.0.1`, which Tauri classifies as a *remote*
             origin, so `app.security.csp` in `tauri.conf.json` never applies to
             this page. The two sites that existed were static SVG markup and are
             `core.icon()` now, which builds the same nodes with `createElementNS`
             — so this rule has no exceptions and needs none. */
          selector: "AssignmentExpression[left.property.name=/^(innerHTML|outerHTML)$/], CallExpression[callee.property.name='insertAdjacentHTML'], CallExpression[callee.object.name='document'][callee.property.name=/^(write|writeln)$/]",
          message: 'no HTML sinks in the SPA — build nodes (`core.el`, `core.icon`) and set textContent; this page renders GitHub text and carries the app token.',
        },
      ],

      eqeqeq: ['error', 'always', { null: 'ignore' }],
      'no-var': 'error',
      'no-implicit-globals': 'error',
    },
  },
);
