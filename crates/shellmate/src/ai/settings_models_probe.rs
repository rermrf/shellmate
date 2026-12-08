//! Opt-in native interaction check, available only in isolated debug fixtures.
use super::*;
use std::time::Duration;

impl AiSettings {
    pub(super) fn probe_models(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = std::env::var_os("SHELLMATE_MODELS_PROBE") else {
            return;
        };
        if !self.fixture {
            return;
        }
        let handle = w.window_handle();
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<(), String> = async {
                cx.background_executor().timer(Duration::from_millis(800)).await;
                this.update_in(cx, |s, w, cx| {
                    let list = s.models.list.as_ref().ok_or("model picker not created")?;
                    list.update(cx, |s, cx| { s.set_query("gpt-4.1", w, cx); s.focus(w, cx); });
                    Ok::<_, &str>(())
                }).map_err(|e| e.to_string())?.map_err(str::to_owned)?;
                cx.background_executor().timer(Duration::from_millis(200)).await;
                this.update_in(cx, |s, _, cx| {
                    let list = s.models.list.as_ref().unwrap().read(cx);
                    if list.delegate().filtered.len() != 2 { return Err("model search failed"); }
                    Ok(())
                }).map_err(|e| e.to_string())?.map_err(str::to_owned)?;
                handle.update(cx, |_, w, cx| { w.dispatch_keystroke(Keystroke::parse("down").unwrap(), cx); }).map_err(|e| e.to_string())?;
                cx.background_executor().timer(Duration::from_millis(150)).await;
                handle.update(cx, |_, w, cx| { w.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx); }).map_err(|e| e.to_string())?;
                cx.background_executor().timer(Duration::from_millis(200)).await;
                this.update_in(cx, |s, _, cx| {
                    if s.model.read(cx).value().as_ref() != "gpt-4.1-mini" || s.models.open { return Err("keyboard selection did not fill and close picker"); }
                    if s.db.borrow().ai_settings().unwrap().model == "gpt-4.1-mini" { return Err("selection must not save the draft"); }
                    s.models.open = true;
                    cx.notify();
                    Ok(())
                }).map_err(|e| e.to_string())?.map_err(str::to_owned)?;
                cx.background_executor().timer(Duration::from_millis(250)).await;
                handle.update(cx, |_, w, cx| { w.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx); }).map_err(|e| e.to_string())?;
                cx.background_executor().timer(Duration::from_millis(150)).await;
                this.update_in(cx, |s, _, _| {
                    if s.models.open { Err("Escape did not close picker") } else { Ok(()) }
                }).map_err(|_| "Escape closed the enclosing settings dialog".to_owned())?.map_err(str::to_owned)?;
                Ok(())
            }.await;
            let report = match result {
                Ok(()) => serde_json::json!({"ok":true,"checks":["search","keyboard navigation","selection fills draft","no implicit save","Escape closes only picker"]}),
                Err(error) => serde_json::json!({"ok":false,"error":error}),
            };
            let _ = std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap());
        }).detach();
    }
}
