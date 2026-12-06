# Windows 适配

目标是共用 Rust/GPUI 的视图和业务流程，保留 Flyme 12 的浅深主题、卡片、间距和圆角。Windows 使用 Segoe UI 与右侧窗口控制，终端继续使用随包字体。

## 平台边界

| 能力 | Windows 实现 |
|---|---|
| 窗口 | GPUI caption hitbox；系统拖动、最大化、Snap 与关闭事件，保留应用的任务关闭确认 |
| 本机终端 | portable-pty 的 ConPTY；优先 PowerShell 7，回退 Windows PowerShell；不传 POSIX `-l` |
| Shell 集成 | 正常加载用户 profile，再挂接 prompt / PSReadLine，发送 OSC 7、133；不替换用户历史路径或上下键 |
| 后台命令 | PowerShell / cmd / POSIX 分别生成参数；Windows suspended spawn → Job Object → resume，取消时结束整个任务树 |
| 独立 PTY | 与本机终端相同 ConPTY，Job Object 清理；保持既有可见查看器、TUI 输入和停止流程 |
| AI 终端执行 | PowerShell 专用完成标记；终端资源包含本机 OS 与 shell；本机盘符路径和远程 POSIX 路径分别验证 |
| 补全 | 保留历史补全；PowerShell 路径解析、反引号转义、单引号加倍，不使用 POSIX 反斜线转义 |
| 文件 | Windows 本机路径、盘符/UNC 根目录、文件身份检查、文本冲突保护、回收站、资源管理器定位 |
| 凭据 | 现有 keyring 的 Windows 凭据管理器后端，主密码加密库保持共用 |
| SSH Agent | OpenSSH `\\.\pipe\openssh-ssh-agent` 命名管道 |
| 数据 | `%LOCALAPPDATA%\Shellmate`，日志和更新缓存位于子目录；仍允许环境变量覆盖 |
| 本机监控 | 原生 CPU／各核心、内存、磁盘、网络速率和进程列表；结束进程与降低优先级使用 Windows API，检查进程身份 |
| 本机端口 | 原生 IP Helper 枚举 TCP 监听与 UDP 绑定端口，支持 IPv4/IPv6、搜索、排序、复制地址、打开浏览器与结束所属进程；仅在端口页可见时采集 |
| 本机服务 | 原生 SCM 服务列表，支持状态、启动类型、PID、搜索与筛选；按实际权限启动、停止、重启，重启等待停止完成；启动类型只读，不级联停止依赖服务 |
| 自动更新 | 保留版本检查；便携版引导到下载页替换，暂不做运行中 exe 的自替换 |

远程 SSH/SFTP/转发/监控等逻辑共用；Windows 托盘和 Explorer 上下文菜单未实现。本机监控首版包含概览、进程、端口与服务页；无法确认端口所属进程身份时保留端口显示并禁用进程操作。服务操作在执行前复核配置和状态；普通账户无法操作的服务显示具体原因，不自动提权。Windows 事件日志、服务启动类型修改和本机 Docker 管理暂未接入。Mosh 仍需要用户提供可运行的本机 mosh-client。Finder、Touch ID 和 macOS 菜单栏图标不在 Windows 中显示。

## 验证

- 在 macOS 上运行工作区 Clippy 与测试，检查共享代码回归。
- 对 `x86_64-pc-windows-msvc` 运行全工作区、全部 target 的交叉类型检查和 Clippy。
- 本地交叉类型检查没有链接 Windows 可执行程序，GPUI 的资源编译步骤需要 Windows SDK 资源编译器；真实资源、HLSL 着色器编译与最终链接由 Windows 工作流执行。
- Windows 工作流运行共享库测试，以及本机监控可见性与进程身份校验、真实 TCP/UDP 双栈端口采集、端口与服务页生命周期、临时 SCM 服务的启动／重启／停止及清理、ConPTY / PowerShell 目录与完成标记、后台输出退出码、取消与路径测试，生成带项目图标的便携包。
- 使用真实 Windows 桌面完成最终视觉验收：浅/深主题，100%/150%/200% DPI，最大化/恢复/Snap，多窗口标签拖动，中文 IME，SSH 与本机并用，后台服务停止，重启恢复。交叉检查不能替代这部分验收。

便携包构建静态链接 MSVC 运行库，避免要求用户额外安装 VC++ Redistributable。构建命令见 `scripts/build-windows.ps1`，Windows 常规检查见 `.github/workflows/windows.yml`，后续标签发版会同时包含 Windows zip 与 macOS dmg。
