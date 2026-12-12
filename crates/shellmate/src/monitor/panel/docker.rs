//! The Docker page: the header card, the containers by compose project with their ports, numbers and buttons,
//! and the log that opens under a container.

use gpui::component::tooltip::Tooltip;
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, div, px};
use shellmate_monitor::commands::ContainerAction;
use shellmate_monitor::docker::Container;

use super::logs::{LogKind, LogPane, log_box};
use super::{MonitorPanel, MonitorPanelEvent, tone_text};
use crate::layout::CONTAINER_ACTIONS_WIDTH;
use crate::monitor::containers::{self, ContainerRow, Group, PortChip};
use crate::monitor::model::{Banner, Page, Tone};
use crate::monitor::services::LogSource;
use crate::theme::{ActivePalette as _, CARD_RADIUS, MONO_FONT, Palette};
use crate::ui::{card_shadow, ellipsis};

/// The subject of the pane of a container whose page is not in front: nothing follows, nothing is kept.
const CLOSED: &str = "closed";

/// How many lines of a log are drawn under a container.
const LOG_LINES: usize = 5;

fn log_key(container: &Container) -> String {
    format!("container:{}:{}", container.name, container.state.is_running())
}

/// What a button of a container row looks like.
struct RowButton {
    id: &'static str,
    label: &'static str,
    enabled: bool,
    tone: Tone,
    open: bool,
}

impl MonitorPanel {
    pub fn set_container_busy(&mut self, busy: std::collections::HashMap<String, &'static str>, cx: &mut Context<Self>) {
        if self.container_busy != busy { self.container_busy = busy; cx.notify(); }
    }

    #[cfg(debug_assertions)]
    pub fn demo_container_busy(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.container("app") { self.container_busy.insert(c.id.clone(), "正在停止…"); }
        cx.notify();
    }

    /// The container called `name` in the newest list.
    fn container(&self, name: &str) -> Option<&Container> {
        self.data.docker.as_deref()?.containers.iter().find(|c| c.name == name)
    }

    pub(super) fn runtime(&self) -> Option<&shellmate_monitor::ContainerRuntime> {
        self.data.probe.as_deref()?.usable_container_runtime()
    }

    /// Keeps the open log in step with the page and with the container: it follows only while the Docker page
    /// is in front, starts again when the container starts or stops (a stopped one shows its last lines, a
    /// running one follows), and closes when the container is gone.
    pub(super) fn sync_container_log(&mut self, cx: &mut Context<Self>) {
        let Some((name, pane)) = self.container_log.as_ref() else { return };
        let name = name.clone();
        let Some(container) = self.container(&name).cloned() else {
            self.container_log = None;
            return;
        };
        if self.page != Page::Docker || self.resources.page != shellmate_monitor::docker::resources::Page::Containers || !self.local_visible {
            // Not looking: the channel on the server is closed, and the lines are not kept.
            if pane.subject != CLOSED {
                self.container_log = Some((name, LogPane::fixed(CLOSED.to_string(), LogKind::Docker, Vec::new())));
            }
            return;
        }
        if pane.subject == log_key(&container) {
            return;
        }
        self.start_container_log(&container, cx);
    }

    fn start_container_log(&mut self, container: &Container, cx: &mut Context<Self>) {
        let source = match self.runtime() {
            Some(runtime) if self.data.local() => containers::log_with_tool(container, runtime, &runtime.path),
            Some(runtime) => containers::log_source(container, runtime),
            None => LogSource::Denied("这台主机没有可用的容器工具"),
        };
        let pane = LogPane::start(log_key(container), LogKind::Docker, source, self.monitor.as_ref(), cx);
        self.container_log = Some((container.name.clone(), pane));
    }

    /// 日志 on a row: opens the log under the container, or closes it.
    fn toggle_container_log(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.container_log.as_ref().is_some_and(|(open, _)| open == name) {
            self.container_log = None;
        } else if let Some(container) = self.container(name).cloned() {
            self.start_container_log(&container, cx);
        }
        cx.notify();
    }

    /// The Docker page with the log of this container open (a click on 查看容器 in 需要关注).
    pub fn show_container(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(container) = self.container(name).cloned() else { return };
        self.page = Page::Docker;
        self.resources.page = shellmate_monitor::docker::resources::Page::Containers;
        self.start_container_log(&container, cx);
        if let Some(view) = &self.data.docker
            && let Some(index) = containers::groups(view, &self.data.forwards).iter().position(|g| g.rows.iter().any(|r| r.name == name)) {
            self.docker_scroll.scroll_to_top_of_item(index);
        }
        cx.emit(MonitorPanelEvent::PageChanged(Page::Docker));
        cx.notify();
    }

    /// Debug review hook: the log under a container with made-up lines.
    #[cfg(debug_assertions)]
    pub fn demo_container_log(
        &mut self,
        name: &str,
        lines: Vec<shellmate_monitor::services::LogLine>,
        cx: &mut Context<Self>,
    ) {
        if let Some(container) = self.container(name).cloned() {
            self.container_log = Some((name.to_string(), LogPane::fixed(log_key(&container), LogKind::Docker, lines)));
            cx.notify();
        }
    }

    // ---- drawing -----------------------------------------------------------------------------

    fn chip_button(&self, ix: (usize, usize), chip: &PortChip, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let (bg, fg) = if chip.forwarded { (p.oks, p.ok) } else if chip.published { (p.accs, p.acc) } else { (p.card2, p.tx2) };
        let target = chip.target.clone();
        let tooltip: SharedString = if self.data.local() {
            format!("{}\n{}", chip.label, if chip.published { "已映射到宿主机" } else { "仅容器内部端口，未发布到宿主机" })
        } else { format!("{}\n{}", chip.label, chip.tooltip) }.into();
        div()
            .id(("port-chip", ix.0 * 100 + ix.1))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(7.))
            .bg(bg)
            .text_color(fg)
            .text_size(px(11.5))
            .font_family(MONO_FONT)
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .when(!self.data.local(), |button| button.cursor_pointer().hover(|d| d.opacity(0.85))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(MonitorPanelEvent::ForwardPort(target.clone())))))
            .flex_none()
            .child(if chip.published { chip.label.clone() } else { format!("{} · 未发布", chip.label) })
            .into_any_element()
    }

    /// A button of a container row; `press` is what it does.
    fn row_button(
        &self,
        spec: RowButton,
        ix: usize,
        press: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (bg, fg) = match (spec.tone, spec.open) {
            (_, true) => (p.accs, p.acc),
            (Tone::Err, _) => (p.errs, p.err),
            (Tone::Plain, _) => (p.accs, p.acc),
            _ => (p.card2, p.tx),
        };
        let project = spec.id.starts_with("group-");
        let tooltip = format!("{}{}", spec.label, if project { "项目中的容器" } else { "此容器" });
        let mut element = div()
            .id((spec.id, ix))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .w(px(if project { 68. } else { 40. }))
            .h(px(28.))
            .justify_center()
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(8.))
            .bg(bg)
            .text_color(fg)
            .text_size(px(12.))
            .line_height(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(if project { format!("批量{}", spec.label) } else { spec.label.to_owned() });
        element = if spec.enabled {
            element
                .cursor_pointer()
                .hover(|d| d.opacity(0.85))
                .on_click(cx.listener(move |this, _, _, cx| press(this, cx)))
        } else {
            element.opacity(0.4).cursor_not_allowed()
        };
        element.into_any_element()
    }

    fn container_row(
        &self,
        group: usize,
        index: usize,
        row: &ContainerRow,
        stat_widths: (f32, f32),
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ix = group * 100 + index;
        let compact = crate::layout::Responsive::at(self.width).docker_compact;
        let name_width = if self.width >= 1100. { 241. } else { self.width * 0.20 };
        let status_width = if self.width >= 1100. { 199. } else { self.width * 0.16 };
        let (cpu_width, memory_width) = stat_widths;
        let labels = row.ports.iter().map(|port| if port.published { port.label.clone() } else { format!("{} · 未发布", port.label) }).collect::<Vec<_>>();
        let inline_ports = crate::layout::inline_container_ports(self.width, cpu_width, memory_width, &labels.iter().map(String::as_str).collect::<Vec<_>>());
        let log_open =
            self.container_log.as_ref().is_some_and(|(name, pane)| name == &row.name && pane.subject != CLOSED);
        let dot_color = match row.dot {
            Tone::Ok => p.ok,
            Tone::Warn => p.warn,
            _ => p.tx3,
        };
        let raw_status: SharedString = self.container(&row.name).map(|c| {
            format!("{}\n{}{}", row.status, c.status, if c.oom_killed { "\nOOMKilled：容器因内存不足被终止" } else { "" })
        }).unwrap_or_else(|| row.status.clone()).into();
        let status_color = match row.status_tone {
            Tone::Plain => p.tx2,
            tone => tone_text(p, tone),
        };
        let name = row.name.clone();
        let busy = self.container(&name).and_then(|c| self.container_busy.get(&c.id)).copied();
        let healthy = self.data.docker.as_ref().is_some_and(|v| v.error.is_none())
            && matches!(crate::monitor::model::body(&self.data), crate::monitor::model::Body::Data { stale: false, .. });
        let mutable = healthy && busy.is_none();
        let stable = self.container(&name).is_some_and(|c| matches!(c.state, shellmate_monitor::docker::ContainerState::Running | shellmate_monitor::docker::ContainerState::Exited | shellmate_monitor::docker::ContainerState::Created));
        let spec = |id, label, enabled, tone, open| RowButton { id, label, enabled, tone, open };
        let mut buttons = div()
            .w(px(CONTAINER_ACTIONS_WIDTH)).flex_none().flex().justify_end().gap(px(4.)).ml_auto()
            .child({
                let name = name.clone();
                self.row_button(spec("container-exec", "终端", row.can_exec && mutable, Tone::Plain, false), ix,
                    move |_, cx| cx.emit(MonitorPanelEvent::ContainerTerminal(name.clone())), p, cx)
            })
            .child({
                let name = name.clone();
                self.row_button(spec("container-log", "日志", true, Tone::Off, log_open), ix,
                    move |this, cx| this.toggle_container_log(&name, cx), p, cx)
            });
        let (run_label, run_action, can_toggle) = if row.running {
            ("停止", ContainerAction::Stop, row.can_stop)
        } else {
            ("启动", ContainerAction::Start, stable)
        };
        for (id, label, action, enabled, tone) in [
            ("container-toggle", run_label, run_action, mutable && can_toggle, Tone::Off),
            ("container-restart", "重启", ContainerAction::Restart, row.can_exec && mutable, Tone::Off),
            ("container-remove", "删除", ContainerAction::Remove, mutable && self.container(&name).is_some_and(|c| !matches!(c.state, shellmate_monitor::docker::ContainerState::Other(_))), Tone::Err),
        ] {
            let name = name.clone();
            buttons = buttons.child(self.row_button(spec(id, label, enabled, tone, false), ix,
                move |_, cx| cx.emit(MonitorPanelEvent::Container(action, name.clone())), p, cx));
        }
        let stats = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.))
                .whitespace_nowrap()
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .line_height(px(16.))
                .child(div().w(px(cpu_width)).when(compact, |d| d.w_auto()).flex_none().text_right()
                    .when(compact, |d| d.child(div().text_color(p.tx3).text_size(px(10.)).child("CPU")))
                    .child(row.cpu.clone()))
                .child(div().w(px(memory_width)).when(compact, |d| d.w_auto()).flex_none().text_color(p.tx2)
                    .when(compact, |d| d.child(div().text_color(p.tx3).text_size(px(10.)).child("内存")))
                    .child(row.memory.clone()))
        };
        let line = div()
            .w_full()
            .min_w_0()
            .h(px(58.))
            .flex_none()
            .px(px(20.))
            .flex()
            .items_center()
            .gap(px(10.))
            .when(compact, |d| d.h_auto().min_h(px(58.)).py(px(10.)).flex_wrap())
            .child(
                div().min_w_0().flex().items_center().gap(px(10.))
                    .when(compact, |d| d.flex_1().min_w(px(178.)))
                    .when(!compact, |d| d.w(px(name_width + 18.)).flex_none())
                    .child(div().size(px(8.)).flex_none().rounded_full().bg(dot_color))
                    .child(div().min_w_0().flex_1().flex().flex_col()
                    .child(
                        ellipsis(("container-name", ix), name.clone())
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(13.))
                            .line_height(px(16.)),
                    )
                    .child(
                        ellipsis(("container-image", ix), row.image.clone())
                            .font_family(MONO_FONT)
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(p.tx2)
                            .when_some(self.container(&name).and_then(|c| c.resources.as_ref()).map(|r| r.image_id.clone()), |d, id| d.cursor_pointer().hover(|d| d.text_color(p.acc)).on_click(cx.listener(move |this, _, window, cx| this.show_resource(shellmate_monitor::docker::resources::Page::Images, &id, window, cx)))),
                    ),
            ))
            .when(!compact, |d| {
                d.child(
                    div().id(("container-status", ix)).min_w_0().truncate().child(busy.map(str::to_owned).unwrap_or_else(|| row.status.clone())).tooltip({
                        let raw_status = raw_status.clone();
                        move |window, cx| Tooltip::new(raw_status.clone()).build(window, cx)
                    })
                        .w(px(status_width))
                        .flex_none()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(if busy.is_some() { p.acc } else { status_color }),
                )
            })
            .when(!compact, |d| {
                d.child(div().flex_1().min_w_0().flex().flex_wrap().gap(px(6.)).when(inline_ports, |d| {
                    d.children(row.ports.iter().enumerate().map(|(i, port)| self.chip_button((ix, i), port, p, cx)))
                }))
                .child(stats())
            })
            .child(buttons);
        let mut result = div().id(("container", ix)).w_full().min_w_0().flex_none().flex().flex_col().child(line);
        if compact {
            result = result.child(
                div()
                    .ml(px(38.))
                    .mr(px(20.))
                    .pb(px(8.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().id(("container-status", ix)).min_w_0().truncate().child(busy.map(str::to_owned).unwrap_or_else(|| row.status.clone())).tooltip({
                        let raw_status = raw_status.clone();
                        move |window, cx| Tooltip::new(raw_status.clone()).build(window, cx)
                    })
                            .flex_1()
                            .min_w(px(100.))
                            .text_size(px(12.))
                            .text_color(if busy.is_some() { p.acc } else { status_color }),
                    )
                    .child(stats()),
            );
        }
        if !inline_ports && !row.ports.is_empty() {
            result = result.child(
                div()
                    .ml(px(38.))
                    .mr(px(20.))
                    .pb(px(10.))
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(row.ports.iter().enumerate().map(|(i, port)| self.chip_button((ix, i), port, p, cx))),
            );
        }
        if log_open {
            if let Some(container) = self.container(&name) { result = result.child(self.container_resource_links(ix, container, p, cx)); }
            let caption = self.container(&name).map_or("", containers::log_caption);
            result = result.child(
                div()
                    .ml(px(38.))
                    .mr(px(20.))
                    .mb(px(6.))
                    .mt(px(2.))
                    .min_w_0()
                    .rounded(px(12.))
                    .bg(shellmate_term::colors::to_hsla(cx.terminal_style().palette.background))
                    .px(px(12.))
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        ellipsis(("container-log-caption", ix), caption)
                            .text_size(px(11.5))
                            .line_height(px(18.))
                            .font_family(MONO_FONT)
                            .text_color(p.acc),
                    )
                    .child(
                        log_box(self.container_log.as_ref().map(|(_, pane)| pane), "没有日志", LOG_LINES, p)
                            .p_0()
                            .bg(gpui::transparent_black())
                            .h(px(LOG_LINES as f32 * 18.)),
                    ),
            );
        }
        result.into_any_element()
    }

    fn container_stat_widths(&self) -> (f32, f32) {
        let containers = self.data.docker.as_ref().map(|v| v.containers.as_slice()).unwrap_or_default();
        let cpu = containers.iter().map(containers::cpu_text).collect::<Vec<_>>();
        let memory = containers.iter().map(containers::memory_text).collect::<Vec<_>>();
        (crate::layout::numeric_width(cpu.iter().map(String::as_str), 7.2, 52.),
         crate::layout::numeric_width(memory.iter().map(String::as_str), 7.2, 120.))
    }

    fn group_card(&self, index: usize, group: &Group, stat_widths: (f32, f32), p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let compact = crate::layout::Responsive::at(self.width).docker_compact;
        let (cpu_width, memory_width) = stat_widths;
        let details: SharedString = format!("{}\n{}", group.name, group.subtitle).into();
        let busy_count = group.rows.iter().filter(|row| self.container(&row.name).is_some_and(|c| self.container_busy.contains_key(&c.id))).count();
        let available = busy_count == 0 && self.data.docker.as_ref().is_some_and(|v| v.error.is_none())
            && matches!(crate::monitor::model::body(&self.data), crate::monitor::model::Body::Data { stale: false, .. });
        // A partially running project offers stop for its live members; once all
        // members have stopped, the same slot offers start for startable members.
        let (toggle_label, toggle_action, can_toggle) = if group.rows.iter().any(|r| r.can_stop) {
            ("停止", ContainerAction::Stop, true)
        } else {
            ("启动", ContainerAction::Start, group.rows.iter().any(|r| self.container(&r.name)
                .is_some_and(|c| matches!(c.state, shellmate_monitor::docker::ContainerState::Exited | shellmate_monitor::docker::ContainerState::Created))))
        };
        let project_actions = div().w(px(CONTAINER_ACTIONS_WIDTH)).flex().flex_none().justify_end().items_center().gap(px(6.))
            .children([
                ("group-toggle", toggle_label, toggle_action, can_toggle),
                ("group-restart", "重启", ContainerAction::Restart, group.rows.iter().any(|r| r.can_exec)),
                ("group-remove", "删除", ContainerAction::Remove, !group.rows.is_empty()),
            ].into_iter().map(|(id, label, action, has_target)| {
                let name = group.name.clone();
                let spec = RowButton { id, label, enabled: available && has_target, tone: if action == ContainerAction::Remove { Tone::Err } else { Tone::Off }, open: false };
                self.row_button(spec, index, move |_, cx| cx.emit(MonitorPanelEvent::ContainerGroup(action, name.clone())), p, cx)
            }));
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .flex_none()
            .py(px(10.))
            .bg(p.card)
            .rounded(CARD_RADIUS)
            .shadow(card_shadow(p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(10.))
                    .px(px(20.))
                    .py(px(6.))
                    .child(
                        div().id(("container-group", index)).truncate()
                            .child(if group.subtitle.is_empty() { group.name.clone() } else {
                                format!("项目 · {} 个容器   {}", group.rows.len(), group.name)
                            })
                            .flex_1().min_w_0()
                            .when(!group.subtitle.is_empty(), |d| d.tooltip(move |window, cx| Tooltip::new(details.clone()).max_w(px(600.)).build(window, cx)))
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(14.))
                            .line_height(px(17.)),
                    )
                    .when(busy_count > 0, |d| d.child(div().text_size(px(11.5)).text_color(p.acc).child(format!("{busy_count} 个处理中"))))
                    .when(!compact, |d| d.child(
                        div().flex_none().flex().items_center().gap(px(12.)).text_size(px(11.)).text_color(p.tx3)
                            .child(div().w(px(cpu_width)).text_right().child("CPU"))
                            .child(div().w(px(memory_width)).child("内存"))
                    ))
                    .when(!group.subtitle.is_empty(), |d| d.child(project_actions))
                    .when(!compact && group.subtitle.is_empty(), |d| d.child(div().w(px(CONTAINER_ACTIONS_WIDTH)).flex_none())),
            )
            .children(group.rows.iter().enumerate().map(|(i, row)| self.container_row(index, i, row, stat_widths, p, cx)))
            .into_any_element()
    }

    pub(super) fn render_docker(
        &self,
        stale: bool,
        banner: Option<Banner>,
        clock: super::Clock,
        p: &Palette,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(view), Some(runtime)) = (self.data.docker.clone(), self.runtime().cloned()) else {
            let page = crate::monitor::model::loading("容器列表");
            return self.message_card(&page.title, &page.detail, false, p, cx);
        };
        let opacity = clock.fade("docker-compact-layout", crate::layout::Responsive::at(self.width).docker_compact, window, cx);
        let header = containers::header(&view, &runtime);
        let groups = containers::groups(&view, &self.data.forwards);
        let stat_widths = self.container_stat_widths();
        let engine: SharedString = header.title.clone().into();
        let title = match runtime.kind {
            shellmate_monitor::probe::RuntimeKind::Docker => "Docker Engine",
            shellmate_monitor::probe::RuntimeKind::Podman => "Podman",
        };
        let summary = if self.resources.page == shellmate_monitor::docker::resources::Page::Containers {
            header.summary.clone()
        } else if self.resources.page == shellmate_monitor::docker::resources::Page::Images {
            view.usage.images_size.map(|size| format!("占用 {}", crate::monitor::format::decimal_size(size))).unwrap_or_default()
        } else { String::new() };
        let top = div().min_w_0().w_full().flex_none().flex().flex_col().gap(px(12.))
            .px(px(16.)).py(px(12.)).bg(p.card).rounded(CARD_RADIUS).shadow(card_shadow(p))
            .child(div().flex().flex_wrap().items_center().gap(px(12.))
                .child(div().id("docker-runtime-title").text_size(px(14.)).font_weight(FontWeight::BOLD).child(title)
                    .tooltip(move |window, cx| Tooltip::new(engine.clone()).build(window, cx)))
                .when(!summary.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(p.tx2).child(summary))))
            .child(self.resource_navigation(p, cx));

        let error = header.error.clone().map(|why| {
            div()
                .flex()
                .flex_none()
                .px(px(16.))
                .py(px(10.))
                .rounded(px(14.))
                .bg(p.warns)
                .text_color(p.warn)
                .text_size(px(12.))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("读取容器时出错（显示的是上一次的结果）：{why}"))
        });

        div()
            .id("monitor-docker")
            .w_full()
            .min_w_0()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(banner.map(|b| self.banner(&b, p, cx)))
            .children(error)
            .child(top)
            .children(self.resource_task(p, cx))
            .when(self.resources.page != shellmate_monitor::docker::resources::Page::Containers, |d| d.child(self.render_resources(stale, p, cx)))
            .when(self.resources.page == shellmate_monitor::docker::resources::Page::Containers, |d| d.child(
                crate::ui::scroll::page_scroll("docker-fades", div()
                    .id("docker-groups")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.docker_scroll)
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .pb(px(10.))
                    .opacity(opacity * if stale { 0.5 } else { 1. })
                    .children(groups.iter().enumerate().map(|(i, group)| self.group_card(i, group, stat_widths, p, cx)))
                    .when(groups.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .py(px(40.))
                                .text_center()
                                .text_size(px(13.))
                                .text_color(p.tx3)
                                .child("这台主机上还没有容器"),
                        )
                    }), &self.docker_scroll, p.win, 10.),
            ))
            .into_any_element()
    }
}
