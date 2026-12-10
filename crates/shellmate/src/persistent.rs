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
    host_id: String,
    address: String,
    port: u16,
    user: String,
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Create,
    Attach,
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

    pub fn forget(&self, store: &mut HostStore) -> Result<(), String> {
        store.delete_setting(&self.key()).map_err(|e| e.to_string())
    }

    pub fn command(&self, operation: Operation) -> String {
        let action = match operation {
            Operation::Create => "create",
            Operation::Attach => "attach",
            Operation::End => "end",
        };
        let script = include_str!("persistent_tmux.sh").replace('\'', "'\\''");
        format!("sh -c '{script}' sh {action} sm-{}", self.id.simple())
    }

    pub async fn open(
        &self,
        connection: &shellmate_ssh::Connection,
        dims: shellmate_core::PtyDims,
        create: bool,
    ) -> Result<shellmate_ssh::PendingShell, OpenFailure> {
        if create {
            // Confirm the server has created the named session before declaring
            // the tab connected or allowing it to be explicitly ended.
            let options = shellmate_ssh::ExecOptions {
                timeout: std::time::Duration::from_secs(10),
                max_output: 4096,
            };
            let output = connection
                .exec_with(&self.command(Operation::Create), options)
                .await?;
            if !output.status.success() {
                return Err(OpenFailure {
                    message: format!("创建远端会话失败：{}", output.stderr_text().trim()),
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
    new-session) touch "$STATE/=$4" ;;
    has-session) test -e "$STATE/$3" && exit 0
                 echo "can't find session: $3" >&2; exit 1 ;;
    attach-session) test -e "$STATE/$3" ;;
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
        assert_eq!(run(&a, Operation::Attach), GONE);
        for entry in [&a, &a, &b] {
            assert_eq!(run(entry, Operation::Create), 0);
        }
        assert_eq!(run(&a, Operation::Attach), 0);
        assert_eq!(run(&a, Operation::End), 0);
        assert_eq!(run(&a, Operation::Attach), GONE);
        assert_eq!(run(&b, Operation::Attach), 0);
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
