//! Model discovery uses the current draft, independently of saving or testing it.
#[cfg(debug_assertions)]
#[path = "settings_models_probe.rs"]
mod probe;
use super::*;
use gpui::component::{
    IconName, IndexPath, Sizable,
    button::{Button, ButtonVariants},
    list::{List, ListDelegate, ListItem, ListState},
    popover::Popover,
};
use shellmate_ai::{ApiKey, Provider, models::Model};

#[derive(Default)]
struct Request {
    generation: u64,
    pending: bool,
    abort: Option<tokio::task::AbortHandle>,
}
impl Request {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = false;
        if let Some(abort) = self.abort.take() {
            abort.abort();
        }
    }
    fn accepts(&self, generation: u64) -> bool {
        self.pending && self.generation == generation
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        self.reset();
    }
}
#[derive(Default)]
pub(super) struct Fields {
    request: Request,
    list: Option<Entity<ListState<ModelList>>>,
    open: bool,
    message: Option<String>,
}
impl Fields {
    pub(super) fn invalidate(&mut self) {
        self.request.reset();
        self.list = None;
        self.open = false;
        self.message = None;
    }
}

impl AiSettings {
    #[cfg(debug_assertions)]
    pub(crate) fn fixture_models(&mut self, scene: &str, w: &mut Window, cx: &mut Context<Self>) {
        match scene {
            "set-ai-models-loading" => self.models.request.pending = true,
            "set-ai-models-error" => {
                self.models.message = Some(shellmate_ai::models::Error::Unsupported.to_string())
            }
            _ => self.show_models(fixture_models(), w, cx),
        }
        if scene == "set-ai-models" {
            self.probe_models(w, cx);
        }
        cx.notify();
    }

    fn fetch_models(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.models.request.pending {
            return;
        }
        self.models.invalidate();
        let provider = self.values(cx).provider;
        if let Err(e) = shellmate_ai::models::endpoint(&provider) {
            self.models.message = Some(e.to_string());
            cx.notify();
            return;
        }
        if self.fixture {
            self.show_models(fixture_models(), w, cx);
            return;
        }
        self.models.request.pending = true;
        let generation = self.models.request.generation;
        let key = ApiKey::new(self.key.read(cx).expose());
        if !key.is_empty() {
            self.request_models(generation, provider, key, w, cx);
        } else {
            self.load_models_key(generation, provider, w, cx);
        }
        cx.notify();
    }
    fn load_models_key(
        &mut self,
        generation: u64,
        provider: Provider,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let credentials = self.credentials.clone();
        let account = self.values(cx).key_account();
        let task = cx
            .background_executor()
            .spawn(async move { discovery_key(credentials.as_ref(), &account) });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |s, w, cx| {
                if !s.models.request.accepts(generation) {
                    return;
                }
                match result {
                    Ok(Some(key)) => s.request_models(generation, provider, key, w, cx),
                    Ok(None) => {
                        let this = cx.weak_entity();
                        crate::security::ensure_unlocked(
                            s.credentials.clone(),
                            "读取模型列表使用的 API Key",
                            w,
                            cx,
                            move |ok, w, cx| {
                                this.update(cx, |s, cx| {
                                    if !s.models.request.accepts(generation) {
                                        return;
                                    }
                                    if ok {
                                        s.load_models_key(generation, provider, w, cx);
                                    } else {
                                        s.models.invalidate();
                                        cx.notify();
                                    }
                                })
                                .ok();
                            },
                        );
                    }
                    Err(message) => s.models_failure(generation, message.into(), cx),
                }
            })
            .ok();
        })
        .detach();
    }
    fn request_models(
        &mut self,
        generation: u64,
        provider: Provider,
        key: ApiKey,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = crate::runtime::get(cx) else {
            self.models_failure(generation, "网络服务尚未就绪，请重试".into(), cx);
            return;
        };
        let join = runtime.spawn(async move { shellmate_ai::models::fetch(&provider, &key).await });
        self.models.request.abort = Some(join.abort_handle());
        cx.spawn_in(w, async move |this, cx| {
            let result = join.await;
            this.update_in(cx, |s, w, cx| {
                if !s.models.request.accepts(generation) {
                    return;
                }
                s.models.request.abort = None;
                match result {
                    Ok(Ok(models)) => {
                        s.models.request.pending = false;
                        s.show_models(models, w, cx);
                    }
                    Ok(Err(error)) => s.models_failure(generation, error.to_string(), cx),
                    Err(_) => s.models_failure(generation, "获取已停止，请重试".into(), cx),
                }
            })
            .ok();
        })
        .detach();
    }
    fn models_failure(&mut self, generation: u64, message: String, cx: &mut Context<Self>) {
        if !self.models.request.accepts(generation) {
            return;
        }
        self.models.request.pending = false;
        self.models.request.abort = None;
        self.models.message = Some(message);
        cx.notify();
    }
    fn show_models(&mut self, models: Vec<Model>, w: &mut Window, cx: &mut Context<Self>) {
        if models.is_empty() {
            self.models.message = Some("服务返回的模型列表为空，可继续手动填写模型".into());
        } else {
            let selected = self.model.read(cx).value().to_string();
            let owner = cx.weak_entity();
            let list = cx.new(|cx| {
                ListState::new(
                    ModelList::new(models, selected, owner, self.models.request.generation),
                    w,
                    cx,
                )
                .searchable(true)
            });
            list.update(cx, |s, cx| {
                let index = s
                    .delegate()
                    .filtered
                    .iter()
                    .position(|i| s.delegate().models[*i].id == s.delegate().current)
                    .unwrap_or(0);
                s.set_selected_index(Some(IndexPath::new(index)), w, cx);
            });
            self.models.list = Some(list);
            self.models.open = true;
        }
        cx.notify();
    }
    pub(super) fn model_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut controls = div().flex().flex_none().items_center().gap(px(6.));
        if let Some(list) = &self.models.list {
            let count = list.read(cx).delegate().models.len();
            let list = list.clone();
            let focus = list.focus_handle(cx);
            let this = cx.weak_entity();
            let select = Popover::new("ai-model-picker")
                .anchor(Anchor::TopRight)
                .open(self.models.open)
                .on_open_change(move |open, w, cx| {
                    this.update(cx, |s, cx| {
                        s.models.open = *open;
                        if *open && let Some(list) = &s.models.list {
                            let current = s.model.read(cx).value().to_string();
                            list.update(cx, |s, cx| {
                                s.delegate_mut().current = current;
                                s.set_query("", w, cx);
                                cx.notify();
                            });
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .track_focus(&focus)
                .rounded(px(14.))
                .p(px(6.))
                .bg(p.card)
                .trigger(
                    Button::new("ai-model-choose")
                        .ghost()
                        .small()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(11.))
                        .bg(p.card2)
                        .label(format!("选择模型 · {count}")),
                )
                .content(move |_, _, cx| {
                    div()
                        .w(px(340.))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(
                            div()
                                .px(px(8.))
                                .py(px(4.))
                                .text_size(px(11.))
                                .text_color(cx.palette().tx3)
                                .child("选择模型"),
                        )
                        .child(
                            List::new(&list)
                                .search_placeholder("搜索模型名称或 ID")
                                .max_h(px(260.))
                                .scroll_bounce(false),
                        )
                });
            controls = controls.child(select);
        }
        if self.models.request.pending {
            controls = controls
                .child(div().text_size(px(12.)).text_color(p.tx3).child("获取中…"))
                .child(
                    crate::dialogs::button(
                        "ai-model-cancel",
                        "取消",
                        crate::dialogs::Tone::Plain,
                        true,
                    )
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.models.invalidate();
                        cx.notify();
                    })),
                );
        } else {
            controls = controls.child(
                crate::dialogs::button(
                    "ai-model-fetch",
                    if self.models.list.is_some() {
                        "刷新"
                    } else {
                        "获取模型"
                    },
                    crate::dialogs::Tone::Plain,
                    !self.busy,
                )
                .on_click(cx.listener(|s, _, w, cx| s.fetch_models(w, cx))),
            );
        }
        div()
            .py(px(12.))
            .child(crate::dialogs::field(
                "模型",
                &p,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(field_input(
                        &self.model,
                        Surface::Card,
                        true,
                    )))
                    .child(controls),
            ))
            .children(self.models.message.clone().map(|message| {
                div()
                    .mt(px(6.))
                    .text_size(px(12.))
                    .text_color(p.warn)
                    .child(message)
            }))
    }
}

// None means that the saved key exists but needs an explicit vault unlock.
// Missing credentials are allowed: local compatible servers can be unauthenticated.
fn discovery_key(store: &dyn SecretStore, account: &str) -> Result<Option<ApiKey>, &'static str> {
    let exists = store
        .keys()
        .map_err(|_| "无法读取已保存的 API Key，请检查凭据设置或直接填写 Key")?
        .iter()
        .any(|k| k.account() == account);
    if !exists {
        return Ok(Some(ApiKey::new("")));
    }
    if store.is_locked() {
        return Ok(None);
    }
    let key = store
        .get(&SecretKey::Account(account.into()))
        .map_err(|_| "无法读取已保存的 API Key，请检查凭据设置或直接填写 Key")?
        .ok_or("已保存的 API Key 已变更，请重新获取")?;
    Ok(Some(ApiKey::new(key.expose())))
}

struct ModelList {
    models: Vec<Model>,
    filtered: Vec<usize>,
    selected: Option<IndexPath>,
    current: String,
    owner: WeakEntity<AiSettings>,
    generation: u64,
}
impl ModelList {
    fn new(
        models: Vec<Model>,
        current: String,
        owner: WeakEntity<AiSettings>,
        generation: u64,
    ) -> Self {
        Self {
            filtered: (0..models.len()).collect(),
            models,
            selected: None,
            current,
            owner,
            generation,
        }
    }
}
impl ListDelegate for ModelList {
    type Item = ListItem;
    fn items_count(&self, _: usize, _: &App) -> usize {
        self.filtered.len()
    }
    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        let query = query.trim().to_lowercase();
        self.filtered = self
            .models
            .iter()
            .enumerate()
            .filter(|(_, m)| model_matches(m, &query))
            .map(|(i, _)| i)
            .collect();
        self.selected = None;
        Task::ready(())
    }
    fn set_selected_index(
        &mut self,
        ix: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }
    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let model = &self.models[*self.filtered.get(ix.row)?];
        let p = cx.palette();
        Some(
            ListItem::new(ix.row)
                .rounded(px(9.))
                .h(px(48.))
                .px(px(8.))
                .confirmed(model.id == self.current)
                .check_icon(IconName::Check)
                .accessibility_label(model.id.clone())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(p.tx)
                                .child(model.name.clone().unwrap_or_else(|| model.id.clone())),
                        )
                        .children(model.name.as_ref().map(|_| {
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(p.tx3)
                                .child(model.id.clone())
                        })),
                ),
        )
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        div()
            .p(px(16.))
            .text_size(px(12.))
            .text_color(cx.palette().tx3)
            .child("没有匹配的模型，可关闭列表后手动填写")
    }
    fn confirm(&mut self, _: bool, w: &mut Window, cx: &mut Context<ListState<Self>>) {
        let Some(model) = self
            .selected
            .and_then(|ix| self.filtered.get(ix.row))
            .map(|i| self.models[*i].id.clone())
        else {
            return;
        };
        self.owner
            .update(cx, |s, cx| {
                if s.models.request.generation != self.generation || s.models.list.is_none() {
                    return;
                }
                s.model.update(cx, |i, cx| i.set_value(model, w, cx));
                s.models.open = false;
                s.reload_model_limits(w, cx);
                s.model.focus_handle(cx).focus(w, cx);
                cx.notify();
            })
            .ok();
    }
    fn cancel(&mut self, w: &mut Window, cx: &mut Context<ListState<Self>>) {
        // The list's Cancel action normally propagates; Escape here closes
        // only this picker, leaving the enclosing settings dialog open.
        cx.stop_propagation();
        self.owner
            .update(cx, |s, cx| {
                if s.models.request.generation != self.generation {
                    return;
                }
                s.models.open = false;
                s.model.focus_handle(cx).focus(w, cx);
                cx.notify();
            })
            .ok();
    }
}
fn model_matches(model: &Model, query: &str) -> bool {
    model.id.to_lowercase().contains(query)
        || model
            .name
            .as_ref()
            .is_some_and(|n| n.to_lowercase().contains(query))
}
fn fixture_models() -> Vec<Model> {
    [
        "deepseek-chat",
        "deepseek-reasoner",
        "gpt-4.1",
        "gpt-4.1-mini",
        "gpt-4o",
        "gpt-4o-mini",
        "qwen3-coder",
        "qwen3-32b",
    ]
    .into_iter()
    .map(|id| Model {
        id: id.into(),
        name: None,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::{Model, Request, SecretKey, SecretStore, discovery_key, model_matches};
    #[test]
    fn cancelled_or_replaced_requests_cannot_write_results() {
        let mut request = Request {
            generation: 0,
            pending: true,
            abort: None,
        };
        let old = request.generation;
        assert!(request.accepts(old));
        request.reset();
        assert!(!request.accepts(old));
        request.pending = true;
        assert!(!request.accepts(old));
        assert!(request.accepts(request.generation));
        request.pending = false;
        assert!(!request.accepts(request.generation));
    }
    #[test]
    fn discovery_reads_only_the_selected_protocol_key_and_allows_no_key() {
        let store = shellmate_store::MemoryStore::new();
        let account = "ai:openai:api_key";
        store
            .set(
                &SecretKey::Account("ai:anthropic:api_key".into()),
                &shellmate_core::Secret::new("other-key"),
            )
            .unwrap();
        assert!(discovery_key(&store, account).unwrap().unwrap().is_empty());
        store
            .set(
                &SecretKey::Account(account.into()),
                &shellmate_core::Secret::new("fixture-key"),
            )
            .unwrap();
        assert_eq!(
            discovery_key(&store, account).unwrap().unwrap().expose(),
            "fixture-key"
        );
        assert_eq!(
            store
                .get(&SecretKey::Account(account.into()))
                .unwrap()
                .unwrap()
                .expose(),
            "fixture-key"
        );
    }
    struct LockedStore;
    impl SecretStore for LockedStore {
        fn keys(&self) -> Result<Vec<SecretKey>, shellmate_store::SecretError> {
            Ok(vec![SecretKey::Account("ai:openai:api_key".into())])
        }
        fn is_locked(&self) -> bool {
            true
        }
        fn get(
            &self,
            _: &SecretKey,
        ) -> Result<Option<shellmate_core::Secret>, shellmate_store::SecretError> {
            panic!("locked secrets must not be read")
        }
        fn set(
            &self,
            _: &SecretKey,
            _: &shellmate_core::Secret,
        ) -> Result<(), shellmate_store::SecretError> {
            unreachable!()
        }
        fn delete(&self, _: &SecretKey) -> Result<(), shellmate_store::SecretError> {
            unreachable!()
        }
    }
    #[test]
    fn only_an_existing_locked_key_requires_unlock() {
        assert!(
            discovery_key(&LockedStore, "ai:openai:api_key")
                .unwrap()
                .is_none()
        );
        assert!(
            discovery_key(&LockedStore, "ai:anthropic:api_key")
                .unwrap()
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn search_matches_id_and_display_name() {
        let m = Model {
            id: "claude-example-20261208".into(),
            name: Some("Claude Example".into()),
        };
        assert!(model_matches(&m, "20261208"));
        assert!(model_matches(&m, "claude example"));
        assert!(!model_matches(&m, "gpt"));
    }
}
