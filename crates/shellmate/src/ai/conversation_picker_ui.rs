//! Conversation navigation lives above the transcript without changing its scroll.
use super::*;
use std::{cell::Cell, rc::Rc};

const KEYS: &str = "AiConversationPicker";
pub(super) fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", input::MoveUp, Some(KEYS)),
        KeyBinding::new("down", input::MoveDown, Some(KEYS)),
        KeyBinding::new(
            "enter",
            input::Enter {
                shift: false,
                secondary: false,
            },
            Some(KEYS),
        ),
        KeyBinding::new("escape", input::Escape, Some(KEYS)),
    ]);
}
pub(super) struct Picker {
    focus: FocusHandle,
    pub anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    scroll: ScrollHandle,
    selected: Option<String>,
}
impl Picker {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
            anchor: Default::default(),
            scroll: Default::default(),
            selected: None,
        }
    }
}
struct Row {
    id: String,
    title: String,
    target: String,
    status: &'static str,
    duration: Option<u64>,
    unread: bool,
    active: bool,
    runtime: Option<Arc<conversation_runtime::Runtime>>,
}
impl Drawer {
    pub(crate) fn focus_composer(&self, w: &mut Window, cx: &mut App) {
        self.input.focus_handle(cx).focus(w, cx);
    }
    fn conversation_rows(&self, cx: &App) -> Vec<Row> {
        let mut all = crate::workspace::hub::Hub::ai_services(cx).1.list();
        all.sort_by_key(|r| {
            let s = r.snapshot();
            (
                s.approvals.is_empty(),
                !s.model.busy,
                std::cmp::Reverse(r.created),
            )
        });
        let mut rows = all
            .into_iter()
            .map(|runtime| {
                let snap = runtime.snapshot();
                let title = snap
                    .model
                    .conversation
                    .turns()
                    .first()
                    .map(|t| t.user.title(80))
                    .unwrap_or_else(|| "新对话".into());
                let target = {
                    let scope = runtime.router.scope.lock().unwrap();
                    scope
                        .default
                        .as_ref()
                        .or(scope.previous_default.as_ref())
                        .and_then(|id| scope.targets.get(id))
                        .map(|t| t.label.clone())
                        .unwrap_or_else(|| "对话记录".into())
                };
                let status = if snap
                    .approvals
                    .values()
                    .any(|a| a.reply.as_ref().is_some_and(|r| !r.is_closed()))
                {
                    "等待批准"
                } else if runtime.needs_answer() {
                    "待回答"
                } else if snap.model.busy || runtime.tasks.has_running() {
                    "运行中"
                } else if snap.paused {
                    "已暂停"
                } else {
                    "已结束"
                };
                Row {
                    id: runtime.id.clone(),
                    title,
                    target,
                    status,
                    duration: snap
                        .timing
                        .snapshot(timing::Moment::now())
                        .last()
                        .map(|t| t.duration_ms / 1000),
                    unread: snap.revision > runtime.seen.load(std::sync::atomic::Ordering::Acquire),
                    active: runtime.active(),
                    runtime: Some(runtime),
                }
            })
            .collect::<Vec<_>>();
        if let Some(ws) = self.workspace.upgrade() {
            rows.extend(
                ws.read(cx)
                    .ai_drafts(cx)
                    .into_iter()
                    .filter(|(id, _)| id != &self.state.id)
                    .map(|(id, title)| Row {
                        id,
                        title,
                        target: String::new(),
                        status: "草稿",
                        duration: None,
                        unread: false,
                        active: false,
                        runtime: None,
                    }),
            );
        }
        if !rows.iter().any(|r| r.id == self.state.id) {
            rows.push(Row {
                id: self.state.id.clone(),
                title: self.draft_title(cx),
                target: self.label.clone(),
                status: if self.state.model.conversation.turns().is_empty() {
                    "草稿"
                } else {
                    "已结束"
                },
                duration: None,
                unread: false,
                active: false,
                runtime: None,
            });
        }
        rows
    }
    pub(super) fn toggle_conversation_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.chooser {
            self.close_conversation_picker(w, cx);
        } else {
            self.dismiss_mentions();
            self.permission_menu = false;
            self.state.context_popover.close();
            self.popup.escape();
            self.chooser = true;
            self.conversation_picker.selected = Some(self.state.id.clone());
            if let Some(index) = self
                .conversation_rows(cx)
                .iter()
                .position(|r| r.id == self.state.id)
            {
                self.conversation_picker.scroll.scroll_to_item(index);
            }
            self.conversation_picker.focus.focus(w, cx);
        }
        w.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
    fn close_conversation_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.chooser = false;
        if self.conversation_picker.focus.contains_focused(w, cx) {
            self.input.focus_handle(cx).focus(w, cx);
        }
        cx.notify();
    }
    fn choose_conversation(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.close_conversation_picker(w, cx);
        self.history = false;
        let ws = self.workspace.clone();
        let id = id.to_owned();
        w.defer(cx, move |w, cx| {
            ws.update(cx, |s, cx| s.select_ai_conversation(&id, w, cx))
                .ok();
        });
    }
    pub(super) fn conversation_picker_action(
        &mut self,
        action: &dyn Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.chooser {
            return false;
        }
        let a = action.as_any();
        if a.is::<input::Escape>() && !self.input_composing(w, cx) {
            self.close_conversation_picker(w, cx);
        } else if self.conversation_picker.focus.contains_focused(w, cx) {
            let rows = self.conversation_rows(cx);
            if a.is::<input::MoveUp>() || a.is::<input::MoveDown>() {
                let current = self
                    .conversation_picker
                    .selected
                    .as_ref()
                    .and_then(|id| rows.iter().position(|r| &r.id == id))
                    .unwrap_or(0);
                if !rows.is_empty() {
                    let index = if a.is::<input::MoveDown>() {
                        (current + 1) % rows.len()
                    } else {
                        (current + rows.len() - 1) % rows.len()
                    };
                    self.conversation_picker.selected = Some(rows[index].id.clone());
                    self.conversation_picker.scroll.scroll_to_item(index);
                }
            } else if a
                .downcast_ref::<input::Enter>()
                .is_some_and(|e| !e.shift && !e.secondary)
            {
                if let Some(id) = self
                    .conversation_picker
                    .selected
                    .clone()
                    .filter(|id| rows.iter().any(|r| &r.id == id))
                {
                    self.choose_conversation(&id, w, cx);
                }
            } else {
                return false;
            }
        } else {
            return false;
        }
        w.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }
    pub(super) fn conversation_popover(
        &self,
        w: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.chooser {
            return None;
        }
        let p = cx.palette().clone();
        let bottom = self
            .conversation_picker
            .anchor
            .get()
            .map_or(200., |b| f32::from(b.bottom()));
        let max_height = (f32::from(w.viewport_size().height) - bottom - 64.).clamp(80., 360.);
        let mut list = div()
            .id("conversation-options")
            .track_scroll(&self.conversation_picker.scroll)
            .max_h(px(max_height))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.));
        for row in self.conversation_rows(cx) {
            let current = row.id == self.state.id;
            let selected = self
                .conversation_picker
                .selected
                .as_ref()
                .map_or(current, |id| id == &row.id);
            let id = row.id.clone();
            let close_id = id.clone();
            let tone = match row.status {
                "等待批准" | "待回答" | "已暂停" => p.warn,
                "运行中" => p.acc,
                _ => p.tx3,
            };
            let metadata = if row.target.is_empty() {
                row.status.to_owned()
            } else {
                format!("{} · {}", row.status, row.target)
            };
            let mut actions = div().flex_none().flex().items_center().gap(px(2.));
            if let Some(runtime) = row.runtime {
                if row.active {
                    let stop = runtime.clone();
                    actions = actions.child(
                        div()
                            .id(SharedString::from(format!("picker-stop-{id}")))
                            .size(px(22.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(p.tx3)
                            .cursor_pointer()
                            .hover(|d| d.bg(p.card3).text_color(p.err))
                            .child("■")
                            .tooltip(|w, cx| Tooltip::new("停止回复").build(w, cx))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                stop.stop_reply();
                            }),
                    );
                }
                actions = actions.child(
                    div()
                        .id(SharedString::from(format!("picker-close-{id}")))
                        .size(px(22.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(p.tx3)
                        .cursor_pointer()
                        .hover(|d| d.bg(p.card3).text_color(p.err))
                        .child("×")
                        .tooltip(move |w, cx| {
                            Tooltip::new(if row.active {
                                "停止并关闭此对话"
                            } else {
                                "关闭此对话"
                            })
                            .build(w, cx)
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            let ws = s.workspace.clone();
                            let id = close_id.clone();
                            if id == s.state.id {
                                s.close_conversation_picker(w, cx);
                            }
                            w.defer(cx, move |w, cx| {
                                ws.update(cx, |s, cx| s.close_ai_conversation(&id, w, cx))
                                    .ok();
                            });
                        })),
                );
            }
            let title = row.title.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("conversation-option-{id}")))
                    .rounded(px(10.))
                    .bg(if selected {
                        p.accs
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|d| d.bg(p.card2))
                    .p(px(8.))
                    .flex()
                    .items_start()
                    .gap(px(4.))
                    .child(
                        div()
                            .id(SharedString::from(format!("choose-{id}")))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .tooltip(move |w, cx| Tooltip::new(title.clone()).build(w, cx))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .when(row.unread, |d| d.child(crate::ui::dot(p.acc, 5.)))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.tx)
                                            .child(row.title),
                                    )
                                    .when(current, |d| {
                                        d.child(
                                            div().text_size(px(12.)).text_color(p.acc).child("✓"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .mt(px(3.))
                                    .text_size(px(10.5))
                                    .text_color(tone)
                                    .truncate()
                                    .child(metadata),
                            )
                            .children(row.duration.map(|secs| {
                                div()
                                    .mt(px(2.))
                                    .text_size(px(10.5))
                                    .text_color(p.tx3)
                                    .child(format!("用时 {secs} 秒"))
                            }))
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.choose_conversation(&id, w, cx)),
                            ),
                    )
                    .child(actions),
            );
        }
        Some(
            deferred(
                div()
                    .id("conversation-picker-popover")
                    .key_context(KEYS)
                    .track_focus(&self.conversation_picker.focus)
                    .absolute()
                    .top(px(32.))
                    .left_0()
                    .right_0()
                    .p(px(6.))
                    .rounded(px(16.))
                    .bg(p.card)
                    .border_1()
                    .border_color(p.line)
                    .shadow(crate::ui::card_shadow(&p))
                    .on_mouse_down(MouseButton::Left, |_, w, cx| {
                        w.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_mouse_down_out(cx.listener(|s, event: &MouseDownEvent, w, cx| {
                        if !s
                            .conversation_picker
                            .anchor
                            .get()
                            .is_some_and(|b| b.contains(&event.position))
                        {
                            s.close_conversation_picker(w, cx);
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.))
                            .px(px(8.))
                            .pb(px(4.))
                            .child(div().text_size(px(11.)).text_color(p.tx3).child("切换对话"))
                            .child(
                                agent_ui::pill_action(
                                    "picker-history",
                                    "历史对话",
                                    agent_ui::ActionTone::Surface,
                                    cx,
                                )
                                .h(px(24.))
                                .px(px(6.))
                                .on_click(cx.listener(
                                    |s, _, w, cx| {
                                        s.close_conversation_picker(w, cx);
                                        s.history(cx);
                                    },
                                )),
                            ),
                    )
                    .child(list),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}
