//! Per-connection semantic command records. Display metadata never enters the PTY.
use crate::session_log::{Silent, Size};
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{Config, Term, TermMode},
    vte::ansi::{ClearMode, Handler, NamedPrivateMode, PrivateMode, Processor},
};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_COMMANDS: usize = 200;
const MAX_OUTPUT: usize = 256 * 1024;
const TOTAL_OUTPUT: usize = 4 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 1024 * 1024;
const OUTPUT_ROWS: usize = 1024;
/// Distinguishes runtime-only block IDs across application launches.
pub fn instance_id()->&'static str{
    static ID:std::sync::OnceLock<String>=std::sync::OnceLock::new();
    ID.get_or_init(||shellmate_core::HostId::generate().to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Running,
    Exited(i32),
    Unknown,
    Disconnected,
}
#[derive(Clone)]
pub struct CommandBlock {
    pub id: u64,
    pub command: Arc<str>,
    pub cwd: Option<Arc<str>>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub elapsed: Duration,
    pub status: Status,
    pub output: Option<Arc<str>>,
    pub truncated: bool,
    pub interactive: bool,
    pub located: bool,
    anchor: Option<Anchor>,
}
#[derive(Clone)]
pub(crate) struct Anchor {
    pub row: i64,
    pub text: String,
    pub epoch: u64,
}
struct Active {
    started: Instant,
    term: Term<Silent>,
    parser: Processor,
    bytes: usize,
}
#[derive(Default)]
struct Observer {
    invalid: bool,
    interactive: bool,
}
impl Handler for Observer {
    fn clear_screen(&mut self, mode: ClearMode) {
        if matches!(mode, ClearMode::All | ClearMode::Saved) {
            self.invalid = true;
        }
    }
    fn reset_state(&mut self) {
        self.invalid = true;
    }
    fn insert_blank_lines(&mut self, _: usize) {
        self.invalid = true;
    }
    fn delete_lines(&mut self, _: usize) {
        self.invalid = true;
    }
    fn scroll_down(&mut self, _: usize) {
        self.invalid = true;
    }
    fn set_private_mode(&mut self, mode: PrivateMode) {
        if matches!(
            mode,
            PrivateMode::Named(
                NamedPrivateMode::SwapScreenAndSetRestoreCursor
                    | NamedPrivateMode::ReportMouseClicks
                    | NamedPrivateMode::ReportCellMouseMotion
                    | NamedPrivateMode::ReportAllMouseMotion
            )
        ) {
            self.interactive = true;
        }
    }
}
#[derive(Default)]
pub(crate) struct Blocks {
    records: VecDeque<CommandBlock>,
    active: Option<Active>,
    pub epoch: u64,
    cwd: Option<String>,
    observer: Processor,
    flags: Observer,
}
impl Blocks {
    pub fn set_cwd(&mut self, cwd: String) {
        self.cwd = Some(cwd);
    }
    pub fn start<T>(
        &mut self,
        command: String,
        anchor: Option<Anchor>,
        term: &Term<T>,
        now: Instant,
    ) {
        self.finish(Status::Unknown, now);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let size = Size {
            cols: term.columns().clamp(2, 512),
            rows: term.screen_lines().clamp(2, 200),
        };
        let mut shadow = Term::new(
            Config {
                scrolling_history: OUTPUT_ROWS,
                ..Default::default()
            },
            &size,
            Silent,
        );
        shadow.grid_mut().cursor.point = Point::new(
            Line(term.grid().cursor.point.line.0.min(size.rows as i32 - 1)),
            Column(term.grid().cursor.point.column.0.min(size.cols - 1)),
        );
        self.records.push_back(CommandBlock {
            id,
            command: command.into(),
            cwd: self.cwd.clone().map(Into::into),
            started_at: crate::archive::now(),
            ended_at: None,
            elapsed: Duration::ZERO,
            status: Status::Running,
            output: None,
            truncated: term.columns() > 512 || term.screen_lines() > 200,
            interactive: false,
            located: anchor.is_some(),
            anchor,
        });
        while self.records.len() > MAX_COMMANDS {
            self.records.pop_front();
        }
        self.active = Some(Active {
            started: now,
            term: shadow,
            parser: Processor::new(),
            bytes: 0,
        });
    }
    pub fn feed(&mut self, bytes: &[u8]) {
        self.observer.advance(&mut self.flags, bytes);
        if std::mem::take(&mut self.flags.invalid) {
            self.invalidate();
            if self.active.is_some()&&let Some(record)=self.records.back_mut(){record.truncated=true;}
        }
        let interactive = std::mem::take(&mut self.flags.interactive);
        let Some(active) = &mut self.active else {
            return;
        };
        let record = self.records.back_mut().unwrap();
        if interactive {
            record.interactive = true;
        }
        if record.interactive {
            return;
        }
        let room = MAX_INPUT_BYTES.saturating_sub(active.bytes);
        active
            .parser
            .advance(&mut active.term, &bytes[..bytes.len().min(room)]);
        active.bytes = active.bytes.saturating_add(bytes.len());
        if bytes.len() > room || active.term.history_size() >= OUTPUT_ROWS {
            record.truncated = true;
        }
        if active.term.mode().contains(TermMode::ALT_SCREEN) {
            record.interactive = true;
        }
    }
    pub fn finish(&mut self, status: Status, now: Instant) {
        let Some(active) = self.active.take() else {
            return;
        };
        let record = self.records.back_mut().unwrap();
        record.elapsed = now.saturating_duration_since(active.started);
        record.ended_at = Some(crate::archive::now());
        record.status = status;
        if !record.interactive {
            let mut text = crate::replay::recent_text(&active.term, OUTPUT_ROWS + 200)
                .trim_start_matches('\n')
                .to_owned();
            if text.len() > MAX_OUTPUT {
                let mut cut = MAX_OUTPUT;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                record.truncated = true;
            }
            record.output = Some(text.into());
        }
        let mut total: usize = self
            .records
            .iter()
            .map(|r| r.output.as_ref().map_or(0, |s| s.len()))
            .sum();
        for record in &mut self.records {
            if total <= TOTAL_OUTPUT {
                break;
            }
            if let Some(output) = record.output.take() {
                total -= output.len();
                record.truncated = true;
            }
        }
    }
    pub fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        for r in &mut self.records {
            r.anchor = None;
            r.located = false;
        }
    }
    pub fn resize(&mut self){self.invalidate();if self.active.is_some()&&let Some(record)=self.records.back_mut(){record.truncated=true;}}
    pub fn check_grid<T>(&mut self, term: &Term<T>) {
        // At the main grid's history cap, absolute row indices can be reused.
        // Do not guess a location after eviction. Resize/clear also invalidate.
        if term.history_size() >= 10000 {
            self.invalidate();
        }
    }
    pub fn locate<T>(&self, id: u64, term: &Term<T>) -> Option<Point> {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let anchor = self.records.iter().find(|r| r.id == id)?.anchor.as_ref()?;
        if anchor.epoch != self.epoch {
            return None;
        }
        let row = anchor.row - term.history_size() as i64;
        if row < -(term.history_size() as i64) || row >= term.screen_lines() as i64 {
            return None;
        }
        let mut text = String::new();
        let mut line = Line(row as i32);
        loop {
            for col in 0..term.columns() {
                let cell = &term.grid()[line][Column(col)];
                if !cell.flags.intersects(
                    alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER
                        | alacritty_terminal::term::cell::Flags::LEADING_WIDE_CHAR_SPACER,
                ) {
                    text.push(cell.c);
                    if let Some(extra) = cell.zerowidth() {
                        text.extend(extra);
                    }
                }
            }
            if !term.grid()[line][Column(term.columns() - 1)]
                .flags
                .contains(alacritty_terminal::term::cell::Flags::WRAPLINE)
            {
                break;
            }
            line.0 += 1;
            if line.0 >= term.screen_lines() as i32 {
                return None;
            }
        }
        (text.trim_end() == anchor.text.trim_end())
            .then_some(Point::new(Line(row as i32), Column(0)))
    }
    pub fn records<T>(&self, term: &Term<T>) -> Vec<CommandBlock> {
        self.records
            .iter()
            .rev()
            .map(|r| {
                let mut r = r.clone();
                r.located = self.locate(r.id, term).is_some();
                if r.status == Status::Running
                    && let Some(active) = &self.active
                {
                    r.elapsed = active.started.elapsed();
                }
                r
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_and_output_are_bounded_without_changing_the_terminal() {
        let term = Term::new(Config::default(), &Size { cols: 80, rows: 10 }, Silent);
        let mut blocks = Blocks::default();
        for i in 0..205 {
            blocks.start(format!("echo {i}"), None, &term, Instant::now());
            blocks.feed(b"hello\r\n");
            blocks.finish(Status::Exited(0), Instant::now());
        }
        assert_eq!(blocks.records(&term).len(), 200);
        blocks.start("large-output".into(), None, &term, Instant::now());
        blocks.feed(&vec![b'x'; MAX_INPUT_BYTES + 1]);
        blocks.finish(Status::Exited(0), Instant::now());
        let record = blocks.records(&term).remove(0);
        assert!(record.truncated);
        assert!(record.output.unwrap().len() <= MAX_OUTPUT);
        assert!(
            crate::replay::recent_text(&term, 10).is_empty(),
            "only the private snapshot receives output"
        );
    }
}
