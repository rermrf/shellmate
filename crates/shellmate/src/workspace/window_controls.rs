//! Windows caption hitboxes retain native dragging, Snap Layouts and close interception.
use super::caption;
use crate::theme::ActivePalette;
use gpui::assets::IconName;
use gpui::component::{Icon, tooltip::Tooltip};
use gpui::{prelude::*, *};

const ICON_SIZE: f32 = 16.;

pub(super) fn render(window: &Window, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    let fullscreen = window.is_fullscreen();
    let restore = window.is_maximized() || fullscreen;
    div()
        .flex_none()
        .flex()
        .items_center()
        .h_full()
        .child(
            crate::ui::window_drag_area(div().id("windows-caption-gap"))
                .w(px(caption::SEPARATOR))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(1.)).h(px(18.)).rounded_full().bg(p.line)),
        )
        .child(
            div()
                .id("windows-caption-controls")
                .flex_none()
                .w(px(caption::CONTROLS))
                .h(px(caption::HEIGHT))
                .flex()
                .children(
                    [
                        (
                            "window-minimize",
                            "最小化",
                            WindowControlArea::Min,
                            IconName::WindowMinimize,
                        ),
                        (
                            "window-maximize",
                            if fullscreen {
                                "退出全屏  F11"
                            } else if restore {
                                "还原"
                            } else {
                                "最大化"
                            },
                            WindowControlArea::Max,
                            if restore {
                                IconName::WindowRestore
                            } else {
                                IconName::WindowMaximize
                            },
                        ),
                        (
                            "window-close",
                            "关闭窗口",
                            WindowControlArea::Close,
                            IconName::WindowClose,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, tip, area, icon)| {
                        div()
                            .id(id)
                            .flex_none()
                            .w(px(caption::CONTROL))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(if window.is_window_active() {
                                p.tx
                            } else {
                                p.tx3
                            })
                            // GPUI skips non-client hit testing in full screen. Use the
                            // same app actions then, including the normal close guard.
                            .when(!fullscreen, |d| d.window_control_area(area))
                            .when(fullscreen, |d| {
                                d.cursor_pointer().on_click(move |_, w, cx| match area {
                                    WindowControlArea::Min => w.minimize_window(),
                                    WindowControlArea::Max => w.toggle_fullscreen(),
                                    WindowControlArea::Close => {
                                        w.dispatch_action(Box::new(crate::menus::CloseWindow), cx)
                                    }
                                    _ => {}
                                })
                            })
                            .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                            .hover(|d| {
                                if area == WindowControlArea::Close {
                                    d.bg(rgb(0xc42b1c)).text_color(rgb(0xffffff))
                                } else {
                                    d.bg(p.card3).text_color(p.tx)
                                }
                            })
                            .child(Icon::new(icon).size(px(ICON_SIZE)))
                    }),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{ICON_SIZE, IconName};
    use crate::assets::AppAssets;
    use gpui::{AssetSource, DevicePixels, SvgRenderer, SvgSize, size};

    #[test]
    fn caption_icons_have_visible_strokes_at_desktop_scales() {
        let renderer = SvgRenderer::new(std::sync::Arc::new(AppAssets));
        for icon in [
            IconName::WindowMinimize,
            IconName::WindowMaximize,
            IconName::WindowRestore,
            IconName::WindowClose,
        ] {
            let path = icon.path();
            let data = AppAssets
                .load(&path)
                .unwrap()
                .expect("missing caption icon");
            // Check the raw source before AppAssets adjusts stroke widths.
            // A developer checkout could otherwise mask an on-disk lookup.
            #[cfg(windows)]
            assert!(
                matches!(
                    gpui::assets::Assets.load(&path),
                    Ok(Some(std::borrow::Cow::Borrowed(_)))
                ),
                "{path} loaded from disk"
            );
            let svg = renderer.parse_svg(&data).unwrap();
            for scale in [1., 1.25, 1.5, 2.] {
                let edge = DevicePixels((ICON_SIZE * scale) as i32);
                let image = renderer
                    .render_parsed(&svg, SvgSize::ExactSize(size(edge, edge)))
                    .unwrap();
                let ink = image
                    .as_bytes(0)
                    .unwrap()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|pixel| pixel[3] >= 64)
                    .count();
                assert!(ink >= 6, "{path} is blank at {scale}x");
            }
        }
    }
}
