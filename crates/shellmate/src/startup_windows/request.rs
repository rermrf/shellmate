//! Startup accepts a directory, never an executable command. UTF-16 survives IPC without loss.
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
};

pub(super) const MAX_PAYLOAD: usize = 256 * 1024;
const MAX_PATH: usize = 32_760;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Reopen,
    Quit,
    Directory(PathBuf),
}

pub(super) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Request, String> {
    let mut args = args.into_iter();
    match args.next() {
        None => Ok(Request::Reopen),
        Some(flag) if flag == "--cwd" => {
            let path = args.next().ok_or("--cwd 后需要指定目录")?;
            if args.next().is_some() {
                return Err("仅支持 Shellmate.exe --cwd <目录>".into());
            }
            if path.is_empty() {
                return Err("目录不能为空".into());
            }
            let path = std::path::absolute(path).map_err(|e| format!("无法解析目录：{e}"))?;
            validate_path(&path)?;
            Ok(Request::Directory(path))
        }
        Some(_) => Err("仅支持 Shellmate.exe 或 Shellmate.exe --cwd <目录>".into()),
    }
}

fn validate_path(path: &Path) -> Result<(), String> {
    let units: Vec<_> = path.as_os_str().encode_wide().collect();
    let filesystem = matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(),
        Prefix::Disk(_) | Prefix::UNC(_, _) | Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _)));
    if !path.is_absolute() || !filesystem || units.len() > MAX_PATH || units.contains(&0) {
        return Err("需要有效的本机或网络共享目录路径".into());
    }
    Ok(())
}

impl Request {
    pub(super) fn directory(&self) -> bool {
        matches!(self, Self::Directory(_))
    }

    pub(super) fn resolve(self) -> Result<Option<PathBuf>, String> {
        match self {
            Self::Reopen | Self::Quit => Ok(None),
            Self::Directory(path) => {
                validate_path(&path)?;
                let resolved = path
                    .canonicalize()
                    .map_err(|e| format!("无法打开目录 {}：{e}", path.display()))?;
                validate_path(&resolved)?;
                if !resolved.is_dir() {
                    return Err(format!("{} 不是目录", path.display()));
                }
                Ok(Some(resolved))
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    version: u8,
    id: String,
    directory: Option<Vec<u16>>,
    #[serde(default, skip_serializing_if = "is_false")]
    quit: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

pub(super) fn encode(request: &Request, id: String) -> Result<Vec<u8>, String> {
    let directory = match request {
        Request::Reopen | Request::Quit => None,
        Request::Directory(path) => {
            validate_path(path)?;
            Some(path.as_os_str().encode_wide().collect())
        }
    };
    let packet = serde_json::to_vec(&Packet {
        version: if matches!(request, Request::Quit) {
            2
        } else {
            1
        },
        id,
        directory,
        quit: matches!(request, Request::Quit),
    })
    .map_err(|e| e.to_string())?;
    if packet.len() > MAX_PAYLOAD {
        return Err("启动请求过长".into());
    }
    Ok(packet)
}

pub(super) fn decode(bytes: &[u8]) -> Option<(String, Request)> {
    if bytes.len() > MAX_PAYLOAD {
        return None;
    }
    let packet: Packet = serde_json::from_slice(bytes).ok()?;
    if packet.id.is_empty() || packet.id.len() > 64 {
        return None;
    }
    if packet.version == 2 && packet.quit && packet.directory.is_none() {
        return Some((packet.id, Request::Quit));
    }
    if packet.version != 1 || packet.quit {
        return None;
    }
    let request = match packet.directory {
        None => Request::Reopen,
        Some(units) => {
            let path = PathBuf::from(OsString::from_wide(&units));
            validate_path(&path).ok()?;
            Request::Directory(path)
        }
    };
    Some((packet.id, request))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_paths_are_literal_and_files_must_not_be_opened_as_directories() {
        assert_eq!(parse([]).unwrap(), Request::Reopen);
        assert_eq!(
            decode(&encode(&Request::Quit, "quit".into()).unwrap())
                .unwrap()
                .1,
            Request::Quit
        );
        for path in [
            r"C:\",
            r"D:\项目 空格\a&b;$(echo hi)'",
            r"\\server\share\目录",
        ] {
            let request = parse(["--cwd".into(), path.into()]).unwrap();
            assert_eq!(
                decode(&encode(&request, "request1".into()).unwrap())
                    .unwrap()
                    .1,
                request
            );
        }
        for args in [
            vec!["--cwd"],
            vec!["--cwd", ""],
            vec!["--cwd", "C:\\", "--command", "whoami"],
            vec!["--command", "whoami"],
            vec!["--cwd", r"\\.\pipe\test"],
        ] {
            assert!(parse(args.into_iter().map(OsString::from)).is_err());
        }
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("中文 空格 & ' % #");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(
            Request::Directory(folder.clone()).resolve().unwrap(),
            Some(folder.canonicalize().unwrap())
        );
        let file = dir.path().join("file");
        std::fs::write(&file, []).unwrap();
        assert!(Request::Directory(file).resolve().is_err());
        assert!(
            Request::Directory(dir.path().join("missing"))
                .resolve()
                .is_err()
        );
    }
    #[test]
    fn malformed_or_foreign_protocols_are_rejected_and_utf16_is_preserved() {
        for value in [
            r#"{"version":2,"id":"x","directory":null}"#,
            r#"{"version":1,"id":"x","directory":null,"quit":true}"#,
            r#"{"version":2,"id":"x","directory":[67,58,92],"quit":true}"#,
            r#"{"version":1,"id":"","directory":null}"#,
            r#"{"version":1,"id":"x","directory":null,"command":"calc"}"#,
            r#"{"version":1,"id":"x","directory":[0]}"#,
        ] {
            assert!(decode(value.as_bytes()).is_none());
        }
        assert!(decode(&vec![b' '; MAX_PAYLOAD + 1]).is_none());
        let path = PathBuf::from(OsString::from_wide(&[67, 58, 92, 0xd800]));
        let request = Request::Directory(path);
        assert_eq!(
            decode(&encode(&request, "x".into()).unwrap()).unwrap().1,
            request
        );
    }
}
