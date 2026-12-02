//! Local browsing snapshots; recalling input never changes the transcript or pending queue.
use shellmate_ai::{Attachment, Entry, MessageOrigin};
use std::ops::Range;
use shellmate_ai::session_tools::TerminalReference;
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Draft {
    pub text: String,
    pub images: Vec<Attachment>,
    pub selection: Range<usize>,
    pub reversed: bool,
    pub references: Vec<TerminalReference>,
}
#[derive(Default)]
pub(super) struct History {
    snapshots: Vec<Draft>,
    position: Option<usize>,
}
impl History {
    pub fn active(&self) -> bool {
        self.position.is_some()
    }
    pub fn current(&self) -> Option<&Draft> {
        self.position.and_then(|p| self.snapshots.get(p))
    }
    pub fn remember(&mut self, draft: Draft) {
        if let Some(p) = self.position {
            self.snapshots[p] = draft;
        }
    }
    pub fn navigate(
        &mut self,
        down: bool,
        current: Draft,
        entries: impl FnOnce() -> Vec<Draft>,
    ) -> Option<Draft> {
        if let Some(p) = self.position {
            self.snapshots[p] = current;
            let next = if down {
                (p + 1).min(self.snapshots.len() - 1)
            } else {
                p.saturating_sub(1)
            };
            if next == p {
                return Some(self.snapshots[p].clone());
            }
            let draft = self.snapshots[next].clone();
            self.position = Some(next);
            // Keep edits until submission; Down at the original draft stays there.
            Some(draft)
        } else {
            if down || !current.text.trim().is_empty() {
                return None;
            }
            let mut snapshots = entries();
            if snapshots.is_empty() {
                return None;
            }
            let p = snapshots.len() - 1;
            snapshots.push(current);
            let draft = snapshots[p].clone();
            self.snapshots = snapshots;
            self.position = Some(p);
            Some(draft)
        }
    }
}
pub(super) fn entries(log: &[Entry], child: bool) -> Vec<Draft> {
    log.iter()
        .filter_map(|e| match e {
            Entry::User {
                text,
                attachments,
                context,
                origin,
                ..
            } if (!child && matches!(origin, None | Some(MessageOrigin::User))
                || child && *origin == Some(MessageOrigin::User))
                && (!text.trim().is_empty() || !attachments.is_empty()) =>
            {
                Some(Draft {
                    text: text.clone(),
                    images: attachments.clone(),
                    selection: text.len()..text.len(),
                    reversed: false,
                    references: context.terminal_references.clone(),
                })
            }
            _ => None,
        })
        .collect()
}
/// Only the first/last visual row can leave a history item. A new draft needs an empty Up.
pub(super) fn can_navigate(
    active: bool,
    down: bool,
    text: &str,
    selection: Range<usize>,
    row: usize,
    rows: usize,
) -> bool {
    if !selection.is_empty() {
        return false;
    }
    if !active {
        return !down && text.trim().is_empty();
    }
    if down { row + 1 >= rows } else { row == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn draft(text: &str) -> Draft {
        Draft {
            text: text.into(),
            selection: text.len()..text.len(),
            ..Default::default()
        }
    }
    #[test]
    fn browsing_preserves_original_and_edited_snapshots_while_new_messages_arrive() {
        let mut h = History::default();
        let original = Draft {
            references: vec![],
            ..draft("")
        };
        assert_eq!(
            h.navigate(false, original.clone(), || vec![
                draft("old"),
                draft("recent")
            ])
            .unwrap()
            .text,
            "recent"
        );
        let modified = Draft {
            selection: 2..2,
            ..draft("recent edited")
        };
        assert_eq!(
            h.navigate(false, modified.clone(), || panic!(
                "history must remain frozen"
            ))
            .unwrap()
            .text,
            "old"
        );
        assert_eq!(
            h.navigate(true, draft("old edited"), Vec::new).unwrap(),
            modified
        );
        assert_eq!(
            h.navigate(true, modified.clone(), Vec::new).unwrap(),
            original
        );
        assert_eq!(h.navigate(false, original, Vec::new).unwrap(), modified);
    }
    #[test]
    fn visual_rows_and_selection_keep_normal_editor_navigation() {
        assert!(can_navigate(false, false, "", 0..0, 0, 1));
        assert!(!can_navigate(false, true, "", 0..0, 0, 1));
        assert!(!can_navigate(false, false, "draft", 0..0, 0, 1));
        assert!(!can_navigate(true, false, "wrapped", 4..4, 1, 3));
        assert!(can_navigate(true, false, "wrapped", 0..0, 0, 3));
        assert!(!can_navigate(true, true, "wrapped", 4..4, 1, 3));
        assert!(can_navigate(true, true, "wrapped", 7..7, 2, 3));
        assert!(!can_navigate(true, false, "selected", 0..3, 0, 1));
    }
    #[test]
    fn history_contains_only_user_input_for_the_current_thread() {
        let entry = |text: &str, origin| Entry::User {
            text: text.into(),
            origin,
            context: Default::default(),
            sent_at_ms: None,
            attachments: vec![],
        };
        let log = vec![
            entry("delegation", Some(MessageOrigin::Delegation)),
            entry("parent", Some(MessageOrigin::Parent)),
            entry("human", Some(MessageOrigin::User)),
            entry("main", None),
        ];
        assert_eq!(
            entries(&log, true)
                .iter()
                .map(|d| d.text.as_str())
                .collect::<Vec<_>>(),
            ["human"]
        );
        assert_eq!(
            entries(&log, false)
                .iter()
                .map(|d| d.text.as_str())
                .collect::<Vec<_>>(),
            ["human", "main"]
        );
    }
    #[test]
    fn attachments_and_cursor_survive_round_trip_and_scopes_are_independent() {
        let image = Attachment {
            conversation: "c".into(),
            id: "a".repeat(64),
            name: "image.png".into(),
            mime: "image/png".into(),
            width: 1,
            height: 1,
            bytes: 10,
        };
        let original = Draft {
            images: vec![image.clone()],
            references: vec![],
            ..draft("")
        };
        let text="截图 @终端1\n第二行";
        let reference=TerminalReference{command:None,range:"截图 ".len().."截图 @终端1".len(),text:"@终端1".into(),target:shellmate_ai::session_tools::Destination{session_id:"connection".into(),label:"终端1".into(),protocol:"本机终端".into(),cwd:None,host_id:None},resource_id:Some("logical-tab".into()),resource_key:None};
        let historical = Draft {
            images: vec![image],
            references:vec![reference.clone()],
            ..draft(text)
        };
        let log=vec![Entry::User{text:text.into(),context:shellmate_ai::ContextSnapshot{terminal_references:vec![reference],..Default::default()},origin:None,sent_at_ms:None,attachments:vec![]}];
        assert_eq!(entries(&log,false)[0].references,historical.references);
        let mut main = History::default();
        let mut child = History::default();
        assert_eq!(
            main.navigate(false, original.clone(), || vec![historical.clone()]),
            Some(historical.clone())
        );
        child.navigate(false, draft(""), || vec![draft("child input")]);
        let edited = Draft {
            selection: 0..6,
            reversed: true,
            ..historical
        };
        main.remember(edited.clone());
        assert_eq!(
            main.navigate(true, edited.clone(), Vec::new),
            Some(original.clone())
        );
        assert_eq!(main.navigate(false, original, Vec::new), Some(edited));
        assert_eq!(child.current().unwrap().text, "child input");
    }
}
