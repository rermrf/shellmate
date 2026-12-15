use super::*;
use crate::dialogs::{self, DialogBody, Tone};
use crate::persistent::{Operation, PersistentTerminal};
use crate::workspace::Route;
use gpui::component::input::InputState;
use gpui::{App, IntoElement, Render, WeakEntity, prelude::*};

struct Rename {
    ws: WeakEntity<Workspace>,
    entry: PersistentTerminal,
    input: Entity<InputState>,
    error: Option<String>,
}

impl DialogBody for Rename {
    fn focus(&self, w: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |i, cx| {
            i.focus(w, cx);
            i.select_all(w, cx);
        });
    }
    fn cancel(&mut self, _: &mut Window, _: &mut Context<Self>) {}
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.input.read(cx).value();
        let result = self
            .ws
            .update(cx, |ws, cx| {
                let updated = self.entry.rename(&mut ws.hub.store.borrow_mut(), &name)?;
                ws.project(Route::All, cx, |ws, cx| {
                    for tab in &mut ws.sessions {
                        if let SessionKind::Ssh(ssh) = &mut tab.kind
                            && ssh.persistent.as_ref().is_some_and(|p| p.id == updated.id)
                        {
                            tab.title = format!("{} · {}", ssh.host.name, updated.label()).into();
                            ssh.persistent = Some(updated.clone());
                        }
                    }
                    cx.notify();
                });
                ws.hub.saver.borrow_mut().mark();
                Ok::<_, String>(())
            })
            .unwrap_or_else(|_| Err("窗口已关闭".into()));
        self.error = result.err();
        cx.notify();
        self.error.is_none()
    }
}
impl Render for Rename {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = dialogs::palette(cx);
        dialogs::stack()
            .child(dialogs::hint(
                format!("{} · {}", self.entry.destination(), self.entry.last_seen()),
                &p,
            ))
            .child(crate::ui::field_input(&self.input, crate::ui::Surface::Card, false))
            .child(dialogs::hint(
                "仅在本机显示，最多 32 个字符。留空恢复默认名称。",
                &p,
            ))
            .children(
                self.error
                    .clone()
                    .map(|e| dialogs::notice(dialogs::Notice::Error, e, &p)),
            )
            .child(dialogs::actions(vec![
                dialogs::button("cancel-name", "取消", Tone::Plain, true)
                    .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                dialogs::button("save-name", "保存名称", Tone::Primary, true)
                    .on_click(cx.listener(|s, _, w, cx| s.submit(w, cx))),
            ]))
    }
}

impl Workspace {
    pub(in crate::workspace) fn name_persistent(
        &self,
        _: &HostId,
        entry: &PersistentTerminal,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ws = cx.entity().downgrade();
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .default_value(entry.name.clone())
                .placeholder(format!("持久终端 {}", entry.number))
        });
        let body = cx.new(|_| Rename {
            ws,
            entry: entry.clone(),
            input,
            error: None,
        });
        dialogs::open(w, cx, "重命名持久终端", 440., body);
    }

    fn persistent_tab_status(&self, entry: &PersistentTerminal, cx: &App) -> Option<bool> {
        let status = |ws: &Workspace| {
            ws.sessions
                .iter()
                .filter_map(Session::ssh)
                .find(|s| s.persistent.as_ref().is_some_and(|p| p.id == entry.id))
                .map(|s| {
                    s.status == SshStatus::Connected
                        && s.persistent_state == PersistentState::Normal
                })
        };
        status(self).or_else(|| {
            self.peers(Route::All, cx)
                .into_iter()
                .find_map(|peer| status(peer.workspace.upgrade()?.read(cx)))
        })
    }

    pub(in crate::workspace) fn forget_persistent(
        &self,
        _: &HostId,
        entry: &PersistentTerminal,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.persistent_tab_status(entry, cx).is_some() {
            w.push_notification(Notification::info("请先关闭对应标签，再移除本地记录"), cx);
            return;
        }
        let ws = cx.entity().downgrade();
        let entry = entry.clone();
        dialogs::confirm::ConfirmDialog::open(
            "移除本地记录？",
            format!(
                "{} · {}\n\n此操作不会结束远端程序。移除后将无法从主机菜单接回该终端。",
                entry.label(),
                entry.destination()
            ),
            "仅移除记录",
            true,
            move |_, cx| {
                ws.update(cx, |ws, cx| {
                    if ws.persistent_tab_status(&entry, cx).is_some() {
                        return Err("该终端已在窗口中打开".into());
                    }
                    entry.forget(&mut ws.hub.store.borrow_mut())?;
                    cx.notify();
                    Ok(())
                })
                .map_err(|_| "窗口已关闭")?
            },
            w,
            cx,
        );
    }

    pub(in crate::workspace) fn check_persistent(
        &mut self,
        id: &HostId,
        entry: &PersistentTerminal,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = entry.label();
        if self.persistent_tab_status(entry, cx) == Some(true) {
            w.push_notification(Notification::success(format!("{label} · 当前已连接")), cx);
            return;
        }
        let Some((host, chain)) = self.resolve_for_connect(id, w, cx) else {
            return;
        };
        if !entry.matches(&host, &connect::default_user()) {
            w.push_notification(
                Notification::warning("主机或登录账户已改变，无法检查原会话"),
                cx,
            );
            return;
        }
        let key = self.pool_key(&chain);
        let connection = self
            .hub
            .groups
            .borrow()
            .iter()
            .filter(|g| g.key == key)
            .find_map(|g| g.live_connection());
        let (Some(connection), Some(runtime)) = (connection, runtime::get(cx)) else {
            w.push_notification(
                Notification::info(format!("{label} · 状态未知，请先连接该主机后检查")),
                cx,
            );
            return;
        };
        w.push_notification(Notification::info(format!("正在检查 {label}…")), cx);
        let command = entry.command(Operation::Check);
        let job = runtime.spawn(async move {
            let options = shellmate_ssh::ExecOptions {
                timeout: Duration::from_secs(10),
                max_output: 4096,
            };
            connection.exec_with(&command, options).await
        });
        cx.spawn_in(w, async move |_, cx| {
            let result = job.await;
            let notice = match result {
                Ok(Ok(out)) if out.status.success() => {
                    Notification::success(format!("{label} · 远端会话存在"))
                }
                Ok(Ok(out)) if out.status.code() == Some(crate::persistent::GONE) => {
                    Notification::info(format!("{label} · 远端已结束，可移除本地记录"))
                }
                _ => Notification::warning(format!("{label} · 检查失败，状态未知，已保留记录")),
            };
            _ = cx.update(|w, cx| w.push_notification(notice, cx));
        })
        .detach();
    }
}
