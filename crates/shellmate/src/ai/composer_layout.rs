//! Composer text geometry and labels, shared by the drawer views.
pub(super) fn action_label(
    editing: bool,
    busy: bool,
    text: &str,
    images: bool,
) -> &'static str {
    use crate::ai::commands::{self, Dispatch};
    if editing {
        return "更新";
    }
    if !images && text.starts_with('/') {
        match commands::dispatch(text, busy, commands::COMMANDS) {
            Dispatch::Question(_) => {}
            Dispatch::QueueCompact(_) => return "排队发送",
            _ => return "发送",
        }
    }
    if !busy {
        return "发送";
    }
    "排队发送"
}

/// Low windows reserve space for the transcript and the fixed action row.
/// Text beyond the visible lines scrolls within the textarea.
pub(super) fn row_limit(window_height: f32, crowded: bool) -> usize {
    match (window_height < 720., crowded) {
        (true, true) => 3,
        (true, false) | (false, true) => 5,
        (false, false) => 8,
    }
}

pub(super) const VERTICAL_PADDING: f32 = 4.;
pub(super) const ACTION_HEIGHT: f32 = 30.;

pub(super) struct Layout {
    pub height: f32,
    pub viewport_height: f32,
    pub text_inset: f32,
}

pub(super) fn layout(rows: usize, rem: f32, line_height: f32) -> Layout {
    // M1 Input::h(32) is multi-line-only. Its single-line Medium input_h is
    // h_8 = 2 rem (26pt at Shellmate's 13pt rem), centered beside a 30pt button.
    let single_line_height = (2. * rem).max(ACTION_HEIGHT);
    let viewport_height = single_line_height + line_height * (rows.clamp(1, 8) - 1) as f32;
    Layout {
        height: viewport_height + 2. * VERTICAL_PADDING,
        viewport_height,
        text_inset: ((single_line_height - line_height) / 2.).max(0.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_action_distinguishes_queued_text_from_local_commands_and_edits() {
        assert_eq!(action_label(true, true, "/help", false), "更新");
        assert_eq!(action_label(false, false, "检查", false), "发送");
        assert_eq!(action_label(false, true, "检查", false), "排队发送");
        assert_eq!(action_label(true, true, "补充", false), "更新");
        assert_eq!(action_label(false, true, "/help", false), "发送");
        assert_eq!(
            action_label(false, true, "/compact", false),
            "排队发送"
        );
        assert_eq!(action_label(false, true, "/help", true), "排队发送");
    }

    #[test]
    fn narrow_windows_keep_the_send_row_visible_with_attachments() {
        assert_eq!(row_limit(620., true), 3);
        assert_eq!(row_limit(620., false), 5);
        assert_eq!(row_limit(800., true), 5);
        assert_eq!(row_limit(800., false), 8);
    }

    #[test]
    fn one_line_matches_m1_action_padding_and_text_baseline() {
        let line_height = 16.; // round(1.25 rem) at the app's 13pt rem.
        let m1_input_height = 2. * 13.;
        let m1_row_height = ACTION_HEIGHT.max(m1_input_height);
        let m1_text_top = VERTICAL_PADDING
            + (m1_row_height - m1_input_height) / 2.
            + (m1_input_height - line_height) / 2.;
        for rows in [0, 1] {
            let geometry = layout(rows, 13., line_height);
            assert_eq!(geometry.viewport_height, 30.);
            assert_eq!(geometry.height, 38.); // Full rounded bounds; not a column through a corner.
            assert_eq!(VERTICAL_PADDING + geometry.text_inset, m1_text_top);
            assert_eq!(40. - geometry.height, 2.); // Previous hard-coded 32 + 4 + 4.
        }
    }

    #[test]
    fn grows_by_wrapped_lines_and_caps_at_eight_without_moving_the_first_baseline() {
        let one = layout(1, 13., 16.);
        for rows in [2, 4, 8, 9, 100] {
            let geometry = layout(rows, 13., 16.);
            assert_eq!(geometry.height, one.height + 16. * (rows.min(8) - 1) as f32);
            assert_eq!(geometry.text_inset, one.text_inset);
            assert_eq!(
                geometry.viewport_height + 2. * VERTICAL_PADDING,
                geometry.height
            );
        }
    }
}
