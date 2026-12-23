//! `orch preview capture`: a real screen of the project, saved so an agent can edit
//! it and the human can comment on it (`docs/refine-preview.md`, phase 3).
//!
//! **A preview starts from the project's own page, never a blank one.** The DOM is
//! taken after the page's scripts ran, so it is what the framework rendered, in the
//! project's own classes; the stylesheets, fonts and images it links are saved
//! beside it. An agent that edits that copy is restyling nothing, which is the
//! whole answer to "a preview should use the project's styles".
//!
//! **The check is the point.** Before anything is edited, the unchanged capture is
//! screenshotted beside the live page and the two are compared. A capture that lost
//! a stylesheet or a font looks almost right, and an agent designing on top of it
//! would never notice; the check fails it and names what could not be fetched.
//!
//! **Here, in the CLI, and not in the daemon.** A capture needs a browser, and a
//! daemon default may depend only on what the daemon already needs. `orch` runs in
//! the agent's own environment, where Chrome either is or is not, and says which.
//! Measured in phase 0: `--dump-dom` and `--screenshot` are all it takes — no Node,
//! no MCP server, so it works the same for Claude Code and Codex.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The share of pixels that may differ before the check fails.
///
/// Not zero: the live page and the file are two loads, and a caret, a
/// timestamp or an animation frame can differ between them. Half a percent of a
/// 1280×900 screen is about 5,800 pixels — a blinking cursor fits, a missing
/// stylesheet repaints far more than that.
pub const TOLERANCE: f64 = 0.005;

/// How long a page may run its timers before it is read, in Chrome's virtual time.
/// A single-page app renders after its scripts load and its first fetches settle;
/// virtual time lets those run without the capture waiting in real seconds.
const BUDGET_MS: &str = "8000";

/// Chrome, or why there is none.
///
/// `ORCH_CHROME` first, so a machine with Chrome somewhere unusual can say so;
/// then the names it goes by on Linux, then the macOS bundle.
pub fn chrome() -> Result<PathBuf, String> {
    if let Some(p) = std::env::var_os("ORCH_CHROME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ] {
        for dir in std::env::split_paths(&path) {
            let at = dir.join(name);
            if at.is_file() {
                return Ok(at);
            }
        }
    }
    let mac = PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    if mac.is_file() {
        return Ok(mac);
    }
    Err(
        "no Chrome found: install Google Chrome or Chromium, or set ORCH_CHROME to its binary. \
         Without it there is no capture; write a page that links the project's built CSS instead."
            .into(),
    )
}

fn headless(chrome: &Path, width: u32, height: u32) -> Command {
    let mut c = Command::new(chrome);
    c.args([
        "--headless=new",
        "--disable-gpu",
        "--hide-scrollbars",
        "--no-first-run",
        "--no-default-browser-check",
        &format!("--virtual-time-budget={BUDGET_MS}"),
        &format!("--window-size={width},{height}"),
    ]);
    // A container or a root shell has no user namespace for Chrome's sandbox; the
    // machine that needs it off says so, rather than every machine losing it.
    if let Some(extra) = std::env::var_os("ORCH_CHROME_FLAGS") {
        c.args(extra.to_string_lossy().split_whitespace());
    }
    c
}

/// The page's DOM after its scripts ran.
pub fn dump_dom(chrome: &Path, url: &str, width: u32, height: u32) -> Result<String, String> {
    let out = headless(chrome, width, height)
        .args(["--dump-dom", url])
        .output()
        .map_err(|e| format!("running Chrome: {e}"))?;
    let dom = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() || dom.trim().is_empty() {
        return Err(format!(
            "Chrome read nothing from {url}: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("no output")
        ));
    }
    Ok(dom)
}

pub fn screenshot(
    chrome: &Path,
    url: &str,
    to: &Path,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let out = headless(chrome, width, height)
        .arg(format!("--screenshot={}", to.display()))
        .arg(url)
        .output()
        .map_err(|e| format!("running Chrome: {e}"))?;
    if !to.is_file() {
        return Err(format!(
            "Chrome took no screenshot of {url}: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("no output")
        ));
    }
    Ok(())
}

/// `href` resolved against the page it was found on.
///
/// Enough of RFC 3986 for what a rendered page links: absolute, scheme-relative,
/// root-relative and relative paths. A `data:` URL is its own content and stays.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty()
        || href.starts_with('#')
        || href.starts_with("data:")
        || href.starts_with("blob:")
    {
        return None;
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        return Some(href.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    if let Some(r) = href.strip_prefix("//") {
        return Some(format!("{scheme}://{r}"));
    }
    if href.starts_with('/') {
        return Some(format!("{scheme}://{host}{href}"));
    }
    // Relative: against the base's directory, without its query or fragment.
    let path = path.split(['?', '#']).next().unwrap_or("");
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for seg in href.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    Some(format!("{scheme}://{host}/{}", parts.join("/")))
}

/// A file name for a fetched asset: its own name when it has one, numbered so two
/// `index.css` from two directories do not overwrite each other.
fn asset_name(n: usize, url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let last = path.rsplit('/').next().unwrap_or("");
    let clean: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() || clean == "_" {
        format!("{n}")
    } else {
        format!("{n}-{clean}")
    }
}

/// What the capture fetched, and what it could not.
#[derive(Debug, Default)]
pub struct Report {
    pub stylesheets: usize,
    pub other: usize,
    /// Each URL that could not be fetched, and why. The check's failure names them.
    pub missing: Vec<(String, String)>,
}

/// The fetching half, apart so a test can hand in a fake.
pub trait Fetch {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// Fetches through `curl`, which `orch` already uses for every call it makes.
pub struct Curl;

impl Fetch for Curl {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let out = Command::new("curl")
            .args(["-sSfL", "--max-time", "20", url])
            .output()
            .map_err(|e| format!("running curl: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(out.stdout)
    }
}

/// Remove every `<script>…</script>`. The DOM is already what the scripts made; run
/// again over it, a framework mounts a second copy or throws on markup it did not
/// expect, and the preview is not a running app.
pub fn strip_scripts(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(at) = lower.find("<script") else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..at]);
        match lower[at..].find("</script>") {
            Some(end) => rest = &rest[at + end + "</script>".len()..],
            None => return out,
        }
    }
}

/// The value of `name="…"` in one tag, as Chrome serialises it: double quotes, with
/// `"` escaped. `--dump-dom` is Chrome's own serialiser, so the shape is fixed.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let at = tag.find(&key)? + key.len();
    let end = tag[at..].find('"')?;
    Some(&tag[at..at + end])
}

/// A tag pointed at a local copy loses `crossorigin` and `integrity`.
///
/// **Measured on a Vite build**, whose stylesheet link carries `crossorigin`: opened
/// from `file://`, that makes the load a CORS request from a null origin, Chrome
/// refuses it, and the capture rendered wholly unstyled — which the check caught at
/// 2.14% of the pixels. `integrity` fails the same way once the copy's `url()`s are
/// rewritten, because the hash no longer matches the bytes.
fn unpin(tag: &str) -> String {
    let mut out = tag.to_string();
    for name in ["integrity", "crossorigin"] {
        let key = format!(" {name}=\"");
        if let Some(at) = out.find(&key) {
            if let Some(end) = out[at + key.len()..].find('"') {
                out.replace_range(at..at + key.len() + end + 1, "");
                continue;
            }
        }
        // Bare, as Chrome serialises an empty value: ` crossorigin` before a space
        // or the tag's end.
        for tail in [" ", ">", "/"] {
            let bare = format!(" {name}{tail}");
            if let Some(at) = out.find(&bare) {
                out.replace_range(at..at + name.len() + 1, "");
                break;
            }
        }
    }
    out
}

/// Rewrite every `url(…)` in a stylesheet to a local copy, fetching each once.
///
/// `prefix` is where `assets/` is from the CSS's own file: nothing for a stylesheet
/// saved in `assets/`, `assets/` for an inline `<style>` in the page.
fn localize_css<F: Fetch>(
    css: &str,
    base: &str,
    prefix: &str,
    out: &Path,
    report: &mut Report,
    seen: &mut Vec<(String, String)>,
    fetch: &F,
) -> String {
    let mut res = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("url(") {
        res.push_str(&rest[..at + 4]);
        rest = &rest[at + 4..];
        let Some(end) = rest.find(')') else {
            break;
        };
        let raw = rest[..end].trim().trim_matches(['"', '\'']);
        let local = resolve(base, raw).and_then(|u| keep(&u, out, report, seen, fetch, false));
        match local {
            Some(name) => res.push_str(&format!("\"{prefix}{name}\"")),
            None => res.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    res.push_str(rest);
    res
}

/// Fetch one URL into `assets/`, once, and answer the file name it was saved as.
fn keep<F: Fetch>(
    url: &str,
    out: &Path,
    report: &mut Report,
    seen: &mut Vec<(String, String)>,
    fetch: &F,
    stylesheet: bool,
) -> Option<String> {
    if let Some((_, name)) = seen.iter().find(|(u, _)| u == url) {
        return Some(name.clone());
    }
    let bytes = match fetch.get(url) {
        Ok(b) => b,
        Err(e) => {
            report.missing.push((url.to_string(), e));
            return None;
        }
    };
    let name = asset_name(seen.len() + 1, url);
    seen.push((url.to_string(), name.clone()));
    let bytes = if stylesheet {
        // A stylesheet's own `url()`s are relative to the stylesheet, not the page.
        let css = String::from_utf8_lossy(&bytes).into_owned();
        localize_css(&css, url, "", out, report, seen, fetch).into_bytes()
    } else {
        bytes
    };
    if std::fs::write(out.join("assets").join(&name), bytes).is_err() {
        report
            .missing
            .push((url.to_string(), "could not write it".into()));
        return None;
    }
    if stylesheet {
        report.stylesheets += 1;
    } else {
        report.other += 1;
    }
    Some(name)
}

/// The rendered page, rewritten to stand alone in `out`: scripts gone, stylesheets,
/// images and the fonts they name saved under `out/assets/`.
pub fn localize<F: Fetch>(
    dom: &str,
    base: &str,
    out: &Path,
    fetch: &F,
) -> Result<(String, Report), String> {
    std::fs::create_dir_all(out.join("assets"))
        .map_err(|e| format!("creating {}: {e}", out.display()))?;
    let mut report = Report::default();
    let mut seen: Vec<(String, String)> = Vec::new();
    let html = strip_scripts(dom);
    let mut res = String::with_capacity(html.len());
    let mut rest = html.as_str();
    while let Some(at) = rest.find('<') {
        res.push_str(&rest[..at]);
        let Some(end) = rest[at..].find('>') else {
            res.push_str(&rest[at..]);
            rest = "";
            break;
        };
        let tag = &rest[at..at + end + 1];
        let lower = tag.to_ascii_lowercase();
        let rewritten = if lower.starts_with("<link")
            && attr(&lower, "rel").is_some_and(|r| r.split(' ').any(|w| w == "stylesheet"))
        {
            attr(tag, "href")
                .and_then(|h| resolve(base, h).map(|u| (h, u)))
                .and_then(|(h, u)| {
                    keep(&u, out, &mut report, &mut seen, fetch, true).map(|n| {
                        unpin(&tag.replacen(
                            &format!("href=\"{h}\""),
                            &format!("href=\"assets/{n}\""),
                            1,
                        ))
                    })
                })
        } else if lower.starts_with("<img") {
            attr(tag, "src")
                .and_then(|s| resolve(base, s).map(|u| (s, u)))
                .and_then(|(s, u)| {
                    keep(&u, out, &mut report, &mut seen, fetch, false).map(|n| {
                        unpin(&tag.replacen(
                            &format!("src=\"{s}\""),
                            &format!("src=\"assets/{n}\""),
                            1,
                        ))
                    })
                })
        } else if lower.starts_with("<link")
            && attr(&lower, "rel").is_some_and(|r| r == "modulepreload" || r == "preload")
        {
            // A hint to fetch a script or a font the page is about to use; the
            // capture has no scripts, and its fonts come through the stylesheets.
            Some(String::new())
        } else {
            None
        };
        res.push_str(rewritten.as_deref().unwrap_or(tag));
        rest = &rest[at + end + 1..];
        // An inline <style> carries `url()`s too: the framework's own CSS-in-JS
        // lands here, and its fonts are relative to the page.
        if lower.starts_with("<style") {
            if let Some(close) = rest.to_ascii_lowercase().find("</style>") {
                res.push_str(&localize_css(
                    &rest[..close],
                    base,
                    "assets/",
                    out,
                    &mut report,
                    &mut seen,
                    fetch,
                ));
                rest = &rest[close..];
            }
        }
    }
    res.push_str(rest);
    Ok((res, report))
}

/// How two screenshots differ: the share of pixels, and the box they fall in.
#[derive(Debug, PartialEq)]
pub struct Diff {
    pub share: f64,
    /// `(x, y, width, height)` around every differing pixel, `None` when none do.
    ///
    /// **The share alone cannot judge a capture, measured on two real stacks.** A
    /// Vite build that lost its stylesheet differed in 2.14% of the pixels, and a
    /// Next.js page whose only difference was the dev server's error badge — which
    /// the capture is right to leave out — in 1.00%. No threshold passes the second
    /// and fails the first. Where the difference is does: the whole page in one,
    /// one corner in the other. So the check reports the box, and the skill tells
    /// the agent to look.
    pub bounds: Option<(u32, u32, u32, u32)>,
}

/// Compare two PNGs of one size.
///
/// A pixel counts when any channel moved by more than a little, so anti-aliasing
/// noise between two loads does not; a size mismatch is every pixel, because the
/// two pages did not lay out the same.
pub fn differ(a: &Path, b: &Path) -> Result<Diff, String> {
    let read = |p: &Path| -> Result<(u32, u32, Vec<u8>, png::ColorType), String> {
        let file = std::fs::File::open(p).map_err(|e| format!("reading {}: {e}", p.display()))?;
        let mut dec = png::Decoder::new(std::io::BufReader::new(file));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = dec
            .read_info()
            .map_err(|e| format!("{}: {e}", p.display()))?;
        let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        buf.truncate(info.buffer_size());
        Ok((info.width, info.height, buf, info.color_type))
    };
    let (wa, ha, pa, ca) = read(a)?;
    let (wb, hb, pb, cb) = read(b)?;
    if (wa, ha, ca) != (wb, hb, cb) {
        return Ok(Diff {
            share: 1.0,
            bounds: Some((0, 0, wa.max(wb), ha.max(hb))),
        });
    }
    let channels = (pa.len() / (wa as usize * ha as usize).max(1)).max(1);
    let px = pa.len() / channels;
    let (mut off, mut x0, mut y0, mut x1, mut y1) = (0usize, u32::MAX, u32::MAX, 0u32, 0u32);
    for (i, (x, y)) in pa.chunks(channels).zip(pb.chunks(channels)).enumerate() {
        if x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > 24) {
            off += 1;
            let (cx, cy) = ((i % wa as usize) as u32, (i / wa as usize) as u32);
            (x0, y0, x1, y1) = (x0.min(cx), y0.min(cy), x1.max(cx), y1.max(cy));
        }
    }
    Ok(Diff {
        share: off as f64 / px.max(1) as f64,
        bounds: (off > 0).then(|| (x0, y0, x1 - x0 + 1, y1 - y0 + 1)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn a_link_resolves_the_ways_a_page_writes_one() {
        let base = "http://localhost:5173/app/settings?tab=2";
        assert_eq!(
            resolve(base, "/assets/a.css").unwrap(),
            "http://localhost:5173/assets/a.css"
        );
        assert_eq!(
            resolve(base, "b.css").unwrap(),
            "http://localhost:5173/app/b.css"
        );
        assert_eq!(
            resolve(base, "../c.css").unwrap(),
            "http://localhost:5173/c.css"
        );
        assert_eq!(
            resolve(base, "//cdn.x/d.css").unwrap(),
            "http://cdn.x/d.css"
        );
        assert_eq!(
            resolve(base, "https://e.x/e.css").unwrap(),
            "https://e.x/e.css"
        );
        assert_eq!(
            resolve("http://localhost:5173", "f.css").unwrap(),
            "http://localhost:5173/f.css"
        );
        for keep in ["data:font/woff2;base64,AA", "#frag", ""] {
            assert!(resolve(base, keep).is_none(), "{keep:?} was fetched");
        }
    }

    #[test]
    fn scripts_go_and_nothing_else_does() {
        let dom = "<html><head><script type=\"module\" src=\"/x.js\"></script></head>\
                   <body><div id=\"root\"><p>kept</p></div><SCRIPT>boot()</SCRIPT></body></html>";
        let out = strip_scripts(dom);
        assert_eq!(
            out,
            "<html><head></head><body><div id=\"root\"><p>kept</p></div></body></html>"
        );
    }

    struct Fake(HashMap<&'static str, &'static str>);
    impl Fetch for Fake {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            self.0
                .get(url)
                .map(|b| b.as_bytes().to_vec())
                .ok_or_else(|| "404".into())
        }
    }

    /// The whole rewrite on a page shaped like a Vite build's: a stylesheet whose
    /// font is relative to the stylesheet, an inline style whose font is relative to
    /// the page, an image, a modulepreload hint, and a stylesheet that is not there.
    #[test]
    fn a_page_is_rewritten_to_stand_alone_and_says_what_it_lost() {
        let out = std::env::temp_dir().join(format!("orch-capture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let fetch = Fake(HashMap::from([
            (
                "http://localhost:5173/assets/index-1.css",
                ".a{font-family:X}@font-face{src:url(./fonts/x.woff2)}",
            ),
            ("http://localhost:5173/assets/fonts/x.woff2", "WOFF"),
            ("http://localhost:5173/logo.png", "PNG"),
            ("http://localhost:5173/fonts/y.woff2", "WOFF2"),
        ]));
        let dom = "<html><head>\
            <link rel=\"modulepreload\" href=\"/assets/index.js\">\
            <link rel=\"stylesheet\" href=\"/assets/index-1.css\">\
            <link rel=\"stylesheet\" href=\"/assets/gone.css\">\
            <style>@font-face{src:url('/fonts/y.woff2')}</style>\
            </head><body><img src=\"/logo.png\" alt=\"\"><script src=\"/assets/index.js\"></script></body></html>";
        let (html, report) = localize(dom, "http://localhost:5173/", &out, &fetch).unwrap();

        assert!(!html.contains("<script"), "a script survived");
        assert!(!html.contains("modulepreload"), "a preload hint survived");
        assert!(html.contains("href=\"assets/1-index-1.css\""), "{html}");
        assert!(html.contains("src=\"assets/4-logo.png\""), "{html}");
        assert!(
            html.contains("href=\"/assets/gone.css\""),
            "a missing stylesheet was rewritten anyway"
        );
        assert!(
            html.contains("url(\"assets/3-y.woff2\")"),
            "the inline font, from the page: {html}"
        );
        let css = std::fs::read_to_string(out.join("assets/1-index-1.css")).unwrap();
        assert!(
            css.contains("url(\"2-x.woff2\")"),
            "the stylesheet's own font: {css}"
        );
        assert!(out.join("assets/2-x.woff2").is_file());
        assert_eq!(report.stylesheets, 1);
        assert_eq!(report.missing.len(), 1);
        assert!(
            report.missing[0].0.ends_with("/assets/gone.css"),
            "{:?}",
            report.missing
        );
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn a_local_copy_is_not_held_to_a_cross_origin_load() {
        assert_eq!(
            unpin("<link rel=\"stylesheet\" crossorigin=\"\" href=\"assets/1-a.css\">"),
            "<link rel=\"stylesheet\" href=\"assets/1-a.css\">"
        );
        assert_eq!(
            unpin("<link rel=\"stylesheet\" crossorigin href=\"assets/1-a.css\" integrity=\"sha384-x\">"),
            "<link rel=\"stylesheet\" href=\"assets/1-a.css\">"
        );
        assert_eq!(
            unpin("<img src=\"assets/2-b.png\" crossorigin>"),
            "<img src=\"assets/2-b.png\">"
        );
        // Only the attribute: a class that happens to contain the word stays.
        assert_eq!(
            unpin("<img class=\"crossorigin-x\" src=\"a\">"),
            "<img class=\"crossorigin-x\" src=\"a\">"
        );
    }

    fn png_of(path: &Path, w: u32, h: u32, paint: impl Fn(u32, u32) -> [u8; 3]) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&paint(x, y));
            }
        }
        enc.write_header().unwrap().write_image_data(&data).unwrap();
    }

    #[test]
    fn noise_passes_the_check_and_a_lost_stylesheet_does_not() {
        let dir = std::env::temp_dir().join(format!("orch-differ-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c, d) = (
            dir.join("a.png"),
            dir.join("b.png"),
            dir.join("c.png"),
            dir.join("d.png"),
        );
        png_of(&a, 100, 100, |x, _| [x as u8, 40, 200]);
        // Anti-aliasing noise: every pixel off by a few levels.
        png_of(&b, 100, 100, |x, _| [x as u8 + 3, 42, 198]);
        // A stylesheet gone: the top half repainted white.
        png_of(&c, 100, 100, |x, y| {
            if y < 50 {
                [255, 255, 255]
            } else {
                [x as u8, 40, 200]
            }
        });
        png_of(&d, 120, 100, |_, _| [0, 0, 0]);
        let noise = differ(&a, &b).unwrap();
        assert!(noise.share <= TOLERANCE, "noise failed the check");
        assert_eq!(noise.bounds, None, "noise drew a box");
        let lost = differ(&a, &c).unwrap();
        assert!(lost.share > 0.4, "a repaint passed the check");
        assert_eq!(
            lost.bounds,
            Some((0, 0, 100, 50)),
            "the box is the top half that changed"
        );
        assert_eq!(
            differ(&a, &d).unwrap().share,
            1.0,
            "two sizes are every pixel"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
