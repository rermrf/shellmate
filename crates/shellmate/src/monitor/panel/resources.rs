//! Image / volume / network pages and independent operation progress, within the Docker panel.
mod dialog;
mod networks;

use super::{MonitorPanel, MonitorPanelEvent};
use crate::icons::AppIcon;
use crate::monitor::{
    format::bytes,
    model::{Body, Page},
    resources::{
        Filter, Usage, image_usage, network_usage, same_image, validate_network_action,
        volume_usage,
    },
};
use crate::theme::{CARD_RADIUS, MONO_FONT, Palette};
use crate::ui::{SegmentItem, card_shadow, ellipsis, segmented};
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, ElementId, Entity, FontWeight, ScrollHandle, SharedString,
    Subscription, Task, Window, div, px,
};
use shellmate_monitor::docker::{
    DockerView,
    resources::{Action, Image, Network, Page as ResourcePage, Volume},
};
use shellmate_monitor::{ContainerRuntime, Focus, Follow, FollowEvent, Topic};
use std::collections::VecDeque;

pub(super) struct ResourcePanel {
    pub page: ResourcePage,
    pub query: Entity<InputState>,
    filter: Filter,
    selected: Option<String>,
    reveal: bool,
    scroll: ScrollHandle,
    operation: Option<Operation>,
}
struct Operation {
    title: String,
    lines: VecDeque<String>,
    result: Option<String>, // None running; empty successful; otherwise failed/unknown.
    expanded: bool,
    scroll: ScrollHandle,
    _follow: Option<Follow>,
    _task: Option<Task<()>>,
}
impl ResourcePanel {
    pub fn new(window: &mut Window, cx: &mut Context<MonitorPanel>) -> Self {
        Self {
            page: ResourcePage::Containers,
            query: cx.new(|cx| InputState::new(window, cx).placeholder("搜索名称、标签或 ID")),
            filter: Filter::All,
            selected: None,
            reveal: false,
            scroll: ScrollHandle::new(),
            operation: None,
        }
    }
    fn busy(&self) -> bool {
        self.operation
            .as_ref()
            .is_some_and(|op| op.result.is_none())
    }
}

fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    danger: bool,
    p: &Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(12.))
        .h(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if danger { p.errs } else { p.accs })
        .text_color(if danger { p.err } else { p.acc })
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.opacity(0.8)))
        .when(!enabled, |d| d.opacity(0.4).cursor_not_allowed())
        .child(label.into())
}

impl MonitorPanel {
    pub fn monitor_focus(&self) -> Focus {
        match self.page {
            Page::Overview => Focus::Overview,
            Page::Processes => Focus::Processes,
            Page::Ports => Focus::Ports,
            Page::Services => Focus::Services,
            Page::Docker => self.resources.page.focus(),
        }
    }
    pub(super) fn watch_resource_query(
        query: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(query, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.resources
                    .scroll
                    .set_offset(gpui::point(px(0.), px(0.)));
                cx.notify();
            }
        })
    }
    pub(super) fn set_resource_page(&mut self, page: ResourcePage, cx: &mut Context<Self>) {
        if self.resources.page == page {
            return;
        }
        self.resources.page = page;
        self.resources.selected = None;
        self.resources.filter = Filter::All;
        self.resources
            .scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        self.sync_container_log(cx);
        cx.emit(MonitorPanelEvent::DockerPageChanged);
        if let Some(monitor) = &self.monitor {
            monitor.refresh(Topic::Docker);
        }
        cx.notify();
    }
    pub(super) fn show_resource(
        &mut self,
        page: ResourcePage,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_resource_page(page, cx);
        self.resources
            .query
            .update(cx, |query, cx| query.set_value("", window, cx));
        self.resources.selected = Some(key.to_string());
        self.resources.reveal = true;
        self.sync_resource_selection();
        cx.notify();
    }

    pub(super) fn sync_resource_selection(&mut self) {
        if !self.resources.reveal {
            return;
        }
        let Some(view) = &self.data.docker else {
            return;
        };
        let selected = self.resources.selected.as_deref();
        let index = match self.resources.page {
            ResourcePage::Images => view.resources.images.items.as_ref().and_then(|items| {
                items
                    .iter()
                    .position(|image| selected.is_some_and(|key| same_image(&image.id, key)))
            }),
            ResourcePage::Volumes => view.resources.volumes.items.as_ref().and_then(|items| {
                items
                    .iter()
                    .position(|volume| Some(volume.name.as_str()) == selected)
            }),
            ResourcePage::Networks => view.resources.networks.items.as_ref().and_then(|items| {
                items.iter().position(|network| {
                    selected.is_some_and(|key| key == network.id || key == network.name)
                })
            }),
            ResourcePage::Containers => None,
        };
        if let Some(index) = index {
            self.resources.scroll.scroll_to_top_of_item(index);
            self.resources.reveal = false;
        }
    }

    pub(super) fn container_resource_links(
        &self,
        index: usize,
        container: &shellmate_monitor::docker::Container,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let refs = container.resources.as_ref();
        let image_id = refs.map(|r| r.image_id.clone());
        div()
            .ml(px(38.))
            .mr(px(20.))
            .pb(px(8.))
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                button(
                    ("container-image-detail", index),
                    "查看镜像",
                    image_id.is_some(),
                    false,
                    p,
                )
                .when_some(image_id, |d, id| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.show_resource(ResourcePage::Images, &id, window, cx)
                    }))
                }),
            )
            .children(
                refs.into_iter()
                    .flat_map(|r| &r.mounts)
                    .enumerate()
                    .map(|(i, mount)| {
                        let name = mount.name.clone();
                        let volume = mount.kind == "volume";
                        let label = if volume {
                            format!("卷 {} → {}", mount.name, mount.destination)
                        } else {
                            format!("{} {} → {}", mount.kind, mount.source, mount.destination)
                        };
                        button(("container-mount", i), label, volume, false, p).when(volume, |d| {
                            d.on_click(cx.listener(move |this, _, window, cx| {
                                this.show_resource(ResourcePage::Volumes, &name, window, cx)
                            }))
                        })
                    }),
            )
            .children(container.networks.iter().enumerate().map(|(i, network)| {
                let name = network.name.clone();
                button(
                    ("container-network", i),
                    format!("网络 {}", network.name),
                    true,
                    false,
                    p,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.show_resource(ResourcePage::Networks, &name, window, cx)
                }))
            }))
            .into_any_element()
    }

    #[cfg(debug_assertions)]
    pub fn demo_resources(&mut self, scene: &str, cx: &mut Context<Self>) {
        let page = if scene.contains("network") {
            ResourcePage::Networks
        } else if scene.contains("volume") {
            ResourcePage::Volumes
        } else {
            ResourcePage::Images
        };
        self.set_resource_page(page, cx);
        if scene.contains("detail") {
            self.resources.selected = self.data.docker.as_ref().and_then(|v| {
                if page == ResourcePage::Images {
                    v.resources
                        .images
                        .items
                        .as_ref()?
                        .first()
                        .map(|image| image.id.clone())
                } else if page == ResourcePage::Networks {
                    v.resources
                        .networks
                        .items
                        .as_ref()?
                        .first()
                        .map(|network| network.id.clone())
                } else {
                    v.resources
                        .volumes
                        .items
                        .as_ref()?
                        .first()
                        .map(|volume| volume.name.clone())
                }
            });
        }
        if scene.contains("pull") {
            self.resources.operation = Some(Operation {
                title: "拉取镜像 nginx:alpine".into(),
                lines: [
                    "alpine: Pulling from library/nginx",
                    "a8c4a5e86139: Downloading  12.6MB/42.3MB",
                    "6e2323d1a52b: Download complete",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                result: None,
                expanded: true,
                scroll: ScrollHandle::new(),
                _follow: None,
                _task: None,
            });
        }
        cx.notify();
    }

    pub(super) fn resource_navigation(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let pages = [
            ResourcePage::Containers,
            ResourcePage::Images,
            ResourcePage::Volumes,
            ResourcePage::Networks,
        ];
        let this = cx.entity().downgrade();
        let tabs = segmented(
            "docker-resources",
            ["容器", "镜像", "数据卷", "网络"]
                .into_iter()
                .zip(pages)
                .map(|(title, page)| {
                    let mut item = SegmentItem::new(title, self.resources.page == page);
                    item.badge = self
                        .data
                        .docker
                        .as_ref()
                        .and_then(|view| match page {
                            ResourcePage::Containers => Some(view.containers.len()),
                            ResourcePage::Images => view
                                .resources
                                .images
                                .items
                                .as_ref()
                                .map(Vec::len)
                                .or(view.usage.images.map(|n| n as usize)),
                            ResourcePage::Volumes => view
                                .resources
                                .volumes
                                .items
                                .as_ref()
                                .map(Vec::len)
                                .or(view.usage.volumes.map(|n| n as usize)),
                            ResourcePage::Networks => {
                                view.resources.networks.items.as_ref().map(Vec::len)
                            }
                        })
                        .map(|count| count.to_string().into());
                    item
                })
                .collect(),
            move |i, _, cx| {
                let _ = this.update(cx, |this, cx| this.set_resource_page(pages[i], cx));
            },
            cx,
        );
        let enabled = !self.resources.busy()
            && !matches!(
                crate::monitor::model::body(&self.data),
                Body::Data { stale: true, .. } | Body::Message(_)
            );
        let can_prune = enabled
            && self
                .data
                .docker
                .as_ref()
                .is_some_and(|view| view.error.is_none() && view.dangling.count > 0);
        let prune_label = self
            .data
            .docker
            .as_ref()
            .zip(self.runtime())
            .map(|(view, runtime)| crate::monitor::containers::header(view, runtime).prune_tooltip)
            .unwrap_or_else(|| "清理悬空镜像".to_string());
        let menu_owner = cx.entity().downgrade();
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .items_center()
            .justify_between()
            .child(tabs)
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(button("resource-refresh", "刷新", true, false, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(monitor) = &this.monitor {
                                monitor.refresh(Topic::Docker);
                            }
                            cx.notify();
                        }),
                    ))
                    .when(self.resources.page != ResourcePage::Containers, |d| {
                        d.child(
                            button(
                                "resource-create",
                                if self.resources.page == ResourcePage::Images {
                                    "拉取镜像"
                                } else if self.resources.page == ResourcePage::Networks {
                                    "创建网络"
                                } else {
                                    "创建数据卷"
                                },
                                enabled,
                                false,
                                p,
                            )
                            .when(enabled, |d| {
                                d.on_click(cx.listener(|this, _, window, cx| {
                                    this.open_resource_input(window, cx)
                                }))
                            }),
                        )
                    })
                    .child(
                        Button::new("docker-more")
                            .ghost()
                            .label("⋯")
                            .tooltip("更多操作")
                            .w(px(28.))
                            .h(px(28.))
                            .dropdown_menu(move |menu, _, _| {
                                let owner = menu_owner.clone();
                                menu.item(
                                    PopupMenuItem::new(prune_label.clone())
                                        .disabled(!can_prune)
                                        .on_click(move |_, _, cx| {
                                            let _ = owner.update(cx, |_, cx| {
                                                cx.emit(MonitorPanelEvent::PruneImages)
                                            });
                                        }),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
    fn action_target(&self) -> Result<(u64, ContainerRuntime), String> {
        let monitor = self.monitor.as_ref().ok_or("没有可用的监控连接")?;
        if self.resources.busy() {
            return Err("请等待当前资源操作完成".into());
        }
        if !matches!(
            crate::monitor::model::body(&self.data),
            Body::Data { stale: false, .. }
        ) {
            return Err("连接不可用，请刷新后重试".into());
        }
        Ok((
            monitor.resource_generation(),
            self.runtime().ok_or("容器引擎不可用")?.clone(),
        ))
    }
    fn start_resource_action(
        &mut self,
        generation: u64,
        runtime: &ContainerRuntime,
        action: Action,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (current, engine) = self.action_target()?;
        if current != generation || &engine != runtime {
            return Err("Docker 连接已变化，请刷新后重试".into());
        }
        if matches!(action, Action::RemoveImage { .. } | Action::RemoveVolume(_)) {
            let view = self.data.docker.as_ref().ok_or("请先刷新资源列表")?;
            let removable = match &action {
                Action::RemoveImage { id, reference } => {
                    view.resources.images.error.is_none()
                        && view.resources.images.items.as_ref().is_some_and(|items| {
                            items.iter().any(|image| {
                                &image.id == id
                                    && (&image.id == reference || image.tags.contains(reference))
                            })
                        })
                        && image_usage(view, id).removable()
                }
                Action::RemoveVolume(name) => {
                    view.resources.volumes.error.is_none()
                        && view
                            .resources
                            .volumes
                            .items
                            .as_ref()
                            .is_some_and(|items| items.iter().any(|v| &v.name == name))
                        && volume_usage(view, name).removable()
                }
                _ => false,
            };
            if !removable {
                return Err("资源已变化、仍被容器引用或引用信息不完整，请刷新后重试".into());
            }
        }
        if let Some(view) = &self.data.docker {
            validate_network_action(view, &action)?;
        }
        let monitor = self.monitor.as_ref().unwrap().clone();
        let follow = monitor.follow_resource_action(generation, runtime, &action)?;
        let events = follow.events.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 200 {
                    match events.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                let ended = batch
                    .iter()
                    .any(|event| matches!(event, FollowEvent::Ended(_)));
                if this
                    .update(cx, |this, cx| {
                        if let Some(op) = &mut this.resources.operation {
                            let follow_tail =
                                (op.scroll.max_offset().y + op.scroll.offset().y) < px(5.);
                            for event in batch {
                                match event {
                                    FollowEvent::Line(line) => {
                                        op.lines.push_back(line.chars().take(2000).collect());
                                        while op.lines.len() > 200 {
                                            op.lines.pop_front();
                                        }
                                    }
                                    FollowEvent::Ended(why) => {
                                        op.result = Some(why);
                                    }
                                }
                            }
                            if follow_tail {
                                op.scroll.scroll_to_bottom();
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                if ended {
                    monitor.refresh(Topic::Docker);
                    break;
                }
            }
        });
        self.resources.operation = Some(Operation {
            title: action.title(),
            lines: VecDeque::new(),
            result: None,
            expanded: true,
            scroll: ScrollHandle::new(),
            _follow: Some(follow),
            _task: Some(task),
        });
        cx.notify();
        Ok(())
    }
    fn confirm_resource_remove(&self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Ok((generation, runtime)) = self.action_target() else {
            return;
        };
        let text = match &action {
            Action::RemoveImage { id, reference } if reference != id => format!(
                "移除标签 {reference}？若这是最后一个引用，引擎会尝试删除镜像。共享层可能仍被其他镜像使用。"
            ),
            Action::RemoveImage { reference, .. } => {
                format!("删除镜像 {reference}？共享层可能仍被其他镜像使用。")
            }
            Action::RemoveVolume(name) => {
                format!("删除数据卷 {name}？卷内数据将永久丢失，无法撤销。停止的容器也属于引用方。")
            }
            Action::RemoveNetwork(id) => {
                let Some(network) = self
                    .data
                    .docker
                    .as_ref()
                    .and_then(|v| v.resources.networks.items.as_ref())
                    .and_then(|items| items.iter().find(|n| &n.id == id))
                else {
                    return;
                };
                format!(
                    "删除网络 {}？网络配置将被移除，重新创建时会产生新的网络 ID。",
                    network.name
                )
            }
            _ => return,
        };
        let this = cx.entity().downgrade();
        crate::dialogs::confirm::ConfirmDialog::open(
            "确认删除",
            text,
            "删除",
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
    pub(super) fn resource_task(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let op = self.resources.operation.as_ref()?;
        let (status, color) = match op.result.as_deref() {
            None => ("正在执行", p.acc),
            Some("") => ("已完成", p.ok),
            Some(_) => ("未完成", p.err),
        };
        let expanded = op.expanded;
        Some(
            div()
                .flex_none()
                .min_w_0()
                .rounded(CARD_RADIUS)
                .bg(p.card)
                .shadow(card_shadow(p))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().text_size(px(12.)).text_color(color).child(status))
                        .child(
                            ellipsis("resource-task-title", op.title.clone())
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(p.tx),
                        )
                        .child(
                            button(
                                "resource-task-toggle",
                                if expanded { "收起" } else { "展开" },
                                true,
                                false,
                                p,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(op) = &mut this.resources.operation {
                                    op.expanded = !op.expanded;
                                }
                                cx.notify();
                            })),
                        )
                        .when(op.result.is_some(), |d| {
                            d.child(
                                button("resource-task-close", "关闭", true, false, p).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.resources.operation = None;
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                )
                .when(expanded, |d| {
                    d.children(op.result.as_ref().filter(|s| !s.is_empty()).map(|why| {
                        div()
                            .text_size(px(12.))
                            .text_color(p.err)
                            .child(why.clone())
                    }))
                    .child(
                        div()
                            .id("resource-output")
                            .max_h(px(100.))
                            .overflow_y_scroll()
                            .track_scroll(&op.scroll)
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(p.card2)
                            .text_size(px(11.5))
                            .font_family(MONO_FONT)
                            .text_color(p.tx2)
                            .child(if op.lines.is_empty() {
                                "等待引擎响应…".to_string()
                            } else {
                                op.lines.iter().cloned().collect::<Vec<_>>().join("\n")
                            }),
                    )
                })
                .into_any_element(),
        )
    }
    pub(super) fn render_resources(
        &self,
        stale: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.data.docker.as_ref().unwrap();
        let images = self.resources.page == ResourcePage::Images;
        let (error, loaded, total) = if images {
            (
                &view.resources.images.error,
                view.resources.images.items.is_some(),
                view.resources.images.items.as_ref().map_or(0, Vec::len),
            )
        } else if self.resources.page == ResourcePage::Networks {
            (
                &view.resources.networks.error,
                view.resources.networks.items.is_some(),
                view.resources.networks.items.as_ref().map_or(0, Vec::len),
            )
        } else {
            (
                &view.resources.volumes.error,
                view.resources.volumes.items.is_some(),
                view.resources.volumes.items.as_ref().map_or(0, Vec::len),
            )
        };
        let query = self.resources.query.read(cx).value().trim().to_lowercase();
        let enabled = !stale && error.is_none() && !self.resources.busy();
        let filter = self.resources.filter;
        let this = cx.entity().downgrade();
        let filters = segmented(
            "resource-filter",
            ["全部", "已引用", "未使用"]
                .into_iter()
                .zip([Filter::All, Filter::Used, Filter::Unused])
                .map(|(label, value)| SegmentItem::new(label, value == filter))
                .collect(),
            move |i, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.resources.filter = [Filter::All, Filter::Used, Filter::Unused][i];
                    cx.notify();
                });
            },
            cx,
        );
        let rows: Vec<AnyElement> = if images {
            view.resources
                .images
                .items
                .iter()
                .flatten()
                .filter(|image| {
                    (query.is_empty()
                        || format!(
                            "{} {} {}",
                            image.id,
                            image.tags.join(" "),
                            image.digests.join(" ")
                        )
                        .to_lowercase()
                        .contains(&query))
                        && filter.accepts(&image_usage(view, &image.id))
                })
                .enumerate()
                .map(|(i, image)| self.image_card(i, image, view, enabled, p, cx))
                .collect()
        } else if self.resources.page == ResourcePage::Networks {
            view.resources
                .networks
                .items
                .iter()
                .flatten()
                .filter(|network| {
                    (query.is_empty()
                        || format!(
                            "{} {} {} {:?} {:?}",
                            network.name,
                            network.id,
                            network.driver,
                            network.subnets,
                            network.labels
                        )
                        .to_lowercase()
                        .contains(&query))
                        && filter.accepts(&network_usage(view, network))
                })
                .enumerate()
                .map(|(i, network)| self.network_card(i, network, view, enabled, p, cx))
                .collect()
        } else {
            view.resources
                .volumes
                .items
                .iter()
                .flatten()
                .filter(|v| {
                    (query.is_empty()
                        || format!("{} {} {:?}", v.name, v.driver, v.labels)
                            .to_lowercase()
                            .contains(&query))
                        && filter.accepts(&volume_usage(view, &v.name))
                })
                .enumerate()
                .map(|(i, v)| self.volume_card(i, v, view, enabled, p, cx))
                .collect()
        };
        let empty = if !loaded {
            if error.is_some() {
                "暂时无法读取资源"
            } else {
                "正在读取资源…"
            }
        } else if total == 0 {
            if images {
                "这台主机上还没有镜像"
            } else if self.resources.page == ResourcePage::Networks {
                "这台主机上还没有网络"
            } else {
                "这台主机上还没有数据卷"
            }
        } else {
            "没有匹配的资源"
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.))
                            .rounded(px(10.))
                            .bg(p.card)
                            .px(px(12.))
                            .py(px(8.))
                            .child(
                                Input::new(&self.resources.query)
                                    .appearance(false)
                                    .bordered(false)
                                    .p_0()
                                    .h(px(20.))
                                    .text_size(px(13.)),
                            ),
                    )
                    .child(filters)
                    .child(
                        div()
                            .text_color(p.tx3)
                            .text_size(px(12.))
                            .child(format!("{} / {total} 项", rows.len())),
                    ),
            )
            .children(error.as_ref().map(|why| {
                div()
                    .flex_none()
                    .rounded(px(12.))
                    .p(px(12.))
                    .bg(p.warns)
                    .text_color(p.warn)
                    .text_size(px(12.))
                    .child(format!(
                        "读取失败{}：{why}",
                        if loaded { "，显示上次结果" } else { "" }
                    ))
            }))
            .child(crate::ui::scroll::page_scroll(
                "resource-fades",
                div()
                    .id("resource-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.resources.scroll)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .pb(px(10.))
                    .when(stale, |d| d.opacity(0.5))
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .py(px(36.))
                                .text_center()
                                .text_color(p.tx3)
                                .text_size(px(13.))
                                .child(empty),
                        )
                    })
                    .children(rows),
                &self.resources.scroll,
                p.win,
                10.,
            ))
            .into_any_element()
    }
    fn image_card(
        &self,
        i: usize,
        image: &Image,
        view: &DockerView,
        enabled: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let usage = image_usage(view, &image.id);
        let open = self
            .resources
            .selected
            .as_deref()
            .is_some_and(|key| same_image(key, &image.id));
        let id = image.id.clone();
        let short = image
            .id
            .strip_prefix("sha256:")
            .unwrap_or(&image.id)
            .chars()
            .take(12)
            .collect::<String>();
        let size = image.size.map(bytes).unwrap_or_else(|| "大小未知".into());
        self.resource_card(
            i,
            image.name(),
            format!("{short}  ·  {size}  ·  {}", usage.label()),
            open,
            p,
        )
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
                    .child(self.resource_field("镜像 ID", &image.id, p))
                    .child(self.resource_field("创建时间", &image.created, p))
                    .child(self.resource_field("平台", &image.platform, p))
                    .children(
                        image
                            .digests
                            .iter()
                            .map(|digest| self.resource_field("摘要", digest, p)),
                    )
                    .children(image.tags.iter().enumerate().map(|(tag_i, tag)| {
                        let action = Action::RemoveImage {
                            id: image.id.clone(),
                            reference: tag.clone(),
                        };
                        let can_remove = enabled && usage.removable();
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(140.))
                                    .font_family(MONO_FONT)
                                    .text_size(px(12.))
                                    .text_color(p.tx)
                                    .child(tag.clone()),
                            )
                            .child(
                                button(
                                    ("remove-image-tag", tag_i),
                                    "移除标签",
                                    can_remove,
                                    true,
                                    p,
                                )
                                .when(can_remove, |d| {
                                    d.on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_resource_remove(action.clone(), window, cx)
                                    }))
                                }),
                            )
                    }))
                    .when(image.tags.is_empty(), |d| {
                        let action = Action::RemoveImage {
                            id: image.id.clone(),
                            reference: image.id.clone(),
                        };
                        let can_remove = enabled && usage.removable();
                        d.child(
                            button("remove-image", "删除镜像", can_remove, true, p).when(
                                can_remove,
                                |d| {
                                    d.on_click(cx.listener(move |this, _, window, cx| {
                                        this.confirm_resource_remove(action.clone(), window, cx)
                                    }))
                                },
                            ),
                        )
                    })
                    .child(self.resource_references(&usage, None, p, cx)),
            )
        })
        .into_any_element()
    }
    fn volume_card(
        &self,
        i: usize,
        volume: &Volume,
        view: &DockerView,
        enabled: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let usage = volume_usage(view, &volume.name);
        let open = self.resources.selected.as_deref() == Some(&volume.name);
        let name = volume.name.clone();
        let action = Action::RemoveVolume(name.clone());
        let can_remove = enabled && usage.removable();
        self.resource_card(
            i,
            &volume.name,
            format!("{}  ·  {}", volume.driver, usage.label()),
            open,
            p,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.resources.selected = if open { None } else { Some(name.clone()) };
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
                    .child(self.resource_field("创建时间", &volume.created, p))
                    .child(self.resource_field("作用域", &volume.scope, p))
                    .child(self.resource_field("引擎内挂载点", &volume.mountpoint, p))
                    .children(
                        volume
                            .labels
                            .iter()
                            .map(|(key, value)| self.resource_field(key, value, p)),
                    )
                    .child(self.resource_references(&usage, Some(&volume.name), p, cx))
                    .child(
                        button("remove-volume", "删除数据卷", can_remove, true, p).when(
                            can_remove,
                            |d| {
                                d.on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_resource_remove(action.clone(), window, cx)
                                }))
                            },
                        ),
                    ),
            )
        })
        .into_any_element()
    }
    fn resource_card(
        &self,
        i: usize,
        title: &str,
        subtitle: String,
        open: bool,
        p: &Palette,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(("resource-row", i))
            .flex_none()
            .min_w_0()
            .rounded(CARD_RADIUS)
            .bg(p.card)
            .shadow(card_shadow(p))
            .overflow_hidden()
            .cursor_pointer()
            .child(
                div()
                    .p(px(14.))
                    .flex()
                    .gap(px(10.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                ellipsis(("resource-name", i), title.to_string())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.))
                                    .text_color(p.tx),
                            )
                            .child(div().text_size(px(11.5)).text_color(p.tx3).child(subtitle)),
                    )
                    .child(div().text_size(px(12.)).text_color(p.acc).child(if open {
                        "收起"
                    } else {
                        "详情"
                    })),
            )
    }
    fn resource_field(&self, label: &str, value: &str, p: &Palette) -> AnyElement {
        let value = if value.is_empty() { "—" } else { value };
        let copy = value.to_string();
        div()
            .flex()
            .gap(px(8.))
            .items_center()
            .text_size(px(12.))
            .min_w_0()
            .child(
                ellipsis(
                    SharedString::from(format!("field-label-{label}-{value}")),
                    label.to_string(),
                )
                .w(px(120.))
                .flex_none()
                .text_color(p.tx3),
            )
            .child(
                ellipsis(
                    SharedString::from(format!("field-value-{label}-{value}")),
                    value.to_string(),
                )
                .flex_1()
                .min_w_0()
                .text_color(p.tx2)
                .font_family(MONO_FONT),
            )
            .child(
                Button::new(SharedString::from(format!("copy-{label}-{value}")))
                    .ghost()
                    .size(px(26.))
                    .p_0()
                    .rounded(px(8.))
                    .icon(AppIcon::Copy.at(13.))
                    .tooltip("复制")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                    }),
            )
            .into_any_element()
    }
    fn resource_references(
        &self,
        usage: &Usage<'_>,
        volume: Option<&str>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(p.tx3)
            .child(if usage.known {
                "关联容器（包含已停止的容器）"
            } else {
                "部分引用未能读取，暂不可删除"
            })
            .when(usage.known && usage.containers.is_empty(), |d| {
                d.child("暂无容器引用")
            })
            .children(usage.containers.iter().enumerate().map(|(i, c)| {
                let name = c.name.clone();
                let mounts = volume.map(|v| {
                    c.resources
                        .as_ref()
                        .unwrap()
                        .mounts
                        .iter()
                        .filter(|m| m.kind == "volume" && m.name == v)
                        .map(|m| {
                            format!(
                                "{} ({})",
                                m.destination,
                                if m.writable { "读写" } else { "只读" }
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("、")
                });
                div()
                    .id(("resource-container", i))
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .items_center()
                    .cursor_pointer()
                    .text_color(p.acc)
                    .child(format!(
                        "{} · {}",
                        c.name,
                        if c.state.is_running() {
                            "运行中"
                        } else {
                            "已停止"
                        }
                    ))
                    .children(
                        mounts
                            .map(|text| div().text_color(p.tx2).font_family(MONO_FONT).child(text)),
                    )
                    .child("查看容器 →")
                    .on_click(cx.listener(move |this, _, _, cx| this.show_container(&name, cx)))
            }))
            .into_any_element()
    }
}
