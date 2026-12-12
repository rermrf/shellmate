//! Local references to user-created tmux sessions. Each reference is its own
//! SQLite row, independent of whether its tab is currently in a window.
use serde::{Deserialize, Serialize};
use shellmate_core::{Host, Protocol};
use shellmate_store::HostStore;
use uuid::Uuid;

pub(crate) const GONE: u32 = 80;
pub(crate) const NEVER_CREATED: u32 = 82;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PersistentTerminal {
    pub id: Uuid,
    pub number: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub last_attached: Option<i64>,
    host_id: String,
    address: String,
    port: u16,
    user: String,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Create { cols: u16, rows: u16 },
    Attach,
    Check,
    End,
}

pub(crate) struct OpenFailure {
    pub message: String,
    pub absent: bool,
    pub transport_lost: bool,
}

impl From<shellmate_ssh::SshError> for OpenFailure {
    fn from(error: shellmate_ssh::SshError) -> Self {
        Self {
            message: error.to_string(),
            absent: false,
            transport_lost: false,
        }
    }
}

impl PersistentTerminal {
    fn prefix(host: &str) -> String {
        format!("ssh.persistent.{host}/")
    }

    fn key(&self) -> String {
        format!("{}{}", Self::prefix(&self.host_id), self.id)
    }

    pub fn matches(&self, host: &Host, user: &str) -> bool {
        host.protocol == Protocol::Ssh
            && self.host_id == host.id.as_str()
            && self.address == host.addr
            && self.port == host.port
            && self.user == host.user.as_deref().unwrap_or(user)
    }

    pub fn list(store: &HostStore, host: &Host, user: &str) -> Result<Vec<Self>, String> {
        let values = store
            .settings_with_prefix(&Self::prefix(host.id.as_str()))
            .map_err(|e| e.to_string())?;
        let mut entries = Vec::new();
        for (key, value) in values {
            let Ok(entry) = serde_json::from_str::<Self>(&value) else {
                log::warn!("忽略无效的持久终端记录：{key}");
                continue;
            };
            if entry.key() == key && entry.matches(host, user) {
                entries.push(entry);
            }
        }
        entries.sort_by_key(|entry| entry.number);
        Ok(entries)
    }

    pub fn create(store: &mut HostStore, host: &Host, user: &str) -> Result<Self, String> {
        let entries = Self::list(store, host, user)?;
        let number = entries.last().map_or(1, |e| e.number.saturating_add(1));
        let entry = Self {
            id: Uuid::new_v4(),
            number,
            name: String::new(),
            last_attached: None,
            host_id: host.id.to_string(),
            address: host.addr.clone(),
            port: host.port,
            user: host.user.as_deref().unwrap_or(user).to_owned(),
        };
        let value = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
        store
            .set_setting(&entry.key(), &value)
            .map_err(|e| e.to_string())?;
        Ok(entry)
    }

    pub fn label(&self) -> String {
        if self.name.is_empty() { format!("持久终端 {}", self.number) }
        else { format!("{} · #{}", self.name, self.number) }
    }

    pub fn last_seen(&self) -> String {
        self.last_attached.map_or_else(|| "尚无连接时间".into(), |at| {
            format!("上次连接 {}", shellmate_term::archive::local_time(at, "%Y-%m-%d %H:%M"))
        })
    }

    /// Update only display metadata. A delayed completion must never recreate a removed row.
    fn update(&self, store: &mut HostStore, change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        let json = store.setting(&self.key()).map_err(|e| e.to_string())?.ok_or("本地记录已移除")?;
        let mut latest: Self = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        if latest.key() != self.key() || latest.destination() != self.destination() {
            return Err("终端目标已变化，请重新打开菜单".into());
        }
        change(&mut latest);
        store.set_setting(&self.key(), &serde_json::to_string(&latest).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        Ok(latest)
    }

    pub fn rename(&self, store: &mut HostStore, name: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.chars().count() > 32 || name.chars().any(char::is_control) {
            return Err("名称不能超过 32 个字符或含换行符".into());
        }
        self.update(store, |row| row.name = name.into())
    }

    pub fn attached(&self, store: &mut HostStore) -> Result<Self, String> {
        self.update(store, |row| row.last_attached = Some(shellmate_term::archive::now()))
    }

    pub fn destination(&self) -> String {
        if self.address.contains(':') {
            format!("{}@[{}]:{}", self.user, self.address, self.port)
        } else {
            format!("{}@{}:{}", self.user, self.address, self.port)
        }
    }

    pub fn forget(&self, store: &mut HostStore) -> Result<(), String> {
        store.delete_setting(&self.key()).map_err(|e| e.to_string())
    }

    pub fn command(&self, operation: Operation) -> String {
        use shellmate_core::shell_integration::{quote, remote_command};
        let script = quote(include_str!("persistent_tmux.sh"));
        let name = self.id.simple();
        match operation {
            Operation::Create { cols, rows } => {
                let init =
                    if std::env::var_os("SHELLMATE_SHELL_INTEGRATION").is_some_and(|v| v == "0") {
                        String::new()
                    } else {
                        remote_command()
                    };
                format!(
                    "sh -c {script} sh create sm-{name} {} {} {}",
                    cols.max(1),
                    rows.max(1),
                    quote(&init)
                )
            }
            Operation::Attach => format!("sh -c {script} sh attach sm-{name}"),
            Operation::Check => format!("sh -c {script} sh check sm-{name}"),
            Operation::End => format!("sh -c {script} sh end sm-{name}"),
        }
    }

    pub async fn open(
        &self,
        connection: &shellmate_ssh::Connection,
        dims: shellmate_core::PtyDims,
        prepare: Option<Operation>,
    ) -> Result<shellmate_ssh::PendingShell, OpenFailure> {
        // SSH acknowledges the PTY command before tmux has necessarily checked
        // the target. Verify the exact UUID before showing a destructive dialog.
        if let Some(op) = prepare {
            let options = shellmate_ssh::ExecOptions {
                timeout: std::time::Duration::from_secs(10),
                max_output: 4096,
            };
            let output = connection.exec_with(&self.command(op), options).await?;
            if !output.status.success() {
                let action = if matches!(op, Operation::Create { .. }) {
                    "创建"
                } else {
                    "检查"
                };
                return Err(OpenFailure {
                    message: format!("{action}远端会话失败：{}", output.stderr_text().trim()),
                    absent: matches!(output.status.code(), Some(GONE | NEVER_CREATED)),
                    transport_lost: false,
                });
            }
        }
        Ok(connection
            .open_pty_command(dims, &self.command(Operation::Attach))
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_create_may_start_a_session_and_end_targets_one_exact_id() {
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};

        let dir = tempfile::tempdir().unwrap();
        let tmux = dir.path().join("tmux");
        fs::write(
            &tmux,
            r#"#!/bin/sh
[ "$1 $2 $3 $4" = "-L shellmate -f /dev/null" ] || exit 2
shift 4
case "$1" in
    start-server)
        while [ "$#" -gt 0 ] && [ "$1" != new-session ]; do shift; done
        [ "$1 $2 $3 $5 $6 $7 $8" = "new-session -d -s -x 124 -y 38" ] || exit 3
        touch "$STATE/=$4" ;;
    set-option) [ "$2" = -t ] && [ "$4 $5" = "status off" ] && [ "${3%:}:" = "$3" ] && test -e "$STATE/${3%:}" ;;
    -u) [ "$2 $3" = "attach-session -t" ] && test -e "$STATE/$4" ;;
    has-session) test -e "$STATE/$3" && exit 0
                 echo "can't find session: $3" >&2; exit 1 ;;
    kill-session) rm "$STATE/$3" ;;
    *) exit 2 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        let run = |entry: &PersistentTerminal, op| {
            Command::new("/bin/sh")
                .args(["-c", &entry.command(op)])
                .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
                .env("STATE", dir.path())
                .output()
                .unwrap()
                .status
                .code()
                .unwrap() as u32
        };
        let mut store = HostStore::open_in_memory().unwrap();
        let host = Host::new("dev", "example.test");
        let a = PersistentTerminal::create(&mut store, &host, "alice").unwrap();
        let b = PersistentTerminal::create(&mut store, &host, "alice").unwrap();
        assert_eq!(run(&a, Operation::Check), GONE);
        assert_eq!(run(&a, Operation::Attach), GONE);
        for entry in [&a, &a, &b] {
            assert_eq!(
                run(
                    entry,
                    Operation::Create {
                        cols: 124,
                        rows: 38
                    }
                ),
                0
            );
        }
        assert_eq!(run(&a, Operation::Check), 0);
        assert_eq!(run(&a, Operation::Attach), 0);
        assert_eq!(run(&a, Operation::End), 0);
        assert_eq!(run(&a, Operation::Check), GONE);
        assert_eq!(run(&a, Operation::Attach), GONE);
        assert_eq!(run(&b, Operation::Attach), 0);
    }

    #[test]
    fn only_creation_can_bootstrap_the_shell() {
        let mut store = HostStore::open_in_memory().unwrap();
        let host = Host::new("dev", "2001:db8::1");
        let entry = PersistentTerminal::create(&mut store, &host, "alice").unwrap();
        assert_eq!(entry.destination(), "alice@[2001:db8::1]:22");
        for op in [Operation::Attach, Operation::Check, Operation::End] {
            let command = entry.command(op);
            assert!(!command.contains("SHELLMATE_INIT_DIR"));
            assert!(command.ends_with(&format!(" sm-{}", entry.id.simple())));
        }
        let create = entry.command(Operation::Create { cols: 0, rows: 0 });
        assert!(create.contains(&format!(" sm-{} 1 1 ", entry.id.simple())));
    }

    #[test]
    fn names_are_local_only_and_updates_preserve_newer_metadata() {
        let mut db = HostStore::open_in_memory().unwrap();
        let host = Host::new("demo", "example.test");
        let row = PersistentTerminal::create(&mut db, &host, "alice").unwrap();
        let mut legacy = serde_json::to_value(&row).unwrap();
        legacy.as_object_mut().unwrap().remove("name");
        legacy.as_object_mut().unwrap().remove("last_attached");
        db.set_setting(&row.key(), &legacy.to_string()).unwrap();
        let renamed = row.rename(&mut db, "  观察日志  ").unwrap();
        assert_eq!(renamed.label(), "观察日志 · #1");
        assert_eq!(renamed.command(Operation::Attach), row.command(Operation::Attach));
        assert!(row.rename(&mut db, &"字".repeat(33)).is_err());
        let newer = row.attached(&mut db).unwrap();
        assert_eq!(newer.name, "观察日志");
        assert!(newer.last_attached.is_some());
        let cleared = row.rename(&mut db, "").unwrap();
        assert_eq!(cleared.last_attached, newer.last_attached);
        assert_eq!(cleared.label(), "持久终端 1");
        row.forget(&mut db).unwrap();
        assert!(row.attached(&mut db).is_err());
        assert!(PersistentTerminal::list(&db, &host, "alice").unwrap().is_empty());
    }

    #[test]
    fn records_outlive_tabs_and_are_bound_to_the_saved_host_and_login() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let host = Host::new("work", "example.test");
        let mut store = HostStore::open(&path).unwrap();
        let first = PersistentTerminal::create(&mut store, &host, "alice").unwrap();
        let second = PersistentTerminal::create(&mut store, &host, "alice").unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!((first.number, second.number), (1, 2));
        drop(store);
        let mut store = HostStore::open(&path).unwrap();
        assert_eq!(
            PersistentTerminal::list(&store, &host, "alice").unwrap(),
            [first.clone(), second.clone()]
        );
        assert!(
            PersistentTerminal::list(&store, &host, "bob")
                .unwrap()
                .is_empty()
        );
        let mut edited = host.clone();
        edited.addr = "replacement.test".into();
        assert!(!first.matches(&edited, "alice"));
        first.forget(&mut store).unwrap();
        first.forget(&mut store).unwrap();
        assert_eq!(
            PersistentTerminal::list(&store, &host, "alice").unwrap(),
            [second]
        );
    }
}
