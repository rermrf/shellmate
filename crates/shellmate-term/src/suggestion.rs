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
    pub command: String,
    pub index: usize,
    pub total: usize,
    pub prefix: String,
    pub cursor: Point,
    pub revision: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionQuery {
    pub request: shellmate_core::path_completion::Request,
    pub cwd: Option<String>,
    snapshot: Preview,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiCompletionQuery {
    pub prefix: String,
    shell: shellmate_core::platform::Shell,
    pub cwd: Option<String>,
    snapshot: Preview,
}
struct PathResult {
    query: CompletionQuery,
    suffixes: Vec<String>,
}
struct Continuation {
    line: String,
    command: String,
    suffix: String,
    cwd: Option<String>,
}
struct AiResult {
    query: AiCompletionQuery,
    suffix: String,
}
struct Editing {
    prompt: String,
    row: Line,
    expected: String,
}
struct SemanticEditing {
    prompt: String,
    after_revision: u64,
}
#[derive(Default)]
pub(crate) struct Suggestions {
    enabled: bool,
    paused: bool,
    candidates: Vec<Candidate>,
    editing: Option<Editing>,
    semantic: Option<SemanticEditing>,
    last_input: Option<Instant>,
    pub revision: u64,
    pub last_output: Option<Instant>,
    pub visible: Option<Preview>,
    path: Option<PathResult>,
    ai: Option<AiResult>,
    selection: usize,
    continuation: Option<Continuation>,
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
fn shell_mode<T>(term: &Term<T>) -> bool {
    !term
        .mode()
        .intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE | TermMode::INSERT)
        && term.mode().contains(TermMode::SHOW_CURSOR)
        && !term.grid().cursor.input_needs_wrap
        && term.grid().display_offset() == 0
        && term.selection.is_none()
}
fn usable<T>(term: &Term<T>) -> bool {
    shell_mode(term)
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
    pub fn clear_ai(&mut self) {
        self.ai = None;
        self.visible = None;
    }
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
        self.enabled()
            && (self.editing.is_some() || self.semantic.is_some() || self.continuation.is_some())
    }
    pub fn cancel(&mut self) {
        self.selection = 0;
        self.continuation = None;
        self.revision = self.revision.wrapping_add(1);
        self.path = None;
        self.ai = None;
        self.editing = None;
        self.semantic = None;
        self.visible = None;
        self.last_input = None;
    }
    pub fn output(&mut self) {
        self.selection = 0;
        self.path = None;
        self.ai = None;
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
    pub fn observe_input<T>(&mut self, term: &Term<T>, prompt: Option<&str>) {
        if self.continuation.is_some() {
            if term
                .mode()
                .intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
            {
                self.cancel();
            }
            return;
        }
        if let Some(edit) = &mut self.semantic {
            if term
                .mode()
                .intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
            {
                self.cancel();
            } else if let Some(prompt) = prompt {
                edit.prompt = prompt.into();
            } else {
                // A theme can redraw A and B in different output chunks. Keep
                // the user's edit armed, but hide until the new B is complete.
                self.visible = None;
            }
        } else {
            self.observe(term);
        }
    }
    /// Recompute from the real input region after shell edits, never from an
    /// assumed key-to-character mapping (readline/ZLE keymaps belong to the shell).
    fn semantic_input<T>(&mut self, term: &Term<T>, prompt: &str) {
        self.selection = 0;
        self.continuation = None;
        self.revision = self.revision.wrapping_add(1);
        self.path = None;
        self.ai = None;
        self.visible = None;
        self.editing = None;
        if !self.enabled() || !shell_mode(term) {
            self.cancel();
            return;
        }
        self.semantic = Some(SemanticEditing {
            prompt: prompt.into(),
            after_revision: self.revision,
        });
        self.last_input = Some(Instant::now());
    }
    pub fn pasted<T>(&mut self, term: &Term<T>, prompt: Option<&str>, text: &str) {
        if let Some(prompt) =
            prompt.filter(|_| !text.is_empty() && !text.chars().any(char::is_control))
        {
            self.semantic_input(term, prompt);
        } else {
            self.cancel();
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
        self.selection = 0;
        if let Some(carry) = self.continuation.take() {
            if crate::history::input_line(term).as_deref() == Some(carry.line.as_str()) {
                self.editing = Some(Editing {
                    prompt: carry.line.strip_suffix(&carry.command).unwrap_or("").into(),
                    row: term.grid().cursor.point.line,
                    expected: carry.command,
                });
            } else {
                self.cancel();
            }
        }
        self.revision = self.revision.wrapping_add(1);
        self.path = None;
        self.ai = None;
        self.visible = None;
        if let Some(prompt) = semantic_prompt {
            if editing_input(bytes) {
                self.semantic_input(term, prompt);
            } else {
                self.cancel();
            }
            return;
        }
        self.semantic = None;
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
    fn input<T>(&self, term: &Term<T>, allowed: bool, now: Instant) -> Option<(Preview, String)> {
        if !self.enabled() || !allowed || !shell_mode(term) || !tail_blank(term) {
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
        let cursor = term.grid().cursor.point;
        let (line, prefix) = if let Some(carry) = &self.continuation {
            let line = crate::history::input_line(term)?;
            if line != carry.line {
                return None;
            }
            (line, carry.command.clone())
        } else if let Some(edit) = &self.semantic {
            if self.revision == edit.after_revision {
                return None;
            }
            let line = crate::history::input_line(term)?;
            let prefix = line.strip_prefix(&edit.prompt)?.to_string();
            (line, prefix)
        } else {
            let edit = self.editing.as_ref()?;
            if !usable(term) || edit.row != cursor.line {
                return None;
            }
            let line = row_text(term, cursor.line, cursor.column.0);
            if line.strip_prefix(&edit.prompt) != Some(edit.expected.as_str()) {
                return None;
            }
            (line, edit.expected.clone())
        };
        if prefix.chars().count() < 2 || !eligible(&prefix) {
            return None;
        }
        Some((
            Preview {
                suffix: String::new(),
                command: prefix.clone(),
                index: 0,
                total: 0,
                prefix: line,
                cursor,
                revision: self.revision,
            },
            prefix,
        ))
    }
    fn history(&self, prefix: &str, cwd: Option<&str>) -> Option<String> {
        self.histories(prefix, cwd).into_iter().next()
    }
    fn histories(&self, prefix: &str, cwd: Option<&str>) -> Vec<String> {
        let mut candidates: Vec<_> = self
            .candidates
            .iter()
            .filter(|c| c.command.len() > prefix.len() && c.command.starts_with(prefix))
            .collect();
        candidates.sort_by_key(|c| {
            std::cmp::Reverse((cwd.is_some() && c.cwd.as_deref() == cwd, c.time, c.uses))
        });
        let mut seen = std::collections::HashSet::new();
        candidates
            .into_iter()
            .filter(|c| seen.insert(c.command.as_str()))
            .map(|c| c.command[prefix.len()..].to_owned())
            .take(20)
            .collect()
    }
    pub fn preview<T>(
        &self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        now: Instant,
    ) -> Option<Preview> {
        let (mut snapshot, prefix) = self.input(term, allowed, now)?;
        let suffixes = if let Some(carry) = &self.continuation {
            if carry.cwd.as_deref() != cwd {
                return None;
            }
            vec![carry.suffix.clone()]
        } else {
            let history = self.histories(&prefix, cwd);
            if !history.is_empty() {
                history
            } else {
                self.path
                    .as_ref()
                    .filter(|p| p.query.snapshot == snapshot && p.query.cwd.as_deref() == cwd)
                    .map(|p| p.suffixes.clone())
                    .or_else(|| {
                        self.ai
                            .as_ref()
                            .filter(|a| {
                                a.query.snapshot == snapshot && a.query.cwd.as_deref() == cwd
                            })
                            .map(|a| vec![a.suffix.clone()])
                    })?
            }
        };
        snapshot.total = suffixes.len();
        snapshot.index = self.selection % snapshot.total;
        snapshot.suffix = suffixes[snapshot.index].clone();
        Some(snapshot)
    }
    pub fn cycle<T>(
        &mut self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        direction: isize,
    ) -> bool {
        let Some(shown) = self.visible.clone() else {
            return false;
        };
        if self.preview(term, cwd, allowed, Instant::now()).as_ref() != Some(&shown)
            || shown.total < 2
        {
            return false;
        }
        self.selection =
            (shown.index as isize + direction).rem_euclid(shown.total as isize) as usize;
        self.visible = self.preview(term, cwd, allowed, Instant::now());
        true
    }
    pub fn continuation_pending(&self, cwd: Option<&str>, allowed: bool) -> bool {
        self.enabled()
            && allowed
            && self
                .continuation
                .as_ref()
                .is_some_and(|c| c.cwd.as_deref() == cwd)
            && self
                .last_input
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
    }
    pub fn accepted(&mut self, shown: &Preview, bytes: usize, cwd: Option<&str>) {
        self.cancel();
        if bytes < shown.suffix.len() {
            self.continuation = Some(Continuation {
                line: format!("{}{}", shown.prefix, &shown.suffix[..bytes]),
                command: format!("{}{}", shown.command, &shown.suffix[..bytes]),
                suffix: shown.suffix[bytes..].into(),
                cwd: cwd.map(str::to_owned),
            });
            self.last_input = Some(Instant::now());
        }
    }
    #[cfg(test)]
    pub fn query<T>(
        &self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        now: Instant,
    ) -> Option<CompletionQuery> {
        self.query_for_shell(term,cwd,allowed,now,false)
    }
    pub fn query_for_shell<T>(&self,term:&Term<T>,cwd:Option<&str>,allowed:bool,now:Instant,powershell:bool)->Option<CompletionQuery>{
        let (snapshot, prefix) = self.input(term, allowed, now)?;
        if self.continuation.is_some() {
            return None;
        }
        if self.history(&prefix, cwd).is_some() {
            return None;
        }
        Some(CompletionQuery {
            request: if powershell {shellmate_core::path_completion::Request::parse_powershell(&prefix)?}else{shellmate_core::path_completion::Request::parse(&prefix)?},
            cwd: cwd.map(str::to_owned),
            snapshot,
        })
    }
    pub fn complete<T>(
        &mut self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        query: CompletionQuery,
        entries: &[shellmate_core::path_completion::Entry],
    ) -> bool {
        let now = Instant::now();
        if self.query_for_shell(term, cwd, allowed, now, query.request.is_powershell()).as_ref() != Some(&query) {
            return false;
        }
        let suffixes = query.request.suffixes(entries);
        if suffixes.is_empty() {
            return false;
        }
        self.path = Some(PathResult { query, suffixes });
        true
    }
    #[cfg(test)]
    pub fn ai_query<T>(
        &self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        now: Instant,
    ) -> Option<AiCompletionQuery> {
        self.ai_query_for_shell(term, cwd, allowed, now, shellmate_core::platform::Shell::Posix)
    }
    pub fn ai_query_for_shell<T>(
        &self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        now: Instant,
        shell: shellmate_core::platform::Shell,
    ) -> Option<AiCompletionQuery> {
        let (snapshot, prefix) = self.input(term, allowed, now)?;
        if self.continuation.is_some() {
            return None;
        }
        if self.history(&prefix, cwd).is_some()
            || self
                .path
                .as_ref()
                .is_some_and(|p| p.query.snapshot == snapshot && p.query.cwd.as_deref() == cwd)
            || !shellmate_core::inline_completion::eligible_for_shell(&prefix, shell)
        {
            return None;
        }
        Some(AiCompletionQuery {
            prefix,
            shell,
            cwd: cwd.map(str::to_owned),
            snapshot,
        })
    }
    pub fn complete_ai<T>(
        &mut self,
        term: &Term<T>,
        cwd: Option<&str>,
        allowed: bool,
        query: AiCompletionQuery,
        suffix: String,
    ) -> bool {
        if self.ai_query_for_shell(term, cwd, allowed, Instant::now(), query.shell).as_ref() != Some(&query)
            || shellmate_core::inline_completion::suffix_for_shell(
                &query.prefix,
                &format!("{}{}", query.prefix, suffix),
                query.shell,
            )
            .as_deref()
                != Some(suffix.as_str())
        {
            return false;
        }
        self.ai = Some(AiResult { query, suffix });
        true
    }
}
fn editing_input(bytes: &[u8]) -> bool {
    matches!(
        bytes,
        b"\x01"
            | b"\x02"
            | b"\x04"
            | b"\x05"
            | b"\x06"
            | b"\x08"
            | b"\x09"
            | b"\x0b"
            | b"\x0e"
            | b"\x10"
            | b"\x15"
            | b"\x17"
            | b"\x19"
            | b"\x7f"
            | b"\x1b[A"
            | b"\x1b[B"
            | b"\x1b[C"
            | b"\x1b[D"
            | b"\x1b[H"
            | b"\x1b[F"
            | b"\x1bOA"
            | b"\x1bOB"
            | b"\x1bOC"
            | b"\x1bOD"
            | b"\x1bOH"
            | b"\x1bOF"
            | b"\x1b[3~"
            | b"\x1b[1~"
            | b"\x1b[4~"
            | b"\x1bb"
            | b"\x1bf"
    ) || std::str::from_utf8(bytes)
        .is_ok_and(|s| !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control))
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
        assert!(s.semantic.is_some());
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

    #[test]
    fn semantic_edits_resume_after_history_navigation_deletion_and_paste() {
        let (mut t, mut p, mut s) = fixture();
        let prompt = Some("user@host:~$ ");
        // History recall is interpreted by the remote shell; only its echo is used.
        s.typed(&t, b"\x1b[A", prompt, false);
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        p.advance(&mut t, b"git st");
        s.output();
        s.observe_input(&t, prompt);
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "atus --short"
        );
        s.typed(&t, b"\x1b[D", prompt, false);
        p.advance(&mut t, b"\x1b[D");
        s.output();
        s.observe_input(&t, prompt);
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        s.typed(&t, b"\x05", prompt, false);
        p.advance(&mut t, b"\x1b[C");
        s.output();
        s.observe_input(&t, prompt);
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_some());
        s.typed(&t, b"\x15", prompt, false);
        p.advance(&mut t, b"\x1b[6D\x1b[K");
        s.output();
        s.observe_input(&t, prompt);
        s.pasted(&t, prompt, "git sta");
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        p.advance(&mut t, b"git sta");
        s.output();
        s.observe_input(&t, prompt);
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "tus --short"
        );
        s.typed(&t, b"\r", prompt, false);
        assert!(!s.needs_refresh(), "submitted commands cannot keep a ghost");
        s.pasted(&t, prompt, "git\nstatus");
        assert!(!s.needs_refresh());
    }

    #[test]
    fn semantic_input_can_wrap_but_cannot_insert_into_a_previous_wrapped_row() {
        let (mut t, mut p, mut s) = fixture();
        let prefix = format!("echo {}", "a".repeat(t.columns()));
        s.configure(
            true,
            vec![Candidate {
                command: format!("{prefix} done"),
                cwd: None,
                time: 1,
                uses: 1,
            }],
        );
        s.pasted(&t, Some("user@host:~$ "), &prefix);
        p.advance(&mut t, prefix.as_bytes());
        s.output();
        s.observe_input(&t, Some("user@host:~$ "));
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, None, true, Instant::now()).unwrap().suffix,
            " done"
        );
        p.advance(&mut t, b"\x1b[1A");
        s.output();
        quiet(&mut s);
        assert!(s.preview(&t, None, true, Instant::now()).is_none());
        s.cancel();
        assert!(!s.needs_refresh());
    }

    #[test]
    fn semantic_tracking_survives_a_prompt_redraw_split_between_a_and_b() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"\x1b[A", Some("user@host:~$ "), false);
        p.advance(&mut t, b"\r\x1b[K");
        s.output();
        s.observe_input(&t, None);
        quiet(&mut s);
        assert!(s.needs_refresh());
        assert!(s.preview(&t, None, false, Instant::now()).is_none());
        p.advance(&mut t, b"new prompt: git st");
        s.output();
        s.observe_input(&t, Some("new prompt: "));
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "atus --short"
        );
    }

    #[test]
    fn ai_results_are_append_only_and_yield_to_local_candidates() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git log --", None, true);
        p.advance(&mut t, b"git log --");
        s.output();
        quiet(&mut s);
        let query = s
            .ai_query(&t, Some("/project"), true, Instant::now())
            .unwrap();
        assert!(!s.complete_ai(
            &t,
            Some("/different"),
            true,
            query.clone(),
            "oneline".into()
        ));
        assert!(!s.complete_ai(
            &t,
            Some("/project"),
            true,
            query.clone(),
            "oneline\n".into()
        ));
        assert!(s.complete_ai(&t, Some("/project"), true, query.clone(), "oneline".into()));
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "oneline"
        );
        assert!(tail_blank(&t));
        s.typed(&t, b"s", None, true);
        assert!(!s.complete_ai(&t, Some("/project"), true, query, "oneline".into()));
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git st", None, true);
        p.advance(&mut t, b"git st");
        s.output();
        quiet(&mut s);
        assert!(
            s.ai_query(&t, None, true, Instant::now()).is_none(),
            "history wins"
        );
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"cat ./REA", None, true);
        p.advance(&mut t, b"cat ./REA");
        s.output();
        quiet(&mut s);
        let path = s.query(&t, None, true, Instant::now()).unwrap();
        s.complete(
            &t,
            None,
            true,
            path,
            &[shellmate_core::path_completion::Entry {
                name: "README.md".into(),
                directory: false,
            }],
        );
        assert!(
            s.ai_query(&t, None, true, Instant::now()).is_none(),
            "paths win"
        );
    }
    #[test]
    fn paths_are_fallbacks_and_async_results_require_same_input_directory_and_revision() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"cat ./REA", None, true);
        p.advance(&mut t, b"cat ./REA");
        s.output();
        quiet(&mut s);
        let query = s.query(&t, Some("/one"), true, Instant::now()).unwrap();
        let entries = vec![shellmate_core::path_completion::Entry {
            name: "README.md".into(),
            directory: false,
        }];
        assert!(!s.complete(&t, Some("/two"), true, query.clone(), &entries));
        assert!(s.complete(&t, Some("/one"), true, query.clone(), &entries));
        assert_eq!(
            s.preview(&t, Some("/one"), true, Instant::now())
                .unwrap()
                .suffix,
            "DME.md"
        );
        assert!(tail_blank(&t), "path completion stays out of terminal grid");
        s.typed(&t, b"D", None, true);
        assert!(!s.complete(&t, Some("/one"), true, query.clone(), &entries));
        assert!(s.preview(&t, Some("/one"), true, Instant::now()).is_none());
        s.cancel();
        assert!(!s.complete(&t, Some("/one"), true, query, &entries));
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git st", None, true);
        p.advance(&mut t, b"git st");
        s.output();
        quiet(&mut s);
        assert!(
            s.query(&t, Some("/project"), true, Instant::now())
                .is_none(),
            "history wins without filesystem query"
        );
    }
    #[test]
    fn cycle_history_then_accept_one_argument_keeps_the_selected_remainder() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"git st", None, true);
        p.advance(&mut t, b"git st");
        s.output();
        quiet(&mut s);
        s.visible = s.preview(&t, Some("/project"), true, Instant::now());
        assert_eq!(s.visible.as_ref().unwrap().total, 2);
        assert!(s.cycle(&t, Some("/project"), true, 1));
        let chosen = s.visible.clone().unwrap();
        assert_eq!(chosen.suffix, "ash list");
        assert!(tail_blank(&t), "cycling never changes the grid");
        s.accepted(
            &chosen,
            shellmate_core::completion_edit::next_word_len(&chosen.command, &chosen.suffix),
            Some("/project"),
        );
        assert!(s.continuation_pending(Some("/project"), true));
        assert!(!s.continuation_pending(Some("/different"), true));
        quiet(&mut s);
        assert!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .is_none(),
            "wait for real echo"
        );
        p.advance(&mut t, b"ash");
        s.output();
        s.observe_input(&t, None);
        quiet(&mut s);
        assert!(
            s.preview(&t, Some("/different"), true, Instant::now())
                .is_none()
        );
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            " list"
        );
        assert!(
            s.query(&t, Some("/project"), true, Instant::now())
                .is_none()
        );
        assert!(
            s.ai_query(&t, Some("/project"), true, Instant::now())
                .is_none()
        );
        s.typed(&t, b" ", None, true);
        p.advance(&mut t, b" ");
        s.output();
        s.observe_input(&t, None);
        quiet(&mut s);
        assert_eq!(
            s.preview(&t, Some("/project"), true, Instant::now())
                .unwrap()
                .suffix,
            "list"
        );
    }
    #[test]
    fn path_choices_cycle_backwards_and_expire_on_new_output() {
        let (mut t, mut p, mut s) = fixture();
        s.typed(&t, b"cd pro", None, true);
        p.advance(&mut t, b"cd pro");
        s.output();
        quiet(&mut s);
        let q = s.query(&t, None, true, Instant::now()).unwrap();
        s.complete(
            &t,
            None,
            true,
            q,
            &[
                shellmate_core::path_completion::Entry {
                    name: "projects".into(),
                    directory: true,
                },
                shellmate_core::path_completion::Entry {
                    name: "programs".into(),
                    directory: true,
                },
            ],
        );
        s.visible = s.preview(&t, None, true, Instant::now());
        assert_eq!(s.visible.as_ref().unwrap().suffix, "grams/");
        assert!(s.cycle(&t, None, true, -1));
        assert_eq!(s.visible.as_ref().unwrap().suffix, "jects/");
        s.output();
        assert!(!s.cycle(&t, None, true, 1));
    }
}
