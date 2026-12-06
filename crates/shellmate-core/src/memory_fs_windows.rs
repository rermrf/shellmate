//! Parent handles deny deletion/renaming while operations run. Reparse points are never followed.
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};
pub(super) struct Dir {
    path: PathBuf,
    _parents: Vec<File>,
}
pub(super) struct Entry {
    pub name: OsString,
    pub directory: bool,
    pub bytes: u64,
    pub modified: std::time::SystemTime,
}
fn plain(meta: &fs::Metadata) -> io::Result<()> {
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (!meta.is_file() && !meta.is_dir())
    {
        Err(super::invalid("不允许链接或特殊文件"))
    } else {
        Ok(())
    }
}
fn hold(path: &Path) -> io::Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let m = f.metadata()?;
    plain(&m)?;
    if !m.is_dir() {
        return Err(super::invalid("不是目录"));
    }
    Ok(f)
}
impl Dir {
    pub fn open(root: &Path, path: &Path, create: bool) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| super::invalid("记忆路径越界"))?;
        let mut result = Self {
            path: root.clone(),
            _parents: vec![hold(&root)?],
        };
        for part in relative.components() {
            let Component::Normal(part) = part else {
                return Err(super::invalid("记忆路径越界"));
            };
            if !crate::platform::windows_name_supported(&part.to_string_lossy()) {
                return Err(super::invalid("无效文件名"));
            }
            result.path.push(part);
            if create {
                match fs::create_dir(&result.path) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(e),
                }
            }
            result._parents.push(hold(&result.path)?);
        }
        Ok(result)
    }
    fn path(&self, name: &OsStr) -> io::Result<PathBuf> {
        let path = Path::new(name);
        if path.components().count() != 1
            || !matches!(path.components().next(), Some(Component::Normal(_)))
            || !crate::platform::windows_name_supported(&name.to_string_lossy())
        {
            return Err(super::invalid("无效文件名"));
        }
        Ok(self.path.join(path))
    }
    pub fn read(&self, name: &OsStr) -> io::Result<File> {
        let f = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path(name)?)?;
        let meta = f.metadata()?;
        plain(&meta)?;
        if !meta.is_file() {
            return Err(super::invalid("只允许普通 .md 文件"));
        }
        Ok(f)
    }
    pub fn create(&self, name: &OsStr) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path(name)?)
    }
    pub fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        crate::platform::windows::rename(&self.path(from)?, &self.path(to)?, true)
    }
    pub fn remove(&self, name: &OsStr, directory: bool) -> io::Result<()> {
        let path = self.path(name)?;
        plain(&fs::symlink_metadata(&path)?)?;
        if directory {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }
    pub fn entries(&self) -> io::Result<Vec<Entry>> {
        fs::read_dir(&self.path)?
            .map(|e| {
                let e = e?;
                let m = fs::symlink_metadata(e.path())?;
                plain(&m)?;
                Ok(Entry {
                    name: e.file_name(),
                    directory: m.is_dir(),
                    bytes: m.len(),
                    modified: m.modified()?,
                })
            })
            .collect()
    }
    pub fn remove_tree(&self, name: &OsStr) -> io::Result<()> {
        let path = self.path(name)?;
        let dir = Self::open(&self.path, &path, false)?;
        for entry in dir.entries()? {
            if entry.directory {
                dir.remove_tree(&entry.name)?;
            } else {
                dir.remove(&entry.name, false)?;
            }
        }
        drop(dir);
        self.remove(name, true)
    }
    pub fn count_files(&self) -> io::Result<usize> {
        let mut n = 0;
        for entry in self.entries()? {
            if entry.directory {
                n += Self::open(&self.path, &self.path.join(&entry.name), false)?.count_files()?;
            } else {
                n += 1;
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_handle_prevents_replacing_an_authorized_parent() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let path = root.join("memory");
        std::fs::create_dir(&path).unwrap();
        let dir = Dir::open(&root, &path, false).unwrap();
        assert!(std::fs::rename(&path, root.join("moved")).is_err());
        dir.create(OsStr::new("note.md")).unwrap();
        drop(dir);
        std::fs::rename(&path, root.join("moved")).unwrap();
    }
}
