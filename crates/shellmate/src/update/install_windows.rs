//! Windows distributions currently update through the release page.
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
pub fn target() -> Result<(PathBuf, String)> {
    bail!("Windows 请下载新版安装包覆盖升级；便携版需先退出 Shellmate，再解压替换程序。连接配置和会话数据会保留。")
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
