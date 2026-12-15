//! Run control is independent of task cancellation. Inputs are claimed, then acknowledged
//! only after their semantic log updates reach the durable conversation owner.
use crate::ContextSnapshot;
use rig_core::serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "rig_core::serde", rename_all = "snake_case")]
pub enum Intent {
    #[default]
    None,
    SendNow,
    Detach,
    StopReply,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Generating,
    Resource,
    Executing,
    Approval,
    UserInput,
    Waiting(Vec<String>),
    Compacting,
    Retrying,
}
impl Phase {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "空闲",
            Self::Generating => "正在回复",
            Self::Resource => "等待共享资源",
            Self::Executing => "正在执行",
            Self::Approval => "等待批准",
            Self::UserInput => "等待回答",
            Self::Waiting(_) => "等待任务",
            Self::Compacting => "正在压缩上下文",
            Self::Retrying => "等待重试",
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "rig_core::serde")]
pub struct Input {
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub question_id:Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::MessageOrigin>,
    pub id: String,
    pub text: String,
    pub context: ContextSnapshot,
    pub claimed: bool,
    #[serde(default)]
    pub editing: bool,
}
impl Input {
    pub fn user_turn(&self) -> crate::UserTurn {
        crate::UserTurn::new(&self.text, self.context.clone()).with_attachments(self.attachments.clone()).sent_at(self.sent_at_ms)
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "rig_core::serde")]
pub struct Snapshot {
    #[serde(default)]
    pub questions:Vec<crate::questions::Pending>,
    pub inputs: VecDeque<Input>,
    pub held: bool,
    pub auto_continue: bool,
    #[serde(default)]
    pub completions: VecDeque<Completion>,
    #[serde(default)]
    pub delivered: Vec<String>,
    #[serde(default)]
    pub tool_steps: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(crate = "rig_core::serde")]
pub struct Completion {
    pub id: String,
    pub task_id: String,
    pub text: String,
    pub claimed: bool,
}
#[derive(Default)]
pub(crate) struct State {
    pub(crate) saved: Snapshot,
    intent: Intent,
    phase: Phase,
    sealed: bool,
}
#[derive(Clone)]
pub struct Control {
    pub(crate) state: Arc<Mutex<State>>,
    changed: watch::Sender<u64>,
}
/// The composer owns this reservation, never the unsent replacement. Dropping
/// the editor (including closing its view) makes the original claimable again.
pub struct QueueEdit {
    control: Control,
    original: Input,
    finished: bool,
}
impl QueueEdit {
    pub fn original(&self) -> &Input {
        &self.original
    }
    pub fn update(&mut self, text: String, attachments: Vec<crate::Attachment>, context: ContextSnapshot) -> bool {
        if self.finished || (text.trim().is_empty() && attachments.is_empty()) {
            return false;
        }
        self.finish(Some((text, attachments, context)))
    }
    fn finish(&mut self, replacement: Option<(String, Vec<crate::Attachment>, ContextSnapshot)>) -> bool {
        let mut state = self.control.state.lock().unwrap();
        let Some(input) = state.saved.inputs.iter_mut().find(|i| **i == self.original) else {
            return false;
        };
        if let Some((text, attachments, context)) = replacement {
            input.text = text;
            input.attachments = attachments;
            input.context = context;
        }
        input.editing = false;
        self.finished = true;
        drop(state);
        self.control.notify();
        true
    }
}
impl Drop for QueueEdit {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(None);
        }
    }
}
impl Default for Control {
    fn default() -> Self {
        Self {
            state: Default::default(),
            changed: watch::channel(0).0,
        }
    }
}
impl Control {
    pub(crate) fn notify(&self) {
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }
    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().saved.clone()
    }
    pub fn restore(&self, mut snapshot: Snapshot) {
        for input in &mut snapshot.inputs {
            input.claimed = false;
            input.editing = false;
        }
        for completion in &mut snapshot.completions {
            completion.claimed = false;
        }
        snapshot.held = true;
        snapshot.auto_continue = false;
        *self.state.lock().unwrap() = State {
            saved: snapshot,
            ..Default::default()
        };
        self.notify();
    }
    pub fn enqueue(&self, id: String, text: String, context: ContextSnapshot) -> bool {
        self.enqueue_with(id, text, context, |_| Ok::<_, std::convert::Infallible>(()))
            .unwrap()
    }
    /// Publish an input only after its owner has saved it. The callback must not
    /// access this control: the lock prevents a worker claiming it before commit.
    pub fn enqueue_with<E>(
        &self,
        id: String,
        text: String,
        context: ContextSnapshot,
        save: impl FnOnce(&Input) -> Result<(), E>,
    ) -> Result<bool, E> {
        self.enqueue_from(id, text, context, None, save)
    }
    pub fn enqueue_from<E>(
        &self,
        id: String,
        text: String,
        context: ContextSnapshot,
        origin: Option<crate::MessageOrigin>,
        save: impl FnOnce(&Input) -> Result<(), E>,
    ) -> Result<bool, E> {
        self.enqueue_turn_from(id, crate::UserTurn::new(&text, context).sent_now(), origin, save)
    }
    /// Preserve the original send time when moving an already queued message.
    pub fn enqueue_turn_from<E>(
        &self,
        id: String,
        user: crate::UserTurn,
        origin: Option<crate::MessageOrigin>,
        save: impl FnOnce(&Input) -> Result<(), E>,
    ) -> Result<bool, E> {
        if user.is_empty() {
            return Ok(false);
        }
        let mut state = self.state.lock().unwrap();
        if state.sealed {
            return Ok(false);
        }
        if state.saved.inputs.iter().any(|i| i.id == id) {
            return Ok(false);
        }
        let input = Input {
            question_id:None,
            attachments: user.attachments,
            sent_at_ms: user.sent_at_ms,
            origin,
            id,
            text: user.question,
            context: user.context,
            claimed: false,
            editing: false,
        };
        save(&input)?;
        state.saved.inputs.push_back(input);
        drop(state);
        self.notify();
        Ok(true)
    }
    pub fn begin_edit(&self, id: &str) -> Option<QueueEdit> {
        let mut state = self.state.lock().unwrap();
        let input = state.saved.inputs.iter_mut().find(|i| {
            i.id == id && !i.claimed && !i.editing && i.question_id.is_none()
        })?;
        input.editing = true;
        Some(QueueEdit { control: self.clone(), original: input.clone(), finished: false })
    }
    pub fn withdraw(&self, id: &str) -> Option<Input> {
        let mut state = self.state.lock().unwrap();
        let index = state
            .saved
            .inputs
            .iter()
            .position(|i| i.id == id && !i.claimed && !i.editing && i.question_id.is_none())?;
        let input = state.saved.inputs.remove(index);
        drop(state);
        self.notify();
        input
    }
    pub fn edit(&self, id: &str, text: Option<String>) -> Option<String> {self.edit_images(id,text,None)}
    pub fn edit_images(&self, id: &str, text: Option<String>, attachments: Option<Vec<crate::Attachment>>) -> Option<String> {self.edit_images_context(id,text,attachments,None)}
    pub fn edit_images_context(&self,id:&str,text:Option<String>,attachments:Option<Vec<crate::Attachment>>,context:Option<ContextSnapshot>)->Option<String>{
        let mut s = self.state.lock().unwrap();
        let i = s
            .saved
            .inputs
            .iter_mut()
            .find(|i| i.id == id && !i.claimed && i.question_id.is_none())?;
        if let Some(text) = text {
            if text.trim().is_empty() && attachments.as_ref().unwrap_or(&i.attachments).is_empty() {
                return None;
            }
            if let Some(attachments)=attachments {i.attachments=attachments;}
            if let Some(context)=context{i.context=context;}
            i.text = text;
            i.editing = false;
        } else {
            i.editing = true;
        }
        Some(i.text.clone())
    }
    pub fn pending(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.saved.held
            && state
                .saved
                .inputs
                .iter()
                .find(|i| !i.claimed)
                .is_some_and(|i| !i.editing)
    }
    pub fn claim_first(&self) -> Option<Input> {
        let mut s = self.state.lock().unwrap();
        if s.saved.held {
            return None;
        }
        let i = s.saved.inputs.iter_mut().find(|i| !i.claimed)?;
        if i.editing {
            return None;
        }
        i.claimed = true;
        Some(i.clone())
    }
    pub fn claim(&self) -> Vec<Input> {
        let mut state = self.state.lock().unwrap();
        if state.saved.held {
            return vec![];
        }
        state
            .saved
            .inputs
            .iter_mut()
            .filter(|i| !i.claimed)
            .take_while(|i| !i.editing)
            .map(|i| {
                i.claimed = true;
                i.clone()
            })
            .collect()
    }
    pub fn acknowledge(&self, ids: &[String]) {
        self.state
            .lock()
            .unwrap()
            .saved
            .inputs
            .retain(|i| !ids.contains(&i.id));
        self.notify();
    }
    pub fn release_claims(&self) {
        for i in &mut self.state.lock().unwrap().saved.inputs {
            i.claimed = false;
        }
        self.notify();
    }
    /// Validate the FIFO head under the same lock that signals the worker.
    /// A stale click must not interrupt a new reply after the queue was consumed.
    pub fn process_queue(&self, interrupt: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        let Some(input) = state.saved.inputs.iter().find(|i| !i.claimed) else {
            return false;
        };
        if input.editing || input.question_id.is_some() || state.sealed {
            return false;
        }
        state.saved.held = false;
        state.saved.auto_continue = true;
        state.intent = if interrupt { Intent::SendNow } else { Intent::None };
        drop(state);
        self.notify();
        true
    }
    pub fn resume(&self) {
        let mut state = self.state.lock().unwrap();
        state.saved.held = false;
        state.saved.auto_continue = true;
        state.intent = Intent::None;
        drop(state);
        self.notify();
    }
    pub fn finish_if_empty(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.saved.inputs.iter().any(|i| !i.claimed) || s.saved.questions.iter().any(|q|q.response.is_none()) {
            false
        } else {
            s.sealed = true;
            true
        }
    }
    pub fn seal(&self) {
        self.state.lock().unwrap().sealed = true;
    }
    pub fn hold(&self) {
        let mut state = self.state.lock().unwrap();
        state.saved.held = true;
        state.saved.auto_continue = false;
        drop(state);
        self.notify();
    }
    pub fn delivery_snapshot(&self, inputs: &[String], events: &[String]) -> Snapshot {
        let mut snapshot = self.snapshot();
        snapshot.inputs.retain(|i| !inputs.contains(&i.id));
        snapshot.completions.retain(|e| !events.contains(&e.id));
        for id in events {
            if !snapshot.delivered.contains(id) {
                snapshot.delivered.push(id.clone());
            }
        }
        snapshot
    }
    pub fn auto_continue(&self) -> bool {
        self.state.lock().unwrap().saved.auto_continue
    }
    pub fn tool_steps(&self) -> usize {
        self.state.lock().unwrap().saved.tool_steps
    }
    pub fn reset_budget(&self) {
        self.state.lock().unwrap().saved.tool_steps = 0;
    }
    pub fn tool_finished(&self) {
        let mut s = self.state.lock().unwrap();
        s.saved.tool_steps = s.saved.tool_steps.saturating_add(1);
    }
    pub fn publish(&self, id: String, task_id: String, text: String) {
        let mut s = self.state.lock().unwrap();
        if s.saved.delivered.contains(&id) || s.saved.completions.iter().any(|e| e.id == id) {
            return;
        }
        s.saved.completions.push_back(Completion {
            id,
            task_id,
            text,
            claimed: false,
        });
        drop(s);
        self.notify();
    }
    pub fn pending_completions(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .saved
            .completions
            .iter()
            .any(|e| !e.claimed)
    }
    pub fn claim_completions(&self) -> Vec<Completion> {
        self.state
            .lock()
            .unwrap()
            .saved
            .completions
            .iter_mut()
            .filter(|e| !e.claimed)
            .map(|e| {
                e.claimed = true;
                e.clone()
            })
            .collect()
    }
    pub fn acknowledge_completions(&self, ids: &[String]) {
        let mut s = self.state.lock().unwrap();
        s.saved.completions.retain(|e| !ids.contains(&e.id));
        for id in ids {
            if !s.saved.delivered.contains(id) {
                s.saved.delivered.push(id.clone());
            }
        }
    }
    pub fn request(&self, intent: Intent) {
        let mut state = self.state.lock().unwrap();
        // A late detach or delivery cannot release a stop before an explicit resume.
        if state.intent == Intent::StopReply && intent != Intent::StopReply {
            return;
        }
        if intent == Intent::StopReply {
            state.saved.held = true;
            state.saved.auto_continue = false;
        } else {
            state.saved.held = false;
            state.saved.auto_continue = true;
        }
        state.intent = intent;
        drop(state);
        self.notify();
    }
    pub fn intent(&self) -> Intent {
        self.state.lock().unwrap().intent
    }
    pub fn take_intent(&self) -> Intent {
        std::mem::take(&mut self.state.lock().unwrap().intent)
    }
    pub fn phase(&self) -> Phase {
        self.state.lock().unwrap().phase.clone()
    }
    pub fn set_phase(&self, phase: Phase) {
        let mut state = self.state.lock().unwrap();
        if state.phase == phase {
            return;
        }
        state.phase = phase;
        drop(state);
        self.notify();
    }
    pub(crate) async fn question_activity(&self, all: bool) {
        let mut changes = self.changed.subscribe();
        loop {
            if !self.has_questions(all) || self.pending() || self.intent() != Intent::None {
                return;
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }
    pub async fn urgent(&self) {
        let mut changes = self.changed.subscribe();
        loop {
            if self.intent() != Intent::None {
                return;
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn send_time_survives_queue_edit_restore_and_claim() {
        let control = Control::default();
        let sent = 1_700_000_000_123;
        let user = crate::UserTurn::new("first", Default::default()).sent_at(Some(sent));
        control.enqueue_turn_from("message".into(), user, None, |_| Ok::<_, ()>(())).unwrap();
        control.edit("message", Some("edited".into()));
        let saved = serde_json::to_string(&control.snapshot()).unwrap();
        let restored = Control::default();
        restored.restore(serde_json::from_str(&saved).unwrap());
        restored.resume();
        let claimed = restored.claim_first().unwrap();
        assert_eq!(claimed.sent_at_ms, Some(sent));
        let mut log = crate::Conversation::default();
        log.push_user(claimed.user_turn());
        assert_eq!(log.turns()[0].user.sent_at_ms, Some(sent));
        assert_eq!(log.turns()[0].user.question, "edited");
        assert!(!log.turns()[0].user.wire_text().contains(&sent.to_string()));
        let old = r#"{"id":"old","text":"old","context":{"text":"","label":"","protocol":""},"claimed":false}"#;
        let old: Input = serde_json::from_str(old).unwrap();
        assert!(old.sent_at_ms.is_none());
    }
    #[test]
    fn failed_input_save_never_exposes_a_message_to_the_worker() {
        let c = Control::default();
        c.resume();
        let failed = c.enqueue_with(
            "a".into(),
            "new instruction".into(),
            Default::default(),
            |_| Err("disk full"),
        );
        assert_eq!(failed, Err("disk full"));
        assert!(c.claim().is_empty());
        assert!(c.enqueue("a".into(), "retry".into(), Default::default()));
        assert_eq!(c.claim()[0].text, "retry");
    }
    #[test]
    fn stale_queue_actions_do_not_interrupt_or_resume_a_stopped_reply() {
        let c = Control::default();
        c.enqueue("a".into(), "first".into(), Default::default());
        let edit = c.begin_edit("a").unwrap();
        c.request(Intent::StopReply);
        c.request(Intent::Detach);
        assert!(!c.process_queue(true));
        assert_eq!(c.intent(), Intent::StopReply);
        assert!(c.snapshot().held);
        drop(edit);
        assert!(c.process_queue(true));
        assert_eq!(c.take_intent(), Intent::SendNow);
        assert_eq!(c.claim().len(), 1);
        assert!(!c.process_queue(true));
        assert_eq!(c.intent(), Intent::None);
    }
    #[test]
    fn cancelling_an_edit_releases_the_original_after_an_earlier_ack() {
        let c = Control::default();
        c.resume();
        for id in ["a", "b", "c"] {
            c.enqueue(id.into(), id.into(), Default::default());
        }
        let original = c.snapshot().inputs[1].clone();
        let edit = c.begin_edit("b").unwrap();
        assert!(c.begin_edit("b").is_none());
        assert!(c.withdraw("b").is_none());
        assert_eq!(c.claim().len(), 1);
        assert!(c.begin_edit("a").is_none());
        c.acknowledge(&["a".into()]);
        assert!(!c.pending());
        drop(edit);
        assert_eq!(c.snapshot().inputs[0], original);
        assert_eq!(c.claim().len(), 2);
    }
    #[test]
    fn editing_never_resumes_a_stopped_queue_or_reorders_messages() {
        let c = Control::default();
        c.enqueue("a".into(), "first".into(), Default::default());
        c.enqueue("b".into(), "second".into(), Default::default());
        let mut edit = c.begin_edit("a").unwrap();
        c.request(Intent::StopReply);
        assert!(!edit.update(" ".into(), vec![], Default::default()));
        assert!(edit.update("edited".into(), vec![], Default::default()));
        drop(edit);
        assert_eq!(c.intent(), Intent::StopReply);
        assert!(c.claim().is_empty());
        c.resume();
        assert_eq!(c.claim().iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["edited", "second"]);
    }
    #[test]
    fn editing_reserves_fifo_position_and_ack_snapshot_does_not_mutate_live_queue() {
        let c = Control::default();
        c.resume();
        c.enqueue("a".into(), "first".into(), Default::default());
        c.enqueue("b".into(), "second".into(), Default::default());
        assert_eq!(c.edit("a", None).as_deref(), Some("first"));
        assert!(!c.pending());
        assert!(c.claim().is_empty());
        c.edit("a", Some("edited".into()));
        let claimed = c.claim();
        assert_eq!(
            claimed.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            ["edited", "second"]
        );
        assert_eq!(c.delivery_snapshot(&["a".into()], &[]).inputs[0].id, "b");
        assert_eq!(c.snapshot().inputs.len(), 2);
        c.acknowledge(&["a".into()]);
        assert_eq!(c.snapshot().inputs.len(), 1);
    }
    #[test]
    fn queued_input_is_fifo_claimed_once_and_acknowledged_after_delivery() {
        let c = Control::default();
        c.resume();
        assert!(c.enqueue("a".into(), "one".into(), Default::default()));
        assert!(!c.enqueue("a".into(), "duplicate".into(), Default::default()));
        c.enqueue("b".into(), "two".into(), Default::default());
        let inputs = c.claim();
        assert_eq!(
            inputs.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(c.withdraw("a").is_none());
        assert!(c.claim().is_empty());
        assert_eq!(c.snapshot().inputs.len(), 2);
        c.acknowledge(&["a".into(), "b".into()]);
        assert!(c.snapshot().inputs.is_empty());
    }
    #[test]
    fn stopping_and_restoring_hold_inputs_without_losing_or_auto_sending_them() {
        let c = Control::default();
        c.resume();
        c.enqueue("a".into(), "draft".into(), Default::default());
        c.claim();
        let restored = Control::default();
        restored.restore(c.snapshot());
        assert!(!restored.pending());
        assert!(!restored.auto_continue());
        restored.resume();
        assert_eq!(restored.claim().len(), 1);
        restored.request(Intent::StopReply);
        assert!(!restored.auto_continue());
        assert_eq!(restored.take_intent(), Intent::StopReply);
        assert_eq!(restored.snapshot().inputs.len(), 1);
    }
    #[tokio::test]
    async fn urgent_notifications_do_not_cancel_work_and_cannot_be_missed() {
        let c = Control::default();
        c.request(Intent::Detach);
        c.urgent().await;
        assert_eq!(c.take_intent(), Intent::Detach);
        let other = c.clone();
        let waiting = tokio::spawn(async move {
            other.urgent().await;
        });
        c.request(Intent::SendNow);
        waiting.await.unwrap();
    }
}

#[cfg(test)]
mod terminal_context_edit_tests{
    use super::*;
    #[test]
    fn queued_edit_replaces_terminal_context_with_text_atomically(){
        let control=Control::default();control.enqueue("one".into(),"old".into(),ContextSnapshot{terminal_references: Vec::new(), label:"old terminal".into(),..Default::default()});
        control.edit("one",None).unwrap();assert!(control.claim().is_empty());
        let context=ContextSnapshot{terminal_references: Vec::new(), label:"new terminal".into(),text:"new stable reference".into(),..Default::default()};
        assert!(control.edit_images_context("one",Some("new".into()),None,Some(context.clone())).is_some());
        let claimed=control.claim();assert_eq!(claimed[0].text,"new");assert_eq!(claimed[0].context,context);
        assert!(control.edit_images_context("one",Some("late".into()),None,Some(Default::default())).is_none());
    }
}
