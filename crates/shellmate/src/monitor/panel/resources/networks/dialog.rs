use crate::ui::Checkbox;
use super::*;
use crate::dialogs::{self, DialogBody, Notice, Tone};
use gpui::{App, Render};
use shellmate_monitor::docker::resources::NetworkCreate;

type CreateSubmit = Box<dyn Fn(NetworkCreate, &mut App) -> Result<(), String>>;
type ConnectSubmit = Box<dyn Fn(String, &mut App) -> Result<(), String>>;
struct CreateNetwork {
    name: Entity<InputState>,
    subnet: Entity<InputState>,
    gateway: Entity<InputState>,
    advanced: bool,
    internal: bool,
    ipv6: bool,
    error: Option<String>,
    submit: CreateSubmit,
    _subscriptions: Vec<Subscription>,
}
struct ConnectNetwork {
    query: Entity<InputState>,
    candidates: Vec<(String, String)>,
    selected: Option<String>,
    error: Option<String>,
    submit: ConnectSubmit,
    _subscription: Subscription,
}
fn connection_candidates(view: &DockerView, network: &Network) -> Vec<(String, String)> {
    view.containers
        .iter()
        .filter(|c| {
            !network_has_container(network, c)
                && c.resources.as_ref().is_some_and(|r| r.networks.is_some())
        })
        .map(|c| {
            (
                c.id.clone(),
                format!(
                    "{} · {}",
                    c.name,
                    if c.state.is_running() {
                        "运行中"
                    } else {
                        "已停止"
                    }
                ),
            )
        })
        .collect()
}
impl MonitorPanel {
    pub(in super::super) fn open_network_create(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok((generation, runtime)) = self.action_target() else {
            return;
        };
        let this = cx.entity().downgrade();
        let submit: CreateSubmit = Box::new(move |options, cx| {
            options.validate()?;
            this.update(cx, |this, cx| {
                this.start_resource_action(generation, &runtime, Action::CreateNetwork(options), cx)
            })
            .map_err(|_| "监控页面已关闭".to_string())?
        });
        CreateNetwork::open(submit, window, cx);
    }
    pub(super) fn open_network_connect(
        &self,
        network: &Network,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok((generation, runtime)) = self.action_target() else {
            return;
        };
        let Some(view) = &self.data.docker else {
            return;
        };
        let candidates = connection_candidates(view, network);
        let network_id = network.id.clone();
        let this = cx.entity().downgrade();
        let submit: ConnectSubmit = Box::new(move |container, cx| {
            this.update(cx, |this, cx| {
                this.start_resource_action(
                    generation,
                    &runtime,
                    Action::ConnectNetwork {
                        network: network_id.clone(),
                        container,
                    },
                    cx,
                )
            })
            .map_err(|_| "监控页面已关闭".to_string())?
        });
        ConnectNetwork::open(&network.name, candidates, submit, window, cx);
    }
    #[cfg(debug_assertions)]
    pub fn demo_network_dialog(&self, scene: &str, window: &mut Window, cx: &mut Context<Self>) {
        if scene == "mon-network-create" {
            CreateNetwork::open(Box::new(|options, _| options.validate()), window, cx);
        } else if scene == "mon-network-connect" {
            let candidates = self
                .data
                .docker
                .as_ref()
                .and_then(|view| {
                    view.resources
                        .networks
                        .items
                        .as_ref()?
                        .iter()
                        .find(|n| n.name == "app-network")
                        .map(|network| connection_candidates(view, network))
                })
                .unwrap_or_default();
            ConnectNetwork::open(
                "app-network",
                candidates,
                Box::new(|_, _| Ok(())),
                window,
                cx,
            );
        }
    }
}
impl ConnectNetwork {
    fn open(
        network_name: &str,
        candidates: Vec<(String, String)>,
        submit: ConnectSubmit,
        window: &mut Window,
        cx: &mut App,
    ) {
        let body = cx.new(|cx| {
            let query = cx.new(|cx| InputState::new(window, cx).placeholder("搜索容器名称或 ID"));
            let subscription = cx.subscribe_in(
                &query,
                window,
                |this: &mut ConnectNetwork, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        // A filtered-out selection must never remain the hidden submit target.
                        let query = this.query.read(cx).value().trim().to_lowercase();
                        if this.selected.as_ref().is_some_and(|selected| {
                            !this.candidates.iter().any(|(id, name)| {
                                id == selected
                                    && format!("{id} {name}").to_lowercase().contains(&query)
                            })
                        }) {
                            this.selected = None;
                        }
                        this.error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => {}
                },
            );
            ConnectNetwork {
                query,
                candidates,
                selected: None,
                error: None,
                submit,
                _subscription: subscription,
            }
        });
        dialogs::open(window, cx, format!("连接到 {network_name}"), 460., body);
    }
}
impl CreateNetwork {
    fn open(submit: CreateSubmit, window: &mut Window, cx: &mut App) {
        let body = cx.new(|cx| {
            let name = cx.new(|cx| InputState::new(window, cx).placeholder("app-network"));
            let subnet = cx
                .new(|cx| InputState::new(window, cx).placeholder("自动分配，例如 172.28.0.0/16"));
            let gateway =
                cx.new(|cx| InputState::new(window, cx).placeholder("自动分配，例如 172.28.0.1"));
            let subscriptions = [&name, &subnet, &gateway]
                .into_iter()
                .map(|input| {
                    cx.subscribe_in(
                        input,
                        window,
                        |this: &mut CreateNetwork, _, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. }) {
                                this.submit(window, cx);
                            }
                        },
                    )
                })
                .collect();
            Self {
                name,
                subnet,
                gateway,
                advanced: false,
                internal: false,
                ipv6: false,
                error: None,
                submit,
                _subscriptions: subscriptions,
            }
        });
        dialogs::open(window, cx, "创建网络", 460., body);
    }
}
impl DialogBody for CreateNetwork {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let options = NetworkCreate {
            name: self.name.read(cx).value().trim().to_owned(),
            subnet: self.subnet.read(cx).value().trim().to_owned(),
            gateway: self.gateway.read(cx).value().trim().to_owned(),
            internal: self.internal,
            ipv6: self.ipv6,
        };
        match (self.submit)(options, cx) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                false
            }
        }
    }
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |input, cx| input.focus(window, cx));
    }
}
impl Render for CreateNetwork {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = dialogs::palette(cx);
        dialogs::stack()
            .child(dialogs::field("网络名称", &p, crate::ui::field_input(&self.name, crate::ui::Surface::Card, false)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(dialogs::hint("驱动 bridge", &p))
                    .child(
                        dialogs::button(
                            "network-advanced",
                            if self.advanced {
                                "收起高级选项"
                            } else {
                                "高级选项"
                            },
                            Tone::Plain,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.advanced = !this.advanced;
                            cx.notify();
                        })),
                    ),
            )
            .when(self.advanced, |d| {
                d.child(dialogs::field("IPv4 子网", &p, crate::ui::field_input(&self.subnet, crate::ui::Surface::Card, true)))
                    .child(dialogs::field("网关", &p, crate::ui::field_input(&self.gateway, crate::ui::Surface::Card, true)))
                    .child(
                        Checkbox::new("network-internal")
                            .label("仅内部通信")
                            .checked(self.internal)
                            .on_click(cx.listener(|this, value: &bool, _, cx| {
                                this.internal = *value;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("network-ipv6")
                            .label("启用 IPv6")
                            .checked(self.ipv6)
                            .on_click(cx.listener(|this, value: &bool, _, cx| {
                                this.ipv6 = *value;
                                cx.notify();
                            })),
                    )
            })
            .children(
                self.error
                    .as_ref()
                    .map(|e| dialogs::notice(Notice::Error, e.clone(), &p)),
            )
            .child(dialogs::actions(vec![
                dialogs::button("network-create-cancel", "取消", Tone::Plain, true)
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                dialogs::button("network-create-submit", "创建", Tone::Primary, true)
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            ]))
    }
}
impl DialogBody for ConnectNetwork {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.selected.clone() else {
            self.error = Some("请选择一个容器".into());
            cx.notify();
            return false;
        };
        match (self.submit)(id, cx) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                false
            }
        }
    }
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |input, cx| input.focus(window, cx));
    }
}
impl Render for ConnectNetwork {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = dialogs::palette(cx);
        let query = self.query.read(cx).value().trim().to_lowercase();
        let matches = self
            .candidates
            .iter()
            .filter(|(id, name)| format!("{id} {name}").to_lowercase().contains(&query))
            .collect::<Vec<_>>();
        dialogs::stack()
            .child(crate::ui::search_input(&self.query, crate::ui::Surface::Card))
            .child(
                div()
                    .id("network-candidates")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(matches.is_empty(), |d| {
                        d.child(dialogs::hint(
                            if self.candidates.is_empty() {
                                "没有可接入的容器；容器需尚未连接且网络信息完整"
                            } else {
                                "没有匹配的容器"
                            },
                            &p,
                        ))
                    })
                    .children(matches.into_iter().map(|(id, name)| {
                        let selected = self.selected.as_ref() == Some(id);
                        let id = id.clone();
                        div()
                            .id(SharedString::from(format!("network-candidate-{id}")))
                            .child(
                                dialogs::button(
                                    "candidate",
                                    if selected {
                                        format!("✓ {name}")
                                    } else {
                                        name.clone()
                                    },
                                    if selected { Tone::Primary } else { Tone::Plain },
                                    true,
                                )
                                .w_full()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.selected = Some(id.clone());
                                        this.error = None;
                                        cx.notify();
                                    },
                                )),
                            )
                    })),
            )
            .children(
                self.error
                    .as_ref()
                    .map(|e| dialogs::notice(Notice::Error, e.clone(), &p)),
            )
            .child(dialogs::actions(vec![
                dialogs::button("network-connect-cancel", "取消", Tone::Plain, true)
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                dialogs::button(
                    "network-connect-submit",
                    "连接",
                    Tone::Primary,
                    self.selected.is_some(),
                )
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            ]))
    }
}
