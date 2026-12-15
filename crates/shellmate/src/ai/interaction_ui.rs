use super::*;
use shellmate_ai::interaction::{Intent, Phase};
actions!(live_interaction, [SendNow]);
pub(super) fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        shellmate_core::platform::shortcut("cmd-enter"),
        SendNow,
        Some("AiLiveInteraction"),
    )]);
}
impl Drawer {
    #[cfg(debug_assertions)]
    pub(super) fn live_fixture(&mut self, scene: &str, w: &mut Window, cx: &mut Context<Self>) {
        if scene.starts_with("ai-question") {self.questions_fixture(scene,w,cx);return;}
        if scene.starts_with("ai-thinking") {self.thinking_fixture(scene,w,cx);return;}
        if scene=="ai-images" {
            let a=shellmate_ai::media::import(&self.data_root,&self.state.id,"界面截图.png",include_bytes!("../../assets/app-icon/dock-light.png")).unwrap();
            self.state.model.conversation=shellmate_ai::Conversation::default();
            self.state.model.conversation.push_user(UserTurn::new("帮我看看这张截图",Default::default()).with_attachments(vec![a.clone()]).sent_now());
            self.state.model.conversation.push_text("可以继续粘贴或拖入截图，点击图片可打开预览。");
            self.state.model.busy=false;self.restore_images(vec![a]);cx.notify();return;
        }
        if scene=="ai-inline-references"{self.inline_reference_fixture(w,cx);return;}
        if scene=="ai-input-history"{self.input_history_fixture(cx);return;}
        if scene=="ai-control-review"{self.control_review_fixture(cx);return;}
        if scene.starts_with("ai-multi-"){self.multi_fixture(scene,cx);return;}
        if scene.starts_with("ai-tools-") {
            self.unified_fixture(scene, cx);
            return;
        }
        if scene.starts_with("ai-web-") {
            self.web_fixture(scene, cx);
            return;
        }
        if scene.starts_with("ai-child-") {
            self.child_fixture(scene, w, cx);
            return;
        }
        if scene.starts_with("ai-timing-") {
            self.timing_fixture(scene, cx);
            return;
        }
        if scene == "ai-service-child" {
            let mut view = crate::proto::subagents::view("agent-1", "启动前端开发服务");
            view.status = shellmate_ai::SubagentStatus::Completed;
            view.prompt = "检查启动脚本，启动项目并核实地址，服务保持运行。".into();
            view.transcript = Some(self.state.model.conversation.entries().to_vec());
            view.report = "开发服务已启动：http://localhost:5173/".into();
            view.steps = 1;
            let mut log = shellmate_ai::Conversation::default();
            log.push_user(UserTurn::new("让子代理帮我启动项目", Default::default()));
            log.append(shellmate_ai::Entry::Step(shellmate_ai::Step {
                message_id: 1,
                call: shellmate_ai::LoggedCall { id: view.call_id.clone(), name: "agent".into(), args_json:serde_json::json!({"prompt":view.prompt}) },
                result: shellmate_ai::LoggedResult { attachments: Vec::new(), inline:view.report.clone(), output_id:view.output_id.clone(), subagent:Some(Box::new(view.display())), cleared:false, is_error:false },
                display: None,
            }));
            log.push_text("服务已交由当前会话管理，可以继续操作。");
            self.state.model.conversation = log;
            self.state.model.busy = false;
            for task in &mut self.fixture_tasks {
                task.owner = Some(view.id.clone());
                task.id = format!("{}/{}", view.id, task.id);
            }
            self.state.subagents.insert(view.id.clone(), view);
            cx.notify();
            return;
        }
        self.state.control.resume();
        self.state.model.busy = !matches!(scene, "ai-live-restored" | "ai-live-target");
        self.state.control.set_phase(match scene {
            "ai-live-waiting" => Phase::Waiting(vec!["agent-1".into()]),
            "ai-live-approval" => Phase::Approval,
            _ => Phase::Executing,
        });
        if scene == "ai-live-approval" {
            let keys: Vec<_> = self.state.active_steps.iter().map(|(key, _)| key.to_owned()).collect();
            for key in keys {
                if let Some(step) = self.state.active_steps.get_mut(&key) {
                    step.options = Some(agent::ExecutionOptions { explicit_target: true, explicit_wait: false, requested_secs: None });
                }
            }
        }
        if scene == "ai-live-approval" && std::env::var_os("SHELLMATE_DEMO_OPTIONS").is_some() {
            let first = self.state.active_steps.iter().next().map(|(id, _)| id.to_owned());
            if let Some(key) = first && let Some(step) = self.state.active_steps.get_mut(&key) {
                step.options_open = true;
            }
        }
        if scene == "ai-live-waiting" {
            self.state.active_tools.push(shellmate_ai::LoggedCall {
                id: "fixture-wait".into(), name: "wait_tasks".into(),
                args_json: serde_json::json!({"ids":["agent-1"],"mode":"all"}),
            });
            self.state.tool_ids.start("fixture-wait");
            self.fixture_tasks = crate::proto::subagents::tasks().into_iter()
                .filter(|t| t.id == "agent-1").collect();
        }
        if scene == "ai-live-approval" && std::env::var_os("SHELLMATE_DEMO_CROWDED").is_some() {
            self.fixture_tasks = crate::proto::ai::execution_scene("ai-tasks").unwrap().tasks;
            for task in &mut self.fixture_tasks { task.service = Some(crate::ai::tasks::ServiceState::Ready); }
            let attachment = shellmate_ai::media::import(&self.data_root, &self.state.id, "截图.png",
                include_bytes!("../../assets/app-icon/dock-light.png")).unwrap();
            self.restore_images(vec![attachment; 4]);
            self.set_composer_text("检查输出并保留日志\n第一组测试\n第二组测试\n第三组测试\n第四组测试\n第五组测试",w,cx);
            let first = self.state.active_steps.iter().next().map(|(key, _)| key.to_owned());
            if let Some(key) = first && let Some(step) = self.state.active_steps.get_mut(&key) {
                step.call.command = "printf 'Cargo manifests\\n'\nfind . -type f -name Cargo.toml -not -path './target/*' -not -path './.git/*' -print | sort".into();
                step.call.destination = Some(shellmate_ai::session_tools::Destination {
                    session_id: "closed-fixture".into(), label: "shellmate — zsh · 本机 macOS · /bin/zsh".into(),
                    cwd: Some("/Users/demo/Documents/demo/rust/gpui/shellmate".into()), protocol: "本机".into(),host_id: None,
                });
            }
        }
        if scene == "ai-live-target" {
            self.state.message_target = Some("agent-1".into());
            self.set_composer_text("继续检查测试和启动方式", w, cx);
        } else if scene == "ai-live-btw" {
            self.fixture_btw();
        } else {
            for (n, text) in [
                "先告诉我目前查到的结论",
                "也检查一下错误日志，先不要修改配置",
            ]
            .into_iter()
            .enumerate()
            {
                self.state
                    .control
                    .enqueue(format!("fixture-{n}"), text.into(), Default::default());
            }
            if scene == "ai-live-queue" && std::env::var_os("SHELLMATE_DEMO_QUEUE_DRAFT").is_some() {
                self.state.queue_expanded = true;
                self.set_composer_text("DRAFT-UNSENT", w, cx);
            }
            if scene == "ai-live-restored" {
                self.state.control.hold();
            }
        }
        cx.notify();
    }
    pub(super) fn editing_queue(&self) -> bool {
        self.state.editing_message.is_some() && self.state.child_page.selected.is_none()
    }
    pub(super) fn begin_queue_edit(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.state.editing_message.is_some() || self.state.message_target.is_some()
            || self.media_loading() || self.input_composing(w, cx)
        {
            return;
        }
        let Some(reservation) = self.state.control.begin_edit(id) else { return };
        let draft = self.history_draft(cx);
        let original = reservation.original().clone();
        self.state.editing_message = Some(state::QueueEditor { reservation, draft });
        self.state.queue_expanded = false;
        self.restore_queue_input(original, w, cx);
    }
    pub(super) fn restore_queue_input(&mut self, input: shellmate_ai::interaction::Input, w: &mut Window, cx: &mut Context<Self>) {
        self.state.queue_expanded = false;
        self.reset_input_history();
        self.restore_images(input.attachments);
        self.restore_reference_text(&input.text, &input.context, w, cx);
        self.input.focus_handle(cx).focus(w, cx);
        cx.notify();
    }
    pub(super) fn update_queue_edit(&mut self, text: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.state.editing_message.as_ref() else { return };
        let context = self.message_context(edit.reservation.original().context.clone(), cx);
        let images = self.draft_images();
        if let Some(edit) = self.state.editing_message.as_mut()
            && edit.reservation.update(text, images, context)
        {
            self.finish_queue_edit(w, cx);
        }
    }
    pub(super) fn finish_queue_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.media_loading() || !self.editing_queue() { return; }
        if let Some(state::QueueEditor { reservation, draft }) = self.state.editing_message.take() {
            drop(reservation);
            self.take_images();
            self.apply_history_draft(draft, w, cx);
            self.input.focus_handle(cx).focus(w, cx);
            self.persist();
            cx.notify();
        }
    }
    pub(super) fn can_restore_input(&self, cx: &App) -> bool {
        self.state.editing_message.is_none() && self.state.message_target.is_none()
            && self.input.read(cx).value().is_empty() && !self.composer_has_content(cx)
    }
    pub(super) fn withdraw_input(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.state.control.withdraw(id) else { return };
        if self.can_restore_input(cx) && !self.input_composing(w, cx) {
            self.restore_queue_input(input, w, cx);
        } else {
            // Kept only in this conversation view. Never serialize it as pending work.
            self.state.withdrawn.push(input);
        }
        self.persist();
        cx.notify();
    }
    pub(super) fn queue_message(&mut self, text: String, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.validate_draft_images(cx)||!self.validate_composer_targets(cx){return false;}
        self.reset_input_history();
        let context = if let Some(runtime) = &self.runtime {
            runtime.router.context()
        } else {
            self.workspace.update(cx, |s, cx| s.ai_context(self.session, cx)).unwrap_or_default()
        };
        let context=self.message_context(context,cx);
        let id = shellmate_core::HostId::generate().to_string();
        let accepted: Result<bool,std::convert::Infallible> = self.state.control.enqueue_turn_from(id,UserTurn::new(&text,context).with_attachments(self.draft_images()).sent_now(),None,|_|Ok(()));
        if accepted==Ok(true) {
            self.take_images();
            self.input.update(cx, |i, cx| i.set_value("", w, cx));
            self.persist();
            cx.notify();
            true
        }else{
            false
        }
    }
    pub(super) fn process_child_queue(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.child_page.selected.as_deref() == Some(id)
            && let Some(children) = self.tasks.as_ref().and_then(|t| t.latest_agent(id)).and_then(|(_, _, t)| t)
            && children.control().process_queue(true)
        {
            cx.notify();
        }
    }
    pub(super) fn send_to_child(
        &mut self,
        text: String,
        immediate: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.validate_draft_images(cx)||!self.validate_composer_targets(cx){return;}
        let Some(id) = self.state.message_target.clone() else {
            return;
        };
        if text.trim().is_empty() && self.draft_images().is_empty() { return; }
        let Some(service) = self.subagent_service.clone() else {
            if let Some(scope) = &self.state.interaction_scope
                && (scope["host"].as_str() != self.host.as_deref()
                    || scope["local"].as_bool() != self.binding.as_ref().map(|b| b.local))
            {
                self.child_error("请回到原主机会话后继续子任务".into(), cx);
                return;
            }
            if self.state.readonly && self.runtime.is_none() {
                let local = self
                    .state
                    .model
                    .conversation
                    .latest_user()
                    .is_some_and(|u| u.context.protocol == "本机终端");
                let valid = if local {
                    self.binding.as_ref().is_some_and(|b| b.local)
                } else {
                    self.host == self.state.history_memory_host
                };
                if !valid {
                    self.child_error("请回到原主机会话后继续子任务".into(), cx);
                    return;
                }
            }
            let this = cx.entity().downgrade();
            let conversation = self.state.id.clone();
            super::super::authorize(
                self.db.clone(),
                self.credentials.clone(),
                w,
                cx,
                move |result, w, cx| {
                    this.update(cx, |s, cx| {
                        if s.state.id != conversation
                            || s.state.message_target.as_deref() != Some(&id)
                        {
                            return;
                        }
                        match result {
                            Ok(config) => {
                                if s.install_subagent_service(config, w, cx) {
                                    s.send_to_child(text, immediate, w, cx);
                                }
                            }
                            Err(e) => s.child_error(e.to_string(), cx),
                        }
                    })
                    .ok();
                },
            );
            return;
        };
        let Some(runtime) = crate::runtime::get(cx) else {
            return;
        };
        if self.media_loading() || (text.trim().is_empty() && self.draft_images().is_empty()) {
            return;
        }
        self.reset_input_history();
        let call_id = shellmate_core::HostId::generate().to_string();
        let saved_call = call_id.clone();
        let conversation = self.state.id.clone();
        let label = text.clone();
        let images=self.take_images();
        let restore_images=images.clone();
        let image_ids=images.iter().map(|a|a.id.clone()).collect();
        let selected_context=self.message_context(service.context.clone(),cx);
        let failed_context=selected_context.clone();
        let target = id.clone();
        let child_page = self.state.child_page.selected.clone();
        if let Some(id) = &child_page {
            self.state
                .child_page
                .pages
                .entry(id.clone())
                .or_default()
                .error = None;
        }
        let timing_started = timing::Moment::now();
        self.input.update(cx, |i, cx| i.set_value("", w, cx));
        self.state.message_target = self.state.child_page.selected.clone();
        let job = runtime.spawn(async move {
            service
                .message_images_context(
                    &id,
                    &text,
                    immediate,
                    true,
                    &call_id,
                    image_ids,
                    shellmate_ai::MessageOrigin::User,
                    Some(selected_context),
                )
                .await
        });
        cx.spawn_in(w,async move|this,cx|{
            let Ok(result)=job.await else{return;};
            this.update_in(cx,|s,w,cx|{
                if s.state.id!=conversation{return;}
                if result.is_error{
                    if let Some(id)=&child_page{
                        let same=s.state.child_page.selected.as_ref()==Some(id);
                        if same&&s.input.read(cx).value().trim().is_empty()&&s.draft_images().is_empty(){s.restore_images(restore_images.clone());s.restore_reference_text(&label,&failed_context,w,cx);}
                        else{s.state.child_page.pages.entry(id.clone()).or_default().unsent.push(UserTurn::new(&label,failed_context.clone()).with_attachments(restore_images.clone()));}
                        s.state.child_page.pages.entry(id.clone()).or_default().error=Some(result.inline);cx.notify();return;
                    }
                    if s.can_restore_input(cx) && s.state.child_page.selected.is_none(){s.state.message_target=Some(target.clone());s.restore_images(restore_images);s.restore_reference_text(&label,&failed_context,w,cx);}else{s.state.child_page.pages.entry(target.clone()).or_default().unsent.push(UserTurn::new(&label,failed_context.clone()).with_attachments(restore_images));}
                    s.local(slash_ui::LocalBody::Hint(result.inline),cx);return;
                }
                s.state.timing.start(s.state.model.conversation.turns().len().saturating_sub(1),s.state.model.conversation.entries().len(),timing_started);
                if let Some(r)=&s.runtime{let mut d=r.data.lock().unwrap();let turn=d.model.conversation.turns().len().saturating_sub(1);let entry=d.model.conversation.entries().len();d.timing.start(turn,entry,timing_started);d.revision+=1;}
                if result.subagent.is_some(){
                    let step=shellmate_ai::Step{
                        message_id:s.state.model.conversation.entries().len(),call:shellmate_ai::LoggedCall{id:saved_call,name:"send_agent_message".into(),args_json:serde_json::json!({"id":target,"message":label,"resume":true})},
                        result:shellmate_ai::LoggedResult{attachments: Vec::new(), inline:result.inline,output_id:result.output_id,subagent:result.subagent,is_error:false,cleared:false},display:None,
                    };
                    if s.runtime.is_some()||s.state.model.busy {if let Some(tasks)=&s.tasks{tasks.external_step(step);}}
                    else{s.state.model.conversation.append(shellmate_ai::Entry::Step(step));}
                }else{s.local(slash_ui::LocalBody::Hint("已向子任务追加消息".into()),cx);}
                if let Some(tasks)=&s.tasks && let Some((view,_,_))=tasks.latest_agent(&target) {
                    let pending=s.state.control.snapshot().completions.iter().map(|e|e.task_id.clone()).collect::<Vec<_>>();
                    if view.status==shellmate_ai::SubagentStatus::Running || pending.contains(&view.id) {
                        s.state.timing.await_tasks(&[view.id],&tasks.list(),&pending);
                    }
                }
                if !s.state.model.busy {s.state.timing.done(timing::Moment::now());}
                s.persist();cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }
    pub(super) fn install_subagent_service(
        &mut self,
        config: shellmate_ai::Config,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.fixture {
            let Some(runtime)=self.prepare_runtime(cx) else{return false;};
            let binding=match runtime.router.resolve(None){Ok(e)=>e.binding,Err(e)=>{self.child_error(e,cx);return false;}};
            let settings=self.db.borrow().ai_settings().unwrap_or_default();let limits=settings.limits();
            let service=Arc::new(crate::ai::subagents::Service {
                router:Some(runtime.router.clone()),tasks:runtime.tasks.clone(),config:config.clone(),settings:settings.clone(),limits,
                db:self.db.clone(),snapshot:Default::default(),context:runtime.router.context(),binding,
                memory:self.memory_files(),ui:runtime.ui.clone(),mode:self.mode.clone(),cancel:Default::default(),factory:runtime.factory.lock().unwrap().clone(),
            });
            *runtime.service.lock().unwrap()=Some(service.clone());self.subagent_service=Some(service);
            runtime.watch(config,limits,settings);return true;
        }
        let binding = self.binding.clone().or_else(|| {
            self.workspace
                .update(cx, |s, cx| s.ai_binding(self.session, cx))
                .ok()
                .flatten()
        });
        let Some(binding) = binding.filter(|b| {
            b.capabilities.background && b.alive.load(std::sync::atomic::Ordering::Acquire)
        }) else {
            self.child_error("原会话连接不可用".into(), cx);
            return false;
        };
        self.ensure_tasks();
        let ui = if let Some(ui) = &self.task_ui {
            ui.clone()
        } else {
            let (ui, messages) = async_channel::unbounded();
            self.bridge(messages, self.state.id.clone(), w, cx);
            self.task_ui = Some(ui.clone());
            ui
        };
        let settings = self.db.borrow().ai_settings().unwrap_or_default();
        let limits = settings.limits();
        self.subagent_service = Some(Arc::new(crate::ai::subagents::Service {
            router: None,
            tasks: self.tasks.as_ref().unwrap().clone(),
            config: config.clone(),
            settings,
            limits,
            db: self.db.clone(),
            snapshot: Arc::new(Mutex::new(shellmate_ai::memory::Snapshot::load(
                &self.memory_files(),
                &self.label,
                limits.auto_memory,
            ))),
            context: self
                .state
                .model
                .conversation
                .latest_user()
                .map(|u| u.context.clone())
                .unwrap_or_default(),
            binding: binding.clone(),
            memory: self.memory_files(),
            ui,
            mode: self.mode.clone(),
            cancel: self.main_cancel.clone(),
            factory: Arc::new(RigClient::new),
        }));
        self.binding = Some(binding);
        self.state.run_config = Some(config);
        true
    }
    pub(super) fn send_now_action(&mut self, _: &SendNow, w: &mut Window, cx: &mut Context<Self>) {
        if !self.input.focus_handle(cx).contains_focused(w, cx) || self.input_composing(w, cx) {
            cx.propagate();
            return;
        }
        self.send_now(w, cx);
    }
    fn send_now(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.validate_draft_images(cx)||!self.validate_composer_targets(cx){return;}
        let text = self.input.read(cx).value().to_string();
        if self.state.child_page.selected.is_none() && self.composer_has_content(cx) {
            self.state.close_activity();
        }
        if let Some(id) = self.state.child_page.selected.clone() {
            self.state.message_target = Some(id);
        }
        if self.state.message_target.is_some() {
            self.send_to_child(text, true, w, cx);
            return;
        }
        if self.editing_queue() {
            self.update_queue_edit(text, w, cx);
            return;
        }
        if text.trim().is_empty() && self.draft_images().is_empty() { return; }
        if self.queue_message(text, w, cx) {
            self.process_queue(w, cx);
        }
    }
    pub(super) fn process_queue(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // A queue action must never read, validate or submit the composer.
        let busy = self.state.model.busy;
        if !self.state.control.process_queue(busy) { return; }
        self.state.close_activity();
        if !busy {
            if self.state.continuation.is_some() {
                self.resume(w, cx);
            } else {
                self.drive_interaction(w, cx);
            }
        }
        self.persist();
        cx.notify();
    }
    pub(super) fn drive_interaction(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(runtime) = &self.runtime {
            let snap = runtime.snapshot();
            if let Some(config) = snap.config {
                runtime.launch(config, snap.limits, snap.settings);
            }
            return;
        }
        if self.fixture
            || self.state.model.busy
            || self.state.pending
            || self.state.continuation.is_some()
        {
            return;
        }
        let pending = self.state.control.pending();
        let completed =
            self.state.control.auto_continue() && self.state.control.pending_completions();
        if !pending && !completed {
            return;
        }
        if self.state.readonly {
            if let Some(scope) = &self.state.interaction_scope {
                let same_host = scope["host"].as_str() == self.host.as_deref();
                let local = self.binding.as_ref().is_some_and(|b| b.local);
                if !same_host || scope["local"].as_bool() != Some(local) {
                    self.state.control.hold();
                    self.local(
                        slash_ui::LocalBody::Hint("请回到原主机会话后恢复待处理消息".into()),
                        cx,
                    );
                    return;
                }
                if let Some(binding) = &mut self.binding {
                    binding.capabilities.cwd = scope["cwd"].as_str().map(str::to_owned);
                }
            }
            self.state.reenter = true;
        }
        if self.binding.is_none() {
            let binding = self
                .workspace
                .update(cx, |s, cx| s.ai_binding(self.session, cx))
                .ok()
                .flatten();
            if let Some(mut binding) = binding {
                if let Some(scope) = &self.state.interaction_scope {
                    if scope["host"].as_str() != self.host.as_deref()
                        || scope["local"].as_bool() != Some(binding.local)
                    {
                        self.state.control.hold();
                        return;
                    }
                    binding.capabilities.cwd = scope["cwd"].as_str().map(str::to_owned);
                }
                self.binding = Some(binding);
            }
        }
        if let Some(config) = self.state.run_config.clone() {
            if self
                .binding
                .as_ref()
                .is_none_or(|b| !b.alive.load(std::sync::atomic::Ordering::Acquire))
            {
                self.state.control.hold();
                self.local(
                    slash_ui::LocalBody::Hint(
                        "原会话不可用，待处理消息和结果已保留，请恢复原会话后继续".into(),
                    ),
                    cx,
                );
                self.state
                    .timing
                    .finish(timing::Status::Interrupted, timing::Moment::now());
                self.persist();
                return;
            }
            self.state.reenter = true;
            self.state.model.busy = true;
            self.start(config, w, cx);
        } else if pending {
            self.begin(None, w, cx);
        }
    }
    pub(super) fn stop_reply(&mut self, cx: &mut Context<Self>) {
        if self.fixture{self.state.model.busy=false;self.state.pending=false;self.state.control.hold();self.state.timing.finish(timing::Status::Stopped,timing::Moment::now());cx.notify();return;}
        if let Some(runtime) = &self.runtime {
            runtime.stop_reply();
            self.sync_runtime(cx);
            cx.notify();
            return;
        }
        if self.state.pending {
            self.stop(cx);
            return;
        }
        if !self.state.model.busy {
            self.state
                .timing
                .finish(timing::Status::Stopped, timing::Moment::now());
        }
        self.state.control.request(Intent::StopReply);
        self.persist();
        cx.notify();
    }
    pub(super) fn stop_all_tasks(&mut self, cx: &mut Context<Self>) {
        if let Some(runtime) = &self.runtime {
            runtime.stop_all();
            cx.notify();
            return;
        }
        self.state.control.hold();
        if let Some(tasks) = &self.tasks {
            tasks.stop_all();
        }
        self.stop(cx);
        cx.notify();
    }
    pub(super) fn can_stop_reply(&self)->bool{
        self.state.pending||self.state.model.busy||self.state.continuation.is_some()||self.state.timing.live()||self.runtime.as_ref().is_some_and(|r|r.reply_active())
    }
    pub(super) fn composer_has_content(&self,cx:&App)->bool{
        !self.input.read(cx).value().trim().is_empty()||!self.draft_images().is_empty()||self.media_loading()
    }
}
