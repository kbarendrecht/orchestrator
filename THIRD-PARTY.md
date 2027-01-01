# Third-party software

`orchd` vendors its web assets rather than fetching them at runtime, so a desktop
app never needs DNS to render its own labels. Everything under `web/vendor/` is
`include_str!`d into the binary, which means it is redistributed in both source
and binary form — so each item is listed here with the version it came from and
the notice its licence asks to travel with it.

Every licence below is compatible with this project's own
[AGPL-3.0-only](LICENSE).

Versions were recovered by hashing the vendored files against upstream releases,
not from a build record. Each file now carries its version in a header comment,
so the next person can answer "which one is this" without repeating that work.

## JavaScript and CSS

| File | Package | Version | Licence |
| --- | --- | --- | --- |
| `web/vendor/xterm.js` | [`@xterm/xterm`](https://github.com/xtermjs/xterm.js) | 6.0.0 | MIT |
| `web/vendor/xterm.css` | [`@xterm/xterm`](https://github.com/xtermjs/xterm.js) | 6.0.0 | MIT |
| `web/vendor/addon-fit.js` | [`@xterm/addon-fit`](https://github.com/xtermjs/xterm.js) | 0.11.0 | MIT |
| `web/vendor/addon-webgl.js` | [`@xterm/addon-webgl`](https://github.com/xtermjs/xterm.js) | 0.19.0 | MIT |
| `web/vendor/addon-unicode-graphemes.js` | [`@xterm/addon-unicode-graphemes`](https://github.com/xtermjs/xterm.js), bundling [`tiny-inflate`](https://github.com/foliojs/tiny-inflate) and [`unicode-trie`](https://github.com/foliojs/unicode-trie) | 0.4.0 | MIT |
| `web/vendor/prism.min.js` | [`prismjs`](https://github.com/PrismJS/prism) | 1.29.0 | MIT |

The phone's app is a site of its own and not in the binary. It ships two files more, each
with its licence beside it, and the Geist and JetBrains Mono fonts below:

| File | Package | Version | Licence |
| --- | --- | --- | --- |
| `phone/vendor/nacl.min.js` | [`tweetnacl`](https://github.com/dchest/tweetnacl-js) | 1.0.3 | Unlicense — `nacl-LICENSE.txt` |
| `phone/vendor/jsqr.js` | [`jsqr`](https://github.com/cozmo/jsQR) | 1.4.0 | Apache-2.0 — `jsqr-LICENSE.txt` |

The Prism build is the full-language download build — 230 grammars — because the
diff viewer highlights whatever the repository happens to contain.

### xterm.js, addon-fit, addon-webgl, addon-unicode-graphemes

```
Copyright (c) 2017-2019, The xterm.js authors (https://github.com/xtermjs/xterm.js)
Copyright (c) 2014-2016, SourceLair Private Company (https://www.sourcelair.com)
Copyright (c) 2012-2013, Christopher Jeffrey (https://github.com/chjj/)
```

### tiny-inflate and unicode-trie, inside addon-unicode-graphemes

```
Copyright (c) 2015-2018, Devon Govett
```

### PrismJS

```
Copyright (c) 2012 Lea Verou
```

### The MIT licence, as it applies to all six files above

```
Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```

## Fonts

All six families are under the SIL Open Font License 1.1. The full text sits
beside each one in `web/vendor/fonts/`, carrying that family's own copyright and
Reserved Font Name, which is what the OFL asks for. Versions here are read from
each file's own `name` table.

| File | Family | Version | Licence |
| --- | --- | --- | --- |
| `plex-sans.woff2` | [IBM Plex Sans](https://github.com/IBM/plex) | 3.201 | OFL-1.1 — `ibm-plex-OFL.txt` |
| `plex-mono-400.woff2` | IBM Plex Mono | 2.3 | OFL-1.1 — `ibm-plex-OFL.txt` |
| `plex-mono-500.woff2` | IBM Plex Mono Medium | 2.3 | OFL-1.1 — `ibm-plex-OFL.txt` |
| `plex-mono-600.woff2` | IBM Plex Mono SemiBold | 2.3 | OFL-1.1 — `ibm-plex-OFL.txt` |
| `martian-mono.woff2` | [Martian Mono SemiExpanded](https://github.com/evilmartians/mono) | 1.000 | OFL-1.1 — `martian-mono-OFL.txt` |
| `jetbrains-mono-400.woff2` | [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) | 2.304 | OFL-1.1 — `jetbrains-mono-OFL.txt` |
| `inter.woff2` | [Inter](https://github.com/rsms/inter) | 4.001 | OFL-1.1 — `inter-OFL.txt` |
| `geist.woff2` | [Geist](https://github.com/vercel/geist-font) | 1.800 | OFL-1.1 — `geist-OFL.txt` |

All eight are Latin-subset builds, so they are modified copies in the OFL's sense:
the outlines are upstream's, with the rest of the Unicode range dropped. The OFL
permits that and the family names are unchanged, which it also permits — the
Reserved Font Name clause bites on *renaming*, not on subsetting.

The wordmark in `web/wordmark.svg`, `docs/logo-*.svg` and the splash is Geist's
outlines for one word, drawn as paths rather than shipped as a font. That is
artwork made with the font, which the OFL leaves unrestricted.

## Rust dependencies

Resolved through `Cargo.lock`; licences are each crate's own. The tree is MIT,
Apache-2.0, BSD, ISC, Zlib, BSL-1.0, Unicode-3.0, CC0 and Unlicense, plus five
MPL-2.0 crates reached through Tauri and `dirs` — `cssparser`,
`cssparser-macros`, `selectors`, `dtoa-short` and `option-ext`. MPL-2.0 §3.3
authorises combination under a GPL-family secondary licence, so all of it is
one-way compatible into AGPL-3.0.

On macOS `orch` links **transcribe.cpp 0.6.0**, compiled from the source inside
`transcribe-cpp-sys`. The crate's own licence is what `THIRD-PARTY-RUST.md` lists,
so what it vendors is named here: **ggml** ("Copyright (c) 2023-2026 The ggml
authors"), **miniz** ("Copyright 2013-2014 RAD Game Tools and Valve Software",
"Copyright 2010-2014 Rich Geldreich and Tenacious Software LLC") and **Silero VAD**
("Copyright (c) 2020-present Silero Team"). All three are the MIT text under
*JavaScript and CSS*, with these copyright lines.

The record button downloads **Cohere Transcribe 2** (Apache-2.0) and **Nemotron 3
Diarization** (OpenMDW-1.1) when it is turned on. Neither is in the bundle.

On Linux the desktop shell links **WebKitGTK** (LGPL-2.1 and BSD) as a system
library. The package depends on `libwebkit2gtk-4.1-0` rather than bundling it,
which is what keeps the LGPL's relinking obligation off this project.

## Development-only tools

`tools/package.json` pulls `playwright-core` (Apache-2.0), `dependency-cruiser`
(MIT) and `typescript` (Apache-2.0). `node_modules/` is gitignored, the package
is `private`, and nothing under `tools/` is compiled into the binary — so none of
it is redistributed.
