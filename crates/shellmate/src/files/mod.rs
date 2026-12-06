//! The 文件 panel, shared by local terminals and SFTP sessions.

pub mod draw;
pub mod format;
#[cfg_attr(windows, path="local_windows.rs")]
pub(crate) mod local;
mod local_copy;
#[cfg(windows)] mod local_path;
#[cfg(debug_assertions)]
#[cfg_attr(windows, path="local_fixture_windows.rs")]
pub(crate) mod local_fixture;
mod source;
pub mod model;
pub mod panel;
pub mod queue_card;
pub mod transfers;
