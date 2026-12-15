use super::*;
use crate::ai::host::{Approval, Ui};
use crate::ai::scroll::ScrollArea;
use crate::dialogs::{self, DialogBody, Tone};
use gpui::component::input::{Textarea, TextareaState};
#[cfg(debug_assertions)]
use shellmate_ai::{Answer, AnswerItem, StepStatus};
use shellmate_ai::{
    agent::{Target, ToolCall, ToolOutcome},
    policy::{Class, classify},
};
use std::time::{Duration, Instant};


pub(super) struct ActiveStep {
    pub interaction: Option<crate::ai::host::TerminalAction>,
    pub options_open: bool,
    pub options: Option<agent::ExecutionOptions>,
    original_target: Target,
    original_async: bool,
    pub source: Option<shellmate_ai::SubagentRef>,
    pub call: ToolCall,
    pub reply: Option<crate::ai::host::Reply>,
    pub redline: bool,
    pub started: Option<Instant>,
    pub automatic: bool,
    pub edit: Option<Entity<TextareaState>>,
    _edit_subscription: Option<Subscription>,
    pub reason: Option<Entity<InputState>>,
}
impl ActiveStep {
    pub(super) fn same_request(&self, reply: Option<&crate::ai::host::Reply>) -> bool {
        match (self.reply.as_ref(), reply) {
            (Some(current), Some(expected)) => current.same_request(expected),
            (None, None) => true,
            _ => false,
        }
    }
    fn reset_options(&mut self) {
        self.call.target = self.original_target;
        self.call.run_in_background = self.original_async;
    }
    fn changed_options(&self) -> bool {
        self.call.target != self.original_target || self.call.run_in_background != self.original_async
    }
    fn option_origin(&self, channel: bool) -> &'static str {
        let changed = if channel { self.original_target != self.call.target }
            else { self.original_async != self.call.run_in_background };
        if changed { return "手动修改"; }
        if !channel && self.call.service.is_some() { return "持续服务"; }
        let Some(options) = self.options else { return "" };
        let explicit = if channel { options.explicit_target } else { options.explicit_wait };
        if explicit { "AI 选择" } else { "系统默认" }
    }
    fn wait_hint(&self) -> String {
        if let Some(service) = &self.call.service {
            return format!("持续服务 · 启动检查 {} 秒", service.startup_timeout_secs);
        }
        if self.call.run_in_background { return "AI 继续处理".into(); }
        let seconds = self.call.timeout.as_secs();
        match self.options {
            Some(agent::ExecutionOptions { requested_secs: Some(n), .. }) if n != seconds =>
                format!("AI 请求 {n} 秒，按设置等待 {seconds} 秒"),
            Some(agent::ExecutionOptions { requested_secs: Some(_), .. }) => format!("AI 指定等待 {seconds} 秒"),
            Some(_) => format!("默认等待 {seconds} 秒"),
            None => format!("等待 {seconds} 秒"),
        }
    }
    fn command(&self, cx: &App) -> String {
        self.edit.as_ref().map(|i| i.read(cx).value().to_string())
            .unwrap_or_else(|| self.call.command.clone())
    }
    pub fn new(call: ToolCall) -> Self {
        let redline = call.class == Class::RedLine;
        Self {
            interaction:None,
            options_open: false,
            options: None,
            original_target: call.target,
            original_async: call.run_in_background,
            source: None,
            call,
            reply: None,
            redline,
            started: None,
            automatic: false,
            edit: None,
            _edit_subscription: None,
            reason: None,
        }
    }
}
impl Drawer {
    pub(super) fn stop_scoped_task(&mut self, scope: &str, id: &str, cx: &mut Context<Self>) {
        let accepted = if self.fixture {
            self.fixture_tasks.iter_mut().find(|t| t.id == id).is_some_and(|t| {
                t.status = crate::ai::tasks::Status::Stopped;
                true
            })
        } else {
            self.tool_tasks(scope).is_some_and(|t| t.stop(id))
        };
        if !accepted {
            let hint = "任务已结束或不可用，未发送停止请求".into();
            if self.state.task_center.open && self.state.child_page.selected.is_none() {
                self.state.task_center.error = Some(hint);
            } else { self.child_error(hint, cx); }
        }
        cx.notify();
    }
    pub(super) fn permission_key(&self) -> &str {
        self.host.as_deref().unwrap_or("local")
    }
    pub(super) fn release_context(&mut self, cx: &mut Context<Self>) {
        if self.runtime.is_some(){return;}
        if !self.state.model.busy
            && self.state.child_page.selected.is_none()
            && !self.state.pending
            && !self.state.timing.live()
            && self.state.continuation.is_none()
            && !self.has_running_tasks()
            && self.state.control.snapshot().inputs.is_empty()
            && !self.state.control.pending_completions()
            && let Some(context) = self.next_context.take()
        {
            self.sync_context(context, cx);
        }
    }

    pub(super) fn agent_event(&mut self, event: AgentEvent) {
        match &event{
            AgentEvent::StepProposed(call)=>self.state.tool_ids.start(&call.id),
            AgentEvent::ToolStarted(call)=>self.state.tool_ids.start(&call.id),
            AgentEvent::StepFinished{call,..}=>{if let Some(shellmate_ai::Entry::Step(step))=self.state.model.conversation.entries().iter().rev().find(|e|matches!(e,shellmate_ai::Entry::Step(_))){self.state.tool_ids.finish(&call.id,&step.call.id);}}
            AgentEvent::ToolFinished(id)=>{if let Some(shellmate_ai::Entry::Step(step))=self.state.model.conversation.entries().iter().rev().find(|e|matches!(e,shellmate_ai::Entry::Step(_))){self.state.tool_ids.finish(id,&step.call.id);}}
            AgentEvent::Done(_)|AgentEvent::Released(_)|AgentEvent::Error(_)|AgentEvent::Paused{..}=>self.state.tool_ids.clear_active(),
            _=>{}
        }
        self.timing_event(&event);
        if !matches!(event, AgentEvent::Retrying { .. }) {
            self.state.model.retrying = None;
        }
        match event {
            AgentEvent::ToolStarted(call)=>self.state.active_tools.push(call),
            AgentEvent::ToolFinished(id)=>self.state.active_tools.retain(|c|c.id!=id),
            AgentEvent::InputsAccepted(ids)=>{self.state.active_tools.clear();self.state.accepted_inputs.extend(ids);},
            AgentEvent::CompletionsAccepted(ids)=>self.state.accepted_events.extend(ids),
            AgentEvent::Retrying { attempt, max, delay, error } => {
                self.state.model.retrying = Some(format!("{error}，{} 秒后重试（第 {attempt}/{max} 次）", delay.as_secs()));
            }
            AgentEvent::Context { used, window, trigger } => {
                if let Some((budget, _)) = &mut self.state.run_budget {
                    budget.window = window;
                    budget.trigger = trigger;
                    budget.reserve = budget.auto.saturating_sub(trigger);
                }
                self.state.model.event(Event::Context { used, window, trigger });
            }
            AgentEvent::Compacting { tier } => self.state.model.event(Event::Compacting { tier }),
            AgentEvent::Compacted { before, after, summary } => self.state.model.event(Event::Compacted { before, after, summary }),
            AgentEvent::Reasoning {block,..} => self.state.model.thinking = !block.complete,
            AgentEvent::Thinking => self.state.model.event(Event::Thinking),
            AgentEvent::TextDelta(_) | AgentEvent::Command(_) => self.state.model.thinking = false,
            AgentEvent::Done(u) => {
                if let Some(tasks)=&self.tasks{tasks.release_interaction();}
                self.state.active_tools.clear();
                self.state.model.event(Event::Done(u));
                self.state.model.manual_compaction = false;
                // Retain the run configuration for queued input and background-result delivery.
            }
            AgentEvent::Released(_) => {
                if let Some(tasks)=&self.tasks{tasks.release_interaction();}
                self.state.active_tools.clear();
                self.state.model.event(Event::Done(None));
                self.state.model.manual_compaction = false;
            }
            AgentEvent::Error(e) => {
                if let Some(tasks)=&self.tasks{tasks.release_interaction();}
                self.state.active_tools.clear();
                self.state.control.hold();self.state.control.release_claims();
                self.state.model.event(Event::Error(e));
                self.state.model.manual_compaction = false;
                if self.state.continuation.is_none() { self.state.run_config = None; }
            }
            // The bridge owns the pending card; separate channels can deliver this after Approval.
            AgentEvent::StepProposed(_) => self.state.model.thinking = false,
            AgentEvent::StepFinished { .. } => { self.state.active_steps.clear_main(); }
            AgentEvent::Paused { reason, steps, resume } => {
                if let Some(tasks)=&self.tasks{tasks.release_interaction();}
                self.state.active_tools.clear();
                self.state.control.hold();
                self.state.model.pause(reason);
                self.state.continuation = Some(resume);
                self.state.resume_steps = steps;
            }
        }
    }
    pub(super) fn resume(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.state.continuation.is_none() || self.state.model.busy {
            return;
        }
        if let Some(config) = self.state.run_config.clone() {
            self.state.control.resume();self.state.control.reset_budget();
            self.state.model.busy = true;
            self.state.model.error = None;
            self.state.model.pause_reason = None;
            self.start(config, w, cx);
        }
    }
    pub(super) fn bridge(
        &self,
        messages: async_channel::Receiver<Ui>,
        conversation: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = self.workspace.clone();
        let timer_conversation=conversation.clone();
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = messages.recv().await {
                let finish = matches!(event, Ui::TerminalFinish { .. });
                match event {
                    Ui::Context { reply } => {
                        let snapshot = this.update_in(cx, |s, _, cx| {
                            s.workspace.update(cx, |w, cx| w.ai_context(s.session, cx)).ok()
                        }).ok().flatten();
                        let _ = reply.send(snapshot);
                    }
                    // Cleanup survives drawer cancellation/destruction and ignores the UI epoch.
                    Ui::TerminalFinish { session, nonce } => {
                        workspace
                            .update_in(cx, |s, _, cx| {
                                s.ai_terminal_finish(session, &nonce, finish, cx)
                            })
                            .ok();
                    }
                    Ui::TerminalStart {
                        session,
                        command,
                        nonce,
                        spool,
                        lease,
                        reply,
                    } => {
                        let valid = this
                            .update_in(cx, |s, _, _| s.state.id == conversation)
                            .unwrap_or(false);
                        if reply.is_closed() || !valid {
                            continue;
                        }
                        let result = workspace
                            .update_in(cx, |s, _, cx| {
                                s.ai_terminal_start(session, &command, &nonce, &lease, spool, cx)
                            })
                            .unwrap_or(Err(Box::new(ToolOutcome::Disconnected)));
                        if reply.send(result).is_err() {
                            workspace
                                .update_in(cx, |s, _, cx| {
                                    s.ai_terminal_finish(session, &nonce, true, cx)
                                })
                                .ok();
                        }
                    }
                    event => {
                        this.update_in(cx, |s, _, cx| {
                            if s.state.id != conversation {
                                return;
                            }
                            match event {
                                Ui::TuiApproval{action,call,source,reply}=>{
                                    if reply.is_closed(){return;}let key=crate::ai::host::approval_key(source.as_ref(),&call.id);let redline=call.class==Class::RedLine;let mut step=ActiveStep::new(call);step.interaction=Some(action);step.redline=redline;step.source=source.clone();step.reply=Some(crate::ai::host::Reply::new(reply));s.state.active_steps.insert(key,source.map(|s|s.id),step);cx.notify();
                                }
                                Ui::Approval {
                                    options,
                                    call,
                                    redline,
                                    reply,
                                    source,
                                } => {
                                    if reply.is_closed(){return;}
                                    let key=crate::ai::host::approval_key(source.as_ref(),&call.id);
                                    let mut step = ActiveStep::new(call);
                                    step.options = options;
                                    step.source=source.clone();
                                    step.reply = Some(crate::ai::host::Reply::new(reply));
                                    step.redline = redline;
                                    s.state.active_steps.insert(key,source.map(|s|s.id),step);
                                    if s.state.child_page.selected.is_none(){s.state.follow_bottom = true;}
                                }
                                Ui::Running {
                                    call,
                                    automatic,
                                    ready,
                                    source,
                                } => {
                                    if ready.is_closed(){return;}
                                    let key=crate::ai::host::approval_key(source.as_ref(),&call.id);
                                    if source.is_some(){s.state.active_steps.remove(&key);let _=ready.send(());cx.notify();return;}
                                    let mut step = ActiveStep::new(call);
                                    step.started = Some(Instant::now());
                                    step.automatic = automatic;
                                    s.state.active_steps.insert(key,None,step);
                                    let _ = ready.send(());
                                }
                                Ui::CancelApproval(id) | Ui::Finished(id) => {s.state.active_steps.remove(&id);}
                                Ui::CancelSource(id) => {s.state.active_steps.remove_source(&id);}
                                _ => {}
                            }
                            cx.notify();
                        })
                        .ok();
                    }
                }
            }
        })
        .detach();
        cx.spawn_in(w, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if !this
                    .update_in(cx, |s, window, cx| {
                        if s.state.id != timer_conversation || (!s.state.model.busy && !s.has_running_tasks()) {
                            return false;
                        }
                        if window.is_visible() { cx.notify(); }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
    pub(super) fn set_permission(&mut self, mode: PermissionMode, cx: &mut Context<Self>) -> bool {
        if super::super::model::save_permission(&mut self.db.borrow_mut(), self.permission_key(), &self.mode, mode).is_err()
        {
            self.state.save_error = Some("无法保存审批设置，请重试".into());
            cx.notify();
            return false;
        }
        self.permission_menu = false;
        cx.notify();
        true
    }
    pub(crate) fn confirm_full(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.permission_menu = false;
        let drawer = cx.entity().downgrade();
        let label = self.label.clone();
        let key = self.permission_key().to_owned();
        let body = cx.new(|_| FullAccess { drawer, label, key });
        dialogs::open(w, cx, "开启完全访问", 500., body);
    }
    fn approval_channels(&self, step: &ActiveStep, cx: &App) -> Option<(Capabilities, bool)> {
        if let Some(id) = step.call.session_id.as_deref() {
            // A closed generation must not fall back to the drawer's default terminal.
            let binding = self.mention_catalog(cx).resolve(id).ok()?.binding;
            let mut caps = binding.capabilities;
            if let Some(destination) = &step.call.destination {
                if destination.session_id != id { return None; }
                caps.cwd = destination.cwd.clone();
            }
            return Some((caps, binding.local));
        }
        if self.fixture {
            let mut caps = self.capabilities.clone();
            if let Some(destination) = &step.call.destination { caps.cwd = destination.cwd.clone(); }
            return Some((caps, false));
        }
        if let Some(binding) = &self.binding {
            return binding.alive.load(std::sync::atomic::Ordering::Acquire)
                .then(|| (binding.capabilities.clone(), binding.local));
        }
        None
    }
    fn approval_issue(step: &ActiveStep, channels: Option<&(Capabilities, bool)>, target: Target, command: &str) -> Option<&'static str> {
        if step.interaction.is_some() { return None; }
        let Some((caps, local)) = channels else {
            return Some("目标终端已关闭或连接已变化，请重新选择终端");
        };
        crate::ai::exec::channel_issue(caps, *local, &step.call, target, command)
    }
    fn approve(&mut self, key: &str, reply: Option<&crate::ai::host::Reply>, deny: bool, cx: &mut Context<Self>) {
        let Some(step) = self.state.active_steps.get(key) else { return };
        if step.started.is_some() || deny != step.reason.is_some() || !step.same_request(reply) { return; }
        let command = step.command(cx);
        if !deny && Self::approval_issue(step, self.approval_channels(step, cx).as_ref(), step.call.target, &command).is_some() {
            cx.notify();
            return;
        }
        let Some(step) = self.state.active_steps.get_mut(key) else { return };
        let approval = if deny {
            Approval::Deny {
                reason: step
                    .reason
                    .as_ref()
                    .map(|i| i.read(cx).value().to_string())
                    .filter(|s| !s.trim().is_empty()),
            }
        } else {
            Approval::Approve {
                run_in_background: step.call.run_in_background,
                command,
                target: step.call.target,
            }
        };
        if let Some(reply) = step.reply.take() {
            let _ = reply.send(approval);
            self.state.active_steps.remove(key);
        }
        cx.notify();
    }
    // Keep running tools visible. Only the selected pending request owns decision buttons.
    pub(super) fn active_cards(&self, child: Option<&str>, w: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut cards = Vec::new();
        let mut pending = Vec::new();
        for (key, step) in self.state.active_steps.iter() {
            if child.is_some_and(|id| !step.source.as_ref().is_some_and(|s| s.id == id)) { continue; }
            if step.started.is_some() {
                cards.push(self.active_card(key, None, w, cx));
            } else {
                pending.push(key);
            }
        }
        if !pending.is_empty() {
            let index = pending.iter().position(|k| Some(*k) == self.state.approval_selection.as_deref()).unwrap_or(0);
            let switch = (pending.len() > 1).then(|| {
                let p = cx.palette().clone();
                let mut bar = div().flex().items_center().justify_between().gap(px(3.))
                    .text_size(px(11.5)).text_color(p.warn)
                    .child(format!("待审批 {}/{}", index + 1, pending.len()));
                for (id, label, offset) in [("ai-prev-approval", "上一条", pending.len()-1), ("ai-next-approval", "下一条", 1)] {
                    let selected = pending[(index + offset) % pending.len()].to_owned();
                    bar = bar.child(pill_action(id, label, ActionTone::Quiet, cx)
                        .h(px(24.)).px(px(if self.layout.compact {3.} else {7.}))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let Some(step) = s.state.active_steps.get(&selected) else { return };
                            if let Some(reason) = &step.reason { reason.focus_handle(cx).focus(w,cx); }
                            else if let Some(edit) = &step.edit { edit.focus_handle(cx).focus(w,cx); }
                            else { s.focus_composer(w,cx); }
                            s.state.approval_selection = Some(selected.clone());
                            cx.notify();
                        })));
                }
                bar
            });
            cards.push(self.active_card(pending[index], switch, w, cx));
        }
        cards
    }
    fn active_card(&self, key: &str, switch: Option<Div>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let step = self.state.active_steps.get(key).unwrap();
        let key = key.to_owned();
        let command = step.command(cx);
        let red = if step.edit.is_some() { classify(&command) == Class::RedLine } else { step.redline };
        let scope = step
            .source
            .as_ref()
            .map(|s| format!("child:{}", s.id))
            .unwrap_or_else(|| "main".into());
        let display_key = self.tool_key(&scope, &step.call.id, true);
        let status = if step.started.is_some() {
            crate::ai::tool_model::Status::Running
        } else {
            crate::ai::tool_model::Status::Approval
        };
        let expanded = self.tool_open(&display_key, status);
        let compact = self.layout.compact;
        let pending = step.started.is_none();
        let channels = (pending && step.interaction.is_none()).then(|| self.approval_channels(step, cx)).flatten();
        let choose_target = channels.as_ref().is_some_and(|(caps, _)| caps.terminal && caps.background);
        let issue = if pending { Self::approval_issue(step, channels.as_ref(), step.call.target, &command) } else { None };
        let mut details = Vec::new();
        if let Some(target) = &step.call.destination {
            if !pending {
                details.push(format!("{} · {}", target.label, target.protocol));
            }
        } else if let Some(id) = step.call.session_id.as_deref() {
            if let Ok(endpoint) = self.mention_catalog(cx).lookup(id) {
                details.push(format!("{} · {}", endpoint.target.label, endpoint.target.protocol));
            } else {
                details.push("目标终端已不可用".to_owned());
            }
        } else if self.session.is_some() || (self.fixture && !self.label.is_empty()) {
            details.push(format!("{} · {}", self.label, self.protocol));
        }
        if step.interaction.is_none() && !pending {
            details.push(step.call.target.label().into());
            details.push(if step.call.run_in_background { "异步运行" } else { "等待结果" }.into());
        }
        if step.call.service.is_some() {
            details.push("持续服务".into());
        }
        if step.automatic {
            details.push("自动批准".into());
        }
        let purpose = step.call.purpose.trim();
        let title = if step.interaction.is_some() {
            "终端交互"
        } else {
            "执行命令"
        };
        let summary = if purpose.is_empty() || purpose == step.call.command.trim() {
            title
        } else {
            purpose
        };
        if let Some(source) = &step.source {
            details.push(if source.description == summary {
                "子任务".into()
            } else {
                format!("子任务：{}", source.description)
            });
        } else if step.call.destination.is_some() {
            details.push("主对话".into());
        }
        let detail = details.join(" · ");
        let mut card = if pending {
            step_surface(&p)
                .id(SharedString::from(display_key.clone()))
                .flex_none()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .p(px(if compact { 8. } else { 12. }))
                .gap(px(if compact { 6. } else { 8. }))
                .when(red, |d| d.border_1().border_color(p.err.opacity(0.45)))
                .when(!red && switch.is_none(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.warn)
                            .child(crate::ui::dot(p.warn, 6.))
                            .child("等待批准"),
                    )
                })
                .children(switch)
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.tx)
                        .whitespace_normal()
                        .child(summary.to_owned()),
                )
                .when_some(step.call.destination.as_ref(), |d, target| {
                    let host = format!("{} · {}", target.label, target.protocol);
                    let cwd = target.cwd.clone().unwrap_or_else(|| "目录未知".into());
                    d.child(div().flex().items_center().min_w_0().gap(px(4.))
                        .child(crate::ui::ellipsis(SharedString::from(format!("{display_key}:host")), host)
                            .flex_1().min_w_0().text_size(px(11.5)).text_color(p.tx))
                        .when(step.interaction != Some(crate::ai::host::TerminalAction::Open), |row|
                            row.child(self.locate_action(&display_key, &target.session_id, cx))))
                        .child(div().text_size(px(11.)).line_height(px(15.)).text_color(p.tx2)
                            .whitespace_normal().child(cwd))
                })
                .when(!detail.is_empty(), |d| d.child(div().text_size(px(11.5)).line_height(px(16.))
                    .text_color(p.tx2).whitespace_normal().child(detail)))
        } else {
            self.tool_shell(
                &super::tool_ui::Card {
                    key: display_key.clone(),
                    title: title.into(),
                    status,
                    duration: step
                        .started
                        .map(|t| t.elapsed().as_millis().min(u64::MAX as u128) as u64),
                    summary: if expanded {
                        purpose.to_owned()
                    } else {
                        step.call.command.clone()
                    },
                    detail,
                },
                cx,
            )
        };
        if !pending && let Some(destination) = &step.call.destination
            && step.interaction != Some(crate::ai::host::TerminalAction::Open)
        {
            card = card.child(self.locate_action(&display_key, &destination.session_id, cx));
        }
        if expanded {
            if !pending {
                card = card.child(super::tool_ui::section("输入", &p));
            }
            card = if let Some(edit) = &step.edit {
                card.child(
                    div()
                        .p(px(8.))
                        .rounded(px(12.))
                        .bg(p.card)
                        .border_1()
                        .border_color(if edit.focus_handle(cx).is_focused(window) { p.acc } else { p.line })
                        .child(
                            Textarea::new(edit)
                                .appearance(false)
                                .p_0()
                                .text_size(px(12.5))
                                .font_family(MONO_FONT),
                        ),
                )
            } else if pending {
                // Wrap the original text, never the shortened tool summary. Keep it selectable.
                card.child(
                    command_surface(cx)
                        .id(SharedString::from(format!("{display_key}:scroll")))
                        .max_h(px(if compact { 100. } else { 164. }))
                        .overflow_y_scroll()
                        .p(px(8.))
                        .rounded(px(10.))
                        .whitespace_normal()
                        .child(super::subagent_ui::selectable(
                            format!("{display_key}:command"),
                            &step.call.command,
                            window,
                            cx,
                        )),
                )
            } else {
                card.child(command_block(
                    &step.call.command,
                    SharedString::from(format!("{display_key}:command")),
                    self.selection_scroll.clone(),
                    cx,
                ))
            };
        }
        if step.started.is_some() {
            if expanded && let Some(output) = self.state.output_panes.get(&display_key) {
                card = card.child(super::tool_ui::section("输出", &p)).child(output.clone());
            }
            if let Some(task) = self.tool_task(&scope, &step.call.id, None)
                && task.status == crate::ai::tasks::Status::Running
            {
                let mut actions = step_actions().flex_wrap().pt(px(8.)).border_t_1().border_color(p.line);
                if scope == "main" && !task.background && step.interaction.is_none() {
                    let call_id = step.call.id.clone();
                    let task_id = task.id.clone();
                    actions = actions.child(pill_action(SharedString::from(format!("{display_key}:detach")),
                        "不再等待", ActionTone::Quiet, cx)
                        .tooltip(|w, cx| Tooltip::new("命令留在原通道运行，继续处理排队消息").build(w, cx))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(tasks) = &s.tasks
                                && tasks.control().phase() == shellmate_ai::interaction::Phase::Executing
                                && tasks.control().intent() == shellmate_ai::interaction::Intent::None
                                && s.tool_task("main", &call_id, None).is_some_and(|t| t.id == task_id && !t.background && t.status == crate::ai::tasks::Status::Running)
                            {
                                tasks.promote_foreground();
                                cx.notify();
                            }
                        })));
                }
                card = card.child(actions.child(pill_action(SharedString::from(format!("{display_key}:stop")),
                    task.stop_label(), ActionTone::Danger, cx)
                    .on_click(cx.listener(move |s, _, _, cx| s.stop_scoped_task(&scope, &task.id, cx)))));
            }
        } else {
            if step.interaction.is_none() && step.reason.is_none() {
                let call = &step.call;
                let wait = if let Some(service) = &call.service {
                    format!("启动检查 {} 秒", service.startup_timeout_secs)
                } else if call.run_in_background {
                    "异步运行".into()
                } else {
                    format!("等待 {} 秒", call.timeout.as_secs())
                };
                let can_change = choose_target || call.service.is_none() || step.options.is_some();
                let key_for_toggle = key.clone();
                card = card.child(div().id(SharedString::from(format!("{display_key}:options")))
                    .flex().items_center().gap(px(4.)).rounded(px(8.)).px(px(6.)).min_h(px(28.))
                    .bg(p.card3).text_size(px(11.5)).text_color(p.tx)
                    .child(div().flex_1().min_w_0().whitespace_normal().child(if step.options_open {
                        "执行选项".to_owned()
                    } else { format!("{} · {wait}", call.target.label()) }))
                    .when(can_change, |d| d.cursor_pointer().hover(|d|d.bg(p.accs))
                        .child(crate::icons::group_chevron(step.options_open).text_color(p.acc))
                        .tooltip(|w,cx| Tooltip::new("执行选项与参数来源").build(w,cx))
                        .on_click(cx.listener(move |s,_,_,cx| {
                            if let Some(step) = s.state.active_steps.get_mut(&key_for_toggle) {
                                step.options_open = !step.options_open;
                                cx.notify();
                            }
                        }))));
            }
            let options_open = step.interaction.is_none() && step.options_open && step.reason.is_none();
            let caption = |label: &'static str, origin: &'static str| {
                div().flex().items_center().justify_between().gap(px(4.)).text_size(px(11.))
                    .text_color(p.tx2).child(label)
                    .child(div().text_color(if origin == "手动修改" {p.acc} else {p.tx3}).child(origin))
            };
            if options_open {
                card = card.child(caption(if choose_target { "执行通道" } else { step.call.target.label() }, step.option_origin(true)));
            }
            if choose_target && options_open {
                let targets = [Target::Terminal, Target::Background];
                let items = targets.into_iter().map(|target| {
                    let item = crate::ui::SegmentItem::new(target.label(), target == step.call.target);
                    if let Some(message) = Self::approval_issue(step, channels.as_ref(), target, &command) {
                        item.disabled(message)
                    } else { item }
                }).collect();
                let drawer = cx.entity().downgrade();
                let id = key.clone();
                card = card.child(crate::ui::Segments::Playback.render(
                    SharedString::from(format!("{display_key}:channel")), items, move |index, _, cx| {
                        let _ = drawer.update(cx, |s, cx| {
                            if let Some(step) = s.state.active_steps.get_mut(&id) {
                                step.call.target = targets[index];
                                cx.notify();
                            }
                        });
                    }, cx).w_full());
            }
            if step.interaction.is_none() && step.reason.is_none() {
                let call = &step.call;
                if step.options_open {
                    card = card.child(caption(if call.service.is_some() { "异步运行" } else { "等待方式" }, step.option_origin(false)));
                }
                if step.options_open && call.service.is_none() {
                    let drawer = cx.entity().downgrade();
                    let id = key.clone();
                    let items = vec![
                        crate::ui::SegmentItem::new("等待结果", !call.run_in_background),
                        crate::ui::SegmentItem::new("异步运行", call.run_in_background),
                    ];
                    card = card.child(crate::ui::Segments::Playback.render(
                        SharedString::from(format!("{display_key}:wait")), items, move |index, _, cx| {
                            let _ = drawer.update(cx, |s,cx| {
                                if let Some(step) = s.state.active_steps.get_mut(&id) && step.call.service.is_none() {
                                    step.call.run_in_background = index == 1;
                                    cx.notify();
                                }
                            });
                        }, cx).w_full());
                }
                if step.options_open {
                    let reset = key.clone();
                    card = card.child(div().flex().items_center().gap(px(4.)).text_color(p.tx2).text_size(px(11.))
                        .child(div().flex_1().min_w_0().whitespace_normal().child(step.wait_hint()))
                        .when(step.changed_options(), |d| d.child(pill_action("ai-reset-options", "恢复选项", ActionTone::Quiet, cx)
                            .text_color(p.acc).px(px(3.)).h(px(22.))
                            .on_click(cx.listener(move |s,_,_,cx| {
                                if let Some(step) = s.state.active_steps.get_mut(&reset) {
                                    step.reset_options();
                                    cx.notify();
                                }
                            })))));
                }
                let busy = call.target == Target::Terminal && channels.as_ref().is_some_and(|(c, _)| c.terminal_busy);
                let position = if busy { "目标终端可能正忙" } else if call.target == Target::Terminal { "占用终端" } else { "不占用终端" };
                let hint = if let Some(issue) = issue { issue.to_owned() }
                    else if step.options_open && choose_target && call.target == Target::Background
                        && Self::approval_issue(step, channels.as_ref(), Target::Terminal, &command).is_some() {
                        if call.cwd.is_some() { "指定目录需用独立通道".into() }
                        else { "多行或控制符需用独立通道".into() }
                    }
                    else if call.service.is_some() {format!("{position}，服务持续运行")}
                    else if call.run_in_background && step.options_open { position.to_owned() }
                    else if call.run_in_background {format!("{position}，AI 继续处理")}
                    else {format!("{position}，到时继续运行")};
                card = card.child(div().text_size(px(11.5)).line_height(px(16.))
                    .text_color(if issue.is_some() || busy { p.warn } else { p.tx2 })
                    .whitespace_normal().child(hint));
            }
            // Keep the warning beside the decision even when scrolling to the bottom of a long card.
            if red {
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.err)
                        .child(crate::ui::dot(p.err, 6.))
                        .child("高危命令，需要确认"),
                );
            }
            if let Some(reason) = &step.reason {
                card = card
                    .child(crate::ui::field_input(reason, crate::ui::Surface::Card2, false).compact())
                    .child(
                        step_actions().flex_wrap().child(
                            pill_action("ai-step-deny-back", "返回", ActionTone::Quiet, cx)
                                .h(px(32.)).rounded(px(10.))
                                .on_click(cx.listener({
                                    let key = key.clone();
                                    move |s, _, w, cx| {
                                        if let Some(step) = s.state.active_steps.get_mut(&key) {
                                            step.reason = None;
                                            if let Some(edit) = &step.edit { edit.focus_handle(cx).focus(w, cx); }
                                            cx.notify();
                                        }
                                    }
                                }))
                        ).child(
                            pill_action("ai-step-deny-confirm", "确认拒绝", ActionTone::Danger, cx)
                                .h(px(32.))
                                .px(px(if compact { 8. } else { 14. }))
                                .rounded(px(10.))
                                .text_size(px(12.5))
                                .on_click(cx.listener({
                                    let key = key.clone();
                                    let reply = step.reply.clone();
                                    move |s, _, _, cx| s.approve(&key, reply.as_ref(), true, cx)
                                })),
                        ),
                    );
            } else {
                card = card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(if compact { 4. } else { 8. }))
                        .child(
                            dialogs::button(
                                "ai-step-run",
                                step.interaction.map_or("运行", |a| a.label()),
                                if red || matches!(step.interaction, Some(crate::ai::host::TerminalAction::Stop | crate::ai::host::TerminalAction::Close)) { Tone::Danger } else { Tone::Primary },
                                issue.is_none(),
                            )
                            .h(px(32.))
                            .px(px(if compact { 8. } else { 14. }))
                            .rounded(px(10.))
                            .text_size(px(12.5))
                            .on_click(cx.listener({
                                let key = key.clone();
                                let reply = step.reply.clone();
                                move |s, _, _, cx| s.approve(&key, reply.as_ref(), false, cx)
                            })),
                        )
                        .when(step.interaction.is_none(), |d| {
                            d.child(
                                pill_action("ai-step-edit", if step.edit.is_some() { "还原" } else { "编辑" }, ActionTone::Quiet, cx)
                                    .h(px(32.))
                                    .px(px(if compact { 8. } else { 12. }))
                                    .rounded(px(10.))
                                    .text_size(px(12.5))
                                    .text_color(p.tx)
                                    .when(step.edit.is_some(), |d| d.tooltip(|w, cx| Tooltip::new("取消编辑，恢复原命令").build(w, cx)))
                                    .on_click(cx.listener({
                                        let key = key.clone();
                                        move |s, _, w, cx| {
                                            if let Some(step) = s.state.active_steps.get_mut(&key) {
                                                if step.edit.take().is_some() {
                                                    step._edit_subscription = None;
                                                    cx.notify();
                                                    return;
                                                }
                                                let command = step.call.command.clone();
                                                let edit = cx.new(|cx| {
                                                    let mut i = TextareaState::new(w, cx).auto_grow(1, 6).soft_wrap(true);
                                                    i.set_value(command, w, cx);
                                                    i
                                                });
                                                step._edit_subscription =
                                                    Some(cx.observe(&edit, |_, _, cx| cx.notify()));
                                                edit.focus_handle(cx).focus(w, cx);
                                                step.edit = Some(edit);
                                            }
                                            cx.notify();
                                        }
                                    })),
                            )
                        })
                        .child(
                            pill_action("ai-step-deny", "拒绝", ActionTone::Quiet, cx)
                                .text_color(if red { p.tx } else { p.err })
                                .h(px(32.))
                                .px(px(if compact { 8. } else { 12. }))
                                .rounded(px(10.))
                                .text_size(px(12.5))
                                .on_click(cx.listener({
                                    let key = key.clone();
                                    move |s, _, w, cx| {
                                        if let Some(step) = s.state.active_steps.get_mut(&key) {
                                            let reason = cx.new(|cx| InputState::new(w, cx).placeholder("拒绝原因（可选）"));
                                            reason.focus_handle(cx).focus(w, cx);
                                            step.reason = Some(reason);
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
        }
        card.into_any_element()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionTone {
    Surface,
    Card,
    Accent,
    Danger,
    Quiet,
}

pub(super) fn status_badge(
    label: impl Into<SharedString>,
    fg: Hsla,
    bg: Hsla,
    with_dot: bool,
) -> Div {
    crate::ui::badge(div().flex_none().flex().items_center().gap(px(5.)), bg, fg)
        .when(with_dot, |d| d.child(crate::ui::dot(fg, 5.)))
        .child(label.into())
}

pub(super) fn pill_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: ActionTone,
    cx: &App,
) -> Stateful<Div> {
    let p = cx.palette();
    let base = div()
        .id(id.into())
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(label.into());
    match tone {
        ActionTone::Surface => base
            .bg(p.card2)
            .text_color(p.tx2)
            .hover(|d| d.bg(p.card3).text_color(p.tx)),
        ActionTone::Card => base
            .bg(p.card)
            .border_1()
            .border_color(p.line)
            .text_color(p.tx2)
            .hover(|d| d.bg(p.card3).text_color(p.tx)),
        ActionTone::Accent => base
            .bg(p.accs)
            .text_color(p.acc)
            .hover(|d| d.bg(p.acc.opacity(0.18))),
        ActionTone::Danger => base
            .bg(p.errs)
            .text_color(p.err)
            .hover(|d| d.bg(p.err.opacity(0.18))),
        ActionTone::Quiet => base
            .text_color(p.tx2)
            .hover(|d| d.bg(p.card2).text_color(p.acc)),
    }
}

pub(super) fn step_surface(p: &crate::theme::Palette) -> Div {
    div().p(px(12.)).rounded(px(14.)).bg(p.card2)
}

pub(super) fn step_actions() -> Div {
    div()
        .flex_none()
        .w_full()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(6.))
}

pub(super) fn step_action(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    pill_action(id, label, ActionTone::Card, cx)
}

pub(super) fn command_block(command: &str, id: SharedString, selection: Entity<crate::ai::selection_scroll::SelectionScroll>, cx: &App) -> Div {
    let bg = shellmate_term::colors::to_hsla(cx.terminal_style().palette.background);
    command_surface(cx).child(ScrollArea::new(
        id,
        div()
            .flex()
            .flex_col()
            .items_start()
            .whitespace_nowrap()
            .child(div().flex_none().child(crate::ai::markdown::plain("command", command.to_owned()))),
        bg,
    ).selection(selection))
}
pub(super) fn output_scroll(id:SharedString,content:Div,expanded:bool,selection:Entity<crate::ai::selection_scroll::SelectionScroll>,p:&crate::theme::Palette)->ScrollArea{
    ScrollArea::new(id,div().flex().flex_col().items_start().text_size(px(12.5)).line_height(px(18.)).font_family(MONO_FONT).whitespace_nowrap().text_color(p.tx2).child(content),p.card).selection(selection).height_limit(if expanded{320.}else{8.*18.},expanded)
}
pub(super) fn command_surface(cx: &App) -> Div {
    let p = cx.palette();
    div()
        .min_w_0()
        .p(px(12.))
        .rounded(px(12.))
        .bg(shellmate_term::colors::to_hsla(
            cx.terminal_style().palette.background,
        ))
        .border_1()
        .border_color(p.line)
        .text_color(shellmate_term::colors::to_hsla(
            cx.terminal_style().palette.foreground,
        ))
        .font_family(MONO_FONT)
        .text_size(px(12.5))
        .line_height(px(18.))
        .whitespace_normal()
}
struct FullAccess {
    drawer: WeakEntity<Drawer>,
    label: String,
    key: String,
}
impl DialogBody for FullAccess {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = self.key.clone();
        self.drawer
            .update(cx, |s, cx| {
                // A modal is bound to the host named in its disclosure, even if context changes.
                if s.db
                    .borrow_mut()
                    .set_ai_permission(&key, PermissionMode::Full)
                    .is_err()
                {
                    s.state.save_error = Some("无法保存审批设置，请重试".into());
                    cx.notify();
                    return false;
                }
                if s.permission_key() == key {
                    *s.mode.lock().unwrap() = PermissionMode::Full;
                }
                cx.notify();
                true
            })
            .unwrap_or(true)
    }
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
}
impl Render for FullAccess {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = dialogs::palette(cx);
        dialogs::stack().child(dialogs::hint(format!("AI 将无需批准即可在「{}」上执行命令（rm -rf /、mkfs、reboot 等高危命令仍会请你确认）。此设置会记住，仅对这台主机生效。",self.label),&p)).child(dialogs::actions(vec![dialogs::button("ai-full-cancel","取消",Tone::Plain,true).on_click(cx.listener(|s,_,w,cx|s.dismiss(w,cx))),dialogs::button("ai-full-confirm","开启完全访问",Tone::Danger,true).on_click(cx.listener(|s,_,w,cx|s.submit(w,cx)))]))
    }
}

#[cfg(debug_assertions)]
impl Drawer {
    pub(super) fn agent_scene(&mut self, scene: &str) {
        self.capabilities = Capabilities {
            terminal: true,
            background: true,
            ..Default::default()
        };
        self.label = "prod-web-01".into();
        self.protocol = "SSH".into();
        self.state.readonly = false;
        self.state.model.clear();
        self.state.active_steps.clear_main();
        let redline = scene == "ai-agent-redline";
        *self.mode.lock().unwrap() = if redline {
            PermissionMode::Full
        } else {
            PermissionMode::Ask
        };
        let command = if redline {
            "systemctl reboot"
        } else {
            "docker logs --tail 50 nginx"
        };
        self.state.model.start(
            if redline {
                "重启这台服务器"
            } else {
                "帮我看一下这台机器的 docker 运行了哪些服务"
            },
            ContextSnapshot {
                terminal_references: Vec::new(),
                label: self.label.clone(),
                protocol: self.protocol.clone(),
                text: String::new(),
            },
        );
        let mut answer = Answer::default();
        if !redline {
            answer.items.push(AnswerItem::Step {automatic:true,command:"docker ps \\\n  --no-trunc \\\n  --filter status=running \\\n  --format 'table {{.Names}}\\t{{.Image}}\\t{{.Status}}\\t{{.Ports}}'".into(),target:Target::Background,purpose:"检查生产环境所有容器的运行状态并确认镜像版本和对外端口映射".into(),class:Class::ReadOnly,status:StepStatus::Completed,exit_code:Some(0),duration_ms:1300,output:"标准输出：\nNAMES      IMAGE                STATUS       PORTS\nnginx      nginx:1.27-alpine     Up 12 days   0.0.0.0:443->443/tcp\napi        shellmate/api:2.8.1   Up 3 days    8080/tcp\nworker     shellmate/jobs:2.8.1  Up 3 days    —\npostgres   postgres:16-alpine    Up 12 days   5432/tcp\nredis      redis:7-alpine        Up 12 days   6379/tcp\n标准错误：\n".into()});
            answer.push_text("5 个容器均在运行。接下来检查 nginx 最近日志。\n");
        }
        if scene == "ai-agent-run" {
            answer.items.push(AnswerItem::Step {automatic:false,command:command.into(),target:Target::Terminal,purpose:"检查入口服务日志".into(),class:Class::ReadOnly,status:StepStatus::Completed,exit_code:Some(0),duration_ms:800,output:"标准输出：\n10.0.1.12 GET /health 200 0.002s\n10.0.1.15 GET /api/v1/status 200 0.015s\n10.0.1.12 GET /health 200 0.001s\n标准错误：\n".into()});
            answer.push_text(crate::proto::ai::AGENT_ANALYSIS);
            self.state.model.busy = false;
        } else {
            let step = ActiveStep::new(ToolCall {
                service: None,
                session_id:None,cwd: None, destination: None,
                id: "fixture-step-2".into(),
                command: command.into(),
                purpose: if redline {
                    "重启生产服务器"
                } else {
                    "查看 nginx 最近 50 行日志"
                }
                .into(),
                target: Target::Background,
                timeout: Duration::from_secs(30),
                run_in_background: false,
                exec_limits: shellmate_ai::agent::ExecLimits::default(),
                class: classify(command),
            });
            self.state.active_steps.insert(step.call.id.clone(),None,step);
        }
        for item in answer.items { self.state.model.conversation.push_item(item); }
    }
}

#[cfg(test)]
mod approval_tests {
    use super::{ActiveStep, Class, Duration, Target, ToolCall, agent};
    use crate::ai::host::Reply;

    fn proposal() -> ActiveStep {
        let mut step = ActiveStep::new(ToolCall {
            service: None,
            session_id: None,
            cwd: None,
            destination: None,
            id: "reused".into(),
            command: "pwd".into(),
            purpose: "查看目录".into(),
            target: Target::Background,
            timeout: Duration::from_secs(120),
            run_in_background: false,
            exec_limits: Default::default(),
            class: Class::ReadOnly,
        });
        step.options = Some(agent::ExecutionOptions {
            explicit_target: true,
            explicit_wait: false,
            requested_secs: None,
        });
        step
    }

    #[test]
    fn restoring_options_only_resets_channel_and_wait_mode() {
        let mut step = proposal();
        assert_eq!(step.option_origin(true), "AI 选择");
        assert_eq!(step.option_origin(false), "系统默认");
        assert_eq!(step.wait_hint(), "默认等待 120 秒");
        step.call.target = Target::Terminal;
        step.call.run_in_background = true;
        assert!(step.changed_options());
        assert_eq!(step.option_origin(true), "手动修改");
        assert_eq!(step.option_origin(false), "手动修改");
        step.options.as_mut().unwrap().requested_secs = Some(800);
        step.reset_options();
        assert!(!step.changed_options());
        assert_eq!(step.wait_hint(), "AI 请求 800 秒，按设置等待 120 秒");
        assert_eq!(step.option_origin(false), "系统默认");
    }

    #[test]
    fn a_new_approval_with_a_reused_call_id_cannot_reuse_the_previous_draft() {
        let mut step = proposal();
        let (first, _rx1) = tokio::sync::oneshot::channel();
        let (second, _rx2) = tokio::sync::oneshot::channel();
        let reply = Reply::new(first);
        step.reply = Some(reply.clone());
        assert!(step.same_request(Some(&reply)));
        assert!(!step.same_request(Some(&Reply::new(second))));
        assert!(!step.same_request(None));
    }
}
