//! Shared network-proxy editor for application defaults and host overrides.
use crate::{
    dialogs::{Tone, button},
    theme::ActivePalette,
    ui::{Surface, field_input},
};
use gpui::component::input::{InputEvent, InputState};
use gpui::{App, Context, Entity, EventEmitter, Subscription, Window, div, prelude::*, px};
use shellmate_core::{ProxyConfig, ProxyEndpoint, ProxyKind};

pub enum ProxyEvent {
    Changed,
    Submit,
}
pub struct ProxyEditor {
    mode: u8,
    kind: ProxyKind,
    host: Entity<InputState>,
    port: Entity<InputState>,
    command: Entity<InputState>,
    db: Option<shellmate_store::SharedStore>,
    error: Option<String>,
    saved: bool,
    baseline: Option<ProxyConfig>,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<ProxyEvent> for ProxyEditor {}
impl ProxyEditor {
    pub fn new(
        config: ProxyConfig,
        db: Option<shellmate_store::SharedStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let baseline = db.is_some().then(|| config.clone());
        let (mode, endpoint, command_text) = match config {
            ProxyConfig::Inherit => (0, None, String::new()),
            ProxyConfig::Direct => (1, None, String::new()),
            ProxyConfig::System => (2, None, String::new()),
            ProxyConfig::Custom { endpoint } => (3, Some(endpoint), String::new()),
            ProxyConfig::Command { command } => (4, None, command),
        };
        let host = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("127.0.0.1 或代理域名")
                .default_value(
                    endpoint
                        .as_ref()
                        .map(|e| e.host.clone())
                        .unwrap_or_default(),
                )
        });
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("端口")
                .default_value(
                    endpoint
                        .as_ref()
                        .map(|e| e.port.to_string())
                        .unwrap_or_default(),
                )
        });
        let command = cx.new(|cx| InputState::new(window, cx)
            .default_value(command_text)
            .placeholder("cloudflared access ssh --hostname %h"));
        let subscriptions = [&host, &port, &command]
            .into_iter()
            .map(|input| {
                cx.subscribe(
                    input,
                    |s: &mut Self, _, event: &InputEvent, cx| match event {
                        InputEvent::Change => s.changed(cx),
                        InputEvent::PressEnter { .. } => {
                            if s.db.is_some() {
                                s.save(cx);
                            } else {
                                cx.emit(ProxyEvent::Submit);
                            }
                        }
                        _ => {}
                    },
                )
            })
            .collect();
        Self {
            mode,
            kind: endpoint.map_or(ProxyKind::Socks5, |e| e.kind),
            host,
            port,
            command,
            db,
            error: None,
            saved: false,
            baseline,
            _subscriptions: subscriptions,
        }
    }
    pub fn global(
        db: shellmate_store::SharedStore,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let loaded = db.borrow().ssh_proxy();
        let error = loaded.as_ref().err().map(ToString::to_string);
        let mut editor = Self::new(loaded.unwrap_or(ProxyConfig::Direct), Some(db), window, cx);
        editor.error = error;
        editor
    }
    pub fn inputs(&self) -> Vec<Entity<InputState>> {
        vec![self.host.clone(), self.port.clone(), self.command.clone()]
    }
    pub fn value(&self, cx: &App) -> ProxyConfig {
        match self.mode {
            0 => ProxyConfig::Inherit,
            1 => ProxyConfig::Direct,
            2 => ProxyConfig::System,
            4 => ProxyConfig::Command { command: self.command.read(cx).value().trim().to_string() },
            _ => ProxyConfig::Custom {
                endpoint: ProxyEndpoint {
                    kind: self.kind,
                    host: self
                        .host
                        .read(cx)
                        .value()
                        .trim()
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .to_string(),
                    port: self.port.read(cx).value().trim().parse().unwrap_or(0),
                },
            },
        }
    }
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.saved = false;
        cx.emit(ProxyEvent::Changed);
        cx.notify();
    }
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(db) = &self.db else {
            return;
        };
        let result = db.borrow_mut().set_ssh_proxy(&self.value(cx));
        self.saved = result.is_ok();
        if self.saved { self.baseline = Some(self.value(cx)); }
        self.error = result.err().map(|e| e.to_string());
        cx.notify();
    }
}
impl Render for ProxyEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let labels = ["跟随应用设置", "直接连接", "使用系统代理", "指定代理", "ProxyCommand"];
        let owner = cx.weak_entity();
        let global = self.db.is_some();
        let mode = self.mode;
        let picker = crate::ui::select("proxy-mode", labels[mode as usize], false, move |mut menu, _, _| {
                for (index, label) in labels
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| !global || *i != 0)
                {
                    let owner = owner.clone();
                    menu = menu.item(crate::ui::menu::option(label).checked(index == mode as usize).on_click(move |_, _, cx| {
                        owner
                            .update(cx, |s, cx| {
                                s.mode = index as u8;
                                s.changed(cx);
                            })
                            .ok();
                    }));
                }
                menu
            });
        let owner = cx.weak_entity();
        let selected = self.kind;
        let kind = crate::ui::select("proxy-kind", selected.label(), false,
            move |mut menu, _, _| {
                for kind in [ProxyKind::Socks5, ProxyKind::HttpConnect] {
                    let owner = owner.clone();
                    menu = menu.item(crate::ui::menu::option(kind.label()).checked(kind == selected).on_click(move |_, _, cx| {
                        owner
                            .update(cx, |s, cx| {
                                s.kind = kind;
                                s.changed(cx);
                            })
                            .ok();
                    }));
                }
                menu
            },
        );
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(if global {
                                "默认 SSH 代理"
                            } else {
                                "网络代理"
                            }),
                    )
                    .child(picker),
            )
            .when(self.mode == 3, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .items_center()
                        .child(kind)
                        .child(div().flex_1().min_w_0().child(field_input(
                            &self.host,
                            Surface::Card,
                            false,
                        )))
                        .child(div().w(px(88.)).child(field_input(
                            &self.port,
                            Surface::Card,
                            false,
                        ))),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.tx2)
                        .child("地址与端口分开填写；支持本机代理软件的 SOCKS5／HTTP 端口。"),
                )
            })
            .when(self.mode == 2, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(p.tx2)
                        .child("遵循代理环境变量和绕过列表。macOS 和 Windows 支持系统手动代理、PAC 脚本和自动发现（WPAD）。"),
                )
            })
            .when(self.mode == 4, |d| {
                d.child(field_input(&self.command, Surface::Card, true))
                    .child(div().text_size(px(12.)).text_color(p.tx2)
                        .child("在本机运行命令，通过标准输入和输出连接 SSH。可使用 %h、%p、%r、%n 和 %%。"))
            })
            .when(!global, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(p.tx2)
                        .child("应用于本次连接的第一站；配置跳板机时，先通过代理连接跳板机。"),
                )
            })
            .when(global, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.tx2)
                                .child(if self.baseline.as_ref().is_some_and(|saved| saved != &self.value(cx)) {
                                    "有未保存的更改 · 保存后用于下一次连接"
                                } else { "保存后用于下一次连接，已连接的终端不受影响。" }),
                        )
                        .child(
                            button(
                                "save-proxy",
                                if self.saved { "代理已保存" } else { "保存代理" },
                                Tone::Primary,
                                !self.saved,
                            )
                            .on_click(cx.listener(|s, _, _, cx| s.save(cx))),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(crate::dialogs::notice(crate::dialogs::Notice::Error, error, &p))
            })
    }
}
