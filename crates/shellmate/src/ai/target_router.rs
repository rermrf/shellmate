use super::{
    exec::AppExecutor,
    host::{Executor, Host, Ui},
    session_catalog::{Catalog, Endpoint},
    tasks::Tasks,
};
use shellmate_ai::{
    PermissionMode,
    agent::{LocalResult, ToolCall},
    session_tools::{Destination, Request},
};
use shellmate_store::SharedStore;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
};
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Scope {
    pub default: Option<String>,
    #[serde(default)]
    pub previous_default: Option<String>,
    #[serde(default)]
    pub resources: BTreeMap<String, super::terminal_resource::Resource>,
    #[serde(default)]
    pub recovery_notes: Vec<String>,
    #[serde(default)]
    pub rebindings: BTreeMap<String, String>,
    /// Previously referenced terminals and per-run directory snapshots, not an allowlist.
    pub targets: BTreeMap<String, Destination>,
}
#[derive(Clone)]
pub struct Router {
    pub catalog: Catalog,
    pub scope: Arc<Mutex<Scope>>,
    pub db: SharedStore,
    pub root: PathBuf,
    pub ui: async_channel::Sender<Ui>,
}
impl Router {
    /// Reassociate only the same persisted tab and connection destination. Never
    /// make a historical tool call valid again, or select a similarly named tab.
    pub fn reconcile(&self) -> bool {
        let entries = self.catalog.list();
        let mut scope = self.scope.lock().unwrap();
        let mut changed = false;
        for old in scope.targets.keys().cloned().collect::<Vec<_>>() {
            if let Some(e)=entries.iter().find(|e|e.target.session_id==old && e.connected) {
                if let Some(resource)=&e.binding.resource && scope.resources.get(&old)!=Some(resource) {
                    scope.resources.insert(old,resource.clone());changed=true;
                }
                continue;
            }
            let Some(resource)=scope.resources.get(&old) else {continue};
            let mut matching=entries.iter().filter(|e|e.connected && e.binding.resource.as_ref()==Some(resource));
            let Some(e)=matching.next() else {continue};
            if matching.next().is_some(){continue;}
            let new=e.target.session_id.clone();
            let previous=scope.targets.remove(&old).unwrap();
            scope.recovery_notes.push(format!("{} 的连接已恢复，旧进程、临时环境和画面均需重新确认。上次目录：{}；当前目录：{}。目录不一致时先确认任务所需路径。",e.target.label,previous.cwd.as_deref().unwrap_or("未知"),e.target.cwd.as_deref().unwrap_or("未知")));
            if scope.recovery_notes.len()>16{scope.recovery_notes.remove(0);}
            scope.targets.insert(new.clone(),e.target.clone());
            let resource=scope.resources.remove(&old).unwrap();
            scope.resources.insert(new.clone(),resource);
            for reference in scope.rebindings.values_mut(){if *reference==old{*reference=new.clone();}}
            scope.rebindings.insert(old.clone(),new.clone());
            if scope.default.as_ref()==Some(&old){scope.default=Some(new.clone());}
            if scope.previous_default.as_ref()==Some(&old){scope.previous_default=Some(new);}
            changed=true;
        }
        if scope.default.as_ref().is_some_and(|id|!entries.iter().any(|e|e.connected && &e.target.session_id==id)) {
            scope.previous_default=scope.default.take();changed=true;
        }
        if scope.default.is_none() && scope.previous_default.as_ref().is_some_and(|id|entries.iter().any(|e|e.connected && &e.target.session_id==id)) {
            scope.default=scope.previous_default.take();changed=true;
        }
        changed
    }
    pub fn target_status(&self,id:&str)->&'static str {
        let entries=self.catalog.list();
        if let Some(e)=entries.iter().find(|e|e.target.session_id==id){return if e.connected {"可用"}else{"未连接"};}
        let scope=self.scope.lock().unwrap();
        if let Some(resource)=scope.resources.get(id) && let Some(e)=entries.iter().find(|e|e.binding.resource.as_ref().is_some_and(|r|r.id==resource.id)) {
            return if e.binding.resource.as_ref()==Some(resource){"未连接"}else{"连接配置已变化"};
        }
        "已关闭"
    }
    pub fn resumed_scope(&self, saved: &Scope) -> Self {
        let mut scope=saved.clone();
        let parent=self.scope.lock().unwrap();
        for (old,new) in &parent.rebindings {
            if scope.targets.remove(old).is_some() {
                if let Some(target)=parent.targets.get(new){scope.targets.insert(new.clone(),target.clone());}
                scope.resources.remove(old);
                if let Some(resource)=parent.resources.get(new){scope.resources.insert(new.clone(),resource.clone());}
                if scope.default.as_ref()==Some(old){scope.default=Some(new.clone());}
                if scope.previous_default.as_ref()==Some(old){scope.previous_default=Some(new.clone());}
                scope.rebindings.insert(old.clone(),new.clone());
            }
        }
        drop(parent);
        let mut router=self.clone();router.scope=Arc::new(Mutex::new(scope));router.reconcile();router
    }
    pub fn new(
        catalog: Catalog,
        db: SharedStore,
        root: PathBuf,
        ui: async_channel::Sender<Ui>,
    ) -> Self {
        Self {
            catalog,
            scope: Default::default(),
            db,
            root,
            ui,
        }
    }
    pub fn add(&self, id: &str, default: bool) -> Result<(), String> {
        let e = self.catalog.resolve(id)?;
        let mut scope = self.scope.lock().unwrap();
        if let Some(resource)=e.binding.resource {scope.resources.insert(id.into(),resource);}
        scope.targets.entry(id.into()).or_insert(e.target);
        if default {
            scope.default = Some(id.into());
            scope.previous_default = None;
        }
        Ok(())
    }
    /// Explicit UI association only. Ordinary tool resolution never follows old references.
    pub fn rebind(&self, old: &str, new: &str) -> Result<(), String> {
        let endpoint = self.catalog.resolve(new)?;
        let mut scope = self.scope.lock().unwrap();
        if !scope.targets.contains_key(old) {
            return Err("此对话没有记录该终端".into());
        }
        if self.catalog.resolve(old).is_ok() {
            return Err("原终端仍可用，请直接选择目标".into());
        }
        scope.targets.remove(old);
        scope.targets.insert(new.into(), endpoint.target);
        if let Some(resource)=endpoint.binding.resource {scope.resources.insert(new.into(),resource);}
        scope.resources.remove(old);
        if scope.default.as_deref() == Some(old) {
            scope.default = Some(new.into());
        }
        if scope.previous_default.as_deref()==Some(old){scope.previous_default=None;if scope.default.is_none(){scope.default=Some(new.into());}}
        for target in scope.rebindings.values_mut() {
            if target == old {
                *target = new.into();
            }
        }
        scope.rebindings.insert(old.into(), new.into());
        Ok(())
    }
    pub fn resumed_reference(&self, old: &str) -> Result<String, String> {
        self.reconcile();
        if self.resolve(Some(old)).is_ok() {
            return Ok(old.into());
        }
        let new = self
            .scope
            .lock()
            .unwrap()
            .rebindings
            .get(old)
            .cloned()
            .ok_or("原终端已失效，请在目标列表重新关联")?;
        self.resolve(Some(&new))?;
        Ok(new)
    }
    pub fn remove(&self, id: &str) {
        let mut s = self.scope.lock().unwrap();
        s.targets.remove(id);
        s.resources.remove(id);
        if s.previous_default.as_deref()==Some(id){s.previous_default=None;}
        if s.default.as_deref() == Some(id) {
            s.default = None;
        }
    }
    pub fn refresh_run(&self) {
        self.reconcile();
        let mut scope = self.scope.lock().unwrap();
        for (id, target) in &mut scope.targets {
            if let Ok(e) = self.catalog.resolve(id) {
                *target = e.target;
            }
        }
    }
    pub fn resolve(&self, id: Option<&str>) -> Result<Endpoint, String> {
        self.reconcile();
        let mut scope = self.scope.lock().unwrap();
        let id = id
            .or(scope.default.as_deref())
            .ok_or("没有默认终端，请用 list_sessions 查找并明确提供 session_id")?
            .to_owned();
        // The model chooses a live resource. Never remap an expired reference or
        // infer authorization from substrings in user text.
        let mut endpoint = self.catalog.resolve(&id)?;
        if let Some(resource)=&endpoint.binding.resource {scope.resources.insert(id.clone(),resource.clone());}
        let target = scope.targets.entry(id).or_insert_with(|| endpoint.target.clone());
        endpoint.binding.capabilities.cwd = target.cwd.clone();
        endpoint.target = target.clone();
        Ok(endpoint)
    }
    pub fn context(&self) -> shellmate_ai::ContextSnapshot {
        self.reconcile();
        let scope = self.scope.lock().unwrap();
        let target = scope.default.as_ref().or(scope.previous_default.as_ref()).and_then(|id| scope.targets.get(id));
        shellmate_ai::ContextSnapshot {
            label: target
                .map(|t| t.label.clone())
                .unwrap_or_else(|| "多终端任务".into()),
            protocol: target.map(|t| t.protocol.clone()).unwrap_or_default(),
            text: format!("终端上下文：{}。default 是当前可用默认终端；previous_default 仅记录上次使用的环境，不能直接执行。先 list_sessions 获取当前引用与状态，需要原环境时可 open_terminal 按需打开；连接恢复不代表旧进程、环境变量或画面仍在。讨论历史无需连接终端。", serde_json::to_string(&*scope).unwrap()),
        }
    }
    pub fn policy(&self, e: &Endpoint) -> PermissionMode {
        self.db
            .borrow()
            .ai_permission(if e.binding.local {
                "local"
            } else {
                e.target.host_id.as_deref().unwrap_or("temporary")
            })
            .unwrap_or_default()
    }
    pub fn host(&self, call: &mut ToolCall, tasks: Tasks) -> Result<Host, String> {
        let mut e = self.resolve(call.session_id.as_deref())?;
        if let Some(cwd) = &call.cwd {
            if call.target != shellmate_ai::agent::Target::Background
                || !cwd.starts_with('/')
                || cwd.contains('\0')
            {
                return Err("显式目录仅支持独立通道命令的绝对路径".into());
            }
            e.target.cwd = Some(cwd.clone());
            e.binding.capabilities.cwd = Some(cwd.clone());
        }
        call.session_id = Some(e.target.session_id.clone());
        call.destination = Some(e.target.clone());
        let mode = self.policy(&e);
        let memory = shellmate_core::memory::Memory::new(
            &self.root,
            if e.binding.local {
                Some("local")
            } else {
                e.target.host_id.as_deref()
            },
        );
        Ok(Host {
            compaction: Default::default(),
            mode: Arc::new(Mutex::new(mode)),
            ui: self.ui.clone(),
            executor: Box::new(Resolved {
                router: self.clone(),
                mode,
                inner: AppExecutor {
                    lease: Some(e.lease.clone()),
                    slots: Some(e.slots.clone()),
                    subagents: None,
                    memory: Some((memory, e.target.label)),
                    binding: e.binding.clone(),
                    tasks,
                    ui: self.catalog.bridge.clone(),
                    router: None,
                },
            }),
            alive: e.lease,
            resolved: Default::default(),
        })
    }
    pub fn subset(&self, ids: &[String], default: Option<&str>) -> Result<Self, String> {
        self.reconcile();
        let inherited = self.scope.lock().unwrap().clone();
        let mut scope = if ids.is_empty() {
            // Context may mention a disconnected terminal. That does not prevent
            // discovering or using other resources; resolve validates each actual call.
            inherited.clone()
        } else {
            Scope::default()
        };
        for id in ids {
            let e = self.resolve(Some(id))?;
            if let Some(resource)=e.binding.resource {scope.resources.insert(id.clone(),resource);}
            scope.targets.insert(id.clone(), e.target);
        }
        let chosen = default.map(str::to_owned).or_else(|| if ids.len() == 1 {
            ids.first().cloned()
        } else {
            inherited.default.clone()
        });
        if let Some(id) = default {
            scope.targets.insert(id.into(), self.resolve(Some(id))?.target);
        } else if let Some(id) = &chosen
            && let Some(target) = inherited.targets.get(id) {
            scope.targets.entry(id.clone()).or_insert_with(|| target.clone());
        } else if let Some(id) = &chosen {
            scope.targets.insert(id.clone(), self.resolve(Some(id))?.target);
        }
        scope.default = chosen;
        for id in scope.targets.keys(){if let Some(resource)=inherited.resources.get(id){scope.resources.entry(id.clone()).or_insert_with(||resource.clone());}}
        let mut child = self.clone();
        child.scope = Arc::new(Mutex::new(scope));
        Ok(child)
    }
    pub async fn local(&self, request: Request) -> LocalResult {
        match request {
            Request::Open(_) | Request::Input(_) | Request::Wait(_) | Request::Create(_) | Request::Manage(_) => LocalResult::error("终端交互需要带任务身份的执行器"),
            Request::List(args) => {
                self.reconcile();
                let previous_sessions={let scope=self.scope.lock().unwrap().clone();scope.targets.iter().filter(|(id,_)|self.catalog.resolve(id).is_err()).map(|(id,t)|serde_json::json!({"session_id":id,"name":t.label,"protocol":t.protocol,"cwd":t.cwd,"status":self.target_status(id),"last_used":scope.previous_default.as_ref()==Some(id),"can_open":!id.starts_with("pty-")&&matches!(t.protocol.as_str(),"本机终端"|"SSH")})).collect::<Vec<_>>()};
                let scope = self.scope.lock().unwrap().clone();
                let entries = self.catalog.list();
                let matching: Vec<_> = entries.iter().filter(|e|args.query.is_empty()||e.target.label.contains(&args.query)||e.target.protocol.contains(&args.query)).collect();
                let rows:Vec<_>=matching.iter().enumerate().skip(args.offset).take(50).map(|(index,e)|serde_json::json!({"number":index+1,"session_id":e.target.session_id,"name":e.target.label,"protocol":e.target.protocol,"window":e.window,"connected":e.connected,"independent":e.independent,"cwd":e.target.cwd,"terminal_busy":e.binding.capabilities.terminal_busy,"terminal":e.binding.capabilities.terminal,"background":e.binding.capabilities.background,"interactive":e.binding.capabilities.terminal&&(e.binding.local||e.binding.connection.is_some()),"default":scope.default.as_ref()==Some(&e.target.session_id)})).collect();
                LocalResult::text(serde_json::json!({"sessions":rows,"previous_sessions":previous_sessions,"recovered_references":scope.rebindings,"sampled_at":super::now(),"offset":args.offset,"next_offset":(args.offset+rows.len()<matching.len()).then_some(args.offset+rows.len()),"note":"number 只对应本次列表。用户说第几个时按对话中对应列表映射 session_id，不能用最新列表位置替换。default 是对话默认终端，不是当前选中标签。terminal_busy=false 仅表示未检测到占用，不保证 shell 空闲。全部已连接终端均可按任务使用，无需加入。previous_sessions 仅是上次环境，不代表连接或进程仍在；需要时使用 open_terminal，返回后刷新当前引用。"}).to_string())
            }
            Request::Read(args) => {
                let e = match self.catalog.lookup(&args.session_id) {
                    Ok(e) => e,
                    Err(e) => return LocalResult::error(e),
                };
                let _=self.add(&args.session_id,false);
                match self.catalog.read(&args.session_id,args.lines).await{Ok(c)=>LocalResult::text(serde_json::json!({"target":e.target,"sampled_at":super::now(),"truncated":c.text.starts_with("[较早输出已省略]"),"text":c.text,"max_lines":args.lines,"max_bytes":65536}).to_string()),Err(e)=>LocalResult::error(e)}
            }
        }
    }
    pub fn scoped_memory(&self, id: &str, command: shellmate_ai::memory::Command) -> LocalResult {
        let e = if id == "global" {
            None
        } else {
            match self.resolve(Some(id)) {
                Ok(e) => Some(e),
                Err(e) => return LocalResult::error(e),
            }
        };
        let key = e.as_ref().and_then(|e| {
            if e.binding.local {
                Some("local")
            } else {
                e.target.host_id.as_deref()
            }
        });
        command.execute(&shellmate_core::memory::Memory::new(&self.root, key))
    }
    pub fn validate(&self, call: &ToolCall) -> Result<(), String> {
        let e = self.resolve(call.session_id.as_deref())?;
        if !e.binding.alive.load(Ordering::Acquire) {
            return Err("目标连接已变化".into());
        }
        Ok(())
    }
}
struct Resolved {
    router: Router,
    mode: PermissionMode,
    inner: AppExecutor,
}
impl Executor for Resolved {
    fn control(&self) -> Option<shellmate_ai::interaction::Control> {
        self.inner.control()
    }
    fn output_id(&self, c: &ToolCall) -> Option<String> {
        self.inner.output_id(c)
    }
    fn execute(&self, call: ToolCall) -> futures::future::BoxFuture<'_, shellmate_ai::ToolOutcome> {
        Box::pin(async move {
            if let Err(e) = self.router.validate(&call) {
                return shellmate_ai::ToolOutcome::Failed(e);
            }
            let endpoint = match self.router.resolve(call.session_id.as_deref()) {
                Ok(e) => e,
                Err(e) => return shellmate_ai::ToolOutcome::Failed(e),
            };
            if self.router.policy(&endpoint) != self.mode {
                return shellmate_ai::ToolOutcome::Failed(
                    "目标权限设置已变化，请重新请求本步骤".into(),
                );
            }
            self.inner.execute(call).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{exec::Binding, host::Approval};
    use shellmate_ai::{
        ToolHost,
        agent::{Target, ToolOutcome},
        policy::Class,
    };
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    fn fixture() -> (tempfile::TempDir, Router, async_channel::Receiver<Ui>) {
        let root = tempfile::tempdir().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let catalog = Catalog::new(tx.clone());
        catalog.update(
            (1..=2)
                .map(|id| {
                    (
                        Binding {
                            resource: None,
                            session: id,
                            local: true,
                            connection: None,
                            alive: Arc::new(AtomicBool::new(true)),
                            capabilities: shellmate_ai::Capabilities {
                                background: true,
                                cwd: Some(root.path().to_string_lossy().into()),
                                ..Default::default()
                            },
                        },
                        format!("terminal-{id}"),
                        "本机终端".into(),
                        None,
                        "window".into(),
                    )
                })
                .collect(),
        );
        let db = SharedStore::new(shellmate_store::HostStore::open_in_memory().unwrap());
        let router = Router::new(catalog, db, root.path().into(), tx);
        (root, router, rx)
    }
    #[test]
    fn available_resources_need_no_enrollment_and_default_does_not_follow_them() {
        let (_root, r, _) = fixture();
        let one = r.catalog.session(1).unwrap().target.session_id;
        let two = r.catalog.session(2).unwrap().target.session_id;
        assert!(r.resolve(None).is_err());
        r.add(&one, true).unwrap();
        assert_eq!(r.resolve(Some(&two)).unwrap().target.session_id, two);
        let scope = r.scope.lock().unwrap().clone();
        assert_eq!(scope.targets.len(), 2);
        let default = scope.default.unwrap();
        assert_eq!(r.resolve(None).unwrap().target.session_id, default);
        let mut changed = r
            .catalog
            .list()
            .into_iter()
            .map(|e| {
                (
                    e.binding,
                    e.target.label,
                    e.target.protocol,
                    e.target.host_id,
                    e.window,
                )
            })
            .collect::<Vec<_>>();
        changed[0].0.alive = Arc::new(AtomicBool::new(true));
        r.catalog.update(changed);
        assert!(r.resolve(Some(&default)).is_err());
    }
    #[tokio::test]
    async fn approval_cannot_execute_after_terminal_is_closed() {
        let (root, r, rx) = fixture();
        let id = r.catalog.session(1).unwrap().target.session_id;
        r.add(&id, true).unwrap();
        let tasks = Tasks::new(root.path().into(), "test".into());
        let mut call = ToolCall {
            service: None,
            id: "c".into(),
            session_id: Some(id.clone()),
            cwd: None,
            destination: None,
            command: "touch should-not-exist".into(),
            purpose: "check".into(),
            target: Target::Background,
            timeout: Duration::from_secs(2),
            run_in_background: false,
            exec_limits: Default::default(),
            class: Class::Other,
        };
        let host = r.host(&mut call, tasks).unwrap();
        let mut run = Box::pin(host.run(call));
        let reply = tokio::select! {_=&mut run=>panic!("approval required"),message=rx.recv()=>match message.unwrap(){Ui::Approval{reply,..}=>reply,_=>panic!("approval")}};
        r.catalog.update(vec![]);
        reply
            .send(Approval::Approve {
                command: "touch should-not-exist".into(),
                target: Target::Background,
            })
            .unwrap_or_else(|_| panic!("reply"));
        loop {
            tokio::select! {out=&mut run=>{assert!(matches!(out,ToolOutcome::Failed(_)));break;},message=rx.recv()=>if let Ui::Running{ready,..}=message.unwrap(){ready.send(()).ok();}}
        }
        assert!(!root.path().join("should-not-exist").exists());
    }
    #[test]
    fn child_inherits_resources_with_an_independent_default() {
        let (_root, r, _) = fixture();
        let one = r.catalog.session(1).unwrap().target.session_id;
        let two = r.catalog.session(2).unwrap().target.session_id;
        r.add(&one, true).unwrap();
        let remote_child = r.subset(std::slice::from_ref(&two), None).unwrap();
        assert_eq!(remote_child.resolve(None).unwrap().target.session_id, two);
        let child = r.subset(std::slice::from_ref(&one), Some(&one)).unwrap();
        assert_eq!(child.resolve(None).unwrap().target.session_id, one);
        assert_eq!(child.resolve(Some(&two)).unwrap().target.session_id, two);
        assert_eq!(r.resolve(None).unwrap().target.session_id, one);
    }
    #[tokio::test]
    async fn mixed_permissions_and_ssh_directory_are_resolved_per_call() {
        use crate::support::{Env, ServerOptions, TestServer};
        use shellmate_ssh::{Connection, Route, Secret, SshHost};
        let server = TestServer::start(ServerOptions {
            exec: Some(Arc::new(|command, channel| {
                tokio::spawn(async move {
                    channel.stdout(command.into_bytes()).await;
                    channel.exit(0).await;
                });
            })),
            ..Default::default()
        })
        .await;
        let env = Env::new();
        let connection = Connection::connect(
            Route::direct(
                SshHost::new(
                    "127.0.0.1",
                    server.port,
                    "alice",
                    shellmate_core::AuthMethod::Password,
                )
                .with_password(Secret::new("secret")),
            ),
            env.trusting(),
        )
        .await
        .unwrap();
        let (root, r, rx) = fixture();
        let mut entries = r
            .catalog
            .list()
            .into_iter()
            .map(|e| {
                (
                    e.binding,
                    e.target.label,
                    e.target.protocol,
                    e.target.host_id,
                    e.window,
                )
            })
            .collect::<Vec<_>>();
        entries[1].0.local = false;
        entries[1].0.connection = Some(connection);
        entries[1].0.capabilities.cwd = Some("/srv/with ' quote".into());
        entries[1].2 = "SSH".into();
        entries[1].3 = Some("remote".into());
        r.catalog.update(entries);
        let local = r.catalog.session(1).unwrap().target.session_id;
        let remote = r.catalog.session(2).unwrap().target.session_id;
        r.add(&local, true).unwrap();
        r.add(&remote, false).unwrap();
        r.db.borrow_mut()
            .set_ai_permission("local", PermissionMode::Full)
            .unwrap();
        assert_eq!(
            r.policy(&r.resolve(Some(&local)).unwrap()),
            PermissionMode::Full
        );
        assert_eq!(
            r.policy(&r.resolve(Some(&remote)).unwrap()),
            PermissionMode::Ask
        );
        let tasks = Tasks::new(root.path().into(), "ssh-route".into());
        let mut call = ToolCall {
            service: None,
            id: "remote-command".into(),
            session_id: Some(remote.clone()),
            cwd: None,
            destination: None,
            command: "pwd".into(),
            purpose: "directory".into(),
            target: Target::Background,
            timeout: Duration::from_secs(3),
            run_in_background: false,
            exec_limits: Default::default(),
            class: Class::ReadOnly,
        };
        let host = r.host(&mut call, tasks.clone()).unwrap();
        assert_eq!(
            call.destination.as_ref().unwrap().cwd.as_deref(),
            Some("/srv/with ' quote")
        );
        let mut future = Box::pin(host.run(call));
        let reply = tokio::select! {_=&mut future=>panic!("remote must ask"),message=rx.recv()=>match message.unwrap(){Ui::Approval{reply,..}=>reply,_=>panic!("approval")}};
        reply
            .send(Approval::Approve {
                command: "pwd".into(),
                target: Target::Background,
            })
            .ok();
        let outcome = loop {
            tokio::select! {out=&mut future=>break out,message=rx.recv()=>if let Ui::Running{ready,..}=message.unwrap(){ready.send(()).ok();}}
        };
        let ToolOutcome::Completed(output) = outcome else {
            panic!("remote execution failed")
        };
        let result = tasks
            .local_tool(
                shellmate_ai::agent::LocalTool::ReadOutput(shellmate_ai::agent::ReadOutput {
                    id: output.output_id.unwrap(),
                    offset_line: 0,
                    limit_lines: None,
                    grep: None,
                }),
                Default::default(),
            )
            .await;
        assert!(result.inline.contains("cd '/srv/with '"));
        assert!(result.inline.contains("quote' && pwd"));
        assert_eq!(r.resolve(None).unwrap().target.session_id, local);
    }

    #[test]
    fn stale_context_does_not_block_a_new_child_or_silently_replace_its_default() {
        let (_root, r, _) = fixture();
        let one = r.catalog.session(1).unwrap().target.session_id;
        let two = r.catalog.session(2).unwrap().target.session_id;
        r.add(&one, true).unwrap();
        r.catalog.session(1).unwrap().binding.alive.store(false, Ordering::Release);
        let child = r.subset(&[], None).unwrap();
        assert!(child.resolve(None).is_err());
        assert_eq!(child.resolve(Some(&two)).unwrap().target.session_id, two);
        assert!(child.scope.lock().unwrap().default.is_none());
        assert_eq!(child.scope.lock().unwrap().previous_default.as_deref(), Some(one.as_str()));
        assert!(r.subset(&[], Some(&one)).is_err(), "explicit stale selection must fail");
    }

    #[test]
    fn explicit_reassociation_allows_resume_but_old_calls_remain_invalid() {
        let (_root, r, _) = fixture();
        let old = r.catalog.session(1).unwrap().target.session_id;
        r.add(&old, true).unwrap();
        let mut entries = r
            .catalog
            .list()
            .into_iter()
            .map(|e| {
                (
                    e.binding,
                    e.target.label,
                    e.target.protocol,
                    e.target.host_id,
                    e.window,
                )
            })
            .collect::<Vec<_>>();
        entries[0].0.alive = Arc::new(AtomicBool::new(true));
        r.catalog.update(entries);
        let new = r.catalog.session(1).unwrap().target.session_id;
        assert!(r.resumed_reference(&old).is_err());
        r.rebind(&old, &new).unwrap();
        assert_eq!(r.resumed_reference(&old).unwrap(), new);
        assert!(r.resolve(Some(&old)).is_err());
        assert_eq!(r.resolve(None).unwrap().target.session_id, new);
    }
    fn durable_entries(r:&Router)->Vec<(Binding,String,String,Option<String>,String)>{
        r.catalog.list().into_iter().map(|e|{let mut b=e.binding;b.resource=Some(crate::ai::terminal_resource::Resource::local(format!("logical-{}",b.session)));(b,e.target.label,e.target.protocol,e.target.host_id,e.window)}).collect()
    }
    #[test]
    fn restart_reassociates_same_tab_without_reviving_old_execution_references(){
        let (_root,mut r,_)=fixture();let entries=durable_entries(&r);r.catalog.update(entries.clone());
        let old=r.catalog.session(1).unwrap().target.session_id;r.add(&old,true).unwrap();
        let saved=serde_json::to_value(r.scope.lock().unwrap().clone()).unwrap();
        let (tx,_)=async_channel::unbounded();r.catalog=Catalog::new(tx);
        let mut restarted=entries;restarted[0].0.session=42;restarted[0].0.alive=Arc::new(AtomicBool::new(true));restarted[0].0.capabilities.cwd=Some("/new-directory".into());restarted[0].1="renamed".into();
        r.catalog.update(restarted);*r.scope.lock().unwrap()=serde_json::from_value(saved).unwrap();
        let current=r.resolve(None).unwrap();assert_eq!(current.binding.session,42);assert_eq!(current.target.cwd.as_deref(),Some("/new-directory"));
        assert!(r.resolve(Some(&old)).is_err());assert_eq!(r.resumed_reference(&old).unwrap(),current.target.session_id);
        assert!(!r.reconcile());
    }
    #[test]
    fn closing_a_tab_keeps_context_and_does_not_bind_a_lookalike(){
        let (_root,r,rx)=fixture();let mut entries=durable_entries(&r);r.catalog.update(entries.clone());
        let old=r.catalog.session(1).unwrap().target.session_id;r.add(&old,true).unwrap();
        entries[0].0.resource.as_mut().unwrap().id="new-tab".into();entries[0].0.alive=Arc::new(AtomicBool::new(true));r.catalog.update(entries);
        assert!(r.resolve(None).is_err());assert_eq!(r.target_status(&old),"已关闭");
        assert_eq!(r.scope.lock().unwrap().previous_default.as_deref(),Some(old.as_str()));
        assert!(r.context().text.contains("terminal-1"));assert!(rx.try_recv().is_err());
        let saved=r.scope.lock().unwrap().clone();let child=r.resumed_scope(&saved);assert!(child.resolve(None).is_err());
        assert!(child.resolve(Some(&r.catalog.session(2).unwrap().target.session_id)).is_ok());
    }
    #[test]
    fn deferred_connection_recovers_but_changed_destination_does_not(){
        let (_root,r,_)=fixture();let mut entries=durable_entries(&r);r.catalog.update(entries.clone());
        let old=r.catalog.session(1).unwrap().target.session_id;r.add(&old,true).unwrap();
        entries[0].0.alive=Arc::new(AtomicBool::new(false));r.catalog.update(entries.clone());
        assert!(r.resolve(None).is_err());assert_eq!(r.target_status(&old),"未连接");
        entries[0].0.alive=Arc::new(AtomicBool::new(true));r.catalog.update(entries.clone());
        let current=r.resolve(None).unwrap();assert_ne!(current.target.session_id,old);
        entries[0].0.resource.as_mut().unwrap().source=crate::ai::terminal_resource::Source::Host{host_id:"other-host".into(),connection:"changed".into()};r.catalog.update(entries);
        assert!(r.resolve(None).is_err());assert_eq!(r.target_status(&current.target.session_id),"连接配置已变化");
    }

}
