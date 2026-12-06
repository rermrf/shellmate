//! Explicit, per-user static shell verbs. No elevation and no command-shell interpolation.
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
    UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify},
};

const ROOT: &str = r"Software\Classes";
const OWNER: &str = "Shellmate.ContextMenu.v1";
const VERBS: [(&str, &str); 3] = [
    (r"Directory\shell\Shellmate", "%1"),
    (r"Directory\Background\shell\Shellmate", "%V"),
    (r"Drive\shell\Shellmate", "%1"),
];
const VALUES: [&str; 6] = [
    "",
    "Icon",
    "MultiSelectModel",
    "ShellmateOwner",
    "ShellmateExecutable",
    "LegacyDisable",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Disabled,
    Enabled,
    NeedsRepair,
}

pub(crate) fn status() -> Result<Status, String> {
    inspect(ROOT, &std::env::current_exe().map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
pub(crate) fn set_enabled(enabled: bool) -> Result<Status, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    configure(ROOT, &exe, enabled).map_err(|e| e.to_string())?;
    // SAFETY: notify Explorer of file association changes without passing pointers.
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }
    status()
}
fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}
fn command(exe: &Path, placeholder: &str) -> OsString {
    let mut result = OsString::from("\"");
    result.push(exe);
    result.push(format!("\" --cwd \"{placeholder}\\.\""));
    // The appended \. keeps root paths (C:\) from escaping the closing argv quote.
    result
}
fn icon(exe: &Path) -> OsString {
    let mut value = OsString::from("\"");
    value.push(exe);
    value.push("\",0");
    value
}
fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
#[derive(Clone)]
struct Value {
    kind: u32,
    data: Vec<u8>,
}
impl Key {
    fn open(path: &str) -> io::Result<Option<Self>> {
        let mut key = null_mut();
        let code = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide(path).as_ptr(),
                0,
                KEY_READ | KEY_WRITE,
                &mut key,
            )
        };
        match code {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            _ => {
                check(code)?;
                Ok(Some(Self(key)))
            }
        }
    }
    fn create(path: &str) -> io::Result<Self> {
        let mut key = null_mut();
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(path).as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                null(),
                &mut key,
                null_mut(),
            )
        })?;
        Ok(Self(key))
    }
    fn read(&self, name: &str) -> io::Result<Option<Value>> {
        let mut size = 0;
        let mut kind = 0;
        let name = wide(name);
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        if size > 256 * 1024 {
            return Err(io::Error::other("右键入口数据异常"));
        }
        let mut data = vec![0; size as usize];
        check(unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        })?;
        data.truncate(size as usize);
        Ok(Some(Value { kind, data }))
    }
    fn text(&self, name: &str) -> io::Result<Option<OsString>> {
        let Some(value) = self.read(name)? else {
            return Ok(None);
        };
        if value.kind != REG_SZ || value.data.len() % 2 != 0 {
            return Ok(None);
        }
        let mut units: Vec<_> = value
            .data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        if units.pop() != Some(0) || units.contains(&0) {
            return Ok(None);
        }
        Ok(Some(OsString::from_wide(&units)))
    }
    fn write(&self, name: &str, value: Option<&Value>) -> io::Result<()> {
        let name = wide(name);
        if let Some(value) = value {
            check(unsafe {
                RegSetValueExW(
                    self.0,
                    name.as_ptr(),
                    0,
                    value.kind,
                    value.data.as_ptr(),
                    value.data.len() as u32,
                )
            })
        } else {
            let code = unsafe { RegDeleteValueW(self.0, name.as_ptr()) };
            if code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                check(code)
            }
        }
    }
    fn set(&self, name: &str, value: impl AsRef<OsStr>) -> io::Result<()> {
        let data = wide(value).into_iter().flat_map(u16::to_le_bytes).collect();
        self.write(name, Some(&Value { kind: REG_SZ, data }))
    }
    fn owned(&self) -> io::Result<bool> {
        Ok(self.text("ShellmateOwner")?.as_deref() == Some(OsStr::new(OWNER)))
    }
}

fn inspect(root: &str, exe: &Path) -> io::Result<Status> {
    let mut present = 0;
    let mut valid = 0;
    for (verb, placeholder) in VERBS {
        let path = format!(r"{root}\{verb}");
        let Some(key) = Key::open(&path)? else {
            continue;
        };
        present += 1;
        let child = Key::open(&format!(r"{path}\command"))?;
        if key.owned()?
            && key.text("ShellmateExecutable")?.as_deref() == Some(exe.as_os_str())
            && key.read("LegacyDisable")?.is_none()
            && child
                .map(|key| key.text(""))
                .transpose()?
                .flatten()
                .as_deref()
                == Some(command(exe, placeholder).as_os_str())
        {
            valid += 1;
        }
    }
    Ok(if present == 0 {
        Status::Disabled
    } else if valid == VERBS.len() {
        Status::Enabled
    } else {
        Status::NeedsRepair
    })
}

struct Saved {
    path: String,
    values: Option<Vec<Option<Value>>>,
    command: Option<Option<Value>>,
}
impl Saved {
    fn capture(path: String) -> io::Result<Self> {
        let values = match Key::open(&path)? {
            None => None,
            Some(key) => {
                if !key.owned()? {
                    return Err(io::Error::other("同名右键入口不属于 Shellmate，未修改。"));
                }
                Some(
                    VALUES
                        .iter()
                        .map(|name| key.read(name))
                        .collect::<io::Result<_>>()?,
                )
            }
        };
        let command = Key::open(&format!(r"{path}\command"))?
            .map(|key| key.read(""))
            .transpose()?;
        Ok(Self {
            path,
            values,
            command,
        })
    }
    fn restore(&self) -> io::Result<()> {
        let Some(values) = &self.values else {
            return remove(&self.path);
        };
        let key = Key::create(&self.path)?;
        for (name, value) in VALUES.iter().zip(values) {
            key.write(name, value.as_ref())?;
        }
        let path = format!(r"{}\command", self.path);
        if let Some(value) = &self.command {
            Key::create(&path)?.write("", value.as_ref())?;
        } else {
            remove(&path)?;
        }
        Ok(())
    }
}
fn remove(path: &str) -> io::Result<()> {
    let code = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(path).as_ptr()) };
    if matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        Ok(())
    } else {
        check(code)
    }
}

fn configure(root: &str, exe: &Path, enabled: bool) -> io::Result<()> {
    if !exe.is_absolute() || exe.as_os_str().encode_wide().any(|c| c == 0 || c == 34) {
        return Err(io::Error::other("应用路径无效"));
    }
    // Preflight every key before changing anything. Never overwrite another application's entry.
    let saved = VERBS
        .iter()
        .map(|(verb, _)| Saved::capture(format!(r"{root}\{verb}")))
        .collect::<io::Result<Vec<_>>>()?;
    if !enabled {
        for snapshot in &saved {
            if snapshot.values.is_some() {
                remove(&snapshot.path)?;
            }
        }
        return Ok(());
    }
    let result: io::Result<()> = (|| {
        for (snapshot, (_, placeholder)) in saved.iter().zip(VERBS) {
            let key = Key::create(&snapshot.path)?;
            key.set("LegacyDisable", "")?;
            key.set("ShellmateOwner", OWNER)?;
            key.set("ShellmateExecutable", exe)?;
            key.set("", "在 Shellmate 中打开")?;
            key.set("Icon", icon(exe))?;
            key.set("MultiSelectModel", "Single")?;
            Key::create(&format!(r"{}\command", snapshot.path))?
                .set("", command(exe, placeholder))?;
        }
        for snapshot in &saved {
            Key::create(&snapshot.path)?.write("LegacyDisable", None)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback = Vec::new();
        for snapshot in saved.iter().rev() {
            if let Err(e) = snapshot.restore() {
                rollback.push(e.to_string());
            }
        }
        return Err(io::Error::other(format!(
            "无法更新右键入口：{error}{}",
            if rollback.is_empty() {
                String::new()
            } else {
                format!("；恢复未完成：{}", rollback.join("，"))
            }
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(String);
    impl Drop for Fixture {
        fn drop(&mut self) {
            remove(&self.0).unwrap();
        }
    }
    #[test]
    fn registration_is_per_user_repairable_and_only_removes_owned_entries() {
        let fixture = Fixture(format!(
            r"Software\Shellmate.Tests\{}",
            shellmate_core::HostId::generate()
        ));
        let root = &fixture.0;
        let exe = Path::new(r"C:\中文 空格 & ' %\Shellmate.exe");
        assert_eq!(inspect(root, exe).unwrap(), Status::Disabled);
        configure(root, exe, true).unwrap();
        assert_eq!(inspect(root, exe).unwrap(), Status::Enabled);
        let moved = Path::new(r"D:\new\Shellmate.exe");
        assert_eq!(inspect(root, moved).unwrap(), Status::NeedsRepair);
        configure(root, moved, true).unwrap();
        assert_eq!(inspect(root, moved).unwrap(), Status::Enabled);
        let key = Key::open(&format!(r"{root}\{}", VERBS[0].0))
            .unwrap()
            .unwrap();
        key.set("Unrelated", "keep").unwrap();
        let snapshots = VERBS
            .iter()
            .map(|(verb, _)| Saved::capture(format!(r"{root}\{verb}")).unwrap())
            .collect::<Vec<_>>();
        configure(root, exe, true).unwrap();
        for snapshot in snapshots {
            snapshot.restore().unwrap();
        }
        assert_eq!(inspect(root, moved).unwrap(), Status::Enabled);
        assert_eq!(key.text("Unrelated").unwrap(), Some("keep".into()));
        drop(key);
        configure(root, moved, false).unwrap();
        assert_eq!(inspect(root, moved).unwrap(), Status::Disabled);
        let foreign = Key::create(&format!(r"{root}\{}", VERBS[1].0)).unwrap();
        foreign.set("", "foreign").unwrap();
        assert!(configure(root, exe, true).is_err());
        assert!(configure(root, exe, false).is_err());
        assert_eq!(foreign.text("").unwrap(), Some("foreign".into()));
    }
    #[test]
    fn registry_command_does_not_use_a_shell_and_keeps_root_quote_closed() {
        let exe = Path::new(r"C:\App & Tools\Shellmate.exe");
        assert_eq!(
            command(exe, "%V"),
            OsStr::new(r#""C:\App & Tools\Shellmate.exe" --cwd "%V\.""#)
        );
    }
}
