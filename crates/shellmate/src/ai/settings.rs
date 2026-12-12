#[path = "settings_models.rs"]
mod models;
#[path = "settings_memory.rs"]
mod memory;
#[path = "settings_limits.rs"]
mod limits;
#[path="settings_web.rs"]
mod web;
#[path="settings_inline.rs"]
mod inline;
use crate::{security::password::PasswordInput, settings::Group, theme::ActivePalette};
use crate::ui::{Surface, field_input};
use futures::StreamExt;
use gpui::{
    component::input::InputState,
    prelude::*,
    *,
};
use shellmate_ai::{ApiProtocol, Event, ReasoningLevel, RigClient};
use shellmate_store::{CredentialStore, SecretKey, SecretStore, SharedStore, ai::Settings};
use std::sync::Arc;
// Kept only while this settings view is alive. Never retain the password field here.
struct ProviderDraft {
    protocol: ApiProtocol,
    base: String,
    model: String,
    reasoning: ReasoningLevel,
}

pub struct AiSettings {
    pub(crate) search_card: Group,
    models: models::Fields,
    inline:inline::Fields,
    web:web::Fields,
    limits: limits::Fields,
    _subscriptions: Vec<Subscription>,
    workspace: WeakEntity<crate::workspace::Workspace>,
    db: SharedStore,
    credentials: Arc<CredentialStore>,
    provider: ApiProtocol,
    drafts: Vec<ProviderDraft>,
    revision: u64,
    form_result: Option<String>,
    saved_model: Settings,
    base: Entity<InputState>,
    model: Entity<InputState>,
    reasoning: ReasoningLevel,
    key: Entity<PasswordInput>,
    key_saved: bool,
    replace: bool,
    save: bool,
    busy: bool,
    result: Option<String>,
    abort: Option<tokio::task::AbortHandle>,
    fixture: bool,
}
impl AiSettings {
    pub fn new(
        workspace: WeakEntity<crate::workspace::Workspace>,
        db: SharedStore,
        credentials: Arc<CredentialStore>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let s = db.borrow().ai_settings().unwrap_or_default();
        let protocol = s.provider.protocol();
        let model = cx.new(|cx| InputState::new(w, cx).default_value(s.model.clone()).placeholder("gpt-4o-mini / deepseek-chat / qwen…"));
        let limits = limits::Fields::new(&s, w, cx);
        let base=cx.new(|cx|InputState::new(w,cx).default_value(s.provider.base_url()).placeholder(protocol.default_url()));
        let key = cx.new(|cx| PasswordInput::new("输入 API Key", Surface::Card, w, cx));
        let mut subscriptions = vec![cx.subscribe_in(&model, w, |s: &mut Self, _, event: &gpui::component::input::InputEvent, w, cx| {
            if matches!(event, gpui::component::input::InputEvent::Change) {
                s.form_changed();
                s.reload_model_limits(w, cx);
            }
        })];
        subscriptions.push(cx.subscribe_in(&base,w,|s:&mut Self,_,event:&gpui::component::input::InputEvent,w,cx|{
            if matches!(event,gpui::component::input::InputEvent::Change){s.form_changed();s.models.invalidate();s.reload_inline_model(w,cx);cx.notify();}
        }));
        subscriptions.push(cx.subscribe(&key, |s: &mut Self, _, event: &crate::security::password::PasswordEvent, cx| {
            if matches!(event, crate::security::password::PasswordEvent::Changed) { s.form_changed(); s.models.invalidate(); cx.notify(); }
        }));
        let inline = inline::Fields::new(&db, &s.provider, w, cx);
        subscriptions.push(cx.subscribe(&inline.model, |s: &mut Self, _, event: &gpui::component::input::InputEvent, cx| {
            if matches!(event, gpui::component::input::InputEvent::Change) { s.inline.result = None; cx.notify(); }
        }));
        let web = web::Fields::new(&db, w, cx);
        subscriptions.extend(web.subscriptions(w, cx));
        for input in &limits.inputs { subscriptions.push(cx.subscribe(input, |_: &mut Self, _, _: &gpui::component::input::InputEvent, cx| cx.notify())); }
        Self {
            search_card: Group::All,
            models: models::Fields::default(),
            inline,
            web,
            limits,
            _subscriptions: subscriptions,
            workspace,
            db,
            credentials,
            provider: protocol,
            drafts: Vec::new(),
            revision: 0,
            form_result: None,
            saved_model: s.clone(),
            base,
            model,
            reasoning: s.reasoning,
            key,
            key_saved: false,
            replace: false,
            save: s.save_conversations,
            busy: false,
            result: None,
            abort: None,
            fixture: crate::prototype_fixture(),
        }
    }
    #[cfg(debug_assertions)]
    pub(crate) fn fixture_advanced(&mut self, cx: &mut Context<Self>) {
        self.limits.advanced = true;
        self.limits.choices[0] = limits::Choice::Custom;
        cx.notify();
    }
    #[cfg(debug_assertions)]
    pub(crate) fn fixture_web(&mut self,cx:&mut Context<Self>){self.db.borrow_mut().set_setting(crate::ai::web::ENABLED,"1").unwrap();self.web.replace=true;cx.notify();}
    pub(crate) fn replace_key(&mut self, cx: &mut Context<Self>) {
        self.replace = true;
        cx.notify();
    }
    fn form_changed(&mut self) {
        self.form_result = None;
        self.revision += 1;
        if let Some(task) = &self.abort { task.abort(); }
    }
    fn select_provider(&mut self, protocol: ApiProtocol, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.provider == protocol { return; }
        if self.key.read(cx).expose().is_empty() {
            return self.switch_provider(protocol, w, cx);
        }
        let this = cx.weak_entity();
        crate::dialogs::confirm::ConfirmDialog::open(
            "切换 API 协议？",
            "切换会清空尚未保存的 API Key。当前地址、模型和思考等级会保留在本次设置中。",
            "清空并切换", true,
            move |w, cx| this.update(cx, |s, cx| {
                if s.busy { return Err("请等待当前操作完成".to_owned()); }
                s.switch_provider(protocol, w, cx);
                Ok(())
            }).map_err(|_| "设置已关闭")?, w, cx,
        );
    }
    fn switch_provider(&mut self, protocol: ApiProtocol, w: &mut Window, cx: &mut Context<Self>) {
        self.form_changed();
        self.models.invalidate();
        let draft = self.drafts.iter().position(|d| d.protocol == protocol).map(|i| self.drafts.swap_remove(i));
        let (base, reasoning, model) = if let Some(draft) = draft {
            (draft.base, draft.reasoning, draft.model)
        } else {
            let saved = self.db.borrow().ai_settings_for_provider(protocol);
            saved.map(|saved| (saved.provider.base_url().to_owned(), saved.reasoning, saved.model))
                .unwrap_or_else(|_| (protocol.default_url().into(), ReasoningLevel::Default, String::new()))
        };
        self.drafts.push(ProviderDraft {
            protocol: self.provider,
            base: self.base.read(cx).value().to_string(),
            model: self.model.read(cx).value().to_string(),
            reasoning: self.reasoning,
        });
        self.provider = protocol;
        self.key_saved = false;
        self.reasoning = reasoning;
        self.base.update(cx, |i, cx| {
            i.set_value(base, w, cx);
            i.set_placeholder(protocol.default_url(), w, cx);
        });
        self.key.update(cx, |i, cx| { i.take(cx); });
        self.replace = false;
        self.model.update(cx, |i, cx| i.set_value(model, w, cx));
        self.reload_model_limits(w, cx);
        self.reload_inline_model(w,cx);
        self.refresh_key(cx);
    }
    fn reload_model_limits(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let values = self.values(cx);
        let saved = self.db.borrow().ai_model_settings(&values).unwrap_or(values);
        self.limits.load_model(&saved, w, cx);
        cx.notify();
    }
    fn values(&self, cx: &App) -> Settings {
        let base_url = self
            .base
            .read(cx)
            .value()
            .trim()
            .trim_end_matches('/')
            .to_owned();
        self.limits.apply(Settings {
            provider: self.provider.provider(base_url),
            model: self.model.read(cx).value().trim().into(),
            reasoning: self.reasoning,
            save_conversations: self.save,
            auto_memory: self.db.borrow().ai_settings().unwrap_or_default().auto_memory,
            ..Default::default()
        }, cx)
    }
    pub fn refresh_key(&mut self, cx: &mut Context<Self>) {
        self.refresh_web_key(cx);
        if self.fixture {
            self.key_saved = true;
            cx.notify();
            return;
        }
        let account = self.values(cx).key_account();
        let expected_account = account.clone();
        let credentials = self.credentials.clone();
        let task = cx.background_executor().spawn(async move {
            credentials
                .keys()
                .map(|keys| keys.iter().any(|k| k.account() == account))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |s, cx| {
                if s.values(cx).key_account() != expected_account {
                    return;
                }
                if let Ok(saved) = result {
                    s.key_saved = saved;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn notify_configuration(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace.update(cx, |s, cx| {s.ai_completion_configuration_changed(cx);s.sync_ai_context(cx);}).ok();
        });
    }
    fn save(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.models.invalidate();
        let settings = self.values(cx);
        self.limits.normalize_inputs(&settings, w, cx);
        if settings.provider.validate_endpoint().is_err() {
            self.form_result = Some("Base URL 无效，请填写对应协议的 http(s) 地址".into());
            cx.notify();
            return;
        }
        if self.key.read(cx).expose().is_empty() {
            self.form_result = Some(
                if self.db.borrow_mut().save_ai_settings(&settings).is_ok() {
                    self.saved_model = settings.clone();
                    "设置已保存".into()
                } else {
                    "设置保存失败".into()
                },
            );
            self.notify_configuration(cx);
            cx.notify();
            return;
        }
        self.form_result = None;
        self.busy = true;
        let revision = self.revision;
        let this = cx.entity().downgrade();
        let key = self.key.update(cx, |i, cx| i.take(cx));
        let credentials = self.credentials.clone();
        let db = self.db.clone();
        crate::security::ensure_unlocked(
            self.credentials.clone(),
            "保存 AI API Key",
            w,
            cx,
            move |ok, _, cx| {
                if !ok {
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        s.form_result = Some("已取消，API Key 未保存".into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                let saved_model = settings.clone();
                let task = cx.background_executor().spawn(async move {
                    credentials
                        .set(
                            &SecretKey::Account(settings.key_account()),
                            &shellmate_core::Secret::new(key.as_str()),
                        )
                        .map_err(|_| "API Key 保存失败")?;
                    db.borrow_mut()
                        .save_ai_settings(&settings)
                        .map_err(|_| "设置保存失败")?;
                    Ok::<_, &str>(())
                });
                cx.spawn(async move |cx| {
                    let result = task.await;
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        if result.is_ok() { s.saved_model = saved_model; }
                        if s.revision == revision {
                            s.form_result = Some(result.map_or_else(str::to_owned, |_| "设置与 API Key 已保存".into()));
                            s.replace = false;
                        }
                        s.notify_configuration(cx);
                        s.refresh_key(cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            },
        );
        cx.notify();
    }
    fn confirm_remove_key(&self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        let this = cx.weak_entity();
        let protocol = self.provider;
        crate::dialogs::confirm::ConfirmDialog::open(
            "移除本机 API Key？",
            format!("将立即移除 {} 在本机保存的 API Key。使用该密钥的模型需要重新配置，服务商端的密钥仍然有效。", protocol.label()),
            "立即移除", true,
            move |w, cx| {
                // Let the confirmation close before opening a possible unlock dialog.
                let this = this.clone();
                w.defer(cx, move |w, cx| {
                    _ = this.update(cx, |s, cx| {
                        if s.provider == protocol && !s.busy { s.remove_key(w, cx); }
                    });
                });
                Ok(())
            }, w, cx,
        );
    }
    fn remove_key(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.form_result = None;
        cx.notify();
        self.models.invalidate();
        let this = cx.entity().downgrade();
        let account = self.values(cx).key_account();
        let credentials = self.credentials.clone();
        crate::security::ensure_unlocked(
            credentials.clone(),
            "移除 AI API Key",
            w,
            cx,
            move |ok, _, cx| {
                if !ok {
                    _ = this.update(cx, |s, cx| { s.busy = false; cx.notify(); });
                    return;
                }
                let task = cx
                    .background_executor()
                    .spawn(async move { credentials.delete(&SecretKey::Account(account)) });
                cx.spawn(async move |cx| {
                    let result = task.await;
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        s.models.invalidate();
                        s.form_result = Some(
                            if result.is_ok() {
                                "API Key 已移除"
                            } else {
                                "API Key 移除失败"
                            }
                            .into(),
                        );
                        s.refresh_key(cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            },
        );
    }
    fn test(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.fixture {
            self.form_result = Some("测试成功 · 演示响应（未连接网络）".into());
            cx.notify();
            return;
        }
        if !self.key.read(cx).expose().is_empty() {
            self.form_result = Some("请先保存 API Key，再测试连接".into());
            cx.notify();
            return;
        }
        let settings = self.values(cx);
        if !settings.configured() {
            self.form_result = Some("请先填写模型与有效的 Base URL".into());
            cx.notify();
            return;
        }
        self.form_result = None;
        self.busy = true;
        let revision = self.revision;
        let this = cx.entity().downgrade();
        super::authorize_settings(
            self.db.clone(),
            self.credentials.clone(),
            settings,
            w,
            cx,
            move |result, w, cx| {
                this.update(cx, |s, cx| {
                    if s.revision != revision {
                        s.busy = false;
                        cx.notify();
                        return;
                    }
                    let config = match result {
                        Ok(c) => c,
                        Err(e) => {
                            s.busy = false;
                            s.form_result = Some(e.to_string());
                            cx.notify();
                            return;
                        }
                    };
                    let Some(runtime) = crate::runtime::get(cx) else {
                        s.busy = false;
                        return;
                    };
                    let join = runtime.spawn(async move {
                        let client = RigClient::new(&config)?;
                        let mut stream = client.test_connection()?;
                        while let Some(event) = stream.next().await {
                            match event {
                                Event::Done(_) => return Ok(()),
                                Event::Error(e) => return Err(e),
                                _ => {}
                            }
                        }
                        Err(shellmate_ai::AiError::InvalidResponse)
                    });
                    s.abort = Some(join.abort_handle());
                    cx.spawn_in(w, async move |this, cx| {
                        let result = join.await;
                        this.update(cx, |s, cx| {
                            s.busy = false;
                            s.abort = None;
                            if s.revision != revision { cx.notify(); return; }
                            s.form_result = Some(match result {
                                Ok(Ok(())) => "测试成功，服务商已响应".into(),
                                Ok(Err(e)) => e.to_string(),
                                Err(_) => "测试已停止".into(),
                            });
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                    cx.notify();
                })
                .ok();
            },
        );
        cx.notify();
    }
    fn clear_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let db = self.db.clone();
        let workspace = self.workspace.clone();
        crate::dialogs::confirm::ConfirmDialog::open(
            "清除全部 AI 对话？",
            "将停止所有对话及其关联任务，并永久删除本机保存的全部 AI 对话、消息和输出，无法撤销。",
            "清除全部对话",
            true,
            move |_, cx| {
                workspace.update(cx, |s, cx| s.clear_ai_memory(cx)).ok();
                db.borrow_mut()
                    .clear_ai_conversations()
                    .map_err(|_| "无法清除对话".into())
            },
            w,
            cx,
        );
    }
}
impl Drop for AiSettings {
    fn drop(&mut self) {
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
    }
}
impl Render for AiSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let this = cx.weak_entity();
        let provider = crate::ui::segmented("ai-provider", ApiProtocol::ALL
            .into_iter().map(|protocol| segment(protocol.label(), self.provider == protocol, self.busy)).collect(),
            move |index, w, cx| { this.update(cx, |s, cx| s.select_provider(ApiProtocol::ALL[index], w, cx)).ok(); }, cx);
        let mut form = settings_card(cx)
            .child(settings_row("API 协议", "按服务提供的接口选择", provider.flex_wrap().max_w_full(), cx))
            .child(div().py(px(12.)).child(crate::dialogs::field("Base URL", &p, field_input(&self.base, Surface::Card, true))))
            .child(self.model_field(cx));
        if self.key_saved && !self.replace {
            form = form.child(
                div()
                    .py(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().text_size(px(13.)).child("API Key · 已保存"))
                    .child(
                        crate::dialogs::button(
                            "ai-key-replace",
                            "替换",
                            crate::dialogs::Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(|s, _, _, cx| s.replace_key(cx))),
                    )
                    .child(
                        crate::dialogs::button(
                            "ai-key-remove",
                            "移除…",
                            crate::dialogs::Tone::Danger,
                            !self.busy,
                        )
                        .on_click(cx.listener(|s, _, w, cx| s.confirm_remove_key(w, cx))),
                    ),
            );
        } else {
            form = form.child(div().py(px(12.)).child(crate::dialogs::field("API Key", &p, self.key.clone())));
        }
        let levels = ReasoningLevel::options(&self.values(cx).provider).to_vec();
        let items = levels.iter().map(|level| segment(level.label(), self.reasoning == *level, self.busy)).collect();
        let this = cx.weak_entity();
        let reasoning = crate::ui::segmented("ai-reasoning", items, move |index, _, cx| {
            this.update(cx, |s, cx| { if !s.busy { s.form_changed(); s.reasoning = levels[index]; cx.notify(); } }).ok();
        }, cx).max_w_full().flex_wrap();
        form = form.child(settings_row("思考等级", "等级越高，回答越慢、越耗 token", reasoning, cx));
        let pending_key = !self.key.read(cx).expose().is_empty();
        let mut draft = self.values(cx);
        // History and memory have independent, immediate controls.
        draft.save_conversations = self.saved_model.save_conversations;
        draft.auto_memory = self.saved_model.auto_memory;
        let unsaved = pending_key || draft != self.saved_model;
        form = form.child(
            div()
                .py(px(12.))
                .flex().items_center()
                .child(div().min_w_0().flex_1().text_size(px(12.)).text_color(p.tx2)
                    .when(pending_key, |d| d.child("请先保存新密钥，再测试连接"))
                    .children(self.form_result.as_ref().map(|text| {
                        let model = self.model.read(cx).value();
                        let detail = format!("{} · {}", self.provider.label(), model);
                        div().min_w_0().child(crate::ui::ellipsis("ai-feedback-model", detail))
                            .child(div().text_color(match result_notice(text) {
                                crate::dialogs::Notice::Error => p.err,
                                crate::dialogs::Notice::Info => p.ok,
                                _ => p.warn,
                            }).whitespace_normal().child(text.clone()))
                    })))
                .justify_end()
                .gap(px(8.))
                .child(
                    crate::dialogs::button(
                        "ai-test",
                        if self.busy {
                            "处理中…"
                        } else {
                            "测试连接"
                        },
                        crate::dialogs::Tone::Plain,
                        !self.busy && !pending_key,
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.test(w, cx))),
                )
                .child(
                    crate::dialogs::button(
                        "ai-save",
                        "保存模型设置",
                        crate::dialogs::Tone::Primary,
                        !self.busy,
                    )
                    .on_click(cx.listener(|s, _, w, cx| s.save(w, cx))),
                ),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(self.search_card == Group::All, |d| d.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().flex().items_center().justify_between().child(section_title("模型与接口", &p))
                        .when(unsaved, |d| d.child(div().text_size(px(12.)).text_color(p.warn).child("有未保存的更改"))))
                    .child(form),
            ).child(self.limit_fields(cx)))
            .when(matches!(self.search_card, Group::All | Group::Completion), |d| d.child(self.inline_card(cx)))
            .when(matches!(self.search_card, Group::All | Group::Web), |d| d.child(self.web_card(cx)))
            .when(matches!(self.search_card, Group::All | Group::Conversation), |d| d.child(
                div()
                    .flex_none()
                    .mt(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_title("对话记录", &p))
                    .child(
                        settings_card(cx)
                            .child(settings_row(
                                "保存对话",
                                "在本地保留历史对话与摘要记录",
                                crate::ui::Toggle::new("ai-save-history")
                                    .checked(self.save)
                                    .color(p.ok)
                                    .on_click(cx.listener(|s, v: &bool, _, cx| {
                                        if s.db
                                            .borrow_mut()
                                            .set_setting(
                                                shellmate_store::ai::SAVE_CONVERSATIONS,
                                                if *v { "1" } else { "0" },
                                            )
                                            .is_ok()
                                        {
                                            s.save = *v;
                                            s.notify_configuration(cx);
                                        }
                                        cx.notify();
                                    })),
                                cx,
                            ))
                            .child(settings_row(
                                "清除全部对话",
                                "删除本机保存的所有 AI 对话记录，无法撤销",
                                crate::dialogs::button(
                                    "ai-clear-all",
                                    "清除全部对话",
                                    crate::dialogs::Tone::Danger,
                                    true,
                                )
                                .on_click(cx.listener(|s, _, w, cx| s.clear_all(w, cx))),
                                cx,
                            )),
                    ),
            ))
            .when(matches!(self.search_card, Group::All | Group::Memory), |d| d.child(self.memory_card(cx)))
            .children(
                self.result
                    .clone()
                    .map(|text| crate::dialogs::notice(result_notice(&text), text, &p)),
            )
    }
}

fn segment(label: impl Into<SharedString>, active: bool, busy: bool) -> crate::ui::SegmentItem {
    let item = crate::ui::SegmentItem::new(label, active);
    if busy { item.disabled("正在处理，请稍候") } else { item }
}
fn section_title(title: &'static str, p: &crate::theme::Palette) -> Div {
    div()
        .flex_none()
        .px(px(2.))
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::BOLD)
        .text_color(p.tx)
        .child(title)
}
fn result_notice(text: &str) -> crate::dialogs::Notice {
    if text.contains("成功")
        || text.contains("已保存")
        || text.contains("已清除")
        || text.contains("已移除")
    {
        crate::dialogs::Notice::Info
    } else if text.contains("失败") || text.contains("无效") || text.contains("错误") {
        crate::dialogs::Notice::Error
    } else {
        crate::dialogs::Notice::Warn
    }
}
fn settings_card(cx: &App) -> Div {
    div().flex_none().px(px(18.)).py(px(4.)).rounded(px(18.)).bg(cx.palette().card).flex().flex_col()
}
/// Same label/description typography as the other settings pages. Each complete
/// control moves below its label if the row cannot fit both at the current width.
fn settings_row(label: &'static str, hint: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    let p = cx.palette();
    div().min_h(px(56.)).flex_none().py(px(12.)).flex().flex_wrap().items_center().gap(px(12.))
        .child(div().flex_1().min_w(px(180.)).max_w_full().whitespace_normal()
            .text_size(px(13.5)).line_height(px(16.)).font_weight(FontWeight::SEMIBOLD).child(label)
            .child(div().mt(px(4.)).text_size(px(12.)).line_height(px(18.)).font_weight(FontWeight::NORMAL).text_color(p.tx2).child(hint.into())))
        .child(div().flex_none().min_w_0().max_w_full().child(control))
}
