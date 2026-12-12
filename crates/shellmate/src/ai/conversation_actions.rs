//! Confirm destructive actions against the same live conversation the user saw.
use super::*;
use crate::dialogs::confirm::ConfirmDialog;
use conversation_runtime::Runtime;

struct Target {
    id: String,
    runtime: Option<Arc<Runtime>>,
    active: bool,
}

impl Target {
    fn new(id: String, runtime: Option<Arc<Runtime>>) -> Self {
        let active = runtime.as_ref().is_some_and(|r| r.active());
        Self {
            id,
            runtime,
            active,
        }
    }

    fn check(&self, cx: &App) -> Result<(), String> {
        let current = crate::workspace::hub::Hub::ai_services(cx).1.get(&self.id);
        match (&self.runtime, current) {
            (None, None) => Ok(()),
            (Some(old), Some(now)) if Arc::ptr_eq(old, &now) && (self.active || !now.active()) => {
                Ok(())
            }
            _ => Err("对话状态已变化，请返回列表重新确认".into()),
        }
    }

    fn impact(&self) -> String {
        if !self.active {
            return String::new();
        }
        let n = self.runtime.as_ref().unwrap().tasks.running().len();
        if n > 0 {
            format!("将停止当前回复及 {n} 个后台任务，并取消待审批的操作。")
        } else {
            "将停止此对话及关联任务，并取消待审批的操作。".into()
        }
    }
}

impl Drawer {
    pub(super) fn confirm_close(
        &self,
        runtime: Arc<Runtime>,
        title: &str,
        label: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = Target::new(runtime.id.clone(), Some(runtime));
        let ws = self.workspace.clone();
        let text = format!(
            "{label} · {title}\n\n{}未发送的草稿会丢失，已保存的历史记录会保留。",
            target.impact()
        );
        ConfirmDialog::open(
            if target.active {
                "停止并关闭对话？"
            } else {
                "关闭对话？"
            },
            text,
            if target.active {
                "停止并关闭"
            } else {
                "关闭对话"
            },
            true,
            move |w, cx| {
                target.check(cx)?;
                ws.update(cx, |ws, cx| ws.close_ai_conversation(&target.id, w, cx))
                    .map_err(|_| "窗口已关闭".to_string())
            },
            w,
            cx,
        );
    }

    pub(super) fn confirm_delete(&self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.history_rows.iter().find(|row| row.id == id) else {
            return;
        };
        let target = Target::new(
            row.id.clone(),
            crate::workspace::hub::Hub::ai_services(cx).1.get(id),
        );
        let drawer = cx.entity().downgrade();
        let text = format!(
            "{} · {}\n\n{}此对话的历史记录和关联输出将永久删除，无法撤销。",
            row.label,
            row.title,
            target.impact()
        );
        ConfirmDialog::open(
            "删除历史对话？",
            text,
            if target.active {
                "停止并删除"
            } else {
                "删除对话"
            },
            true,
            move |_, cx| {
                target.check(cx)?;
                drawer
                    .update(cx, |s, cx| {
                        if s.db
                            .borrow()
                            .ai_conversation(&target.id)
                            .map_err(|_| "无法读取历史记录，请重试")?
                            .is_none()
                        {
                            return Err("这条记录已不存在，请刷新列表".into());
                        }
                        s.delete(&target.id, cx)
                    })
                    .map_err(|_| "对话已关闭")?
            },
            w,
            cx,
        );
    }
}
