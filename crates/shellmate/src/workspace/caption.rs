//! Width budget for the Windows title bar. All sizes are logical GPUI pixels.
use crate::tabs::{OVERFLOW_GAP, PLUS_WIDTH, TAB_GAP, TAB_MIN};

pub(crate) const HEIGHT: f32 = 52.;
pub(super) const CONTROL: f32 = 46.;
pub(super) const CONTROLS: f32 = 3. * CONTROL;
pub(super) const SEPARATOR: f32 = 26.;
pub(super) const DRAG: f32 = 24.;
pub(super) const PADDING: f32 = 3.;
pub(super) const GAP: f32 = 2.;
const ICON: f32 = 32.;
pub(super) const COMPACT_COUNT_BELOW: f32 = 820.;

/// In display order: update (if present), broadcast, AI, snippets, appearance.
#[derive(Debug)]
pub(super) struct Bar {
    pub tabs: f32,
    pub tools: f32,
    pub widths: [f32; 5],
    pub labels: [bool; 5],
}

impl Bar {
    /// Reserve the caption first. Keep two tabs where possible, then spend remaining
    /// space on text. Compact buttons keep the same action, tooltip and status.
    pub fn layout(width: f32, count: usize, overflow: f32, measured: [f32; 4]) -> Self {
        let room = (width.floor() - CONTROLS - SEPARATOR - DRAG).max(0.);
        let minimum = PLUS_WIDTH
            + count.min(2) as f32 * (TAB_MIN + TAB_GAP)
            + if count > 2 {
                overflow + OVERFLOW_GAP
            } else {
                0.
            };
        let mut widths = [ICON; 5];
        let mut labels = [false; 5];
        if measured[0] == 0. {
            widths[0] = 0.;
        }
        let gaps = if widths[0] == 0. { 3. } else { 4. };
        let mut tools = widths.iter().sum::<f32>() + 2. * PADDING + GAP * gaps;
        for index in [2, 1, 3, 0] {
            let full = measured[index].ceil();
            let extra = full - ICON;
            if extra > 0. && tools + extra + minimum <= room {
                labels[index] = true;
                widths[index] = full;
                tools += extra;
            }
        }
        Self {
            tabs: (room - tools).max(0.),
            tools,
            widths,
            labels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs;

    #[test]
    fn tools_and_tabs_never_enter_caption_even_during_sidebar_animation() {
        for width in [980., 1024., 1100., 1280., 1440., 1920.] {
            for sidebar in [76., 180.25, 283.75, 284.] {
                for count in [0, 1, 2, 3, 9, 100] {
                    for update in [0., 125., 600.] {
                        for ai in [56., 104., 156.] {
                            let room = width - sidebar;
                            let bar = Bar::layout(room, count, 92., [update, 65., ai, 98.]);
                            let layout = tabs::layout(
                                count,
                                bar.tabs,
                                92.,
                                Some(count.saturating_sub(1)),
                                None,
                                220.,
                                Some(180.),
                            );
                            let used = layout.strip_width()
                                + PLUS_WIDTH
                                + if count > 0 { TAB_GAP } else { 0. }
                                + if layout.overflow {
                                    92. + OVERFLOW_GAP
                                } else {
                                    0.
                                };
                            assert!(used <= bar.tabs + 0.01, "{bar:?} {layout:?}");
                            assert!(count == 0 || layout.width >= TAB_MIN);
                            assert!(bar.tabs + bar.tools + DRAG + SEPARATOR + CONTROLS <= room);
                            assert!(bar.widths[1..].iter().all(|w| *w >= ICON));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn narrow_windows_keep_ai_and_wide_windows_restore_labels() {
        let widths = [128., 64., 56., 96.];
        let small = Bar::layout(696., 9, 38., [0., 64., 56., 96.]);
        assert!(small.labels[2]);
        assert!(!small.labels[0] && !small.labels[3]);
        let busy = Bar::layout(696., 9, 38., [128., 64., 112., 96.]);
        assert_eq!(busy.labels, [false; 5]);
        let layout = tabs::layout(9, busy.tabs, 38., Some(8), None, 220., None);
        assert_eq!(layout.visible, [0, 8]);
        assert!(layout.width >= TAB_MIN);
        assert_eq!(
            Bar::layout(1250., 9, 76., widths).labels,
            [true, true, true, true, false]
        );
    }
}
