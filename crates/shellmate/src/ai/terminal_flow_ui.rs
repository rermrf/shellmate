//! Fold routine execution steps while preserving every tool and thinking block in order.
use super::*;
use crate::ai::tool_model::{self, Status};
use shellmate_ai::{Step, ThinkingBlock};
use std::collections::BTreeMap;
#[derive(Clone, Copy)]
pub(super) enum Piece<'a> {
    Step(&'a Step),
    Thinking(&'a ThinkingBlock),
    Break,
}
fn eligible(step: &Step) -> bool {
    if !matches!(
        step.call.name.as_str(),
        "list_sessions"
            | "run_command"
            | "read_output"
            | "read_terminal"
            | "terminal_input"
            | "wait_terminal"
            | "wait_tasks"
            | "web_search"
            | "web_fetch"
    ) {
        return false;
    }
    let status = tool_model::terminal_status(&step.call, Some(&step.result))
        .map(|r| r.0)
        .unwrap_or_else(|| tool_model::command_status(step.display.as_ref(), Some(&step.result)));
    !step.result.is_error
        && !step.result.cleared
        && !status.attention()
        && !matches!(status, Status::Stopped | Status::Unknown)
        && step.call.args_json["release"] != true
}
/// Combine evidence-gathering steps without crossing user text, questions, errors or targets.
pub(super) fn ranges(pieces: &[Piece<'_>]) -> BTreeMap<usize, usize> {
    let mut out = BTreeMap::new();
    let mut i = 0;
    while i < pieces.len() {
        let start = i;
        let mut end = i;
        let mut count = 0;
        let mut target: Option<&str> = None;
        while i < pieces.len() {
            match pieces[i] {
                Piece::Thinking(b) if b.complete => i += 1,
                Piece::Step(s) if eligible(s) => {
                    if let Some(next) = s.call.args_json["session_id"].as_str() {
                        if target.is_some_and(|old| old != next) {
                            break;
                        }
                        target = Some(next);
                    }
                    count += 1;
                    i += 1;
                    end = i;
                }
                _ => break,
            }
        }
        if count >= 2 {
            out.insert(start, end);
        }
        if i == start {
            i += 1;
        }
    }
    out
}
impl Drawer {
    pub(super) fn terminal_flow(
        &self,
        scope: &str,
        pieces: &[Piece<'_>],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let steps = pieces
            .iter()
            .filter_map(|p| {
                if let Piece::Step(s) = p {
                    Some(*s)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let first = steps[0];
        let last = steps.last().unwrap();
        let key = format!("{}:flow", self.tool_key(scope, &first.call.id, false));
        let (mut status, mut detail) = tool_model::terminal_status(&last.call, Some(&last.result))
            .unwrap_or_else(|| {
                (
                    tool_model::command_status(last.display.as_ref(), Some(&last.result)),
                    String::new(),
                )
            });
        let summary = steps
            .iter()
            .rev()
            .find(|s| {
                matches!(
                    s.call.name.as_str(),
                    "run_command" | "terminal_input" | "web_search" | "web_fetch"
                )
            })
            .map(|s| tool_model::purpose(&s.call, s.display.as_ref()))
            .unwrap_or_else(|| tool_model::summary(&last.call));
        if let Some(preview) = steps
            .iter()
            .rev()
            .map(|s| tool_model::result_preview(&s.call, Some(&s.result), s.display.as_ref()))
            .find(|s| !s.is_empty())
        {
            detail = preview;
        }
        for step in &steps {
            if step.call.name != "run_command" {
                continue;
            }
            if let Some(task) =
                self.tool_task(scope, &step.call.id, step.result.output_id.as_deref())
            {
                match task.status {
                    crate::ai::tasks::Status::Running => {
                        status = Status::Running;
                        detail = "命令仍在运行，可查看输出或停止任务".into();
                        break;
                    }
                    crate::ai::tasks::Status::Stopped => {
                        status = Status::Stopped;
                        detail = "命令已停止".into();
                    }
                    crate::ai::tasks::Status::Exited(Some(0)) => {}
                    _ => {
                        status = Status::Failed;
                        detail = "有命令未成功结束，请展开查看结果".into();
                    }
                }
            } else if step
                .display
                .as_ref()
                .is_some_and(|d| d.status == shellmate_ai::StepStatus::Background)
            {
                status = Status::Unknown;
                detail = "历史异步任务，当前运行状态不可用".into();
            }
        }
        let card = tool_ui::Card {
            key: key.clone(),
            title: format!("执行过程 · {} 步", steps.len()),
            status,
            duration: None,
            summary,
            detail: tool_model::compact(&detail, 150),
        };
        // Preserve links that previously expanded an individual tool.
        let child_open = steps.iter().any(|s| {
            self.state
                .tool_expanded
                .contains(&self.tool_key(scope, &s.call.id, false))
        });
        let open = self.tool_open(&key, status)
            || (child_open && !self.state.tool_collapsed.contains(&key));
        if !open && status == Status::Completed {
            return self.completed_row(&card, cx).into_any_element();
        }
        let mut surface = self.tool_shell_open(&card, open, cx);
        if open {
            let mut body = div().flex().flex_col().gap(px(8.));
            for piece in pieces {
                body = match piece {
                    Piece::Step(s) => body.child(self.tool_card(
                        scope,
                        &s.call,
                        Some(&s.result),
                        s.display.as_ref(),
                        w,
                        cx,
                    )),
                    Piece::Thinking(b) => body.child(self.thinking_block(scope, b, false, w, cx)),
                    Piece::Break => body,
                };
            }
            surface = surface.child(body);
        }
        surface.into_any_element()
    }
}
#[cfg(debug_assertions)]
impl Drawer {
    pub(super) fn control_review_fixture(&mut self, cx: &mut Context<Self>) {
        let mut log = shellmate_ai::Conversation::default();
        log.push_user(
            UserTurn::new(
                "帮我检查项目构建和磁盘占用，看看哪些缓存可以清理。",
                Default::default(),
            )
            .sent_now(),
        );
        let make = |id: &str,
                    name: &str,
                    args: serde_json::Value,
                    text: &str,
                    display: Option<shellmate_ai::StepDisplay>| {
            shellmate_ai::Entry::Step(Step {
                message_id: 1,
                call: shellmate_ai::LoggedCall {
                    id: id.into(),
                    name: name.into(),
                    args_json: args,
                },
                result: shellmate_ai::LoggedResult {
                    inline: text.into(),
                    is_error: false,
                    cleared: false,
                    output_id: None,
                    attachments: vec![],
                    subagent: None,
                },
                display,
            })
        };
        log.append(shellmate_ai::Entry::Thinking {
            message_id: 1,
            block: shellmate_ai::ThinkingBlock {
                id: "review-think".into(),
                kind: shellmate_ai::ThinkingKind::Summary,
                text: "先确认目标和占用，再按构建产物、缓存与业务数据分别判断。".into(),
                complete: true,
            },
        });
        log.append(make(
            "sessions",
            "list_sessions",
            serde_json::json!({}),
            r#"{"sessions":[{"connected":true},{"connected":true}]}"#,
            None,
        ));
        log.append(make("disk","run_command",serde_json::json!({"session_id":"fixture","command":"df -h /\ndu -sh target\ndocker system df","purpose":"检查磁盘与构建缓存占用","resolved_target":{"label":"项目服务器","protocol":"SSH","cwd":"/srv/project"}}),"磁盘 81%，构建缓存 13.9 GB",Some(shellmate_ai::StepDisplay{command:"df -h /\ndu -sh target\ndocker system df".into(),target:shellmate_ai::Target::Background,purpose:"检查磁盘与构建缓存占用".into(),class:shellmate_ai::policy::Class::ReadOnly,status:shellmate_ai::StepStatus::Completed,exit_code:Some(0),duration_ms:2500,automatic:true,output:"磁盘使用率 81%\n构建缓存 13.9 GB".into()})));
        log.append(make(
            "output",
            "read_output",
            serde_json::json!({"id":"fixture-output"}),
            "输出 id fixture-output · 日志读取成功\n磁盘使用率 81%\n构建缓存 13.9 GB",
            None,
        ));
        log.push_text("磁盘已用 81%，其中构建缓存占 13.9 GB。我正在确认当前运行镜像，避免清理仍在使用的内容。");
        self.state.model.conversation = log;
        self.state.model.busy = true;
        self.state.pending = false;
        self.state.control = Default::default();
        self.state
            .control
            .set_phase(shellmate_ai::interaction::Phase::Generating);
        self.state.timing.start(0, 1, super::timing::Moment::now());
        self.state.follow_bottom = false;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.session = None;
        self.capabilities = Capabilities {
            sessions: true,
            ..Default::default()
        };
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn step(id: &str, session: &str, error: bool) -> Step {
        Step {
            message_id: 1,
            call: shellmate_ai::LoggedCall {
                id: id.into(),
                name: "read_terminal".into(),
                args_json: serde_json::json!({"session_id":session,"screen":true}),
            },
            result: shellmate_ai::LoggedResult {
                inline: "{}".into(),
                is_error: error,
                cleared: false,
                output_id: None,
                attachments: vec![],
                subagent: None,
            },
            display: None,
        }
    }
    #[::core::prelude::v1::test]
    fn grouping_preserves_boundaries_and_exposes_errors() {
        let a = step("a", "one", false);
        let b = step("b", "one", false);
        let c = step("c", "two", false);
        let fail = step("bad", "one", true);
        let pieces = [
            Piece::Step(&a),
            Piece::Step(&b),
            Piece::Step(&fail),
            Piece::Step(&a),
            Piece::Break,
            Piece::Step(&b),
            Piece::Step(&c),
        ];
        assert_eq!(ranges(&pieces), BTreeMap::from([(0, 2)]));
    }
    #[::core::prelude::v1::test]
    fn shell_commands_and_output_reads_share_a_process_with_thinking() {
        let mut command = step("command", "one", false);
        command.call.name = "run_command".into();
        let mut read = step("read", "one", false);
        read.call.name = "read_output".into();
        read.call.args_json = serde_json::json!({"id":"output"});
        let think = ThinkingBlock {
            id: "reason".into(),
            kind: shellmate_ai::ThinkingKind::Summary,
            text: "检查占用".into(),
            complete: true,
        };
        let pieces = [
            Piece::Thinking(&think),
            Piece::Step(&command),
            Piece::Thinking(&think),
            Piece::Step(&read),
            Piece::Break,
        ];
        assert_eq!(ranges(&pieces), BTreeMap::from([(0, 4)]));
    }
}
