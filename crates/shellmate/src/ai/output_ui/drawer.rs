use super::*;

impl Drawer {
    pub(in crate::ai::panel) fn prepare_output_views(&mut self, tasks: &[crate::ai::tasks::overview::Row], cx: &mut Context<Self>) {
        let mut sources = Vec::new();
        let mut initially_open = BTreeSet::new();
        let mut generic = Vec::new();
        for (_, step) in self.state.active_steps.iter() {
            if step.started.is_none() {
                let scope = step
                    .source
                    .as_ref()
                    .map(|s| format!("child:{}", s.id))
                    .unwrap_or_else(|| "main".into());
                self.state
                    .tool_expanded
                    .insert(self.tool_key(&scope, &step.call.id, true));
            }
        }
        for e in self.state.model.conversation.entries() {
            if let shellmate_ai::Entry::Step(step) = e
                && step.result.subagent.is_none()
            {
                generic.push(("main".to_owned(), step));
            }
        }
        for view in self.state.subagents.values() {
            if let Some(entries) = &view.transcript {
                for e in entries {
                    if let shellmate_ai::Entry::Step(step) = e {
                        generic.push((format!("child:{}", view.id), step));
                    }
                }
            }
        }
        for (scope, step) in generic {
            if step.call.name == "web_search" {
                continue;
            }
            let key = self.tool_key(&scope, &step.call.id, false);
            let task = self.tool_task(&scope, &step.call.id, step.result.output_id.as_deref());
            let status = if step.call.name == "run_command" {
                crate::ai::tool_model::execution_status(task.as_ref(), step.display.as_ref(), Some(&step.result))
            } else {
                crate::ai::tool_model::command_status(step.display.as_ref(), Some(&step.result))
            };
            if self.tool_open(&key, status) {
                initially_open.insert(key.clone());
            }
            let preview = if step.call.name == "web_fetch" {
                serde_json::from_str::<shellmate_ai::web::ResultData>(&step.result.inline)
                    .ok()
                    .and_then(|r| {
                        if let shellmate_ai::web::ResultData::Page { content, .. } = r {
                            Some(content)
                        } else {
                            None
                        }
                    })
            } else {
                None
            };
            let running = task.is_some_and(|t| t.status == crate::ai::tasks::Status::Running);
            sources.push(source(
                key,
                step.result.output_id.clone(),
                preview.as_deref().unwrap_or(&step.result.inline),
                running,
            ));
        }
        let mut active = vec![];
        for (_, step) in self.state.active_steps.iter() {
            let scope = step
                .source
                .as_ref()
                .map(|s| format!("child:{}", s.id))
                .unwrap_or_else(|| "main".into());
            active.push((scope, step.call.id.clone()));
        }
        for view in self.state.subagents.values() {
            for call in &view.active_tools {
                if call.name == "run_command" {
                    active.push((format!("child:{}", view.id), call.id.clone()));
                }
            }
        }
        for (scope, id) in active {
            if let Some(task) = self.tool_task(&scope, &id, None) {
                let key = self.tool_key(&scope, &id, true);
                if self.state.tool_expanded.contains(&key) {
                    initially_open.insert(key.clone());
                }
                if !sources.iter().any(|s| s.key == key) {
                    sources.push(source(
                        key,
                        Some(task.output_id),
                        "",
                        task.status == crate::ai::tasks::Status::Running,
                    ));
                }
            }
        }
        // Task details have their own reader and scroll position. In particular,
        // an active command may not have a transcript entry to navigate to yet.
        if let Some(key) = &self.state.task_center.detail {
            let running = tasks.iter().find(|t| t.key() == *key).is_some_and(|t| t.running());
            let preview = sources.iter().find(|s| s.output.as_ref() == Some(&key.output))
                .map(|s| s.preview.as_str()).unwrap_or_default();
            let id = format!("output:{}", key.output);
            if !self.state.output_panes.contains_key(&id) { initially_open.insert(id.clone()); }
            sources.push(source(id, Some(key.output.clone()), preview, running));
        }
        for source in sources {
            let key = source.key.clone();
            if let Some(pane) = self.state.output_panes.get(&key) {
                pane.update(cx, |s, cx| {
                    s.update_source(source, cx);
                    if initially_open.contains(&key) && !s.expanded {
                        s.open(cx);
                    }
                });
            } else {
                let pane = cx.new(|cx| {
                    OutputPane::new(
                        source,
                        self.data_root.clone(),
                        self.state.id.clone(),
                        self.state.output_lifetime.0.clone(),
                        self.selection_scroll.clone(),
                        cx,
                    )
                });
                if initially_open.contains(&key) {
                    pane.update(cx, |s, cx| s.open(cx));
                }
                let in_tasks = key.starts_with("output:");
                let subscription = cx.subscribe(&pane, move |s, _, _: &Reading, cx| {
                    if !in_tasks { s.state.follow_bottom = false; }
                    cx.notify();
                });
                self.state.output_subscriptions.push(subscription);
                self.state.output_panes.insert(key, pane);
            }
        }
    }
}
