//! Shared drawer chrome. Use the same width as the workspace slot, including
//! the terminal reserve and sidebar animation, not the saved preferred width.
use super::*;
use crate::icons::AppIcon;

#[derive(Clone, Copy)]
pub(super) struct DrawerLayout {
    pub compact: bool,
    pub inset: f32,
    pub width: f32,
}

impl DrawerLayout {
    pub fn new(width: f32) -> Self {
        let compact = width < 280.;
        Self {
            compact,
            inset: if compact { 10. } else { 16. },
            width,
        }
    }
}

impl Drawer {
    pub(super) fn drawer_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let p = cx.palette().clone();
        let compact = self.layout.compact;
        let pending = crate::workspace::hub::Hub::ai_services(cx)
            .1
            .list()
            .iter()
            .filter(|r| r.snapshot().approvals.values().any(|a| a.reply.is_some()))
            .count();
        let title_tip = if pending > 0 {
            format!("切换对话 · {pending} 个对话待审批")
        } else {
            "切换对话".into()
        };
        let anchor = self.conversation_picker.anchor.clone();
        let title = div()
            .id("ai-conversations")
            .h(px(28.))
            .rounded(px(9.))
            .flex()
            .items_center()
            .gap(px(if compact { 2. } else { 6. }))
            .cursor_pointer()
            .text_size(px(if compact { 14. } else { 15. }))
            .font_weight(FontWeight::BOLD)
            .text_color(p.tx)
            .when(self.chooser, |d| d.text_color(p.acc))
            .hover(|d| d.bg(p.card2))
            .when(!compact, |d| d.child(AppIcon::Ai.at(16.).text_color(p.acc)))
            .child("AI 助手")
            .when(pending > 0, |d| d.child(crate::ui::dot(p.warn, 6.)))
            .child(crate::icons::group_chevron(true).text_color(p.tx2))
            .when(!self.chooser, |d| {
                d.tooltip(move |w, cx| Tooltip::new(title_tip.clone()).build(w, cx))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.toggle_conversation_picker(w, cx)),
            );
        let disabled = self.fixture
            && self.state.new_conversation_action(self.history) == NewConversation::Disabled;
        let new_tip =
            new_conversation_tooltip(self.save_conversations, self.state.save_error.is_some());
        let icon = |id: &'static str| {
            div()
                .id(id)
                .size(px(28.))
                .flex_none()
                .rounded(px(9.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.tx2)
                .cursor_pointer()
                .hover(|d| d.bg(p.card2).text_color(p.tx))
        };
        let top = div()
            .relative()
            .flex()
            .items_center()
            .gap(px(if compact { 2. } else { 4. }))
            .child(
                div()
                    .flex_none()
                    .on_children_prepainted(move |bounds, _, _| anchor.set(bounds.first().copied()))
                    .child(title),
            )
            .child(div().flex_1())
            .child(
                icon("ai-history")
                    .when(self.history, |d| d.bg(p.accs).text_color(p.acc))
                    .child(AppIcon::History.at(15.))
                    .tooltip(|w, cx| Tooltip::new("历史对话").build(w, cx))
                    .on_click(cx.listener(|s, _, _, cx| s.history(cx))),
            )
            .child(
                div()
                    .id("ai-new")
                    .h(px(28.))
                    .flex_none()
                    .px(px(if compact { 7. } else { 10. }))
                    .rounded(px(9.))
                    .bg(if disabled { p.card2 } else { p.accs })
                    .text_color(if disabled { p.tx3 } else { p.acc })
                    .when(disabled, |d| d.opacity(0.5).cursor_not_allowed())
                    .when(!disabled, |d| {
                        d.cursor_pointer().hover(|d| d.bg(p.acc.opacity(0.18)))
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(AppIcon::Plus.at(14.))
                    .when(!compact, |d| d.child("新对话"))
                    .tooltip(move |w, cx| Tooltip::new(new_tip).build(w, cx))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if !disabled {
                            s.new_conversation(w, cx)
                        }
                    })),
            )
            .child(
                icon("ai-close")
                    .text_size(px(16.))
                    .child(crate::ui::close_icon(16.))
                    .tooltip(|w, cx| Tooltip::new("关闭 AI 助手").build(w, cx))
                    .on_click(cx.listener(|s, _, w, cx| {
                        let ws = s.workspace.clone();
                        w.defer(cx, move |_, cx| {
                            ws.update(cx, |s, cx| s.close_ai(cx)).ok();
                        });
                    })),
            )
            .children(self.conversation_popover(window, cx));
        let hint = self.state.model.context_hint(true);
        let description = format!("默认终端：{}{}", self.label, hint);
        let target = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .min_h(px(24.))
            .min_w_0()
            .text_size(px(11.5))
            .text_color(p.tx2)
            .child(crate::ui::dot(
                if self.session.is_some() { p.ok } else { p.tx3 },
                6.,
            ))
            .when_some(self.session, |d, session| {
                d.child(div().flex_none().child("默认"))
                    .child(
                        div()
                            .id("ai-default-terminal")
                            .min_w_0()
                            .flex_shrink_1()
                            .truncate()
                            .text_color(p.tx)
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.label.clone())
                            .tooltip(move |w, cx| Tooltip::new(description.clone()).build(w, cx)),
                    )
                    .when(!compact, |d| d.child(div().flex_none().child(hint)))
                    .child(
                        agent_ui::pill_action(
                            "locate-default",
                            "定位",
                            agent_ui::ActionTone::Quiet,
                            cx,
                        )
                        .ml_auto()
                        .px(px(4.))
                        .h(px(24.))
                        .text_color(p.acc)
                        .tooltip(|w, cx| Tooltip::new("定位默认终端").build(w, cx))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let ws = s.workspace.clone();
                            w.defer(cx, move |w, cx| {
                                ws.update(cx, |s, cx| s.locate_ai_terminal(session, w, cx))
                                    .ok();
                            });
                        })),
                    )
            })
            .when(self.session.is_none(), |d| {
                d.child(if self.runtime.is_some() {
                    "对话记录"
                } else {
                    self.state.model.context_hint(false)
                })
            });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .px(px(self.layout.inset))
            .pt(px(if compact { 8. } else { 12. }))
            .pb(px(8.))
            .gap(px(4.))
            .border_b_1()
            .border_color(p.line)
            .child(top)
            .child(target)
            .children(self.current_tab_notice(cx))
    }

    pub(super) fn quick_start(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette().clone();
        let suggestions = div()
            .flex()
            .flex_col()
            .rounded(px(14.))
            .bg(p.card2)
            .overflow_hidden()
            .children(SUGGESTIONS.into_iter().enumerate().map(|(i, label)| {
                div()
                    .id(("ai-suggestion", i))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.card3))
                    .px(px(12.))
                    .child(
                        div()
                            .min_h(px(44.))
                            .flex()
                            .items_center()
                            .py(px(10.))
                            .gap(px(8.))
                            .when(i > 0, |d| d.border_t_1().border_color(p.line))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal()
                                    .text_size(px(13.))
                                    .line_height(px(18.))
                                    .text_color(p.tx)
                                    .child(label),
                            )
                            .child(div().text_color(p.acc).child("↗")),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if !s.has_composer_draft(cx) {
                            s.ask(label.into(), w, cx);
                            return;
                        }
                        let ws = s.workspace.clone();
                        let id = s.state.id.clone();
                        w.defer(cx, move |w, cx| {
                            _ = ws.update(cx, |ws, cx| ws.offer_ai_question(&id, label.into(), w, cx));
                        });
                    }))
            }));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(8.))
            .child(
                div()
                    .text_size(px(18.))
                    .line_height(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.tx)
                    .child("想检查什么？"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.tx2)
                    .pb(px(4.))
                    .child(if self.has_composer_draft(cx) { "保留草稿，单独提问" } else { "选择下方问题直接发送" }),
            )
            .child(suggestions)
    }

    pub(super) fn sync_composer_height(&mut self, w: &Window, cx: &mut Context<Self>) {
        let crowded = self.state.media.get(&self.media_key()).is_some_and(|d| d.loading || !d.images.is_empty())
            || self.state.btw.question.is_some() || !self.state.active_steps.is_empty()
            || self.state.task_center.open || self.state.queue_expanded
            || !self.input.read(cx).content().tokens().is_empty();
        let limit = composer_layout::row_limit(w.viewport_size().height.into(), crowded);
        if self.composer_row_limit != limit {
            self.composer_row_limit = limit;
            self.input.update(cx, |input, cx| input.set_auto_grow(1, limit, cx));
        }
    }

    /// Auxiliary content scrolls independently from both the transcript and send row.
    pub(super) fn composer_extras(&self, w: &mut Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let side = if self.state.child_page.selected.is_none() { self.btw_card(w,cx) } else { None };
        let error = self.reference_error(cx);
        let refs = self.composer_execution_cards(cx);
        let images = self.media_composer(cx);
        if side.is_none() && error.is_none() && refs.is_none() && images.is_none() {return None;}
        let height = f32::from(w.viewport_size().height);
        let limit = if side.is_some() { 0.34 } else if self.state.child_page.selected.is_some() { 0.14 } else { 0.21 };
        Some(div().id("composer-extras").flex_none().min_w_0().max_h(px((height*limit).clamp(76.,260.)))
            .overflow_y_scroll().restrict_scroll_to_axis().flex().flex_col().gap(px(4.))
            .children(side.map(|d|d.flex_none())).children(error.map(|d|d.flex_none()))
            .children(refs.map(|d|d.flex_none())).children(images.map(|d|d.flex_none())))
    }

    pub(super) fn composer_box(
        &self,
        button: Button,
        stop: Option<Stateful<Div>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = cx.palette().clone();
        let compact = self.layout.compact;
        let line_height = (w.rem_size() * 1.25).round();
        let rows = self.input.read(cx).display_map().wrap_row_count();
        let rows = rows.min(self.composer_row_limit);
        let geometry = composer_layout::layout(rows, w.rem_size().into(), line_height.into());
        let inset = px(geometry.text_inset);
        let field_height = px(geometry.viewport_height);
        let height = field_height - inset * 2.;
        let field = div()
            .relative()
            .w_full()
            .flex_none()
            .h(field_height)
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .left(-Size::XSmall.input_px())
                    .right(-Size::XSmall.input_px())
                    .top(inset)
                    .bottom(inset)
                    .child(
                        self.media_textarea(cx)
                            .xsmall()
                            .appearance(false)
                            .p_0()
                            .h(height)
                            .min_h_0()
                            .max_h(height)
                            .text_size(px(13.)),
                    ),
            );
        let count = self
            .mention_catalog(cx)
            .list()
            .iter()
            .filter(|e| {
                e.connected
                    && (e.binding.capabilities.terminal || e.binding.capabilities.background)
            })
            .count();
        let mentions = self.terminal_picker_button(
            agent_ui::pill_action(
                "ai-targets",
                if compact { "@" } else { "@ 引用终端" },
                agent_ui::ActionTone::Quiet,
                cx,
            )
            .px(px(6.))
            .text_size(px(if compact { 15. } else { 12. }))
            .when(self.state.mentions.open(), |d| {
                d.bg(p.accs).text_color(p.acc)
            })
            .tooltip(move |w, cx| Tooltip::new(format!("引用终端 · {count} 可用")).build(w, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, _, w, cx| s.toggle_terminal_popover(w, cx)),
            ),
        );
        let focused = self.input.focus_handle(cx).is_focused(w);
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .px(px(8.))
            .min_h(px(geometry.height + composer_layout::ACTION_HEIGHT))
            .py(px(composer_layout::VERTICAL_PADDING))
            .rounded(px(14.))
            .bg(p.card2)
            .border_1()
            .border_color(if focused { p.acc } else { p.line })
            .children(self.mention_popover(w, cx))
            .child(div().px(px(4.)).child(field))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(self.image_picker(cx))
                    .child(mentions)
                    .child(div().flex_1())
                    .children(stop)
                    .child(
                        button
                            .h(px(composer_layout::ACTION_HEIGHT))
                            .px(px(if compact { 8. } else { 12. }))
                            .rounded(px(10.))
                            .text_size(px(12.)),
                    ),
            )
    }

    pub(super) fn stop_button(&self, id: &'static str, tip: &'static str, cx: &App) -> Stateful<Div> {
        let p = cx.palette();
        div().id(id).flex_none().size(px(30.)).rounded(px(10.))
            .flex().items_center().justify_center().cursor_pointer()
            .hover(|d| d.bg(p.errs))
            .child(div().size(px(10.)).rounded(px(2.5)).bg(p.err))
            .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
    }

    pub(super) fn main_composer(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let text = self.input.read(cx).value();
        let images = !self.draft_images().is_empty();
        let has_content = (!text.trim().is_empty() || images) && !self.media_loading();
        let busy = self.state.model.busy || self.state.pending;
        let targeted = self.state.message_target.is_some();
        let hint = if self.editing_queue() {
            "编辑排队消息"
        } else if targeted {
            "给子任务补充要求"
        } else if self.state.control.has_questions(true) {
            "请在上方回答问题"
        } else if busy {
            "补充要求，发送后排队"
        } else {
            "描述任务，@ 引用终端"
        };
        if self.input.read(cx).presentation().placeholder().as_ref() != hint {
            self.input
                .update(cx, |i, cx| i.set_placeholder(hint, w, cx));
        }
        let label = composer_layout::action_label(self.editing_queue(), busy && !targeted, &text, images);
        let stop = self.can_stop_reply().then(|| {
            self.stop_button("ai-stop-reply", "停止回复 · 已启动的命令可在任务栏单独停止", cx)
                .on_click(cx.listener(|s, _, _, cx| s.stop_reply(cx)))
        });
        let button = crate::dialogs::button("ai-send", label, crate::dialogs::Tone::Primary, has_content)
            .when(!self.editing_queue(), |b| b.tooltip(if cfg!(target_os = "macos") {
                "⌘ Enter 立即发送当前输入"
            } else {
                "Ctrl Enter 立即发送当前输入"
            }))
            .on_click(cx.listener(|s, _, w, cx| s.send_input(w, cx)));
        self.composer_box(button, stop, w, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::DrawerLayout;

    #[test]
    fn compact_layout_uses_actual_slot_width() {
        let narrow = DrawerLayout::new(192.);
        assert!(narrow.compact);
        assert_eq!(narrow.width - 2. * narrow.inset, 172.);
        for width in [312., 340., 560.] {
            let wide = DrawerLayout::new(width);
            assert!(!wide.compact);
            assert_eq!(wide.inset, 16.);
        }
    }
}
