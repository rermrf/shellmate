//! Windows service semantics shared with the UI, without a Windows dependency.
use crate::commands::ServiceAction;

/// SCM service states, including transitions in which another operation must wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Not running.
    Stopped,
    /// Start request in progress.
    Starting,
    /// Stop request in progress.
    Stopping,
    /// Running normally.
    Running,
    /// Resume request in progress.
    Continuing,
    /// Pause request in progress.
    Pausing,
    /// Paused, but still stoppable when the service accepts it.
    Paused,
    /// Unavailable or unrecognized native value.
    Unknown,
}
impl State {
    /// Text displayed in the service list and detail.
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => "已停止",
            Self::Starting => "正在启动",
            Self::Stopping => "正在停止",
            Self::Running => "运行中",
            Self::Continuing => "正在继续",
            Self::Pausing => "正在暂停",
            Self::Paused => "已暂停",
            Self::Unknown => "状态未知",
        }
    }
}

/// Startup configuration is displayed read-only; disabling a Windows service also blocks manual starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    /// Started automatically at boot.
    Automatic,
    /// Automatic start delayed until after boot.
    Delayed,
    /// Started on demand.
    Manual,
    /// Starting is blocked until configuration changes.
    Disabled,
    /// Started by the system during boot.
    System,
    /// Unavailable or unrecognized native value.
    Unknown,
}
impl Startup {
    /// Short startup label for the compact list column.
    pub fn list_label(self) -> &'static str {
        if self == Self::Delayed {
            "延迟自启"
        } else {
            self.label()
        }
    }
    /// Text displayed in the service list and detail.
    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "自动",
            Self::Delayed => "自动（延迟启动）",
            Self::Manual => "手动",
            Self::Disabled => "已禁用",
            Self::System => "系统启动",
            Self::Unknown => "未知",
        }
    }
}

/// Configuration rechecked on the opened service handle before an action is dispatched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Executable and arguments from SCM.
    pub binary: String,
    /// Service logon account.
    pub account: String,
    /// Native service type flags.
    pub service_type: u32,
}

/// Native service details and the current user's per-service access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeService {
    /// Human-readable service name.
    pub display_name: String,
    /// Current SCM state.
    pub state: State,
    /// Configured startup mode.
    pub startup: Startup,
    /// Configuration used to revalidate a selected action.
    pub identity: Option<Identity>,
    /// Whether the current user may start and query this service.
    pub can_start: bool,
    /// Whether stop is accepted and permitted for the current user.
    pub can_stop: bool,
}
impl NativeService {
    /// Why an action is unavailable, or `None` when it can be offered.
    pub fn unavailable(&self, action: ServiceAction) -> Option<&'static str> {
        use ServiceAction::*;
        if !matches!(action, Start | Stop | Restart) {
            return Some("Windows 服务仅支持启动、停止和重启");
        }
        if self.identity.is_none() {
            return Some("无法读取服务配置，请使用有权限的账户运行 Shellmate");
        }
        if !matches!(self.state, State::Running | State::Stopped | State::Paused) {
            return Some("服务正在切换状态或状态未知，请稍后重试");
        }
        if action == Start && self.state != State::Stopped {
            return Some("服务已启动");
        }
        if action == Stop && self.state == State::Stopped {
            return Some("服务已经停止");
        }
        if matches!(action, Start | Restart) {
            if self.startup == Startup::Disabled {
                return Some("此服务已被禁用，无法启动");
            }
            if !self.can_start {
                return Some("当前账户没有启动此服务的权限");
            }
        }
        if matches!(action, Stop | Restart) && self.state != State::Stopped && !self.can_stop {
            return Some("此服务不接受停止操作，或当前账户没有停止权限");
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ServiceAction::*;
    fn service() -> NativeService {
        NativeService {
            display_name: "示例服务".into(),
            state: State::Running,
            startup: Startup::Automatic,
            identity: Some(Identity {
                binary: "example.exe".into(),
                account: "LocalSystem".into(),
                service_type: 16,
            }),
            can_start: true,
            can_stop: true,
        }
    }
    #[test]
    fn actions_follow_state_configuration_and_individual_permissions() {
        let mut native = service();
        assert!(native.unavailable(Start).is_some());
        assert!(native.unavailable(Restart).is_none());
        native.can_stop = false;
        assert!(native.unavailable(Stop).is_some());
        assert!(native.unavailable(Restart).is_some());
        native.state = State::Stopped;
        assert!(native.unavailable(Start).is_none());
        assert!(native.unavailable(Restart).is_none());
        assert!(native.unavailable(Stop).is_some());
        native.startup = Startup::Disabled;
        assert!(native.unavailable(Start).is_some());
        native.state = State::Running;
        native.can_stop = true;
        assert!(native.unavailable(Stop).is_none());
        native.state = State::Paused;
        assert!(native.unavailable(Start).is_some());
        assert!(native.unavailable(Stop).is_none());
        for state in [
            State::Starting,
            State::Stopping,
            State::Continuing,
            State::Pausing,
            State::Unknown,
        ] {
            native.state = state;
            for action in [Start, Restart, Stop] {
                assert!(native.unavailable(action).is_some());
            }
        }
        native = service();
        native.identity = None;
        assert!(native.unavailable(Restart).is_some());
        for action in [Reload, Enable, Disable] {
            assert!(service().unavailable(action).is_some());
        }
    }
}
