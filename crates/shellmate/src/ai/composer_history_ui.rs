use super::{
    Drawer,
    composer_history::{self, Draft},
};
use gpui::component::input::{self, RopeExt as _};
use gpui::{App, Context, Focusable as _, Window};
impl Drawer {
    fn history_key(&self) -> String {
        format!("{}:{}", self.state.id, self.media_key())
    }
    fn history_draft(&self, cx: &App) -> Draft {
        let input = self.input.read(cx);
        Draft {
            text: input.value().to_string(),
            images: self.draft_images(),
            selection: input.selected_range(),
            reversed: input.is_selection_reversed(),
            targets: self.composer_targets.clone(),
        }
    }
    pub(super) fn reset_input_history(&mut self) {
        let key = self.history_key();
        self.state.composer_history.remove(&key);
    }
    pub(super) fn remember_input_history(&mut self, cx: &App) {
        let key = self.history_key();
        let draft = self.history_draft(cx);
        if let Some(h) = self.state.composer_history.get_mut(&key) {
            h.remember(draft);
        }
    }
    pub(super) fn restore_input_history(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let key = self.history_key();
        if let Some(draft) = self
            .state
            .composer_history
            .get(&key)
            .and_then(|h| h.current())
            .cloned()
        {
            self.apply_history_draft(draft, w, cx);
        }
    }
    fn apply_history_draft(&mut self, draft: Draft, w: &mut Window, cx: &mut Context<Self>) {
        self.restore_images(draft.images);
        self.composer_targets = draft.targets;
        self.input.update(cx, |i, cx| {
            i.set_value(draft.text, w, cx);
            let cursor = if draft.reversed {
                draft.selection.start
            } else {
                draft.selection.end
            };
            let position = i.text().offset_to_position(cursor.min(i.text().len()));
            i.set_cursor_position(position, w, cx);
            i.set_selected_range_with_direction(draft.selection, draft.reversed, cx);
        });
        self.refresh_mentions(cx);self.dismiss_mentions();
        self.popup.escape();
        cx.notify();
    }
    pub(super) fn navigate_input_history(
        &mut self,
        down: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = w.modifiers();
        if modifiers.shift
            || modifiers.control
            || modifiers.alt
            || modifiers.platform
            || self.media_loading()
            || self.state.editing_message.is_some()
            || self.state.mentions.open()
            || self.popup.open
            || self.permission_menu
            || self.chooser
            || self.target_picker
            || self.state.context_popover.open
            || !self.input.focus_handle(cx).contains_focused(w, cx)
            || self.input_composing(w, cx)
        {
            return false;
        }
        let key = self.history_key();
        let active = self
            .state
            .composer_history
            .get(&key)
            .is_some_and(|h| h.active());
        let current = self.history_draft(cx);
        let input = self.input.read(cx);
        let point = input.text().offset_to_point(input.cursor());
        let row = input
            .display_map()
            .buffer_pos_to_display_pos(input::BufferPoint::new(point.row, point.column))
            .row;
        let rows = input.display_map().display_row_count();
        if !composer_history::can_navigate(
            active,
            down,
            &current.text,
            current.selection.clone(),
            row,
            rows,
        ) {
            return false;
        }
        let history = if active {
            vec![]
        } else {
            let child = self
                .state
                .child_page
                .selected
                .clone()
                .or(self.state.message_target.clone());
            if let Some(id) = child {
                if let Some(view) = self.state.subagents.get_mut(&id) {
                    view.load_transcript(&self.data_root, &self.state.id);
                }
                self.state
                    .subagents
                    .get(&id)
                    .and_then(|v| v.transcript.as_ref())
                    .map(|log| composer_history::entries(log, true, &self.composer_targets))
                    .unwrap_or_default()
            } else {
                composer_history::entries(
                    self.state.model.conversation.entries(),
                    false,
                    &self.composer_targets,
                )
            }
        };
        let recalled = self
            .state
            .composer_history
            .entry(key)
            .or_default()
            .navigate(down, current, || history);
        if let Some(draft) = recalled {
            self.apply_history_draft(draft, w, cx);
            true
        } else {
            false
        }
    }
}

#[cfg(debug_assertions)]
impl Drawer {
    pub(super) fn input_history_fixture(&mut self, cx: &mut Context<Self>) {
        let mut log = shellmate_ai::Conversation::default();
        log.push_user(shellmate_ai::UserTurn::new("先检查磁盘占用", Default::default()).sent_now());
        log.push_text("已记录检查要求。");
        log.push_user(
            shellmate_ai::UserTurn::new("再检查构建缓存\n保留当前运行镜像", Default::default())
                .sent_now(),
        );
        log.push_text("正在检查，可以继续追加要求。");
        self.state.model.conversation = log;
        self.state.model.busy = true;
        self.state.pending = false;
        self.state.control = Default::default();
        self.state
            .control
            .set_phase(shellmate_ai::interaction::Phase::Generating);
        self.state.follow_bottom = false;
        self.state.composer_history.clear();
        cx.notify();
    }
}
