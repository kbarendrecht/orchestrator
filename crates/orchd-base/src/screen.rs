//! What is on an agent's screen, read for one thing: the line somebody left half typed in
//! its prompt box.
//!
//! **Nothing else says it.** The text lives in the agent's own process, no hook carries it,
//! and a line sent beside it is submitted as one with it. All three agents draw the box
//! alike: a mark, then text two columns in, with the cursor inside it and grey words when it
//! is empty. That is their looks and no contract, so it is held by recorded bytes
//! (`tests/prompts`), and a box this cannot read is `None`, never a guess.

use std::num::NonZero;

/// The prompt box, as it is on the screen now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Prompt {
    pub text: String,
    /// Whether `text` is all of it. A long paste is drawn as a placeholder, and a box at its
    /// tallest scrolls.
    pub whole: bool,
    /// How many rows of it are under the cursor.
    pub below: usize,
}

/// A terminal nobody looks at, fed what the agent writes.
pub struct Screen(vt100::Parser);

const MARKS: [&str; 3] = ["❯", "›", ">"];
/// Where the text begins, on the mark's row and on every one under it.
const INDENT: u16 = 2;
/// What stands for text that is not on the screen.
const PLACEHOLDERS: [&str; 3] = ["[Pasted ", "[Image ", "[Attached "];

/// A client may ask for a size of nothing, and a terminal has none.
fn sized(rows: u16, cols: u16) -> (NonZero<u16>, NonZero<u16>) {
    let size = |n| NonZero::new(n).unwrap_or(NonZero::<u16>::MIN);
    (size(rows), size(cols))
}

impl Screen {
    pub fn new(rows: u16, cols: u16) -> Self {
        let (rows, cols) = sized(rows, cols);
        Self(vt100::Parser::new(rows, cols, 0))
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.0.process(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = sized(rows, cols);
        self.0.screen_mut().set_size(rows, cols);
    }

    pub fn prompt(&self) -> Option<Prompt> {
        let screen = self.0.screen();
        let (height, width) = screen.size();
        let (height, width) = (height.get(), width.get());
        let (at, column) = screen.cursor_position();
        let cell = |r: u16, c: u16| screen.cell(r, c).map_or("", |c| c.contents());
        let blank = |r: u16, c: u16| matches!(cell(r, c), "" | " " | "\u{a0}");
        let marked = |r: u16| MARKS.contains(&cell(r, 0)) && blank(r, 1);
        let inside = |r: u16| blank(r, 0) && blank(r, 1);

        let top = (0..=at).rev().take_while(|r| marked(*r) || inside(*r));
        let top = top.into_iter().find(|r| marked(*r))?;
        if column < INDENT {
            return None;
        }
        // The words an empty box shows are dim, or grey by its number.
        let first = (INDENT..width).find(|c| !blank(top, *c));
        let grey = first.and_then(|c| screen.cell(top, c));
        if grey.is_some_and(|c| c.dim() || c.fgcolor() == vt100::Color::Idx(8)) {
            return Some(Prompt {
                whole: true,
                ..Prompt::default()
            });
        }

        let empty = |r: u16| (0..width).all(|c| blank(r, c));
        let mut end = (top + 1..height).find(|r| !inside(*r)).unwrap_or(height);
        if end == height {
            // Codex draws no line under its box: a blank row, and then its footer.
            let last = (top..height).rev().find(|r| !empty(*r))?;
            end = (at + 1..last).rev().find(|r| empty(*r))?;
        }
        let rows: Vec<String> = (top..end)
            .map(|r| {
                let mut row = String::new();
                for c in INDENT..width {
                    match screen.cell(r, c) {
                        Some(c) if c.is_wide_continuation() => {}
                        Some(c) if c.has_contents() => row.push_str(c.contents()),
                        _ => row.push(' '),
                    }
                }
                let typed = if r == at {
                    usize::from(column - INDENT)
                } else {
                    0
                };
                let kept = row.trim_end().chars().count().max(typed);
                row.chars().take(kept).collect()
            })
            .collect();
        let text = unwrapped(&rows, usize::from(width - INDENT));
        Some(Prompt {
            whole: rows.len() * 3 <= usize::from(height)
                && !PLACEHOLDERS.iter().any(|p| text.contains(p)),
            below: usize::from(end - at - 1),
            text,
        })
    }
}

/// The rows as the lines they were typed as. A row that ends where the next one's first word
/// did not fit was wrapped there. One that was broken there by hand reads as wrapped too,
/// which costs a line break and no word.
fn unwrapped(rows: &[String], width: usize) -> String {
    let long = |s: &str| s.chars().count();
    let mut text = String::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(above) = i.checked_sub(1).and_then(|i| rows.get(i)) {
            let next = row.split(' ').next().unwrap_or_default();
            let last = above.rsplit(' ').next().unwrap_or_default();
            let fits = next.is_empty() || long(above) + 1 + long(next) < width;
            // A word longer than a row is cut, not moved.
            let cut = long(last) + long(next) >= width - 1;
            text.push_str(match (fits, cut) {
                (true, _) => "\n",
                (false, true) => "",
                (false, false) => " ",
            });
        }
        text.push_str(row);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of a real run at 100x40, and how many of them were written when each was
    /// on the screen: an empty box, a draft, that draft cleared, a wrapped line, three lines
    /// with a gap, and thirty lines pasted.
    const RUNS: [(&str, &[u8], [usize; 6]); 4] = [
        (
            "claude",
            include_bytes!("../tests/prompts/claude.raw"),
            [3436, 3518, 4165, 5120, 7621, 9638],
        ),
        (
            "claudenf",
            include_bytes!("../tests/prompts/claudenf.raw"),
            [3390, 3465, 4084, 4778, 6710, 8112],
        ),
        (
            "codex",
            include_bytes!("../tests/prompts/codex.raw"),
            [5686, 6179, 8015, 8874, 11712, 15178],
        ),
        (
            "agy",
            include_bytes!("../tests/prompts/agy.raw"),
            [5006, 5079, 5161, 5840, 6772, 7285],
        ),
    ];

    #[test]
    fn a_recorded_prompt_box_reads_as_what_was_typed() {
        const LONG: &str = "this is a long line that goes on and on until the box has no room left \
                            for it, and then it goes on for a while more, so that it wraps twice or \
                            so before the end";
        let typed = [
            "",
            "half typed draft",
            "",
            LONG,
            "first line\n  second line\n\nlast",
        ];
        for (agent, bytes, ends) in RUNS {
            let mut screen = Screen::new(40, 100);
            let mut from = 0;
            for (state, end) in ends.into_iter().enumerate() {
                screen.feed(&bytes[from..end]);
                from = end;
                let prompt = screen.prompt();
                let prompt = prompt.unwrap_or_else(|| panic!("{agent}: no box in state {state}"));
                match typed.get(state) {
                    Some(typed) => {
                        assert_eq!(
                            (prompt.text.as_str(), prompt.whole),
                            (*typed, true),
                            "{agent}"
                        );
                    }
                    None => assert!(!prompt.whole, "{agent}: a paste is not on the screen"),
                }
            }
        }
    }

    #[test]
    fn a_screen_with_no_box_has_no_draft() {
        let mut screen = Screen::new(24, 40);
        for text in [
            "",
            "\x1b[2J\x1b[H$ cargo test",
            "\x1b[2J\x1b[H> old\r\nanswer\r\n  more",
        ] {
            screen.feed(text.as_bytes());
            assert_eq!(screen.prompt(), None, "{text:?}");
        }
        screen.feed(b"\x1b[2J\x1b[H\xe2\x9d\xaf ab \r\n------");
        screen.feed(b"\x1b[1;4H");
        let prompt = screen.prompt().expect("a box");
        assert_eq!(prompt.text, "ab", "the cursor is inside the text");
    }

    #[test]
    fn a_word_longer_than_a_row_is_one_word() {
        let rows = |r: &[&str]| r.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            unwrapped(&rows(&["abcdefghi", "jkl m"]), 10),
            "abcdefghijkl m"
        );
        assert_eq!(unwrapped(&rows(&["abc def", "ghij"]), 10), "abc def ghij");
        assert_eq!(unwrapped(&rows(&["abc", "def"]), 10), "abc\ndef");
    }
}
