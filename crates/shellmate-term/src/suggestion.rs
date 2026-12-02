//! Display-only history suggestions. No speculative bytes enter the terminal grid.
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{Term, TermMode, cell::Flags},
};
use std::time::{Duration, Instant};
pub const QUIET: Duration = Duration::from_millis(180);
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub command: String,
    pub cwd: Option<String>,
    pub time: i64,
    pub uses: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub suffix: String,
    pub prefix: String,
    pub cursor: Point,
    pub revision: u64,
}
struct Editing {
    prompt: String,
    row: Line,
    expected: String,
}
#[derive(Default)]
pub(crate) struct Suggestions {
    enabled: bool,
    paused: bool,
    candidates: Vec<Candidate>,
    editing: Option<Editing>,
    last_input: Option<Instant>,
    pub revision: u64,
    pub last_output: Option<Instant>,
    pub visible: Option<Preview>,
}
fn row_text<T>(term: &Term<T>, row: Line, end: usize) -> String {
    let mut text = String::new();
    for col in 0..end {
        let c = &term.grid()[row][Column(col)];
        if c.flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        text.push(c.c);
        if let Some(extra) = c.zerowidth() {
            text.extend(extra);
        }
    }
    text
}
fn usable<T>(term: &Term<T>) -> bool {
    !term
        .mode()
        .intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE | TermMode::INSERT)
        && term.mode().contains(TermMode::SHOW_CURSOR)
        && !term.grid().cursor.input_needs_wrap
        && term.grid().display_offset() == 0
        && term.selection.is_none()
        && (term.grid().cursor.point.line.0 == 0
            || !term.grid()[Line(term.grid().cursor.point.line.0 - 1)][Column(term.columns() - 1)]
                .flags
                .contains(Flags::WRAPLINE))
}
fn tail_blank<T>(term: &Term<T>) -> bool {
    let point = term.grid().cursor.point;
    (point.column.0..term.columns()).all(|col| {
        let c = &term.grid()[point.line][Column(col)];
        matches!(c.c, ' ' | '\0')
            && c.zerowidth().is_none()
            && !c.flags.intersects(Flags::WIDE_CHAR | Flags::HIDDEN)
    })
}
impl Suggestions {
    pub fn configure(&mut self, on: bool, candidates: Vec<Candidate>) {
        self.enabled = on;
        self.candidates = if on {
            candidates
                .into_iter()
                .filter(|c| eligible(&c.command))
                .take(2000)
                .collect()
        } else {
            vec![]
        };
        self.cancel();
    }
    pub fn toggle(&mut self) {
        self.paused = !self.paused;
        self.cancel();
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn enabled(&self) -> bool {
        self.enabled && !self.paused
    }
    pub fn needs_refresh(&self) -> bool {
        self.enabled() && self.editing.is_some()
    }
    pub fn cancel(&mut self) {
        self.editing = None;
        self.visible = None;
        self.last_input = None;
    }
    pub fn output(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.last_output = Some(Instant::now());
        self.visible = None;
    }
    pub fn observe<T>(&mut self, term: &Term<T>) {
        if let Some(edit) = &self.editing {
            let cursor = term.grid().cursor.point;
            let text = row_text(term, cursor.line, cursor.column.0);
            if cursor.line != edit.row
                || !usable(term)
                || !tail_blank(term)
                || text
                    .strip_prefix(&edit.prompt)
                    .is_none_or(|part| !edit.expected.starts_with(part))
            {
                self.cancel();
            }
        }
    }
    /// Called only for physical keyboard/IME commits, never agent or paste input.
    pub fn typed<T>(
        &mut self,
        term: &Term<T>,
        bytes: &[u8],
        semantic_prompt: Option<&str>,
        local_shell: bool,
    ) {
        self.visible = None;
        if !self.enabled() || !usable(term) {
            self.cancel();
            return;
        }
        if matches!(bytes, b"\x7f" | b"\x08") {
            if let Some(edit) = &mut self.editing {
                let cursor = term.grid().cursor.point;
                if edit.row == cursor.line
                    && tail_blank(term)
                    && row_text(term, cursor.line, cursor.column.0)
                        == format!("{}{}", edit.prompt, edit.expected)
                {
                    edit.expected.pop();
                    self.last_input = Some(Instant::now());
                    return;
                }
            }
            self.cancel();
            return;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            self.cancel();
            return;
        };
        if text.is_empty() || text.len() > 8192 || text.chars().any(|c| c.is_control()) {
            self.cancel();
            return;
        }
        let point = term.grid().cursor.point;
        if let Some(editing) = &mut self.editing {
            if editing.row != point.line {
                self.cancel();
                return;
            }
            if editing.expected.len() + text.len() > 8192 {
                self.cancel();
                return;
            }
            editing.expected.push_str(text);
        } else {
            if !tail_blank(term) {
                return;
            }
            let prompt = row_text(term, point.line, point.column.0);
            let trusted = semantic_prompt == Some(prompt.as_str())
                || (local_shell && crate::prompt::is_input_prompt(&prompt));
            if !trusted || text.starts_with(char::is_whitespace) {
                return;
            }
            self.editing = Some(Editing {
                prompt,
                row: point.line,
                expected: text.into(),
            });
        }
        self.last_input = Some(Instant::now());
    }
    pub fn preview<T>(
        &self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        now: Instant,
    ) -> Option<Preview> {
        if !self.enabled() || !allowed || !usable(term) || !tail_blank(term) {
            return None;
        }
        if self
            .last_input
            .is_none_or(|at| now.saturating_duration_since(at) < QUIET)
            || self
                .last_output
                .is_none_or(|at| now.saturating_duration_since(at) < QUIET)
        {
            return None;
        }
        let edit = self.editing.as_ref()?;
        let cursor = term.grid().cursor.point;
        if edit.row != cursor.line || edit.expected.chars().count() < 2 {
            return None;
        }
        let line = row_text(term, cursor.line, cursor.column.0);
        if line.strip_prefix(&edit.prompt) != Some(edit.expected.as_str())
            || !eligible(&edit.expected)
        {
            return None;
        }
        let candidate = self
            .candidates
            .iter()
            .filter(|c| {
                c.command.len() > edit.expected.len() && c.command.starts_with(&edit.expected)
            })
            .max_by_key(|c| (cwd.is_some() && c.cwd.as_deref() == cwd, c.time, c.uses))?;
        Some(Preview {
            suffix: candidate.command[edit.expected.len()..].into(),
            prefix: line,
            cursor,
            revision: self.revision,
        })
    }
}
fn eligible(text: &str) -> bool {
    text.len() <= 8192 && !text.chars().any(char::is_control) && crate::history::recordable(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::{Event, EventListener},
        term::Config,
        vte::ansi::Processor,
    };
    struct Silent;
    impl EventListener for Silent {
        fn send_event(&self, _: Event) {}
    }
    fn fixture() -> (Term<Silent>, Processor, Suggestions) {
        let mut term = Term::new(Config::default(), &crate::TerminalSize::default(), Silent);
        let mut parser = Processor::new();
        parser.advance(&mut term, b"user@host:~$ ");
        let mut s = Suggestions::default();
        s.configure(
            true,
            vec![
                Candidate {
                    command: "git status --short".into(),
                    cwd: Some("/project".into()),
                    time: 1,
                    uses: 3,
                },
                Candidate {
                    command: "git stash list".into(),
                    cwd: Some("/other".into()),
                    time: 2,
                    uses: 1,
                },
            ],
        );
        (term, parser, s)
    }
    fn quiet(s: &mut Suggestions) {
        s.last_input = Some(Instant::now() - QUIET);
        s.last_output = Some(Instant::now() - QUIET);
    }
    #[test]
    fn waits_for_exact_echo_and_ranks_directory_without_mutating_grid() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git st", None, true);
        quiet(&mut s);
        assert!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .is_none()
        );
        p.advance(&mut t, b"git s");
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        p.advance(&mut t, b"t");
        s.output();
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "atus --short"
        );
        assert!(tail_blank(&t));
        assert_eq!(
            s.preview(&t, Some("/other"), true, Instant::now())
                .unwrap()
                .suffix,
            "ash list"
        );
        s.typed(&t, b"a", None, true);
        assert!(s.visible.is_none());
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
    }
    #[test]
    fn native_suggestions_cursor_movement_tui_and_unknown_prompts_are_not_eligible() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git st", None, true);
        p.advance(&mut t, b"git st\x1b[90matus\x1b[4D");
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        p.advance(&mut t, b"\x1b[K");
        assert!(s.preview(&t, None, false, Instant::now()).is_none());
        p.advance(&mut t, b"\x1b[?1049h");
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        let (t, _, mut s) = fixture();
        s.typed(&t, b"git", None, false);
        assert!(s.editing.is_none());
        s.typed(&t, b"git", Some("user@host:~$ "), false);
        assert!(s.editing.is_some());
        s.typed(&t, b"\x1b[A", None, true);
        assert!(s.editing.is_none());
    }
    #[test]
    fn secrets_multiline_and_disabled_history_are_excluded() {
        for text in [
            "curl -u a:secret",
            "TOKEN=abc",
            " ls",
            "ls\nrm -rf /",
            "\x1bfoo",
        ] {
            assert!(!eligible(text));
        }
        let (t, _, mut s) = fixture();
        s.configure(false, vec![]);
        s.typed(&t, b"git", None, true);
        assert!(s.editing.is_none());
    }

    #[test]
    fn backspace_waits_for_echo_and_unrelated_output_cancels() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git sta", None, true);
        p.advance(&mut t, b"git sta");
        s.output();
        s.observe(&t);
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "tus --short"
        );
        s.typed(&t, b"\x7f", None, true);
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        p.advance(&mut t, b"\x08 \x08");
        s.output();
        s.observe(&t);
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "atus --short"
        );
        p.advance(&mut t, b"\r\n[background output]");
        s.output();
        s.observe(&t);
        assert!(!s.needs_refresh());
    }

    #[test]
    fn pause_survives_cache_refresh_and_navigation_requires_new_prompt() {
        let (mut t, mut p, mut s) = fixture();
        s.toggle();
        s.configure(true, vec![]);
        assert!(s.paused());
        s.typed(&t, b"git", None, true);
        assert!(!s.needs_refresh());
        s.toggle();
        s.typed(&t, b"git", None, true);
        p.advance(&mut t, b"git");
        s.typed(&t, b"\x1b[D", None, true);
        p.advance(&mut t, b"\x1b[D");
        s.typed(&t, b"x", None, true);
        assert!(!s.needs_refresh());
        p.advance(&mut t, b"\r\nuser@host:~$ ");
        s.typed(&t, b"git", None, true);
        assert!(s.needs_refresh());
    }

    #[test]
    fn colored_multiline_symbol_prompts_require_a_local_shell_and_exact_echo() {
        for glyph in ["❯", "➜", "$", "%", "#"] {
            let (mut t, mut p, mut s) = fixture();
            p.advance(&mut t, format!("\r\x1b[K\x1b[36mshellmate\x1b[0m on \x1b[35mmain\x1b[0m via 🦀 v1.99.1\r\n\x1b[31m{glyph}\x1b[0m ").as_bytes());
            s.configure(
                true,
                vec![Candidate {
                    command: "codex --yolo".into(),
                    cwd: None,
                    time: 1,
                    uses: 1,
                }],
            );
            s.typed(&t, b"codex", None, false);
            assert!(
                !s.needs_refresh(),
                "remote prompts still require shell markers"
            );
            s.typed(&t, b"codex", None, true);
            quiet(&mut s);
            assert!(s.preview(&t, None, true, Instant::now()).is_none());
            p.advance(&mut t, b"codex");
            s.output();
            s.observe(&t);
            quiet(&mut s);
            assert_eq!(
                s.preview(&t, None, true, Instant::now()).unwrap().suffix,
                " --yolo",
                "{glyph}"
            );
            assert!(tail_blank(&t));
        }
    }

    #[test]
    fn continuation_questions_and_commands_ending_in_symbols_cannot_arm_suggestions() {
        for prompt in [
            "> ",
            "quote> ",
            "Password: ",
            "Proceed? ❯ ",
            "echo ❯ ",
            "echo $ ",
            "❯ codex ",
        ] {
            let (mut t, mut p, mut s) = fixture();
            p.advance(&mut t, format!("\r\x1b[K{prompt}").as_bytes());
            s.typed(&t, b"codex", None, true);
            assert!(!s.needs_refresh(), "{prompt}");
        }
    }
}
