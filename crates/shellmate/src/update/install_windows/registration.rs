//! The uninstall registration must point to the running copy; a portable copy is never converted.
use anyhow::{Context, Result};
use std::{
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};

pub(super) const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{5D858A18-E720-40F0-AD8F-75EB14640ED9}_is1";

pub(super) fn matches(exe: &Path) -> Result<bool> {
    matches_key(exe, KEY)
}
fn matches_key(exe: &Path, key: &str) -> Result<bool> {
    let Some(location) = read(key, "InstallLocation")? else {
        return Ok(false);
    };
    let registered = Path::new(&location).join("Shellmate.exe");
    Ok(registered.is_file()
        && Path::new(&location).join("unins000.exe").is_file()
        && same_file::is_same_file(&registered, exe).unwrap_or(false))
}
fn read(key: &str, name: &str) -> Result<Option<std::ffi::OsString>> {
    let wide = |s: &str| {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let (key, name) = (wide(key), wide(name));
    let mut data = vec![0u16; 32768];
    let mut bytes = (data.len() * 2) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    if code != ERROR_SUCCESS {
        return Err(std::io::Error::from_raw_os_error(code as i32))
            .context("无法读取当前用户安装信息");
    }
    data.truncate(bytes as usize / 2);
    if data.last() == Some(&0) {
        data.pop();
    }
    Ok(Some(std::ffi::OsString::from_wide(&data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    #[test]
    fn registration_matches_only_the_installed_copy_and_requires_an_uninstaller() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("中文 空格");
        std::fs::create_dir(&dir).unwrap();
        let exe = dir.join("Shellmate.exe");
        std::fs::write(&exe, []).unwrap();
        let other = temp.path().join("Shellmate.exe");
        std::fs::write(&other, []).unwrap();
        let path = format!(r"Software\Shellmate.Tests\Update.{}", std::process::id());
        let wide: Vec<_> = path.encode_utf16().chain(Some(0)).collect();
        let mut key = ptr::null_mut();
        unsafe {
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide.as_ptr(),
                    0,
                    ptr::null(),
                    0,
                    KEY_WRITE | KEY_WOW64_64KEY,
                    ptr::null(),
                    &mut key,
                    ptr::null_mut()
                ),
                ERROR_SUCCESS
            );
            let value: Vec<_> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
            assert_eq!(
                RegSetValueExW(
                    key,
                    windows_sys::core::w!("InstallLocation"),
                    0,
                    REG_SZ,
                    value.as_ptr().cast(),
                    (value.len() * 2) as u32
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(key);
        }
        assert!(!matches_key(&exe, &path).unwrap());
        std::fs::write(dir.join("unins000.exe"), []).unwrap();
        assert!(matches_key(&exe, &path).unwrap());
        assert!(!matches_key(&other, &path).unwrap());
        unsafe {
            assert_eq!(
                RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr()),
                ERROR_SUCCESS
            );
        }
        assert!(!matches_key(&exe, &path).unwrap());
    }
}
