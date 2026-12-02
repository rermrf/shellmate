//! One composer-local picker for typed mentions and terminal buttons.
use std::ops::Range;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Trigger {
    pub range: Range<usize>,
    pub query: String,
}
pub(super) fn trigger(text: &str, cursor: usize, selection: Range<usize>) -> Option<Trigger> {
    if !selection.is_empty() || cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    let start = before.rfind('@')?;
    let prefix = &text[..start];
    if prefix.chars().next_back().is_some_and(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '+' | '-' | '/' | '\\' | '@' | ':')
    }) {
        return None;
    }
    // Inline code and fenced code retain their literal @ characters.
    let mut delimiter = None;
    let mut chars = before.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '`' | '~') {
            let mut count = 1;
            while chars.peek() == Some(&c) {
                chars.next();
                count += 1;
            }
            if c == '`' || count >= 3 {
                if delimiter == Some((c, count)) {
                    delimiter = None;
                } else if delimiter.is_none() {
                    delimiter = Some((c, count));
                }
            }
        }
    }
    if delimiter.is_some() {
        return None;
    }
    let query = &text[start + 1..cursor];
    if query.len() > 256
        || query.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '@' | '`' | '"' | '\'' | '，' | '。' | '(' | ')' | '（' | '）'
                )
        })
    {
        return None;
    }
    Some(Trigger {
        range: start..cursor,
        query: query.into(),
    })
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub id: String,
    pub label: String,
    pub protocol: String,
    pub cwd: String,
    pub window: String,
    pub busy: bool,
    pub default: bool,
}
impl Candidate {
    pub fn matches(&self, query: &str) -> bool {
        let q = query.to_lowercase();
        [&self.label, &self.protocol, &self.cwd, &self.window]
            .iter()
            .any(|s| s.to_lowercase().contains(&q))
    }
}
#[derive(Default)]
pub(super) struct Popup {
    pub anchor: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    pub button_open: bool,
    pub button_query: String,
    pub trigger: Option<Trigger>,
    pub candidates: Vec<Candidate>,
    pub selected: Option<String>,
    dismissed: Option<Trigger>,
    pub scope: String,
    pub error: Option<String>,
    pub scroll: gpui::ScrollHandle,
}
impl Popup {
    pub fn open(&self) -> bool {
        self.button_open || self.trigger.is_some()
    }
    pub fn dismiss(&mut self) {
        self.button_open = false;
        self.button_query.clear();
        if let Some(trigger) = self.trigger.take() {
            self.dismissed = Some(trigger);
        }
        self.candidates.clear();
        self.selected = None;
    }
    pub fn reset(&mut self) {
        self.button_open = false;
        self.button_query.clear();
        self.trigger = None;
        self.dismissed = None;
        self.candidates.clear();
        self.selected = None;
        self.error = None;
    }
    pub fn update(
        &mut self,
        scope: String,
        next: Option<Trigger>,
        mut candidates: Vec<Candidate>,
    ) -> bool {
        if self.scope != scope {
            self.reset();
            self.scope = scope;
        }
        if next.is_none() && !self.button_open {
            let changed = self.open();
            let error = self.error.take();
            self.reset();
            self.error = error;
            return changed;
        }
        if !self.button_open && next == self.dismissed {
            return false;
        }
        let changed = self.trigger != next;
        let query = if self.button_open {
            self.button_query.as_str()
        } else {
            next.as_ref().map_or("", |t| t.query.as_str())
        };
        candidates.retain(|c| c.matches(query));
        candidates.sort_by_key(|c| !c.default);
        let same = self.candidates == candidates;
        if changed
            || self
                .selected
                .as_ref()
                .is_none_or(|id| !candidates.iter().any(|c| &c.id == id))
        {
            self.selected = candidates.first().map(|c| c.id.clone());
            self.scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        }
        self.trigger = next;
        self.candidates = candidates;
        changed || !same
    }
    pub fn show_button(&mut self, scope: String, typed: Option<Trigger>) {
        self.reset();
        self.scope = scope;
        self.dismissed = typed;
        self.button_open = true;
    }
    pub fn navigate(&mut self, down: bool) {
        let n = self.candidates.len();
        if n == 0 {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|id| self.candidates.iter().position(|c| &c.id == id))
            .unwrap_or(0);
        let index = (current + if down { 1 } else { n - 1 }) % n;
        self.selected = Some(self.candidates[index].id.clone());
        self.scroll.scroll_to_item(index);
    }
}
pub(super) fn context_targets(
    context: &shellmate_ai::ContextSnapshot,
) -> std::collections::BTreeSet<String> {
    if !context.terminal_references.is_empty() {
        return context
            .terminal_references
            .iter()
            .filter(|r| r.command.is_none())
            .map(|r| r.target.session_id.clone())
            .collect();
    }
    context
        .text
        .rsplit_once("本条消息明确选择的终端引用：")
        .and_then(|(_, s)| {
            serde_json::Deserializer::from_str(s)
                .into_iter::<Vec<String>>()
                .next()
        })
        .and_then(Result::ok)
        .unwrap_or_default()
        .into_iter()
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restored_execution_evidence_does_not_enroll_its_terminal() {
        use shellmate_ai::session_tools::{CommandSnapshot, Destination, TerminalReference};
        let live = TerminalReference {
            range: 0..5,
            text: "@live".into(),
            target: Destination {
                session_id: "live-session".into(), label: "live".into(),
                protocol: "SSH".into(), host_id: None, cwd: None,
            },
            command: None, resource_id: None, resource_key: None,
        };
        let mut historical = live.clone();
        historical.target.session_id = "closed-session".into();
        historical.command = Some(CommandSnapshot {
            instance: "previous-app".into(), block_id: 1, command: "ls".into(),
            cwd: None, status: "成功".into(), started_at: 0, elapsed_ms: 1,
            output: Some("file.txt".into()), truncated: false, interactive: false,
            selection: None,
        });
        let mut context = shellmate_ai::ContextSnapshot {
            text: "本条消息明确选择的终端引用：[\"closed-session\"]".into(),
            terminal_references: vec![historical, live], ..Default::default()
        };
        assert_eq!(context_targets(&context), ["live-session".into()].into());
        context.terminal_references.pop();
        assert!(context_targets(&context).is_empty());
    }
    #[test]
    fn trigger_uses_caret_and_ignores_addresses_code_and_selection() {
        for s in [
            "a@host",
            "ssh root@host",
            "name@example.com",
            "`@literal",
            "``code @literal",
            "```sh\necho `date`\n@literal",
            "~~~sh\n@literal",
            "https://x/@abc",
        ] {
            assert!(trigger(s, s.len(), s.len()..s.len()).is_none(), "{s}");
        }
        let s = "比较 @生产 后面的目录";
        let at = "比较 @生产".len();
        let t = trigger(s, at, at..at).unwrap();
        assert_eq!(t.query, "生产");
        assert_eq!(&s[t.range], "@生产");
        assert!(trigger("@", 1, 0..1).is_none());
        assert_eq!(trigger("@", 1, 1..1).unwrap().query, "");
        assert!(trigger("@old ", 5, 5..5).is_none());
        let s = "``code`` @";
        assert_eq!(trigger(s, s.len(), s.len()..s.len()).unwrap().query, "");
    }
    #[test]
    fn dismissal_and_selection_survive_refresh_without_rebinding() {
        let row = |id: &str| Candidate {
            id: id.into(),
            label: "same".into(),
            protocol: "SSH".into(),
            cwd: "/srv/project".into(),
            window: "窗口 1".into(),
            busy: false,
            default: false,
        };
        let mut p = Popup::default();
        let t = trigger("@", 1, 1..1);
        p.update("main".into(), t.clone(), vec![row("a"), row("b")]);
        p.navigate(true);
        assert_eq!(p.selected.as_deref(), Some("b"));
        p.update("main".into(), t.clone(), vec![row("a"), row("b")]);
        assert_eq!(p.selected.as_deref(), Some("b"));
        p.dismiss();
        p.dismiss();
        p.update("main".into(), t.clone(), vec![row("a")]);
        assert!(!p.open());
        p.update("main".into(), None, vec![]);
        p.update("main".into(), t, vec![row("c")]);
        assert!(p.open());
        assert!(p.candidates[0].matches("PROJECT"));
    }
    #[test]
    fn button_picker_searches_without_a_draft_trigger_and_closes_with_its_scope() {
        let rows = vec![
            Candidate {
                id: "one".into(),
                label: "local".into(),
                protocol: "本机终端".into(),
                cwd: "/project".into(),
                window: "窗口 1".into(),
                busy: false,
                default: false,
            },
            Candidate {
                id: "two".into(),
                label: "remote".into(),
                protocol: "SSH".into(),
                cwd: "/srv/app".into(),
                window: "窗口 2".into(),
                busy: true,
                default: false,
            },
        ];
        let mut popup = Popup::default();
        let typed = trigger("@", 1, 1..1);
        popup.show_button("main".into(), typed.clone());
        popup.update("main".into(), None, rows.clone());
        assert!(popup.open());
        assert_eq!(popup.candidates.len(), 2);
        assert!(popup.trigger.is_none());
        popup.button_query = "SSH".into();
        popup.update("main".into(), None, rows.clone());
        assert_eq!(popup.selected.as_deref(), Some("two"));
        assert_eq!(popup.candidates.len(), 1);
        popup.dismiss();
        popup.update("main".into(), typed, rows.clone());
        assert!(!popup.open());
        popup.show_button("main".into(), None);
        popup.update("child".into(), None, rows);
        assert!(!popup.open());
    }
}
