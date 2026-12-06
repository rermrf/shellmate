//! Paths in a local file panel follow the host OS; SFTP paths remain POSIX strings.
use shellmate_core::platform::native_path;
use std::path::{Component, Path, PathBuf};
pub fn normalize(path: &str) -> String {
    let mut result = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    native_path(&result)
}
pub fn parent(path: &str) -> Option<String> {
    Path::new(path).parent().map(native_path)
}
pub fn join(base: &str, name: &str) -> String {
    native_path(&Path::new(base).join(name))
}
pub fn breadcrumbs(path: &str) -> Vec<(String, String)> {
    let normalized = normalize(path);
    let mut current = PathBuf::new();
    let mut result = vec![];
    for part in Path::new(&normalized).components() {
        current.push(part.as_os_str());
        match part {
            Component::Prefix(_) => (),
            Component::RootDir => {
                let root = native_path(&current);
                result.push((root.clone(), root));
            }
            _ => result.push((
                part.as_os_str().to_string_lossy().into_owned(),
                native_path(&current),
            )),
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_cannot_navigate_into_a_drive_relative_path() {
        assert_eq!(parent("C:/"), None);
        assert_eq!(parent("C:/Users"), Some("C:/".into()));
        assert_eq!(normalize("C:/../Users/./demo"), "C:/Users/demo");
        assert_eq!(join("C:/Users", "D:/work"), "D:/work");
        assert_eq!(breadcrumbs("C:/Users")[0], ("C:/".into(), "C:/".into()));
        assert_eq!(
            breadcrumbs("//server/share/folder")[0],
            ("//server/share/".into(), "//server/share/".into())
        );
    }
}
