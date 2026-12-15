//! The same dialog shell and fields used by connection/settings dialogs.
use super::*;
use crate::dialogs::{self, DialogBody, Notice, Tone};
use gpui::{App, Render};

type Submit = Box<dyn Fn(String, &mut App) -> Result<(), String>>;
struct ResourceInput {
    input: Entity<InputState>,
    image: bool,
    error: Option<String>,
    submit: Submit,
    _subscription: Subscription,
}
impl MonitorPanel {
    pub(super) fn open_resource_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resources.page == ResourcePage::Networks {
            self.open_network_create(window, cx);
            return;
        }
        let Ok((generation, runtime)) = self.action_target() else {
            return;
        };
        let image = self.resources.page == ResourcePage::Images;
        let this = cx.entity().downgrade();
        let submit: Submit = Box::new(move |name, cx| {
            let action = if image {
                Action::Pull(name)
            } else {
                Action::CreateVolume(name)
            };
            action.command("docker").map_err(|_| {
                if image {
                    "请输入有效镜像地址，例如 nginx:alpine"
                } else {
                    "名称需以字母或数字开头，只能包含字母、数字、下划线、点和连字符"
                }
                .to_string()
            })?;
            this.update(cx, |this, cx| {
                this.start_resource_action(generation, &runtime, action, cx)
            })
            .map_err(|_| "监控页面已关闭".to_string())?
        });
        let body = cx.new(|cx| {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder(if image {
                    "nginx:alpine"
                } else {
                    "app-data"
                })
            });
            let subscription = cx.subscribe_in(
                &input,
                window,
                |this: &mut ResourceInput, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.submit(window, cx);
                    }
                },
            );
            ResourceInput {
                input,
                image,
                error: None,
                submit,
                _subscription: subscription,
            }
        });
        dialogs::open(
            window,
            cx,
            if image {
                "拉取镜像"
            } else {
                "创建数据卷"
            },
            460.,
            body,
        );
    }
}
impl DialogBody for ResourceInput {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.input.read(cx).value().trim().to_owned();
        match (self.submit)(name, cx) {
            Ok(()) => true,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                false
            }
        }
    }
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }
}
impl Render for ResourceInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = dialogs::palette(cx);
        dialogs::stack()
            .child(dialogs::field(
                if self.image {
                    "镜像地址"
                } else {
                    "数据卷名称"
                },
                &p,
                crate::ui::field_input(&self.input, crate::ui::Surface::Card, self.image),
            ))
            .child(dialogs::hint(
                if self.image {
                    "使用当前引擎的登录凭据。拉取会在后台继续，可切换到其他页面。"
                } else {
                    "在当前引擎创建使用默认驱动的数据卷。"
                },
                &p,
            ))
            .children(
                self.error
                    .as_ref()
                    .map(|error| dialogs::notice(Notice::Error, error.clone(), &p)),
            )
            .child(dialogs::actions(vec![
                dialogs::button("resource-input-cancel", "取消", Tone::Plain, true)
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                dialogs::button(
                    "resource-input-submit",
                    if self.image { "拉取" } else { "创建" },
                    Tone::Primary,
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
            ]))
    }
}
