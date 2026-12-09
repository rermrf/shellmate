#[path = "settings_searxng.rs"]
mod searxng;
use super::*;
use crate::ai::web;
pub(super) struct Fields {
    #[cfg(debug_assertions)]
    fixture_top: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
    searxng: searxng::Fields,
    provider: String,
    key: Entity<PasswordInput>,
    saved: bool,
    pub(super) replace: bool,
}
impl Fields {
    pub fn new(db: &SharedStore, w: &mut Window, cx: &mut App) -> Self {
        // Drop the store guard before loading the SearXNG fields below.
        let provider = db
            .borrow()
            .setting(web::searxng::PROVIDER)
            .ok()
            .flatten()
            .unwrap_or_else(|| "tavily".into());
        Self {
            #[cfg(debug_assertions)]
            fixture_top: Default::default(),
            provider,
            searxng: searxng::Fields::new(db, w, cx),
            key: cx.new(|cx| PasswordInput::new("Tavily API Key", Surface::Card, w, cx)),
            saved: false,
            replace: false,
        }
    }
}
impl Fields {
    pub fn subscriptions(&self, w: &mut Window, cx: &mut Context<AiSettings>) -> Vec<Subscription> {
        self.searxng.subscriptions(w, cx)
    }
}
impl AiSettings {
    #[cfg(debug_assertions)]
    pub(crate) fn fixture_web_top(&self) -> std::rc::Rc<std::cell::Cell<Option<Pixels>>> {
        self.web.fixture_top.clone()
    }

    pub(super) fn refresh_web_key(&mut self, cx: &mut Context<Self>) {
        self.refresh_sear_key(cx);
        if self.fixture {
            self.web.saved = true;
            return;
        }
        let credentials = self.credentials.clone();
        let job = cx.background_executor().spawn(async move {
            credentials
                .keys()
                .map(|keys| keys.iter().any(|k| k.account() == web::KEY))
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            this.update(cx, |s, cx| {
                if let Ok(saved) = result {
                    s.web.saved = saved;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    fn save_web_key(&mut self, remove: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let key = self.web.key.update(cx, |i, cx| i.take(cx));
        if !remove && key.trim().is_empty() {
            self.result = Some("请输入 Tavily API Key".into());
            cx.notify();
            return;
        }
        self.busy = true;
        let credentials = self.credentials.clone();
        let this = cx.entity().downgrade();
        crate::security::ensure_unlocked(
            credentials.clone(),
            if remove {
                "移除搜索 API Key"
            } else {
                "保存搜索 API Key"
            },
            w,
            cx,
            move |ok, _, cx| {
                if !ok {
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        s.result = Some("搜索密钥操作已取消".into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                let job = cx.background_executor().spawn(async move {
                    let account = SecretKey::Account(web::KEY.into());
                    if remove {
                        credentials.delete(&account)
                    } else {
                        credentials.set(&account, &shellmate_core::Secret::new(key.trim()))
                    }
                });
                cx.spawn(async move |cx| {
                    let result = job.await;
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        s.web.replace = false;
                        s.result = Some(
                            if result.is_ok() {
                                if remove {
                                    "搜索 API Key 已移除"
                                } else {
                                    "搜索 API Key 已保存"
                                }
                            } else {
                                "搜索 API Key 操作失败"
                            }
                            .into(),
                        );
                        s.refresh_web_key(cx);
                        s.notify_configuration(cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            },
        );
        cx.notify();
    }
    pub(super) fn web_card(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette().clone();
        let enabled = self
            .db
            .borrow()
            .setting(web::ENABLED)
            .ok()
            .flatten()
            .as_deref()
            == Some("1");
        let fallback = self
            .db
            .borrow()
            .setting(web::FALLBACK)
            .ok()
            .flatten()
            .as_deref()
            != Some("0");
        let this = cx.weak_entity();
        let provider = crate::ui::segmented(
            "web-search-provider",
            ["tavily", "searxng", "duckduckgo"]
                .into_iter()
                .zip(["Tavily", "SearXNG", "DuckDuckGo"])
                .map(|(id, label)| segment(label, self.web.provider == id, self.busy))
                .collect(),
            move |index, _, cx| {
                this.update(cx, |s, cx| {
                    if s.busy {
                        return;
                    }
                    let provider = ["tavily", "searxng", "duckduckgo"][index];
                    let saved =
                        s.db.borrow_mut()
                            .set_setting(web::searxng::PROVIDER, provider);
                    if saved.is_err() {
                        s.result = Some("搜索服务设置保存失败".into());
                    } else {
                        s.web.provider = provider.into();
                        s.cancel_sear_test(cx);
                        s.notify_configuration(cx);
                    }
                    cx.notify();
                })
                .ok();
            },
            cx,
        );
        let mut card = settings_card(cx)
            .child(settings_row(
                "网页搜索与读取",
                "主代理和子代理可查询公开资料，读取网页正文",
                crate::ui::Toggle::new("ai-web-enabled")
                    .checked(enabled)
                    .color(p.ok)
                    .on_click(cx.listener(|s, on: &bool, _, cx| {
                        if s.db
                            .borrow_mut()
                            .set_setting(web::ENABLED, if *on { "1" } else { "0" })
                            .is_err()
                        {
                            s.result = Some("网页设置保存失败".into());
                        }
                        s.notify_configuration(cx);
                        cx.notify();
                    })),
                cx,
            ))
            .child(settings_row(
                "搜索服务",
                "只发送必要查询词；网页正文由本机直接读取",
                provider.flex_wrap(),
                cx,
            ));
        if self.web.provider == "searxng" {
            card = card.child(self.searxng_controls(cx));
        } else if self.web.provider == "duckduckgo" {
            card = card.child(div().py(px(10.)).text_size(px(12.)).text_color(p.tx2).child("无需 API Key，直接使用 DuckDuckGo；遇到验证码或访问限制时会显示原因。"));
        } else {
            if self.web.saved && !self.web.replace {
                card = card.child(
                    div()
                        .py(px(10.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(13.))
                                .child("Tavily API Key · 已保存"),
                        )
                        .child(
                            crate::dialogs::button(
                                "web-key-replace",
                                "替换",
                                crate::dialogs::Tone::Plain,
                                true,
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.web.replace = true;
                                cx.notify();
                            })),
                        )
                        .child(
                            crate::dialogs::button(
                                "web-key-remove",
                                "移除",
                                crate::dialogs::Tone::Danger,
                                true,
                            )
                            .on_click(cx.listener(|s, _, w, cx| s.save_web_key(true, w, cx))),
                        ),
                );
            } else {
                card = card
                    .child(div().py(px(10.)).child(crate::dialogs::field(
                        "Tavily API Key",
                        &p,
                        self.web.key.clone(),
                    )))
                    .child(
                        div().flex().justify_end().child(
                            crate::dialogs::button(
                                "web-key-save",
                                "保存搜索密钥",
                                crate::dialogs::Tone::Plain,
                                !self.busy,
                            )
                            .on_click(cx.listener(|s, _, w, cx| s.save_web_key(false, w, cx))),
                        ),
                    );
            }
            card = card.child(settings_row("DuckDuckGo 备用搜索","Tavily 限流、额度受限或网络失败时使用；可能受验证码限制",crate::ui::Toggle::new("ai-web-fallback").checked(fallback).color(p.ok).on_click(cx.listener(|s,on:&bool,_,cx|{if s.db.borrow_mut().set_setting(web::FALLBACK,if *on{"1"}else{"0"}).is_err(){s.result=Some("备用搜索设置保存失败".into());}cx.notify();})),cx))
            .child(div().py(px(8.)).text_size(px(11.5)).text_color(p.tx3).child("使用 Tavily Basic Search。额度与计费由 Tavily 账户决定，Shellmate 不自动充值。"));
        }
        let section = div()
            .flex_none()
            .mt(px(4.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_title("网页搜索", &p))
            .child(card);
        #[cfg(debug_assertions)]
        let section = if self.fixture {
            let top = self.web.fixture_top.clone();
            section.on_children_prepainted(move |bounds, _, _| {
                top.set(bounds.first().map(|b| b.origin.y))
            })
        } else {
            section
        };
        section
    }
}
