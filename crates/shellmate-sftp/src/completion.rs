use crate::{EntryKind, SftpSession};
use shellmate_core::path_completion::{Entry, MAX_ENTRIES, Request};

impl SftpSession {
    /// Bounded metadata-only candidates from this remote host. The caller applies
    /// a timeout and discards the result if terminal input or cwd has changed.
    pub async fn completion_entries(
        &self,
        request: &Request,
        cwd: Option<&str>,
    ) -> Option<Vec<Entry>> {
        let home = if request.uses_home() {
            Some(self.home().await.ok()?)
        } else {
            None
        };
        let dir = request.resolve(cwd, home.as_deref())?;
        let mut entries = self.list_bounded(&dir, MAX_ENTRIES).await.ok()?;
        entries.retain(|e| request.matches(&e.name));
        if entries
            .iter()
            .filter(|e| e.kind == EntryKind::Symlink)
            .count()
            > 32
        {
            return None;
        }
        let mut result = Vec::new();
        for e in entries {
            let directory = if e.kind == EntryKind::Symlink {
                self.stat(&e.path).await.ok().is_some_and(|s| s.is_dir())
            } else {
                e.is_dir()
            };
            result.push(Entry {
                name: e.name,
                directory,
            });
        }
        Some(result)
    }
}
