//! Windows staging and a detached updater. The installed executable is never replaced by GPUI.
#[path = "install_windows/registration.rs"]
mod registration;
#[path = "install_windows/worker.rs"]
mod worker;

use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

pub(crate) use worker::{handle_cli, take_failure};

pub(crate) fn installed() -> Result<bool> {
    registration::matches(&std::env::current_exe().context("无法定位当前程序")?)
}

pub fn target() -> Result<(PathBuf, String)> {
    let exe = std::env::current_exe().context("无法定位当前程序")?;
    let mode = if registration::matches(&exe)? {
        "installed"
    } else {
        "portable"
    };
    Ok((exe, mode.into()))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Staged {
    pub bundle: PathBuf,
    pub(crate) package: PathBuf,
    version: String,
    hash: [u8; 32],
    size: u64,
    portable: bool,
}

pub fn stage_download(
    path: &Path,
    bundle: PathBuf,
    version: Version,
    mode: String,
    hash: [u8; 32],
    size: u64,
) -> Result<Staged> {
    ensure!(
        matches!(mode.as_str(), "installed" | "portable"),
        "更新目标无效"
    );
    ensure!(
        version > Version::parse(super::VERSION)?,
        "更新版本必须高于当前版本"
    );
    let staged = Staged {
        bundle,
        package: path.to_owned(),
        version: version.to_string(),
        hash,
        size,
        portable: mode == "portable",
    };
    staged.verify()?;
    Ok(staged)
}

impl Staged {
    pub(crate) fn portable(&self) -> bool {
        self.portable
    }
    pub(crate) fn verify(&self) -> Result<File> {
        ensure!(
            Version::parse(&self.version)? > Version::parse(super::VERSION)?,
            "更新版本已失效，请重新检查更新"
        );
        let suffix = if self.portable { ".zip" } else { "-setup.exe" };
        let expected = format!("Shellmate-{}-windows-x64{suffix}", self.version);
        ensure!(
            self.package.is_absolute()
                && self
                    .package
                    .file_name()
                    .is_some_and(|name| name == expected.as_str()),
            "更新文件名称或位置无效"
        );
        ensure!(
            self.bundle.is_absolute() && self.bundle.is_file(),
            "原程序已移动，请重新检查更新"
        );
        ensure!(
            registration::matches(&self.bundle)? != self.portable,
            "安装位置已变化，请重新检查更新"
        );
        let mut file = verified_file(&self.package, &self.hash, self.size)?;
        if !self.portable {
            verify_pe(&mut file)?;
        }
        Ok(file)
    }
    /// Runs off the UI thread. A ready child owns its own copy before the caller may quit.
    pub(crate) fn handoff(&self) -> Result<worker::Handoff> {
        ensure!(!self.portable, "便携版请解压下载的 ZIP 更新");
        worker::start(self)
    }
}

fn verified_file(path: &Path, expected: &[u8; 32], size: u64) -> Result<File> {
    ensure!(fs::symlink_metadata(path)?.is_file(), "更新文件无效");
    // Deny writes and deletion from validation until the installer has completed.
    let mut file = File::options()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(path)
        .context("无法锁定更新文件")?;
    ensure!(
        file.metadata()?.len() == size,
        "更新文件大小已变化，请重新下载"
    );
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    ensure!(
        <[u8; 32]>::from(digest.finalize()) == *expected,
        "更新文件校验失败，请重新下载"
    );
    file.rewind()?;
    Ok(file)
}

fn verify_pe(file: &mut File) -> Result<()> {
    let mut header = [0u8; 64];
    file.read_exact(&mut header)
        .context("安装包不是有效的 Windows 程序")?;
    ensure!(&header[..2] == b"MZ", "安装包格式无效");
    let offset = u32::from_le_bytes(header[60..64].try_into().unwrap()) as u64;
    ensure!(
        offset <= file.metadata()?.len().saturating_sub(6),
        "安装包格式无效"
    );
    file.seek(SeekFrom::Start(offset))?;
    let mut signature = [0u8; 6];
    file.read_exact(&mut signature)?;
    ensure!(
        &signature[..4] == b"PE\0\0"
            && matches!(
                u16::from_le_bytes(signature[4..].try_into().unwrap()),
                0x14c | 0x8664
            ),
        "安装包架构无效"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn integrity_validation_rejects_mutation_size_and_non_pe_files() {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("setup.exe");
        fs::write(&package, b"untrusted").unwrap();
        let hash: [u8; 32] = Sha256::digest(b"untrusted").into();
        assert!(verified_file(&package, &hash, 9).is_ok());
        assert!(verified_file(&package, &hash, 10).is_err());
        assert!(verified_file(&package, &[0; 32], 9).is_err());
        let mut held = verified_file(&package, &hash, 9).unwrap();
        assert!(verify_pe(&mut held).is_err());
        assert!(fs::write(&package, b"changed!!").is_err());
        assert!(fs::remove_file(&package).is_err());
        drop(held);
        fs::write(&package, b"changed!!").unwrap();
        assert!(verified_file(&package, &hash, 9).is_err());
        let current = std::env::current_exe().unwrap();
        assert!(verify_pe(&mut File::open(current).unwrap()).is_ok());
    }
}
