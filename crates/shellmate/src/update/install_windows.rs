//! Portable Windows distributions update through the release page. Never run macOS installers.
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
pub fn target() -> Result<(PathBuf, String)> {
    bail!("Windows 便携版请下载新版，退出 Shellmate 后解压替换程序；主机和会话数据会保留。")
}
pub struct Staged {
    pub bundle: PathBuf,
}
pub fn stage(_: &Path, _: PathBuf, _: semver::Version, _: String) -> Result<Staged> {
    target()?;
    unreachable!()
}
impl Staged {
    pub fn install(&self) -> Result<()> {
        target()?;
        unreachable!()
    }
}
pub fn relaunch(_: &Path) -> Result<()> {
    target()?;
    unreachable!()
}
