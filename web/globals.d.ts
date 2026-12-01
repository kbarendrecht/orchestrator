// What the vendored classic scripts put on the page before the modules run.
//
// They are loaded with plain <script> tags in index.html, so they are globals
// rather than imports — the type checker has no other way to know they exist.
// Deliberately loose: these are third-party surfaces we drive, not model.

declare const Terminal: any;
declare const FitAddon: any;
declare const WebglAddon: any;
declare const UnicodeGraphemesAddon: any;
declare const Prism: any;

interface Window {
  /**
   * Injected into the served page: the API token, how to draw the titlebar, and
   * which platform the daemon runs on — `"mac"` or `"other"`, which decides
   * whether the app's chords wear ⌘ or Ctrl. Told rather than sniffed, because
   * the daemon knows at compile time.
   */
  __ORCH__: {
    token: string;
    chrome: string;
    seeThrough?: boolean;
    platform: string;
    /** Every open checkout, substituted by the host. Optional because older
     *  hosts substituted none — `core.LOCAL` falls back to `token` when it is
     *  absent. */
    checkouts?: import('./serve').Checkout[];
  };
  /** Prism is driven manually; this switches its auto-highlight off. */
  Prism: any;
  WebglAddon: any;
  /** Hung on the global object by the SPA, for the drawer. */
  orchTeardown: (wsId: string) => void;
  /** The macOS menu bar's Settings item, which is native and evals this name. */
  orchSettings: () => void;
  /** The macOS Help menu's "Orchestrator Help", which is native and evals this name. */
  orchHelp: () => void;
  /** The macOS menu bar's Close, on ⌘W, which is native and evals this name. */
  orchClose: () => void;
  /** Files dropped on the window on Linux, with their real paths; the desktop
   *  shell's native drop handler evals this name (`hand_drop`). */
  orchDrop: (paths: string[]) => void;
  /** Read the paint-guard counters; with `true`, zero them and start naming what
   *  moved — see `core.unchanged`. Driven from a console or from
   *  `tools/paint-check.mjs`, never from a pane. */
  orchPaint: (reset?: boolean) => { name: string; rebuilds: number; paths: string[] }[];
}
