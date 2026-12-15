//! Selectable, searchable immutable command output shared by records and references.
use crate::{
    dialogs::{self, DialogBody, Tone},
    theme::{ActivePalette, MONO_FONT},
};
use gpui::{
    component::{Disableable as _, input::{Enter, InputEvent, InputState, Textarea, TextareaState}},
    prelude::*,
    *,
};
use shellmate_ai::session_tools::{CommandSnapshot, TerminalReference};
use std::ops::Range;

pub(crate) enum Event {
    Reference(Option<Range<usize>>),
}
pub(crate) struct Output {
    pub snapshot: CommandSnapshot,
    editor: Entity<TextareaState>,
    query: Entity<InputState>,
    matches: Vec<Range<usize>>,
    current: usize,
    references: bool,
    _subscription: Subscription,
    _editor_subscription: Subscription,
}
impl EventEmitter<Event> for Output {}
impl Output {
    pub fn new(
        snapshot: CommandSnapshot,
        references: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = snapshot.output.as_deref().unwrap_or("");
        let editor = cx.new(|cx| {
            let mut input = TextareaState::new(w, cx).auto_grow(2, 10).soft_wrap(false);
            input.set_value(text, w, cx);
            input
        });
        let query = cx.new(|cx| InputState::new(w, cx).placeholder("搜索本次输出"));
        let search_focus = query.focus_handle(cx);
        editor.update(cx, |i, cx| i.set_selection_focus(Some(search_focus), cx));
        let subscription =
            cx.subscribe_in(&query, w, |s: &mut Self, _, event: &InputEvent, w, cx| {
                if matches!(event, InputEvent::Change) {
                    s.search(false, w, cx);
                }
            });
        Self {
            _editor_subscription: cx.observe(&editor, |_: &mut Self, _, cx| cx.notify()),
            snapshot,
            editor,
            query,
            matches: vec![],
            current: 0,
            references,
            _subscription: subscription,
        }
    }
    fn search_enter(&mut self, action: &Enter, w: &mut Window, cx: &mut Context<Self>) {
        if !self.query.focus_handle(cx).is_focused(w)
            || self
                .query
                .update(cx, |i, cx| i.marked_text_range(w, cx).is_some())
        {
            cx.propagate();
            return;
        }
        self.search(action.shift, w, cx);
        cx.stop_propagation();
        w.prevent_default();
    }
    fn search(&mut self, previous: bool, _: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value();
        let text = self.snapshot.output.as_deref().unwrap_or("");
        let matches = find(text, &query);
        if matches != self.matches {
            self.current = 0;
        } else if !matches.is_empty() {
            self.current =
                (self.current + if previous { matches.len() - 1 } else { 1 }) % matches.len();
        }
        self.matches = matches;
        let range = self.matches.get(self.current).cloned().unwrap_or(0..0);
        // Selecting also reveals the match, without taking focus from the search field.
        self.editor
            .update(cx, |i, cx| i.set_selected_range(range, cx));
        cx.notify();
    }
    fn reference(&self, selection: bool, cx: &mut Context<Self>) {
        let range = self.editor.read(cx).selected_range();
        if selection && range.is_empty() {
            return;
        }
        cx.emit(Event::Reference(selection.then_some(range)));
    }
}
pub(crate) fn find(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return vec![];
    }
    text.match_indices(query)
        .take(5000)
        .map(|(at, s)| at..at + s.len())
        .collect()
}
pub(crate) fn selected(
    snapshot: &CommandSnapshot,
    range: Option<Range<usize>>,
) -> Option<CommandSnapshot> {
    let mut snapshot = snapshot.clone();
    if let Some(range) = range {
        let text = snapshot.output.as_ref()?.get(range.clone())?;
        if text.is_empty() {
            return None;
        }
        let start = snapshot.selection.as_ref().map_or(0, |r| r.start);
        snapshot.output = Some(text.into());
        snapshot.selection = Some(start.checked_add(range.start)?..start.checked_add(range.end)?);
    }
    Some(snapshot)
}
impl Render for Output {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let summary = self.snapshot.summary();
        let has_selection = !self.editor.read(cx).selected_range().is_empty();
        div()
            .capture_action(cx.listener(Self::search_enter))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(10.))
            .bg(p.card2)
            .child(div().text_size(px(11.)).text_color(p.tx2).child(summary))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(crate::ui::search_input(&self.query, crate::ui::Surface::Card2)))
                    .child(div().text_size(px(11.)).text_color(p.tx3).child(
                        if self.matches.is_empty() {
                            "0".into()
                        } else {
                            format!("{}/{}", self.current + 1, self.matches.len())
                        },
                    ))
                    .child(
                        crate::ui::icon_button("output-search-prev",
                            gpui::component::Icon::new(gpui::assets::IconName::ArrowUp).size(px(15.)), "上一个匹配项", 32.)
                        .disabled(self.matches.is_empty())
                        .on_click(cx.listener(|s, _, w, cx| s.search(true, w, cx))),
                    )
                    .child(
                        crate::ui::icon_button("output-search-next",
                            gpui::component::Icon::new(gpui::assets::IconName::ArrowDown).size(px(15.)), "下一个匹配项", 32.)
                        .disabled(self.matches.is_empty())
                        .on_click(cx.listener(|s, _, w, cx| s.search(false, w, cx))),
                    ),
            )
            .child(
                Textarea::new(&self.editor)
                    .readonly(true)
                    .appearance(false)
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .w_full(),
            )
            .when(self.snapshot.output.as_deref() == Some(""), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.tx3)
                        .child("本次命令没有输出"),
                )
            })
            .when(self.references, |d| {
                d.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            dialogs::button(
                                "reference-selection",
                                "引用选中内容",
                                Tone::Plain,
                                has_selection,
                            )
                            .on_click(cx.listener(|s, _, _, cx| s.reference(true, cx))),
                        )
                        .child(
                            dialogs::button("reference-output", "引用本次执行", Tone::Plain, true)
                                .on_click(cx.listener(|s, _, _, cx| s.reference(false, cx))),
                        ),
                )
            })
            .when(self.snapshot.output.is_none(), |d| {
                d.child(div().text_size(px(12.)).text_color(p.tx3).child(
                    if self.snapshot.interactive {
                        "交互程序没有可展开的输出快照"
                    } else if self.snapshot.status == "运行中" {
                        "命令结束后显示输出"
                    } else {
                        "此次执行没有保留输出快照"
                    },
                ))
            })
    }
}
struct SnapshotDialog {
    reference: TerminalReference,
    output: Entity<Output>,
    workspace: WeakEntity<crate::workspace::Workspace>,
}
impl DialogBody for SnapshotDialog {
    fn confirm(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        true
    }
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}
impl Render for SnapshotDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let command = self.reference.command.as_ref().unwrap();
        let located = self
            .workspace
            .upgrade()
            .is_some_and(|w| w.read(cx).command_reference_available(&self.reference, cx));
        dialogs::stack()
            .child(
                div()
                    .font_family(MONO_FONT)
                    .text_size(px(13.))
                    .child(command.command.clone()),
            )
            .child(div().text_size(px(11.)).text_color(p.tx2).child(format!(
                "{} · {}",
                self.reference.target.label,
                command.cwd.as_deref().unwrap_or("目录未知")
            )))
            .child(self.output.clone())
            .when(!located, |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.tx2)
                        .child("原终端或位置已不可用，以上为引用时保存的快照。"),
                )
            })
            .child(dialogs::actions(vec![
                dialogs::button("snapshot-locate", "定位原位置", Tone::Plain, located).on_click(
                    cx.listener(|s, _, w, cx| {
                        let reference = s.reference.clone();
                        let ws = s.workspace.clone();
                        s.dismiss(w, cx);
                        w.defer(cx, move |w, cx| {
                            ws.update(cx, |s, cx| s.reveal_command_reference(reference, w, cx))
                                .ok();
                        });
                    }),
                ),
                dialogs::button("snapshot-close", "关闭", Tone::Plain, true)
                    .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
            ]))
    }
}
pub(crate) fn open_snapshot(
    reference: TerminalReference,
    workspace: WeakEntity<crate::workspace::Workspace>,
    w: &mut Window,
    cx: &mut App,
) {
    let Some(snapshot) = reference.command.clone() else {
        return;
    };
    let output = cx.new(|cx| Output::new(snapshot, false, w, cx));
    let body = cx.new(|_| SnapshotDialog {
        reference,
        output,
        workspace,
    });
    dialogs::open(w, cx, "执行引用快照", 760., body);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn search_and_selection_preserve_utf8_and_snapshot_ranges() {
        assert_eq!(find("甲乙甲", "甲"), vec![0..3, 6..9]);
        assert!(find("text", "").is_empty());
        let s = CommandSnapshot {
            instance: "x".into(),
            block_id: 1,
            command: "printf".into(),
            cwd: None,
            status: "成功".into(),
            started_at: 0,
            elapsed_ms: 1,
            output: Some("甲乙甲".into()),
            truncated: true,
            interactive: false,
            selection: Some(10..19),
        };
        let part = selected(&s, Some(3..6)).unwrap();
        assert_eq!(part.output.as_deref(), Some("乙"));
        assert_eq!(part.selection, Some(13..16));
        assert!(part.truncated);
        assert!(selected(&s, Some(1..2)).is_none());
        assert_eq!(s.output.as_deref(), Some("甲乙甲"));
    }
}
