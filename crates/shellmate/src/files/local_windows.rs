//! Blocking filesystem operations for a local tab. Callers run these on the blocking pool.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};

use std::path::{Path, PathBuf};

use shellmate_core::platform::{mtime, native_path};
use shellmate_sftp::transfer::candidates;
use shellmate_sftp::{
    Entry, EntryKind, Link, Listed, MAX_TEXT_SIZE, Revision, SaveFormat, SaveOutcome, SftpError,
    TextFile, WriteMode, decode_text, encode_text, sort_entries,
};

pub(super) type Result<T> = std::result::Result<T, SftpError>;
type Trash = dyn Fn(&Path) -> Result<()> + Send + Sync;

pub(crate) struct LocalFs {
    pub home: PathBuf,
    trash: Box<Trash>,
}

pub(super) fn io_error(path: &Path, err: io::Error) -> SftpError {
    let path = path.display().to_string();
    match err.kind() {
        io::ErrorKind::NotFound => SftpError::NotFound { path },
        io::ErrorKind::NotADirectory => SftpError::NotADirectory { path },
        io::ErrorKind::PermissionDenied => SftpError::PermissionDenied { path },
        io::ErrorKind::AlreadyExists => SftpError::AlreadyExists { path },
        _ => SftpError::Failed {
            path,
            message: err.to_string(),
        },
    }
}

fn trash_path(path: &Path) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .canonicalize()?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // Resolve only the parent: recycling a link must never recycle its target.
    Ok(PathBuf::from(native_path(&parent).replace('/', "\\")).join(name))
}
fn system_trash(path: &Path) -> Result<()> {
    let target = trash_path(path).map_err(|e| io_error(path, e))?;
    // IFileOperation needs its own STA; file operations run on a shared worker pool.
    std::thread::spawn(move || -> windows::core::Result<()> {
        use windows::{
            Win32::{System::Com::*, UI::Shell::*},
            core::PCWSTR,
        };
        struct Com;
        impl Drop for Com {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
            let _com = Com;
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            op.SetOperationFlags(
                FOF_ALLOWUNDO
                    | FOFX_RECYCLEONDELETE
                    | FOFX_EARLYFAILURE
                    | FOF_NOCONFIRMATION
                    | FOF_NOERRORUI
                    | FOF_SILENT,
            )?;
            let wide = shellmate_core::platform::windows::wide(&target);
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
            op.DeleteItem(&item, None)?;
            op.PerformOperations()?;
            if op.GetAnyOperationsAborted()?.as_bool() {
                return Err(windows::core::Error::new(
                    windows::core::HRESULT(0x80004004u32 as i32),
                    "未能移入回收站",
                ));
            }
            Ok(())
        }
    })
    .join()
    .map_err(|_| io_error(path, io::Error::other("回收站操作中断")))?
    .map_err(|e| io_error(path, io::Error::other(e.to_string())))
}

impl LocalFs {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            trash: Box::new(system_trash),
        }
    }

    fn entry(&self, path: &Path) -> io::Result<Entry> {
        let metadata = fs::symlink_metadata(path)?;
        let kind = if metadata.is_symlink() {
            EntryKind::Symlink
        } else if metadata.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        };
        let link = if kind == EntryKind::Symlink {
            Some(Link {
                target: native_path(&fs::read_link(path)?),
                resolved: fs::metadata(path).ok().map(|m| {
                    if m.is_dir() {
                        EntryKind::Dir
                    } else {
                        EntryKind::File
                    }
                }),
            })
        } else {
            None
        };
        Ok(Entry {
            name: path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            path: native_path(path),
            kind,
            size: metadata.len(),
            modified: mtime(&metadata),
            mode: None,
            uid: None,
            gid: None,
            owner: String::new(),
            group: String::new(),
            link,
        })
    }

    pub fn listing(&self, dir: &str) -> Listed {
        let dir = if dir == "." {
            &self.home
        } else {
            Path::new(dir)
        };
        let entries = (|| {
            let mut entries = Vec::new();
            for child in fs::read_dir(dir)? {
                match self.entry(&child?.path()) {
                    Ok(entry) => entries.push(entry),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err),
                }
            }
            sort_entries(&mut entries);
            Ok(entries)
        })()
        .map_err(|err| io_error(dir, err));
        Listed {
            dir: Some(native_path(dir)),
            entries,
            stat: self.entry(dir).ok(),
        }
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<()> {
        if from == to {
            return Ok(());
        }
        shellmate_core::platform::windows::rename(from.as_ref(), to.as_ref(), false)
            .map_err(|err| io_error(to.as_ref(), err))
    }

    pub fn create_dir_unique(&self, dir: &str, base: &str) -> Result<String> {
        for name in candidates(base, false) {
            let target = Path::new(dir).join(name);
            match fs::create_dir(&target) {
                Ok(()) => return Ok(native_path(&target)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(io_error(&target, err)),
            }
        }
        Err(SftpError::AlreadyExists {
            path: shellmate_sftp::path::join(dir, base),
        })
    }

    pub fn chmod(&self, path: &str, mode: u32) -> Result<()> {
        let _ = mode;
        Err(SftpError::Failed {
            path: path.into(),
            message: "Windows 文件权限请在资源管理器中设置".into(),
        })
    }

    pub fn trash_selected(&self, paths: &[String]) -> Result<()> {
        for path in paths {
            let target = Path::new(path);
            if !target.is_absolute() || target.file_name().is_none() {
                return Err(SftpError::Refused { path: path.clone() });
            }
            (self.trash)(target)?;
        }
        Ok(())
    }

    pub fn open_text(&self, path: &str) -> Result<TextFile> {
        let error = |err| io_error(path.as_ref(), err);
        let target = fs::canonicalize(path).map_err(error)?;
        let file = OpenOptions::new().read(true).open(&target).map_err(error)?;
        let metadata = file.metadata().map_err(error)?;
        regular(path, &metadata)?;
        if metadata.len() > MAX_TEXT_SIZE {
            return Err(SftpError::TooLarge {
                size: metadata.len(),
            });
        }
        let mut bytes = Vec::new();
        file.take(MAX_TEXT_SIZE + 1)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        if bytes.len() as u64 > MAX_TEXT_SIZE {
            return Err(SftpError::TooLarge {
                size: bytes.len() as u64,
            });
        }
        let (text, line_ending, bom) = decode_text(&bytes)?;
        Ok(TextFile {
            path: path.into(),
            target: native_path(&target),
            text,
            line_ending,
            bom,
            revision: revision(&metadata),
            mode: None,
        })
    }

    pub fn save_text(
        &self,
        path: &str,
        text: &str,
        format: SaveFormat,
        expected: Revision,
    ) -> Result<SaveOutcome> {
        let error = |err| io_error(path.as_ref(), err);
        let target = fs::canonicalize(path).map_err(error)?;
        let check = || -> Result<(Metadata, Option<SaveOutcome>)> {
            let meta = fs::metadata(&target).map_err(error)?;
            regular(path, &meta)?;
            let current = revision(&meta);
            let conflict = (expected != current).then(|| SaveOutcome::Conflict {
                remote_revision: current,
                remote_mtime: mtime(&meta),
                remote_text: self.open_text(path).ok().map(|file| file.text),
            });
            Ok((meta, conflict))
        };
        let (meta, conflict) = check()?;
        if let Some(outcome) = conflict {
            return Ok(outcome);
        }
        OpenOptions::new()
            .write(true)
            .open(&target)
            .map_err(error)?;
        let bytes = encode_text(text, format);
        if bytes.len() as u64 > MAX_TEXT_SIZE {
            return Err(SftpError::TooLarge {
                size: bytes.len() as u64,
            });
        }
        let mut temp = tempfile::NamedTempFile::new_in(target.parent().unwrap()).map_err(error)?;
        temp.write_all(&bytes).map_err(error)?;
        temp.as_file()
            .set_permissions(meta.permissions())
            .map_err(error)?;
        if let (_, Some(outcome)) = check()? {
            return Ok(outcome);
        }
        let saved: File = temp.persist(target).map_err(|err| error(err.error))?;
        Ok(SaveOutcome::Saved {
            revision: revision(&saved.metadata().map_err(error)?),
            mode: WriteMode::Atomic,
        })
    }
}

fn regular(path: &str, meta: &Metadata) -> Result<()> {
    if meta.is_file() {
        Ok(())
    } else if meta.is_dir() {
        Err(SftpError::IsADirectory { path: path.into() })
    } else {
        Err(SftpError::NotAFile { path: path.into() })
    }
}

fn revision(meta: &Metadata) -> Revision {
    Revision {
        size: meta.len(),
        mtime: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos().min(i64::MAX as u128) as i64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recycle_path_preserves_the_selected_leaf() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("link-or-file");
        // A missing/dangling leaf is not canonicalized or resolved to another file.
        let target = trash_path(&missing).unwrap();
        assert_eq!(target.file_name().unwrap(), "link-or-file");
        assert_eq!(
            target.parent().unwrap().canonicalize().unwrap(),
            root.path().canonicalize().unwrap()
        );
    }
    #[test]
    fn windows_text_save_keeps_conflict_checks_and_unicode_paths() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a 中文.txt");
        fs::write(&path, "before\r\n").unwrap();
        let local = LocalFs::new(root.path().into());
        let path = native_path(&path);
        let original = local.open_text(&path).unwrap();
        assert!(matches!(
            local
                .save_text(
                    &path,
                    "after\n",
                    SaveFormat::from(&original),
                    original.revision
                )
                .unwrap(),
            SaveOutcome::Saved { .. }
        ));
        assert_eq!(fs::read(&path).unwrap(), b"after\r\n");
        assert!(matches!(
            local
                .save_text(
                    &path,
                    "stale",
                    SaveFormat::from(&original),
                    original.revision
                )
                .unwrap(),
            SaveOutcome::Conflict { .. }
        ));
        assert!(
            local
                .listing(root.path().to_str().unwrap())
                .entries
                .unwrap()
                .iter()
                .any(|e| e.name == "a 中文.txt")
        );
    }
}
