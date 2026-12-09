//! Network details use the shared resource cards and dialog components.
mod dialog;
use super::*;
use crate::monitor::resources::network_has_container;

impl MonitorPanel {
    pub(super) fn network_card(
        &self,
        i: usize,
        network: &Network,
        view: &DockerView,
        enabled: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let usage = network_usage(view, network);
        let open = self
            .resources
            .selected
            .as_deref()
            .is_some_and(|key| key == network.id || key == network.name);
        let id = network.id.clone();
        let remove = Action::RemoveNetwork(id.clone());
        let can_remove = enabled && !network.protected() && usage.removable();
        let can_connect =
            enabled && network.can_connect() && network.endpoints.is_some() && view.error.is_none();
        let subnet = network
            .subnets
            .iter()
            .map(|s| s.subnet.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let subtitle = [network.driver.clone(), subnet, usage.label()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        self.resource_card(i, &network.name, subtitle, open, p)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.resources.selected = if open { None } else { Some(id.clone()) };
                cx.notify();
            }))
            .when(open, |d| {
                d.child(
                    div()
                        .p(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .border_t_1()
                        .border_color(p.line)
                        .id("resource-detail")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(self.resource_field("网络 ID", &network.id, p))
                        .child(self.resource_field("作用域", &network.scope, p))
                        .child(self.resource_field("创建时间", &network.created, p))
                        .child(self.resource_field("IPAM 驱动", &network.ipam_driver, p))
                        .child(self.resource_field(
                            "IPv6",
                            if network.ipv6 { "开启" } else { "关闭" },
                            p,
                        ))
                        .child(self.resource_field(
                            "仅内部通信",
                            if network.internal { "是" } else { "否" },
                            p,
                        ))
                        .when(network.driver == "overlay", |d| {
                            d.child(self.resource_field(
                                "允许独立容器接入",
                                if network.attachable { "是" } else { "否" },
                                p,
                            ))
                        })
                        .children(network.subnets.iter().enumerate().map(|(i, range)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(self.resource_field(
                                    &format!("子网 {}", i + 1),
                                    &range.subnet,
                                    p,
                                ))
                                .child(self.resource_field(
                                    &format!("网关 {}", i + 1),
                                    &range.gateway,
                                    p,
                                ))
                                .when(!range.ip_range.is_empty(), |d| {
                                    d.child(self.resource_field(
                                        &format!("地址池 {}", i + 1),
                                        &range.ip_range,
                                        p,
                                    ))
                                })
                        }))
                        .children(
                            network
                                .options
                                .iter()
                                .map(|(k, v)| self.resource_field(&format!("选项 {k}"), v, p)),
                        )
                        .children(
                            network
                                .labels
                                .iter()
                                .map(|(k, v)| self.resource_field(k, v, p)),
                        )
                        .child(self.network_references(network, view, can_connect, p, cx))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    button("connect-network", "连接容器", can_connect, false, p)
                                        .when(can_connect, |d| {
                                            let network = network.clone();
                                            d.on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_network_connect(&network, window, cx)
                                            }))
                                        }),
                                )
                                .child(
                                    button("remove-network", "删除网络", can_remove, true, p).when(
                                        can_remove,
                                        |d| {
                                            d.on_click(cx.listener(move |this, _, window, cx| {
                                                this.confirm_resource_remove(
                                                    remove.clone(),
                                                    window,
                                                    cx,
                                                )
                                            }))
                                        },
                                    ),
                                )
                                .child(div().text_size(px(11.5)).text_color(p.tx3).child(
                                    if network.protected() {
                                        "受保护网络"
                                    } else if !usage.known {
                                        "连接信息未完整读取"
                                    } else if usage.count() > 0 {
                                        "仍被容器引用"
                                    } else {
                                        ""
                                    },
                                )),
                        ),
                )
            })
            .into_any_element()
    }

    fn network_references(
        &self,
        network: &Network,
        view: &DockerView,
        enabled: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let usage = network_usage(view, network);
        let endpoints = network.endpoints.as_deref().unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(12.))
            .child(
                div()
                    .text_color(p.tx3)
                    .child(format!("关联容器 · {}", usage.count())),
            )
            .when(usage.count() == 0, |d| {
                d.child(div().text_color(p.tx3).child(if usage.known {
                    "没有关联容器"
                } else {
                    "连接信息未完整读取"
                }))
            })
            .children(usage.containers.iter().enumerate().map(|(i, container)| {
                let endpoint = endpoints.iter().find(|e| e.id == container.id);
                let address = endpoint
                    .map(|e| {
                        [e.ipv4.as_str(), e.ipv6.as_str()]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" / ")
                    })
                    .unwrap_or_default();
                let name = container.name.clone();
                let id = container.id.clone();
                let network_id = network.id.clone();
                let network_name = network.name.clone();
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id(("network-container", i))
                            .min_w_0()
                            .flex_1()
                            .cursor_pointer()
                            .text_color(p.acc)
                            .child(format!(
                                "{} · {}{}",
                                container.name,
                                if container.state.is_running() {
                                    "运行中"
                                } else {
                                    "已停止"
                                },
                                if endpoint.is_none() {
                                    " · 已配置"
                                } else {
                                    ""
                                }
                            ))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.show_container(&name, cx)),
                            ),
                    )
                    .when(!address.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(p.tx2)
                                .font_family(MONO_FONT)
                                .child(address),
                        )
                    })
                    .child(
                        button(("disconnect-network", i), "断开", enabled, true, p).when(
                            enabled,
                            |d| {
                                let name = container.name.clone();
                                d.on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_network_disconnect(
                                        &network_id,
                                        &network_name,
                                        &id,
                                        &name,
                                        window,
                                        cx,
                                    )
                                }))
                            },
                        ),
                    )
            }))
            .children(
                endpoints
                    .iter()
                    .filter(|e| !view.containers.iter().any(|c| c.id == e.id))
                    .map(|e| {
                        div().text_color(p.tx3).child(format!(
                            "{} · {} {} · 不在当前容器列表中",
                            if e.name.is_empty() { &e.id } else { &e.name },
                            e.ipv4,
                            e.ipv6
                        ))
                    }),
            )
            .into_any_element()
    }
    fn confirm_network_disconnect(
        &self,
        network: &str,
        network_name: &str,
        container: &str,
        container_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok((generation, runtime)) = self.action_target() else {
            return;
        };
        let action = Action::DisconnectNetwork {
            network: network.to_owned(),
            container: container.to_owned(),
        };
        let this = cx.entity().downgrade();
        crate::dialogs::confirm::ConfirmDialog::open(
            "断开网络连接",
            format!(
                "将容器 {container_name} 从网络 {network_name} 断开？容器通过此网络的通信将中断。"
            ),
            "断开",
            true,
            move |_, cx| {
                this.update(cx, |this, cx| {
                    this.start_resource_action(generation, &runtime, action.clone(), cx)
                })
                .map_err(|_| "监控页面已关闭".to_string())?
            },
            window,
            cx,
        );
    }
}
