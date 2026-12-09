//! Draft SearXNG settings and a cancellable JSON API connection test.
use super::*;
use crate::ai::web::searxng::{self as sx, Auth, Config};
use crate::security::password::PasswordEvent;

pub(super) struct Fields {
    base: Entity<InputState>,
    username: Entity<InputState>,
    header_name: Entity<InputState>,
    language: Entity<InputState>,
    categories: Entity<InputState>,
    timeout: Entity<InputState>,
    safesearch: u8,
    advanced: bool,
    secret: Entity<PasswordInput>,
    auth: Auth,
    fallback: bool,
    saved: bool,
    replace: bool,
    generation: u64,
    key_generation: u64,
    testing: bool,
    abort: Option<tokio::task::AbortHandle>,
    notice: Option<(bool, String)>,
}
impl Fields {
    pub fn new(db: &SharedStore, w: &mut Window, cx: &mut App) -> Self {
        let loaded = Config::load(db);
        let notice = loaded.as_ref().err().map(|e| (false, e.clone()));
        let config = loaded.unwrap_or_default();
        Self {
            base: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(config.base_url)
                    .placeholder("http://127.0.0.1:8080")
            }),
            username: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(config.username)
                    .placeholder("实例用户名")
            }),
            header_name: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(config.header_name)
                    .placeholder("X-API-Key")
            }),
            language: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(config.language)
                    .placeholder("all / zh-CN / en-US")
            }),
            categories: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(config.categories)
                    .placeholder("general,news,it")
            }),
            timeout: cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(config.timeout_secs.to_string())
                    .placeholder("1–120")
            }),
            safesearch: config.safesearch,
            advanced: false,
            secret: cx.new(|cx| PasswordInput::new("实例访问凭据", Surface::Card, w, cx)),
            auth: config.auth,
            fallback: config.fallback,
            saved: false,
            replace: false,
            generation: 0,
            key_generation: 0,
            testing: false,
            abort: None,
            notice,
        }
    }
    pub fn subscriptions(&self, w: &mut Window, cx: &mut Context<AiSettings>) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        for input in [&self.base, &self.username, &self.header_name] {
            subscriptions.push(cx.subscribe_in(
                input,
                w,
                |s: &mut AiSettings, _, event: &gpui::component::input::InputEvent, _, cx| {
                    if matches!(event, gpui::component::input::InputEvent::Change) {
                        s.sear_changed(cx);
                    }
                },
            ));
        }
        for input in [&self.language, &self.categories, &self.timeout] {
            subscriptions.push(cx.subscribe_in(
                input,
                w,
                |s: &mut AiSettings, _, event: &gpui::component::input::InputEvent, _, cx| {
                    if matches!(event, gpui::component::input::InputEvent::Change) {
                        s.cancel_sear_test(cx);
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe(
            &self.secret,
            |s: &mut AiSettings, _, event: &PasswordEvent, cx| {
                if matches!(event, PasswordEvent::Changed) {
                    s.cancel_sear_test(cx);
                }
            },
        ));
        subscriptions
    }
    fn values(&self, cx: &App) -> Config {
        Config {
            base_url: self.base.read(cx).value().trim().into(),
            username: self.username.read(cx).value().trim().into(),
            auth: self.auth,
            fallback: self.fallback,
            header_name: self.header_name.read(cx).value().trim().into(),
            language: self.language.read(cx).value().trim().into(),
            categories: self.categories.read(cx).value().trim().into(),
            timeout_secs: self.timeout.read(cx).value().trim().parse().unwrap_or(0),
            safesearch: self.safesearch,
        }
    }
    fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.testing = false;
        self.notice = None;
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
    }
    fn accepts(&self, generation: u64) -> bool {
        self.testing && self.generation == generation
    }
}
impl Drop for Fields {
    fn drop(&mut self) {
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
    }
}
impl AiSettings {
    #[cfg(debug_assertions)]
    pub(crate) fn fixture_searxng(&mut self, scene: &str, _w: &mut Window, cx: &mut Context<Self>) {
        self.db
            .borrow_mut()
            .set_setting(crate::ai::web::ENABLED, "1")
            .unwrap();
        if scene == "set-ai-searxng-error" {
            self.web.searxng.notice = Some((false, sx::Error::Forbidden.to_string()));
        }
        cx.notify();
    }

    pub(super) fn cancel_sear_test(&mut self, cx: &mut Context<Self>) {
        self.web.searxng.cancel();
        cx.notify();
    }
    fn sear_changed(&mut self, cx: &mut Context<Self>) {
        self.cancel_sear_test(cx);
        self.web.searxng.secret.update(cx, |input, cx| {
            input.take(cx);
        });
        self.web.searxng.saved = false;
        self.web.searxng.replace = false;
        self.refresh_sear_key(cx);
    }
    pub(super) fn refresh_sear_key(&mut self, cx: &mut Context<Self>) {
        self.web.searxng.key_generation = self.web.searxng.key_generation.wrapping_add(1);
        let Ok(Some(account)) = self.web.searxng.values(cx).account() else {
            self.web.searxng.saved = false;
            return;
        };
        if self.fixture {
            self.web.searxng.saved = false;
            return;
        }
        let expected = account.clone();
        let generation = self.web.searxng.key_generation;
        let credentials = self.credentials.clone();
        let task = cx.background_executor().spawn(async move {
            credentials
                .keys()
                .map(|keys| keys.iter().any(|k| k.account() == account))
        });
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            this.update(cx, |s, cx| {
                if s.web.searxng.key_generation == generation
                    && s.web.searxng.values(cx).account().ok().flatten().as_deref()
                        == Some(&expected)
                {
                    if let Ok(saved) = saved {
                        s.web.searxng.saved = saved;
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
    fn save_sear(&mut self, remove: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.cancel_sear_test(cx);
        let config = self.web.searxng.values(cx);
        let account = match config.account() {
            Ok(account) => account,
            Err(error) => {
                self.web.searxng.notice = Some((false, error.to_string()));
                cx.notify();
                return;
            }
        };
        let typed = shellmate_core::Secret::new(self.web.searxng.secret.read(cx).expose());
        if !remove
            && !typed.is_empty()
            && let Err(error) = config.authorization(Some(typed.expose()))
        {
            self.web.searxng.notice = Some((false, error.to_string()));
            cx.notify();
            return;
        }
        if !remove && account.is_some() && typed.is_empty() && !self.web.searxng.saved {
            self.web.searxng.notice = Some((false, sx::Error::Credential.to_string()));
            cx.notify();
            return;
        }
        if !remove && (account.is_none() || typed.is_empty()) {
            let result = config.save(&self.db);
            self.web.searxng.notice = Some(match result {
                Ok(()) => (true, "SearXNG 配置已保存".into()),
                Err(e) => (false, e),
            });
            self.notify_configuration(cx);
            cx.notify();
            return;
        }
        let Some(account) = account else {
            return;
        };
        self.busy = true;
        let generation = self.web.searxng.generation;
        let this = cx.weak_entity();
        let credentials = self.credentials.clone();
        let db = self.db.clone();
        crate::security::ensure_unlocked(
            credentials.clone(),
            if remove {
                "移除 SearXNG 访问凭据"
            } else {
                "保存 SearXNG 访问凭据"
            },
            w,
            cx,
            move |ok, _, cx| {
                if !ok {
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                let job = cx.background_executor().spawn(async move {
                    let key = SecretKey::Account(account);
                    if remove {
                        credentials.delete(&key)
                    } else {
                        credentials.set(&key, &typed)
                    }
                    .map_err(|_| "实例访问凭据保存失败".to_owned())?;
                    if !remove {
                        config.save(&db)?;
                    }
                    Ok::<(), String>(())
                });
                cx.spawn(async move |cx| {
                    let result = job.await;
                    this.update(cx, |s, cx| {
                        s.busy = false;
                        if s.web.searxng.generation == generation {
                            if result.is_ok() {
                                s.web.searxng.secret.update(cx, |i, cx| {
                                    i.take(cx);
                                });
                                s.web.searxng.replace = false;
                            }
                            s.web.searxng.notice = Some(match result {
                                Ok(()) => (
                                    true,
                                    if remove {
                                        "实例访问凭据已移除"
                                    } else {
                                        "SearXNG 配置与凭据已保存"
                                    }
                                    .into(),
                                ),
                                Err(e) => (false, e),
                            });
                        }
                        s.refresh_sear_key(cx);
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
    fn test_sear(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.web.searxng.testing {
            return;
        }
        self.cancel_sear_test(cx);
        let config = self.web.searxng.values(cx);
        let account = match config.account() {
            Ok(account) => account,
            Err(e) => {
                self.web.searxng.notice = Some((false, e.to_string()));
                cx.notify();
                return;
            }
        };
        if self.fixture {
            self.web.searxng.notice = Some((true, "连接成功 · 演示响应（未连接网络）".into()));
            cx.notify();
            return;
        }
        self.web.searxng.testing = true;
        let generation = self.web.searxng.generation;
        let typed = shellmate_core::Secret::new(self.web.searxng.secret.read(cx).expose());
        if account.is_none() || !typed.is_empty() {
            self.start_sear_test(
                generation,
                config,
                (!typed.is_empty()).then_some(typed),
                w,
                cx,
            );
        } else if let Some(account) = account {
            let this = cx.weak_entity();
            let credentials = self.credentials.clone();
            crate::security::ensure_unlocked(
                credentials.clone(),
                "读取 SearXNG 访问凭据",
                w,
                cx,
                move |ok, w, cx| {
                    if !ok {
                        this.update(cx, |s, cx| {
                            if s.web.searxng.accepts(generation) {
                                s.cancel_sear_test(cx);
                            }
                        })
                        .ok();
                        return;
                    }
                    if !this
                        .read_with(cx, |s, _| s.web.searxng.accepts(generation))
                        .unwrap_or(false)
                    {
                        return;
                    }
                    let job = cx.background_executor().spawn(async move {
                        credentials
                            .get(&SecretKey::Account(account))
                            .map_err(|_| "无法读取实例访问凭据，请检查凭据存储".to_owned())
                    });
                    w.spawn(cx, async move |cx| {
                        let result = job.await;
                        this.update_in(cx, |s, w, cx| {
                            if !s.web.searxng.accepts(generation) {
                                return;
                            }
                            match result {
                                Ok(key) => s.start_sear_test(generation, config, key, w, cx),
                                Err(e) => s.finish_sear_test(generation, Err(e), cx),
                            }
                        })
                        .ok();
                    })
                    .detach();
                },
            );
        }
        cx.notify();
    }
    fn start_sear_test(
        &mut self,
        generation: u64,
        config: Config,
        key: Option<shellmate_core::Secret>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = crate::runtime::get(cx) else {
            self.finish_sear_test(generation, Err("网络服务尚未就绪".into()), cx);
            return;
        };
        let join = runtime.spawn(sx::test(config, key));
        self.web.searxng.abort = Some(join.abort_handle());
        cx.spawn_in(w, async move |this, cx| {
            let result = join.await.unwrap_or_else(|_| Err("连接测试已停止".into()));
            this.update(cx, |s, cx| s.finish_sear_test(generation, result, cx))
                .ok();
        })
        .detach();
    }
    fn finish_sear_test(
        &mut self,
        generation: u64,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.web.searxng.accepts(generation) {
            return;
        }
        self.web.searxng.testing = false;
        self.web.searxng.abort = None;
        self.web.searxng.notice = Some(match result {
            Ok(s) => (true, s),
            Err(e) => (false, e),
        });
        cx.notify();
    }
    pub(super) fn searxng_controls(&self, cx: &mut Context<Self>) -> Div {
        let p = cx.palette().clone();
        let fields = &self.web.searxng;
        let this = cx.weak_entity();
        let auth = crate::ui::segmented(
            "searxng-auth",
            [Auth::None, Auth::Bearer, Auth::Basic, Auth::Header]
                .into_iter()
                .zip(["无需鉴权", "Bearer Token", "用户名与密码", "自定义请求头"])
                .map(|(a, label)| segment(label, fields.auth == a, self.busy))
                .collect(),
            move |index, _, cx| {
                this.update(cx, |s, cx| {
                    if s.busy {
                        return;
                    }
                    s.web.searxng.auth =
                        [Auth::None, Auth::Bearer, Auth::Basic, Auth::Header][index];
                    s.sear_changed(cx);
                })
                .ok();
            },
            cx,
        );
        let mut card = div()
            .flex()
            .flex_col()
            .child(div().py(px(10.)).child(crate::dialogs::field(
                "SearXNG 实例地址",
                &p,
                field_input(&fields.base, Surface::Card, true),
            )))
            .child(
                div()
                    .pb(px(8.))
                    .text_size(px(12.))
                    .text_color(p.tx2)
                    .whitespace_normal()
                    .child("由运行 Shellmate 的电脑连接；127.0.0.1 指本机。实例需启用 JSON 搜索。"),
            )
            .child(settings_row(
                "实例鉴权",
                "按实例或反向代理的设置选择",
                auth.flex_wrap(),
                cx,
            ));
        if fields.auth == Auth::Header {
            card = card.child(div().py(px(10.)).child(crate::dialogs::field(
                "鉴权请求头名称",
                &p,
                field_input(&fields.header_name, Surface::Card, false),
            )));
        }
        if fields.auth == Auth::Basic {
            card = card.child(div().py(px(10.)).child(crate::dialogs::field(
                "用户名",
                &p,
                field_input(&fields.username, Surface::Card, false),
            )));
        }
        if fields.auth != Auth::None {
            if fields.saved && !fields.replace {
                card = card.child(settings_row(
                    "访问凭据",
                    "当前实例的凭据已保存",
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            crate::dialogs::button(
                                "sear-secret-replace",
                                "替换",
                                crate::dialogs::Tone::Plain,
                                !self.busy,
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.web.searxng.replace = true;
                                cx.notify();
                            })),
                        )
                        .child(
                            crate::dialogs::button(
                                "sear-secret-remove",
                                "移除",
                                crate::dialogs::Tone::Danger,
                                !self.busy,
                            )
                            .on_click(cx.listener(|s, _, w, cx| s.save_sear(true, w, cx))),
                        ),
                    cx,
                ));
            } else {
                card = card.child(div().py(px(10.)).child(crate::dialogs::field(
                    if fields.auth == Auth::Basic {
                        "实例密码"
                    } else if fields.auth == Auth::Header {
                        "鉴权请求头值"
                    } else {
                        "实例 Token"
                    },
                    &p,
                    fields.secret.clone(),
                )));
            }
        }
        card = card.child(
            div().flex().justify_end().py(px(8.)).child(
                crate::dialogs::button(
                    "sear-advanced",
                    if fields.advanced {
                        "收起高级选项"
                    } else {
                        "高级选项"
                    },
                    crate::dialogs::Tone::Plain,
                    !self.busy,
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.web.searxng.advanced = !s.web.searxng.advanced;
                    cx.notify();
                })),
            ),
        );
        if fields.advanced {
            let owner = cx.weak_entity();
            let safe = crate::ui::segmented(
                "sear-safe",
                ["关闭", "适中", "严格"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, label)| segment(label, fields.safesearch == i as u8, self.busy))
                    .collect(),
                move |i, _, cx| {
                    let _ = owner.update(cx, |s, cx| {
                        if !s.busy {
                            s.web.searxng.safesearch = i as u8;
                            s.cancel_sear_test(cx);
                        }
                    });
                },
                cx,
            );
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .py(px(10.))
                    .child(crate::dialogs::field(
                        "语言",
                        &p,
                        field_input(&fields.language, Surface::Card, false),
                    ))
                    .child(settings_row(
                        "安全搜索",
                        "按实例支持的搜索引擎生效",
                        safe,
                        cx,
                    ))
                    .child(crate::dialogs::field(
                        "搜索类别",
                        &p,
                        field_input(&fields.categories, Surface::Card, false),
                    ))
                    .child(crate::dialogs::field(
                        "请求超时（秒）",
                        &p,
                        field_input(&fields.timeout, Surface::Card, false),
                    )),
            );
        }
        card = card.child(settings_row(
            "DuckDuckGo 备用搜索",
            "开启后，实例超时、限流或服务故障时切换；随配置保存",
            crate::ui::Toggle::new("searxng-fallback")
                .checked(fields.fallback)
                .color(p.ok)
                .on_click(cx.listener(|s, on: &bool, _, cx| {
                    if s.busy {
                        return;
                    }
                    s.web.searxng.fallback = *on;
                    s.cancel_sear_test(cx);
                })),
            cx,
        ));
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(8.))
            .py(px(10.));
        if fields.testing {
            buttons = buttons
                .child(div().text_size(px(12.)).text_color(p.tx3).child("测试中…"))
                .child(
                    crate::dialogs::button(
                        "sear-test-cancel",
                        "取消",
                        crate::dialogs::Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(|s, _, _, cx| s.cancel_sear_test(cx))),
                );
        } else {
            buttons = buttons.child(
                crate::dialogs::button(
                    "sear-test",
                    "测试连接",
                    crate::dialogs::Tone::Plain,
                    !self.busy,
                )
                .on_click(cx.listener(|s, _, w, cx| s.test_sear(w, cx))),
            );
        }
        buttons = buttons.child(
            crate::dialogs::button(
                "sear-save",
                "保存搜索配置",
                crate::dialogs::Tone::Primary,
                !self.busy,
            )
            .on_click(cx.listener(|s, _, w, cx| s.save_sear(false, w, cx))),
        );
        card.child(buttons)
            .children(fields.notice.clone().map(|(ok, text)| {
                div()
                    .pb(px(8.))
                    .text_size(px(12.))
                    .text_color(if ok { p.ok } else { p.warn })
                    .child(text)
            }))
    }
}
