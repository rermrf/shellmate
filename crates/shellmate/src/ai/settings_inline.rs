use super::*;
pub(super) struct Fields {
    provider: shellmate_ai::Provider,
    follow: bool,
    pub(super) model: Entity<InputState>,
    saved: Option<String>,
    pub(super) result: Option<String>,
}
impl Fields {
    pub fn new(
        db: &SharedStore,
        provider: &shellmate_ai::Provider,
        w: &mut Window,
        cx: &mut App,
    ) -> Self {
        let saved = db.borrow().ai_completion_model(provider).ok().flatten();
        Self {
            provider: provider.clone(),
            follow: saved.is_none(),
            saved: saved.clone(),
            model: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(saved.unwrap_or_default())
                    .placeholder("输入速度快、成本低的模型名称")
            }),
            result: None,
        }
    }
}
impl AiSettings {
    pub(super) fn reload_inline_model(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let provider = self.values(cx).provider;
        if self.inline.provider == provider {
            return;
        }
        let saved = self
            .db
            .borrow()
            .ai_completion_model(&provider)
            .ok()
            .flatten();
        self.inline.provider = provider;
        self.inline.follow = saved.is_none();
        self.inline.saved = saved.clone();
        self.inline.result = None;
        self.inline
            .model
            .update(cx, |i, cx| i.set_value(saved.unwrap_or_default(), w, cx));
        cx.notify();
    }
    pub(super) fn inline_card(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette().clone();
        let this = cx.weak_entity();
        let choices = crate::ui::segmented(
            "inline-model-mode",
            vec![
                segment("跟随主模型", self.inline.follow, self.busy),
                segment("指定模型", !self.inline.follow, self.busy),
            ],
            move |index, _, cx| {
                this.update(cx, |s, cx| {
                    if s.busy {
                        return;
                    }
                    s.inline.follow = index == 0;
                    s.inline.result = None;
                    cx.notify();
                })
                .ok();
            },
            cx,
        );
        let model_hint = if self.inline.follow {
            let model = self.model.read(cx).value();
            if model.trim().is_empty() {
                "尚未设置主模型".into()
            } else {
                format!("跟随：{model}")
            }
        } else {
            "使用上方服务地址与 API Key，仅替换续写模型".into()
        };
        let draft = (!self.inline.follow).then(|| self.inline.model.read(cx).value().trim().to_owned());
        let unsaved = draft != self.inline.saved;
        let card = settings_card(cx)
            .child(settings_row("续写模型", model_hint, choices, cx))
            .when(!self.inline.follow, |d| {
                d.child(div().py(px(12.)).child(crate::dialogs::field(
                    "模型名称",
                    &p,
                    field_input(&self.inline.model, Surface::Card, true),
                )))
            })
            .child(
                div()
                    .py(px(10.))
                    .text_size(px(12.))
                    .text_color(p.tx2)
                    .child("AI 续写开关位于「终端」设置；指定模型沿用短响应预算，不影响主 Agent。"),
            )
            .child(
                div().flex().justify_end().py(px(10.)).child(
                    crate::dialogs::button(
                        "save-inline-model",
                        "保存续写设置",
                        crate::dialogs::Tone::Primary,
                        !self.busy,
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        let provider = s.values(cx).provider;
                        if !s
                            .db
                            .borrow()
                            .ai_settings()
                            .is_ok_and(|saved| saved.provider == provider)
                        {
                            s.inline.result = Some("请先保存上方服务配置，再设置续写模型".into());
                            cx.notify();
                            return;
                        }
                        let model = s.inline.model.read(cx).value().to_string();
                        let result = s.db.borrow_mut().set_ai_completion_model(
                            &provider,
                            (!s.inline.follow).then_some(model.as_str()),
                        );
                        s.inline.result = Some(match result {
                            Ok(()) => {
                                s.inline.saved = (!s.inline.follow).then(|| model.trim().to_owned());
                                s.notify_configuration(cx);
                                "续写模型已保存".into()
                            }
                            Err(e) => e.to_string(),
                        });
                        cx.notify();
                    })),
                ),
            )
            .children(
                self.inline
                    .result
                    .clone()
                    .map(|text| crate::dialogs::notice(result_notice(&text), text, &p)),
            );
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().items_center().justify_between().child(section_title("终端 AI 续写", &p))
                .when(unsaved, |d| d.child(div().text_size(px(12.)).text_color(p.warn).child("有未保存的更改"))))
            .child(card)
    }
}
