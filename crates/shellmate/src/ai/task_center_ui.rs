//! Local, conversation-owned task list shared by the footer and /tasks.
use super::*;
use crate::ai::{
    tasks::{
        Kind, Status as Process,
        overview::{Impact, Key, Row},
    },
    tool_model as model,
};
use agent_ui::{ActionTone, pill_action};

#[derive(Default)]
pub(super) struct Center {
    pub open: bool,
    running_only: bool,
    pub detail: Option<Key>,
    scroll: ScrollHandle,
    pub error: Option<String>,
}
impl Center {
    pub fn close(&mut self) {
        *self = Self::default();
    }
    pub fn back(&mut self) {
        self.error = None;
        if self.detail.take().is_none() {
            self.close();
        }
    }
}
impl Drawer {
    pub(super) fn task_rows(&self) -> Vec<Row> {
        let mut rows: Vec<_> = if self.fixture {
            self.fixture_tasks.iter().cloned().map(Row::new).collect()
        } else {
            self.tasks
                .as_ref()
                .map(|t| t.overview())
                .unwrap_or_default()
        };
        rows.sort_by_key(|r| (!r.running(), std::cmp::Reverse(r.info.started)));
        rows
    }
    pub(super) fn open_tasks(&mut self, running_only: bool, cx: &mut Context<Self>) {
        self.history = false;
        self.chooser = false;
        self.permission_menu = false;
        self.state.context_popover.close();
        self.dismiss_mentions();
        self.popup.escape();
        self.state.queue_expanded = false;
        self.state.task_center = Center {
            open: true,
            running_only,
            ..Default::default()
        };
        cx.notify();
    }
    fn confirm_stop_tasks(&self, w: &mut Window, cx: &mut Context<Self>) {
        let drawer = cx.entity().downgrade();
        let conversation = self.state.id.clone();
        let registry = self.tasks.clone();
        let impact = Impact::capture(&self.task_rows());
        if impact.description.is_empty() {
            return;
        }
        let text = format!(
            "将停止本对话中的{}。\n\n当前回复也会停止，待审批操作会取消。排队消息和独立终端窗口会保留。",
            impact.description
        );
        crate::dialogs::confirm::ConfirmDialog::open(
            "停止全部任务？",
            text,
            "全部停止",
            true,
            move |_, cx| {
                drawer
                    .update(cx, |s, cx| {
                        let same = match (&s.tasks, &registry) {
                            (Some(a), Some(b)) => a.same_registry(b),
                            (None, None) => s.fixture,
                            _ => false,
                        };
                        if !same
                            || s.state.id != conversation
                            || Impact::capture(&s.task_rows()) != impact
                        {
                            return Err("任务已变化，请返回任务列表重新确认".into());
                        }
                        if s.fixture {
                            for task in &mut s.fixture_tasks {
                                if task.status == Process::Running {
                                    task.status = Process::Stopped;
                                }
                            }
                            s.stop_reply(cx);
                        } else {
                            s.stop_all_tasks(cx);
                        }
                        s.state.task_center.running_only = false;
                        cx.notify();
                        Ok(())
                    })
                    .map_err(|_| "对话已关闭".to_owned())?
            },
            w,
            cx,
        );
    }
    fn show_task(&mut self, key: &Key, w: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.task_rows().into_iter().find(|r| r.key() == *key) else {
            self.state.task_center.error = Some("任务已不可用".into());
            cx.notify();
            return;
        };
        self.state.task_center.error = None;
        if row.info.kind == Kind::Agent {
            if self.state.subagents.contains_key(&row.info.id) {
                self.open_child(&row.info.id, w, cx);
            } else {
                self.state.task_center.error = Some("子任务记录不可用".into());
            }
        } else if row.pty() {
            if !crate::ai::pty_ui::show(&row.info.id, cx) {
                self.state.task_center.error = Some("独立终端已关闭".into());
            }
        } else {
            self.state.task_center.detail = Some(key.clone());
            if let Some(pane) = self
                .state
                .output_panes
                .get(&format!("output:{}", key.output))
            {
                pane.update(cx, |s, cx| s.open(cx));
            }
        }
        cx.notify();
    }
    pub(super) fn task_center(
        &self,
        rows: &[Row],
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let center = &self.state.task_center;
        if !center.open || self.history {
            return None;
        }
        let p = cx.palette().clone();
        let running = rows.iter().filter(|r| r.running()).count();
        let mut sheet = div()
            .id("task-center")
            .absolute()
            .inset_0()
            .occlude()
            .bg(p.card)
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(self.layout.inset))
            .min_w_0()
            .min_h_0()
            .text_size(px(12.))
            .text_color(p.tx2);
        if let Some(key) = &center.detail {
            let current = rows.iter().find(|t| t.key() == *key);
            let header = pill_action("task-back", "← 任务列表", ActionTone::Quiet, cx)
                .self_start()
                .px(px(4.))
                .text_color(p.acc)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.state.task_center.back();
                    cx.notify();
                }));
            let pane = self
                .state
                .output_panes
                .get(&format!("output:{}", key.output));
            return Some(
                sheet
                    .child(header)
                    .children(
                        center
                            .error
                            .as_ref()
                            .map(|e| div().text_color(p.warn).child(e.clone())),
                    )
                    .child(
                        div()
                            .id("task-details")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .children(current.map(|r| self.task_row(r, true, cx)))
                            .child(super::tool_ui::section("执行输出", &p))
                            .children(
                                pane.cloned()
                                    .map(|pane| div().flex_none().min_w_0().child(pane)),
                            ),
                    ),
            );
        }
        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.))
            .flex_none()
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(p.tx)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("本次任务"),
            );
        if running > 0 {
            header = header.child(
                pill_action("stop-all-tasks", "全部停止", ActionTone::Quiet, cx)
                    .text_color(p.err)
                    .px(px(4.))
                    .on_click(cx.listener(|s, _, w, cx| s.confirm_stop_tasks(w, cx))),
            );
        }
        let drawer = cx.entity().downgrade();
        let tabs = crate::ui::Segments::Playback.render(
            "task-filter",
            vec![
                crate::ui::SegmentItem::new(format!("运行中 {running}"), center.running_only),
                crate::ui::SegmentItem::new(format!("全部 {}", rows.len()), !center.running_only),
            ],
            move |index, _, cx| {
                let _ = drawer.update(cx, |s, cx| {
                    let center = &mut s.state.task_center;
                    center.running_only = index == 0;
                    center.error = None;
                    center.scroll = ScrollHandle::new();
                    cx.notify();
                });
            },
            cx,
        );
        sheet = sheet.child(header).child(tabs.flex_none());
        if let Some(error) = &center.error {
            sheet = sheet.child(div().text_color(p.warn).child(error.clone()));
        }
        let mut list = div()
            .id("task-list")
            .track_scroll(&center.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .flex()
            .flex_col()
            .gap(px(8.));
        if rows.is_empty() || center.running_only && running == 0 {
            list = list.child(
                div()
                    .py(px(16.))
                    .text_color(p.tx3)
                    .child(if rows.is_empty() {
                        "当前对话暂无任务"
                    } else {
                        "任务已结束，可在「全部」查看结果"
                    }),
            );
        }
        for row in rows.iter().filter(|r| !center.running_only || r.running()) {
            list = list.child(self.task_row(row, false, cx));
        }
        Some(sheet.child(list))
    }
    fn task_row(&self, row: &Row, detail: bool, cx: &mut Context<Self>) -> Div {
        let p = cx.palette().clone();
        let task = &row.info;
        let key = row.key();
        let id = format!("task:{}:{}", key.scope, key.id);
        let mut status = model::task_status(task);
        if task.kind == Kind::Agent && row.running() {
            if self.state.active_steps.iter().any(|(_, s)| {
                s.started.is_none() && s.source.as_ref().is_some_and(|a| a.id == task.id)
            }) {
                status = model::Status::Approval;
            } else if self
                .state
                .subagents
                .get(&task.id)
                .is_some_and(|v| v.questions.iter().any(|q| q.response.is_none()))
            {
                status = model::Status::Question;
            }
        }
        let (bg, fg) = status.badge_colors(&p);
        let label = if row.stopping {
            "正在停止"
        } else {
            status.label()
        };
        let mut meta = Vec::new();
        if let Some(dest) = &task.destination {
            meta.push(dest.label.clone());
        } else if self.fixture && !self.label.is_empty() {
            meta.push(self.label.clone());
        }
        if task.kind == Kind::Command && !row.pty() {
            meta.push(
                if row.running() && task.occupies_terminal() {
                    "占用终端"
                } else {
                    task.target_label()
                }
                .into(),
            );
        }
        if let Some(owner) = &task.owner {
            meta.push(
                self.state
                    .subagents
                    .get(owner)
                    .map(|v| v.description.clone())
                    .unwrap_or_else(|| owner.clone()),
            );
        }
        let mut card = div()
            .flex_none()
            .w_full()
            .min_w_0()
            .rounded(px(12.))
            .bg(p.card2)
            .p(px(9.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(5.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .child(row.kind()),
                    )
                    .child(div().flex_1())
                    .child(agent_ui::status_badge(label, fg, bg, false)),
            );
        let title = if row.purpose.trim().is_empty() {
            &task.command
        } else {
            &row.purpose
        };
        if !detail {
            card = card.child(
                div()
                    .text_color(p.tx)
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .whitespace_normal()
                    .child(model::compact(
                        title,
                        if self.layout.compact { 45 } else { 90 },
                    )),
            );
        }
        if !meta.is_empty() {
            card = card.child(
                div()
                    .text_color(p.tx2)
                    .text_size(px(11.5))
                    .line_height(px(16.))
                    .whitespace_normal()
                    .child(meta.join(" · ")),
            );
        }
        let mut facts = vec![];
        if let Some(elapsed) = row
            .elapsed
            .or_else(|| row.running().then(|| task.started.elapsed()))
        {
            facts.push(model::elapsed(elapsed.as_millis() as u64));
        }
        if task.kind == Kind::Command && !row.pty() && task.service.is_none() && row.running() {
            facts.push(
                if row.wait_expired {
                    "等待到时，继续运行"
                } else if task.background {
                    "异步运行"
                } else {
                    "等待结果"
                }
                .into(),
            );
        }
        if let Some(service) = task.service.filter(|_| row.running()) {
            facts.push(
                match service {
                    crate::ai::tasks::ServiceState::Ready => "已收到就绪信号",
                    _ => service.label(),
                }
                .into(),
            );
        }
        if let Process::Exited(Some(code)) = task.status
            && task.kind == Kind::Command
        {
            facts.push(format!("退出码 {code}"));
        }
        if matches!(
            task.status,
            Process::Busy | Process::Disconnected | Process::StepLimit
        ) {
            facts.push(task.status_text());
        }
        if !facts.is_empty() {
            card = card.child(
                div()
                    .text_size(px(11.))
                    .text_color(p.tx3)
                    .whitespace_normal()
                    .child(facts.join(" · ")),
            );
        }
        if detail {
            if let Some(dest) = &task.destination
                && let Some(cwd) = &dest.cwd
            {
                card = card.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.tx3)
                        .whitespace_normal()
                        .child(cwd.clone()),
                );
            }
            card = card.child(agent_ui::command_block(
                &task.command,
                format!("{id}:raw").into(),
                self.selection_scroll.clone(),
                cx,
            ));
        }
        if !row.pty() && let Some(dest) = &task.destination {
            card = card.child(self.locate_action(&id, &dest.session_id, cx));
        }
        let mut actions = agent_ui::step_actions().flex_wrap().gap(px(4.));
        if !detail {
            let view = if row.pty() {
                "查看终端"
            } else if task.kind == Kind::Agent {
                "查看对话"
            } else {
                "查看输出"
            };
            let show = key.clone();
            actions = actions.child(
                pill_action(
                    SharedString::from(format!("{id}:show")),
                    view,
                    ActionTone::Card,
                    cx,
                )
                .px(px(6.))
                .on_click(cx.listener(move |s, _, w, cx| s.show_task(&show, w, cx))),
            );
        }
        if row.running() && !row.stopping {
            actions = actions.child(
                pill_action(
                    SharedString::from(format!("{id}:stop")),
                    task.stop_label(),
                    ActionTone::Danger,
                    cx,
                )
                .px(px(6.))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.task_rows()
                        .iter()
                        .any(|r| r.key() == key && r.running() && !r.stopping)
                    {
                        s.stop_scoped_task(&key.scope, &key.id, cx);
                    } else {
                        cx.notify();
                    }
                })),
            );
        }
        card.when(!detail || row.running() && !row.stopping, |d| {
            d.child(actions)
        })
    }
}
