//! Windows caption hitboxes retain native dragging, Snap Layouts and close interception.
use crate::theme::ActivePalette;
use gpui::assets::IconName;
use gpui::component::Icon;
use gpui::{prelude::*, *};
pub(super) fn render(window: &Window, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .absolute()
        .right(px(-12.))
        .top_0()
        .h(px(46.))
        .flex()
        .children(
            [
                (
                    "window-minimize",
                    WindowControlArea::Min,
                    IconName::WindowMinimize,
                ),
                (
                    "window-maximize",
                    WindowControlArea::Max,
                    if window.is_maximized() {
                        IconName::WindowRestore
                    } else {
                        IconName::WindowMaximize
                    },
                ),
                (
                    "window-close",
                    WindowControlArea::Close,
                    IconName::WindowClose,
                ),
            ]
            .into_iter()
            .map(|(id, area, icon)| {
                div()
                    .id(id)
                    .w(px(46.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(p.tx2)
                    .window_control_area(area)
                    .hover(|d| {
                        if area == WindowControlArea::Close {
                            d.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff))
                        } else {
                            d.bg(p.card3).text_color(p.tx)
                        }
                    })
                    .child(Icon::new(icon).size(px(14.)))
            }),
        )
}
