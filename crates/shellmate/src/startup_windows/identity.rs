//! Scope the instance to a Windows user and the selected host database, independent of exe location.
use sha2::{Digest, Sha256};
use std::{
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Security::{GetLengthSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub(super) fn scope(database: &Path) -> Result<String, String> {
    let path = canonical_future_path(database).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    digest.update(user_sid().map_err(|e| e.to_string())?);
    for unit in path.as_os_str().encode_wide() {
        // Canonicalize resolves existing aliases; fold ASCII drive/path case for not-yet-created files.
        let unit = if (65..=90).contains(&unit) {
            unit + 32
        } else {
            unit
        };
        digest.update(unit.to_le_bytes());
    }
    Ok(hex::encode(digest.finalize()))
}

fn canonical_future_path(path: &Path) -> io::Result<PathBuf> {
    let mut parent = std::path::absolute(path)?;
    let mut missing = Vec::new();
    let mut resolved = loop {
        match parent.canonicalize() {
            Ok(path) => break path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let name = parent.file_name().ok_or(error)?.to_owned();
                missing.push(name);
                if !parent.pop() {
                    return Err(io::Error::other("无法定位配置目录"));
                }
            }
            Err(error) => return Err(error),
        }
    };
    for name in missing.into_iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

fn user_sid() -> io::Result<Vec<u8>> {
    // SAFETY: all token buffers live until their SID has been copied; the handle is always closed.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = (|| {
            let mut size = 0;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
            let mut buffer = vec![0u8; size as usize];
            if GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let user = std::ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>());
            Ok(std::slice::from_raw_parts(
                user.User.Sid.cast::<u8>(),
                GetLengthSid(user.User.Sid) as usize,
            )
            .to_vec())
        })();
        CloseHandle(token);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_is_stable_before_and_after_profile_creation_and_separates_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("profile").join("shellmate.db");
        let before = scope(&database).unwrap();
        std::fs::create_dir(database.parent().unwrap()).unwrap();
        std::fs::write(&database, []).unwrap();
        assert_eq!(scope(&database).unwrap(), before);
        assert_ne!(scope(&temp.path().join("other.db")).unwrap(), before);
        assert_eq!(
            scope(&database.parent().unwrap().join(".").join("shellmate.db")).unwrap(),
            before
        );
    }
}
