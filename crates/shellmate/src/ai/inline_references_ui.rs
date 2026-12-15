use super::*;
use gpui::component::WindowExt as _;
use gpui::component::input::{InlineTokenContext, InputToken};
use shellmate_ai::session_tools::TerminalReference;

fn token_view(token: &InlineTokenContext, cx: &App) -> Stateful<Div> {
    let p = cx.palette();
    let reference = inline_references::decode(token.token());
    let tooltip = reference.map(|r| {
        if let Some(command) = r.command {
            return format!(
                "{}\n{}\n{}\n点击定位，原位置失效时查看快照",
                r.target.label,
                command.command,
                command.summary()
            );
        }
        format!(
            "{} · {}\n{}\n点击定位终端",
            r.target.label,
            r.target.protocol,
            r.target.cwd.as_deref().unwrap_or("目录未知")
        )
    });
    div()
        .id("terminal-inline-reference")
        .cursor_pointer()
        .when_some(tooltip, |d, text| {
            d.tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
        })
        .child(
            InputToken::new(token)
                .border_0()
                .rounded(px(4.))
                .px(px(2.))
                .bg(if token.is_selected() {
                    p.acc.opacity(0.2)
                } else {
                    p.acc.opacity(0.06)
                })
                .text_color(p.acc),
        )
}
impl Drawer {
    pub(super) fn composer_references(&self, cx: &App) -> Vec<TerminalReference> {
        let mut references = inline_references::references(&self.input.read(cx).content());
        let catalog = self.mention_catalog(cx);
        for reference in &mut references {
            if reference.command.is_some() {
                continue;
            }
            if let Some(endpoint) = Self::reference_endpoint(reference, &catalog)
                && (endpoint.target.session_id == reference.target.session_id
                    || reference.resource_key.as_ref().is_some_and(|key| {
                        endpoint
                            .binding
                            .resource
                            .as_ref()
                            .and_then(|r| serde_json::to_string(r).ok())
                            .as_ref()
                            == Some(key)
                    }))
            {
                reference.target.session_id = endpoint.target.session_id;
            }
        }
        references
    }
    fn reference_endpoint(
        reference: &TerminalReference,
        catalog: &crate::ai::session_catalog::Catalog,
    ) -> Option<crate::ai::session_catalog::Endpoint> {
        if let Ok(endpoint) = catalog.lookup(&reference.target.session_id) {
            return Some(endpoint);
        }
        let id = reference.resource_id.as_ref()?;
        let mut entries = catalog
            .list()
            .into_iter()
            .filter(|e| e.binding.resource.as_ref().is_some_and(|r| &r.id == id));
        let endpoint = entries.next()?;
        entries.next().is_none().then_some(endpoint)
    }
    pub(super) fn locate_reference(
        &mut self,
        reference: &TerminalReference,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if reference.command.is_some() {
            let reference = reference.clone();
            let ws = self.workspace.clone();
            w.defer(cx, move |w, cx| {
                ws.update(cx, |s, cx| s.reveal_command_reference(reference, w, cx))
                    .ok();
            });
            return;
        }
        let Some(endpoint) = Self::reference_endpoint(reference, &self.mention_catalog(cx)) else {
            w.push_notification(
                gpui::component::notification::Notification::info("此引用的终端已关闭或无法定位"),
                cx,
            );
            return;
        };
        if endpoint.independent {
            crate::ai::pty_ui::show(&endpoint.target.session_id, cx);
            return;
        }
        let session = endpoint.binding.session;
        let ws = self.workspace.clone();
        w.defer(cx, move |w, cx| {
            ws.update(cx, |s, cx| s.locate_ai_reference(session, w, cx))
                .ok();
        });
    }
    pub(super) fn reference_textarea(&self, cx: &Context<Self>) -> Textarea {
        let this = cx.entity().downgrade();
        Textarea::new(&self.input)
            .token(|token, _, cx| token_view(token, cx))
            .on_token_click(move |event, w, cx| {
                if let Some(reference) = inline_references::decode(event.token()) {
                    this.update(cx, |s, cx| s.locate_reference(&reference, w, cx))
                        .ok();
                }
            })
    }
    pub(super) fn restore_reference_text(
        &mut self,
        text: &str,
        context: &shellmate_ai::ContextSnapshot,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_composer_text(
            inline_references::content(text, &context.terminal_references),
            w,
            cx,
        );
    }
    pub(super) fn reference_message(
        &self,
        id: String,
        text: &str,
        context: &shellmate_ai::ContextSnapshot,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let content = inline_references::content(text, &context.terminal_references);
        if content.tokens().is_empty() {
            return super::subagent_ui::selectable(id, text, w, cx);
        }
        let initial = content.clone();
        let editor = w.use_keyed_state(
            SharedString::from(format!("{id}:inline-text")),
            cx,
            move |w, cx| {
                let mut state = TextareaState::new(w, cx)
                    .auto_grow(1, 10000)
                    .soft_wrap(true);
                state.set_value(initial, w, cx);
                state
            },
        );
        if editor.read(cx).content() != content {
            editor.update(cx, |s, cx| s.set_value(content, w, cx));
        }
        let this = cx.entity().downgrade();
        let references: Vec<_> = context
            .terminal_references
            .iter()
            .filter(|r| r.matches_text(text))
            .cloned()
            .collect();
        div()
            .min_w_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(self.execution_reference_cards(&references, false, cx))
            .child(
                Textarea::new(&editor)
                    .readonly(true)
                    .appearance(false)
                    .xsmall()
                    .p_0()
                    .text_size(px(13.))
                    .line_height(px(20.8))
                    .token(|token, _, cx| token_view(token, cx))
                    .on_token_click(move |event, w, cx| {
                        if let Some(reference) = inline_references::decode(event.token()) {
                            this.update(cx, |s, cx| s.locate_reference(&reference, w, cx))
                                .ok();
                        }
                    }),
            )
    }
    pub(crate) fn append_execution_reference(
        &mut self,
        mut reference: TerminalReference,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self.composer_references(cx);
        let commands: Vec<_> = existing.iter().filter_map(|r| r.command.as_ref()).collect();
        let bytes = commands
            .iter()
            .map(|c| c.output.as_ref().map_or(0, String::len))
            .sum::<usize>()
            + reference
                .command
                .as_ref()
                .and_then(|c| c.output.as_ref())
                .map_or(0, String::len);
        if commands.len() >= 4 || bytes > 512 * 1024 {
            self.state.mentions.error =
                Some("每条消息最多引用 4 次执行、合计 512 KiB 输出；可以只引用选中的部分。".into());
            cx.notify();
            return;
        }
        let at = self.input.read(cx).selected_range();
        reference.range = at.clone();
        if self
            .input
            .update(cx, |i, cx| {
                i.replace_range_with_token(at, inline_references::token(&reference), w, cx)
            })
            .is_err()
        {
            self.state.mentions.error = Some("无法插入执行引用，请重试".into());
        } else {
            self.state.mentions.error = None;
        }
        self.dismiss_mentions();
        self.popup.escape();
        self.input.focus_handle(cx).focus(w, cx);
        cx.notify();
    }
    pub(super) fn execution_reference_cards(
        &self,
        references: &[TerminalReference],
        removable: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = cx.palette().clone();
        references
            .iter()
            .filter_map(|reference| {
                let command = reference.command.as_ref()?;
                let snapshot = reference.clone();
                let target = reference.clone();
                let ws = self.workspace.clone();
                let remove = reference.clone();
                Some(
                    div()
                        .id(SharedString::from(format!(
                            "execution-card-{}-{}-{}",
                            command.instance, command.block_id, reference.range.start
                        )))
                        .w_full()
                        .min_w_0()
                        .p(px(8.))
                        .rounded(px(10.))
                        .bg(p.card2)
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .items_center()
                                .child(crate::icons::AppIcon::Commands.icon().text_color(p.acc))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.tx2)
                                        .child(reference.target.label.clone()),
                                )
                                .child(div().flex_1())
                                .when(removable, |d| {
                                    d.child(
                                        div()
                                            .id("remove-execution-reference")
                                            .text_size(px(12.))
                                            .text_color(p.tx3)
                                            .cursor_pointer()
                                            .child(crate::ui::close_icon(13.))
                                            .tooltip(|w, cx| {
                                                Tooltip::new("移除执行引用").build(w, cx)
                                            })
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                if let Some(current) = s
                                                    .composer_references(cx)
                                                    .into_iter()
                                                    .find(|r| {
                                                        r.range == remove.range
                                                            && r.command == remove.command
                                                    })
                                                {
                                                    s.input.update(cx, |i, cx| {
                                                        i.set_selected_range(current.range, cx);
                                                        i.replace_text_in_range(None, "", w, cx);
                                                    });
                                                }
                                            })),
                                    )
                                })
                                .child(
                                    div()
                                        .id("snapshot-open")
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(p.acc)
                                        .child("查看快照")
                                        .on_click(move |_, w, cx| {
                                            crate::command_output::open_snapshot(
                                                snapshot.clone(),
                                                ws.clone(),
                                                w,
                                                cx,
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id("execution-locate")
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(p.acc)
                                .whitespace_normal()
                                .child(command.command.chars().take(160).collect::<String>())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.locate_reference(&target, w, cx)
                                })),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(p.tx3)
                                .child(command.summary()),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
    pub(super) fn composer_execution_cards(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let refs = self.composer_references(cx);
        let cards = self.execution_reference_cards(&refs, true, cx);
        (!cards.is_empty()).then(|| {
            div()
                .id("composer-execution-references")
                .max_h(px(156.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(cards)
        })
    }
}

#[cfg(debug_assertions)]
impl Drawer {
    pub(super) fn inline_reference_fixture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(endpoint) = self
            .mention_catalog(cx)
            .list()
            .into_iter()
            .filter(|e| e.connected)
            .nth(1)
        else {
            return;
        };
        let label = format!("@{}", endpoint.target.label);
        let prefix = "帮我看一下 ";
        let text = format!("{prefix}{label} 中运行了什么。");
        let reference = TerminalReference {
            command: None,
            range: prefix.len()..prefix.len() + label.len(),
            text: label,
            target: endpoint.target,
            resource_id: endpoint.binding.resource.map(|r| r.id),
            resource_key: None,
        };
        let context = shellmate_ai::ContextSnapshot {
            terminal_references: vec![reference],
            ..Default::default()
        };
        self.state.model.conversation = Default::default();
        self.state
            .model
            .conversation
            .push_user(UserTurn::new(&text, context.clone()).sent_now());
        self.state
            .model
            .conversation
            .push_text("引用保留在正文中，点击可以查看对应终端。");
        self.state.model.busy = false;
        self.restore_reference_text(&text, &context, w, cx);
        cx.notify();
    }
}
