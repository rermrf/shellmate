use super::*;
use gpui::component::WindowExt as _;
use gpui::component::input::{InlineTokenContext, InputToken};
use shellmate_ai::session_tools::TerminalReference;

fn token_view(token: &InlineTokenContext, cx: &App) -> Stateful<Div> {
    let p = cx.palette();
    let reference = inline_references::decode(token.token());
    let tooltip = reference.map(|r| {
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
        div().min_w_0().w_full().child(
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
