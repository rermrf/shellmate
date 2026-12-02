use super::terminal_mentions::{self, Candidate};
use super::*;
impl Drawer {
    pub(super) fn terminal_picker_button(&self, button: impl IntoElement) -> Div {
        let anchor = self.state.mentions.anchor.clone();
        div()
            .flex_none()
            .on_children_prepainted(move |bounds, _, _| {
                anchor.set(bounds.first().copied());
            })
            .child(button)
    }
    pub(super) fn terminal_search_composing(&self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        self.terminal_search
            .update(cx, |s, cx| s.marked_text_range(w, cx).is_some())
    }
    pub(super) fn toggle_terminal_popover(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.state.mentions.open() {
            self.dismiss_mentions();
            self.input.focus_handle(cx).focus(w, cx);
        } else {
            let scope = format!("{}:{}", self.state.id, self.media_key());
            let input = self.input.read(cx);
            let typed =
                terminal_mentions::trigger(&input.value(), input.cursor(), input.selected_range());
            self.state.mentions.show_button(scope, typed);
            self.terminal_search
                .update(cx, |s, cx| s.set_value("", w, cx));
            self.refresh_mentions(cx);
            self.terminal_search.focus_handle(cx).focus(w, cx);
        }
        w.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
    pub(super) fn mention_catalog(&self, cx: &App) -> crate::ai::session_catalog::Catalog {
        self.runtime
            .as_ref()
            .map(|r| r.router.catalog.clone())
            .unwrap_or_else(|| crate::workspace::hub::Hub::ai_services(cx).0)
    }
    pub(super) fn refresh_mentions(&mut self, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let text = input.value().to_string();
        let next = if self.state.mentions.button_open {
            None
        } else {
            terminal_mentions::trigger(&text, input.cursor(), input.selected_range())
        };
        let next = next.filter(|t| {
            !input
                .tokens()
                .iter()
                .any(|span| span.range().contains(&t.range.start))
        });
        let scope = format!("{}:{}", self.state.id, self.media_key());
        let catalog = self.mention_catalog(cx);
        let rows = catalog
            .list()
            .into_iter()
            .filter(|e| {
                e.connected
                    && (e.binding.capabilities.terminal || e.binding.capabilities.background)
            })
            .map(|e| Candidate {
                default: self.session == Some(e.binding.session),
                id: e.target.session_id,
                label: e.target.label,
                protocol: e.target.protocol,
                cwd: e.target.cwd.unwrap_or_default(),
                window: e.window,
                busy: e.binding.capabilities.terminal_busy,
            })
            .collect();
        let changed = self.state.mentions.update(scope, next, rows);
        if self.state.mentions.open() {
            self.permission_menu = false;
            self.state.context_popover.close();
            self.popup.escape();
            self.chooser = false;
        }
        if changed {
            cx.notify();
        }
    }
    pub(super) fn dismiss_mentions(&mut self) {
        self.state.mentions.dismiss();
    }
    pub(super) fn choose_mention(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.state.mentions.open() {
            return;
        }
        let trigger = self.state.mentions.trigger.clone();
        if !self.state.mentions.candidates.iter().any(|r| r.id == id) {
            return;
        }
        let input = self.input.read(cx);
        let text = input.value().to_string();
        if !self.state.mentions.button_open
            && terminal_mentions::trigger(&text, input.cursor(), input.selected_range()) != trigger
        {
            self.dismiss_mentions();
            cx.notify();
            return;
        }
        let Ok(endpoint) = self.mention_catalog(cx).resolve(id) else {
            self.state.mentions.error = Some("这个终端已不可用，请重新选择".into());
            self.refresh_mentions(cx);
            cx.notify();
            return;
        };
        let range = trigger
            .map(|t| t.range)
            .unwrap_or_else(|| input.selected_range());
        let label = endpoint
            .target
            .label
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
            .collect::<String>();
        let reference = shellmate_ai::session_tools::TerminalReference {
            command:None,
            range: range.clone(),
            text: format!("@{label}"),
            target: endpoint.target,
            resource_key: endpoint
                .binding
                .resource
                .as_ref()
                .and_then(|r| serde_json::to_string(r).ok()),
            resource_id: endpoint.binding.resource.map(|r| r.id),
        };
        self.dismiss_mentions();
        self.state.mentions.error = None;
        if self
            .input
            .update(cx, |i, cx| {
                i.replace_range_with_token(range, inline_references::token(&reference), w, cx)
            })
            .is_err()
        {
            self.state.mentions.error = Some("无法插入终端引用，请重试".into());
        }
        self.popup.escape();
        self.input.focus_handle(cx).focus(w, cx);
        cx.notify();
    }
    pub(super) fn mention_action(
        &mut self,
        action: &dyn Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let searching = self.state.mentions.button_open
            && self
                .terminal_search
                .focus_handle(cx)
                .contains_focused(w, cx);
        if !self.state.mentions.open()
            || (!searching && !self.input.focus_handle(cx).contains_focused(w, cx))
            || if searching {
                self.terminal_search_composing(w, cx)
            } else {
                self.input_composing(w, cx)
            }
        {
            return false;
        }
        let a = action.as_any();
        if a.is::<input::MoveUp>() {
            self.state.mentions.navigate(false);
        } else if a.is::<input::MoveDown>() {
            self.state.mentions.navigate(true);
        } else if a.is::<input::Escape>() {
            self.dismiss_mentions();
            self.input.focus_handle(cx).focus(w, cx);
        } else if a.is::<input::IndentInline>()
            || a.downcast_ref::<input::Enter>()
                .is_some_and(|e| !e.shift && !e.secondary)
        {
            if let Some(id) = self.state.mentions.selected.clone() {
                self.choose_mention(&id, w, cx);
            }
        } else {
            return false;
        }
        cx.stop_propagation();
        w.prevent_default();
        cx.notify();
        true
    }
    pub(super) fn validate_composer_targets(&mut self, cx: &mut Context<Self>) -> bool {
        let catalog = self.mention_catalog(cx);
        let references=self.composer_references(cx);
        let snapshots:Vec<_>=references.iter().filter_map(|r|r.command.as_ref()).collect();
        if snapshots.len()>4||snapshots.iter().map(|s|s.output.as_ref().map_or(0,String::len)).sum::<usize>()>512*1024{
            self.state.mentions.error=Some("执行引用超出范围：每条消息最多 4 个、合计 512 KiB。".into());cx.notify();return false;
        }
        if self
            .composer_references(cx)
            .iter()
            .any(|r| r.command.is_none()&&catalog.resolve(&r.target.session_id).is_err())
        {
            self.state.mentions.error = Some("引用的终端已不可用，请删除或重新选择该引用".into());
            cx.notify();
            false
        } else {
            self.state.mentions.error = None;
            true
        }
    }
    pub(super) fn mention_popover(&self, w: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.state.mentions.open() {
            return None;
        }
        let p = cx.palette().clone();
        let popup = &self.state.mentions;
        let max_height = (f32::from(w.viewport_size().height) * 0.42).clamp(100., 300.);
        let mut list = div()
            .id("terminal-mention-list")
            .track_scroll(&popup.scroll)
            .max_h(px(max_height))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.));
        for row in &popup.candidates {
            let id = row.id.clone();
            let selected = popup.selected.as_ref() == Some(&id);
            let referenced = self
                .composer_references(cx)
                .iter()
                .any(|r| r.target.session_id == id);
            list = list.child(
                div()
                    .id(SharedString::from(format!("terminal-option-{id}")))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .bg(if selected {
                        p.accs
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|d| d.bg(p.card2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(crate::ui::dot(if row.busy { p.warn } else { p.ok }, 5.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.tx)
                                    .child(row.label.clone()),
                            )
                            .when(referenced, |d| d.child(div().text_color(p.acc).child("✓"))),
                    )
                    .child(
                        div()
                            .mt(px(2.))
                            .text_size(px(10.5))
                            .text_color(p.tx3)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!(
                                "{} · {}{}",
                                row.protocol,
                                row.window,
                                if row.busy {
                                    " · 使用中"
                                } else if row.default {
                                    " · 默认"
                                } else {
                                    ""
                                }
                            )),
                    )
                    .when(!row.cwd.is_empty(), |d| {
                        d.child(
                            div()
                                .mt(px(2.))
                                .text_size(px(10.5))
                                .text_color(p.tx2)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(row.cwd.clone()),
                        )
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_mention(&id, w, cx))),
            );
        }
        if popup.candidates.is_empty() {
            list = list.child(
                div()
                    .px(px(10.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(p.tx3)
                    .child("没有匹配的可用终端"),
            );
        }
        Some(
            deferred(
                div()
                    .id("terminal-mention-popover")
                    .absolute()
                    .bottom(relative(1.))
                    .left_0()
                    .right_0()
                    .mb(px(6.))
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
                    .on_mouse_down_out(cx.listener(|s, event: &MouseDownEvent, _, cx| {
                        if s.state
                            .mentions
                            .anchor
                            .get()
                            .is_some_and(|b| b.contains(&event.position))
                        {
                            return;
                        }
                        s.dismiss_mentions();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(4.))
                            .text_size(px(11.))
                            .text_color(p.tx3)
                            .child("引用终端"),
                    )
                    .when(popup.button_open, |d| {
                        d.child(
                            div()
                                .mb(px(4.))
                                .child(gpui::component::input::Input::new(&self.terminal_search)),
                        )
                    })
                    .child(list),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}
