//! The update offered at launch, before any checkout starts.
//!
//! The window goes from the splash to [`page`], and the launch waits on the
//! answer: nothing has resumed yet, so waiting costs nothing and an upgrade costs
//! one restart of an app that was starting anyway. The routes are in `host.rs`,
//! which holds the [`Pending`] offer; this module is the page and the types, so
//! `host` imports it and not the other way round.

use orchd::update::LaunchOffer;

/// What the person chose, as the launch reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Carry on starting, on the build that is running.
    Later,
    /// The release is installed: restart into it instead of starting.
    Restart,
}

/// The offer on screen, and where its answer goes.
pub struct Pending {
    pub offer: LaunchOffer,
    pub answer: std::sync::mpsc::Sender<Answer>,
    /// Set while the install runs, so a second press cannot start a second
    /// installer over the first.
    pub installing: bool,
}

/// The offer page, in the splash's colours, so going from one to the other
/// reads as the splash asking a question.
///
/// Self-contained like the splash: no font, no module, nothing to load. The
/// offer goes in as JSON and the script sets it as text, so a version string can
/// never be markup.
pub fn page(token: &str, current: &str, latest: &str, command: &str) -> String {
    let data = serde_json::json!({
        "token": token,
        "current": current,
        "latest": latest,
        "command": command,
    })
    .to_string()
    // A `</script>` inside a string would still end the script.
    .replace("</", "<\\/");
    PAGE.replace("__OFFER__", &data)
}

const PAGE: &str = r##"<!doctype html><html><head><meta charset="utf-8"><style>
  html,body{height:100%;margin:0}
  body{background:#101010;color:#D2D2D2;display:flex;flex-direction:column;
    align-items:center;justify-content:center;gap:14px;
    font-family:ui-monospace,'SF Mono',Menlo,Consolas,monospace;font-size:13px;
    -webkit-font-smoothing:antialiased;user-select:none;cursor:default}
  h1{font-size:18px;font-weight:500;margin:0;color:#E8E8EA}
  p{margin:0;color:#787878;text-align:center;max-width:520px;line-height:1.5}
  .row{display:flex;gap:10px;margin-top:8px}
  button{font:inherit;padding:7px 16px;border-radius:6px;border:1px solid #333;
    background:#1c1c1c;color:#D2D2D2;cursor:pointer}
  button.go{background:#E0A244;border-color:#E0A244;color:#101010}
  button:disabled{opacity:.5;cursor:default}
  button:focus-visible{outline:2px solid #E8E8EA;outline-offset:2px}
  #say{white-space:pre-wrap;min-height:1.5em;user-select:text}
</style></head><body>
  <h1 id="title"></h1>
  <p id="sub"></p>
  <div class="row">
    <button class="go" id="go" autofocus>Update</button>
    <button id="later">Not now</button>
  </div>
  <p id="say"></p>
<script>
  const OFFER = __OFFER__;
  const $ = (id) => document.getElementById(id);
  const go = $('go'), later = $('later'), say = $('say');
  $('title').textContent = `v${OFFER.latest} is out`;
  $('sub').textContent = `You have v${OFFER.current}. Updating runs \`${OFFER.command}\` `
    + 'and restarts the app before your sessions start.';
  const answer = async (install) => {
    const r = await fetch('/api/host/launch-update', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-orch-token': OFFER.token },
      body: JSON.stringify({ install }),
    });
    if (!r.ok) throw new Error((await r.json().catch(() => ({}))).error || r.statusText);
  };
  const busy = (text) => { go.disabled = later.disabled = true; say.textContent = text; };
  go.onclick = async () => {
    busy('updating…');
    try {
      await answer(true);
      say.textContent = 'restarting…';
    } catch (e) {
      say.textContent = e.message;
      go.textContent = 'Retry';
      later.textContent = 'Continue';
      go.disabled = later.disabled = false;
    }
  };
  later.onclick = async () => {
    busy('starting…');
    try { await answer(false); } catch (e) { say.textContent = e.message; later.disabled = false; }
  };
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && !later.disabled) later.click(); });
</script>
</body></html>"##;

#[cfg(test)]
mod tests {
    use super::*;

    /// A release tag is GitHub's text, and it lands inside a `<script>`. Nothing
    /// in it may end that script, or the page runs whatever follows.
    #[test]
    fn an_offer_cannot_end_the_pages_script() {
        let html = page(
            "t0k",
            "1.0.0",
            "2.0.0</script><script>alert(1)//",
            "mise upgrade x",
        );
        assert_eq!(html.matches("</script>").count(), 1, "{html}");
        assert!(
            html.contains(r#""latest":"2.0.0<\/script><script>alert(1)//""#),
            "{html}"
        );
        assert!(html.contains(r#""token":"t0k""#));
    }
}
