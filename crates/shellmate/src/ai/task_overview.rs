//! Read-only projection for a conversation. Child command numbers are local to
//! their registry. The model's list, completion notifications and IDs stay unchanged.
use super::*;
use std::sync::atomic::Ordering;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Key {
    pub scope: String,
    pub id: String,
    pub output: String,
}

pub(crate) struct Row {
    pub info: TaskInfo,
    pub purpose: String,
    pub elapsed: Option<Duration>,
    pub stopping: bool,
    pub wait_expired: bool,
    pub scope: String,
}
impl Row {
    pub fn key(&self) -> Key {
        Key {
            scope: self.scope.clone(),
            id: self.info.id.clone(),
            output: self.info.output_id.clone(),
        }
    }
    pub fn running(&self) -> bool {
        self.info.status == Status::Running
    }
    pub fn pty(&self) -> bool {
        self.info.id.starts_with("pty-")
    }
    pub fn kind(&self) -> &'static str {
        if self.info.service.is_some() {
            "持续服务"
        } else if self.info.kind == Kind::Agent {
            "子任务"
        } else if self.pty() {
            "独立终端"
        } else {
            "命令"
        }
    }
    pub fn new(info: TaskInfo) -> Self {
        Self {
            info,
            purpose: String::new(),
            elapsed: None,
            stopping: false,
            wait_expired: false,
            scope: "main".into(),
        }
    }
    fn command(task: &Task, owner: Option<&str>) -> Self {
        let mut row = Self::new(task.info.clone());
        if let Some(owner) = owner {
            row.scope = format!("child:{owner}");
            row.info.owner = Some(owner.into());
        }
        row.purpose = task.purpose.clone();
        row.elapsed = task.elapsed;
        row.stopping = row.running() && *task.cancel.borrow();
        row.wait_expired = task.wait_expired;
        row
    }
}

impl Tasks {
    pub(crate) fn overview(&self) -> Vec<Row> {
        let state = self.0.state.lock().unwrap();
        let mut rows: Vec<_> = state
            .tasks
            .values()
            .map(|t| Row::command(t, None))
            .collect();
        let mut children = state.services.clone();
        for agent in state.agents.values() {
            let mut row = Row::new(agents::info(&agent.view, &agent.call_id));
            row.stopping = row.running() && agent.cancel.is_cancelled();
            if !row.running() {
                row.elapsed = Some(Duration::from_millis(agent.view.duration_ms));
            }
            rows.push(row);
            if let Some(child) = agent.child_outputs.upgrade() {
                children
                    .entry(agent.view.id.clone())
                    .or_insert(Tasks(child));
            }
        }
        // Never acquire a child lock under the parent lock. Both share one PTY pool.
        drop(state);
        for (owner, child) in children {
            let state = child.0.state.lock().unwrap();
            for task in state.tasks.values() {
                let mut row = Row::command(task, Some(&owner));
                if row.info.service.is_some() {
                    // Retained services remain addressable after the child has finished.
                    row.scope = "main".into();
                    row.info.id = format!("{owner}/{}", row.info.id);
                }
                rows.push(row);
            }
        }
        for info in self.0.ptys.list() {
            let mut row = Row::new(info);
            row.stopping = row.running()
                && self
                    .0
                    .ptys
                    .get(&row.info.id)
                    .is_some_and(|r| r.stopped.load(Ordering::Acquire));
            rows.push(row);
        }
        rows
    }
    pub(crate) fn same_registry(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Capture identities as well as counts. A newly started task requires fresh consent.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Impact {
    keys: Vec<Key>,
    pub description: String,
}
impl Impact {
    pub fn capture(rows: &[Row]) -> Self {
        let mut keys = Vec::new();
        let mut counts = BTreeMap::new();
        for row in rows.iter().filter(|r| r.running()) {
            keys.push(row.key());
            *counts.entry(row.kind()).or_insert(0) += 1;
        }
        keys.sort();
        let description = counts
            .into_iter()
            .map(|(name, n)| format!("{name} {n} 项"))
            .collect::<Vec<_>>()
            .join("、");
        Self { keys, description }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::tool_model::{FlowResults, Status as State, execution_status, task_status};
    fn sample(command: &str, status: Status) -> Row {
        Row::new(TaskInfo {
            service: None,
            destination: None,
            owner: None,
            kind: Kind::Command,
            call_id: "call".into(),
            id: "1".into(),
            command: command.into(),
            target: Target::Terminal,
            started: Instant::now(),
            status,
            output_id: "out".into(),
            background: false,
        })
    }
    #[test]
    fn task_list_and_transcript_use_the_same_process_outcome() {
        for (command, status, expected) in [
            ("grep text file", Status::Exited(Some(1)), State::Completed),
            ("diff a b", Status::Exited(Some(1)), State::Completed),
            ("grep text file", Status::Exited(Some(2)), State::Failed),
            ("false", Status::Exited(Some(1)), State::Failed),
            ("pwd", Status::Stopped, State::Stopped),
            ("pwd", Status::Running, State::Running),
            ("pwd", Status::Busy, State::Failed),
            ("pwd", Status::Disconnected, State::Failed),
        ] {
            let row = sample(command, status);
            assert_eq!(task_status(&row.info), expected);
            assert_eq!(execution_status(Some(&row.info), None, None), expected);
        }
        let mut row = sample("true", Status::Exited(Some(0)));
        row.info.service = Some(ServiceState::Failed);
        assert_eq!(task_status(&row.info), State::Failed);
        let display = shellmate_ai::StepDisplay {
            command: "pwd".into(),
            target: Target::Terminal,
            status: shellmate_ai::StepStatus::Background,
            class: shellmate_ai::policy::Class::ReadOnly,
            purpose: String::new(),
            duration_ms: 150,
            automatic: false,
            exit_code: None,
            output: String::new(),
        };
        assert_eq!(execution_status(None, Some(&display), None), State::Unknown);
    }
    #[test]
    fn mixed_results_are_order_independent_and_keep_every_problem_visible() {
        let mut ordered = [
            State::Running,
            State::Failed,
            State::Unknown,
            State::Running,
            State::Stopped,
            State::Completed,
        ];
        for _ in 0..ordered.len() {
            let mut flow = FlowResults::default();
            for status in ordered {
                flow.include(status);
            }
            assert_eq!(
                flow.summary(),
                Some((
                    State::Failed,
                    "1 项失败 · 2 项运行中 · 1 项已停止 · 1 项状态未知".into()
                ))
            );
            ordered.rotate_left(1);
        }
        let mut success = FlowResults::default();
        success.include(State::Completed);
        assert!(success.summary().is_none());
    }
    #[test]
    fn confirmation_compares_live_identity_including_owner_and_output() {
        let mut rows = vec![
            sample("a", Status::Running),
            sample("b", Status::Exited(Some(0))),
        ];
        let first = Impact::capture(&rows);
        assert_eq!(first.description, "命令 1 项");
        rows.swap(0, 1);
        assert_eq!(Impact::capture(&rows), first);
        rows[1].scope = "child:agent-1".into();
        assert_ne!(Impact::capture(&rows), first);
        rows[1].scope = "main".into();
        rows[1].info.output_id = "other".into();
        assert_ne!(Impact::capture(&rows), first);
    }
}
