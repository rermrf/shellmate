# Windows 适配

目标是共用 Rust/GPUI 的视图和业务流程，保留 Flyme 12 的浅深主题、卡片、间距和圆角。Windows 使用 Segoe UI 与右侧窗口控制，终端继续使用随包字体。

## 平台边界

| 能力 | Windows 实现 |
|---|---|
| 窗口 | GPUI caption hitbox；系统拖动、最大化、Snap 与关闭事件，保留应用的任务关闭确认 |
| 托盘 | Windows 原生通知区域图标；左键恢复窗口，右键打开共用会话菜单；Explorer 重启后重新注册 |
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

远程 SSH/SFTP/转发/监控等逻辑共用；Explorer 文件夹上下文菜单未实现。本机监控首版包含概览、进程、端口、服务与 Docker 页；无法确认端口所属进程身份时保留端口显示并禁用进程操作。服务操作在执行前复核配置和状态；普通账户无法操作的服务显示具体原因，不自动提权。Windows 事件日志和服务启动类型修改暂未接入。Mosh 仍需要用户提供可运行的本机 mosh-client。Finder、Touch ID 和 macOS 菜单栏图标不在 Windows 中显示。


本机 Docker 使用 Docker Desktop / Docker CLI，支持容器列表、Compose 分组、CPU/内存统计、磁盘用量、日志、启动/停止/重启/删除，以及悬空镜像清理。后台命令直接传递参数，不经过 PowerShell 或 cmd，也不打开终端窗口；日志同时读取 stdout/stderr。统计流只在 Docker 页可见时运行，窗口隐藏、监控关闭或日志收起时会结束对应命令及其子进程。

探测遵循 Docker CLI 当前 context，确认是本机命名管道后固定该连接地址；远程 TCP/SSH context 不作为本机 Docker 管理，页面会提示切回本机引擎。每次操作保留所选容器 ID，避免同名容器重建后误操作。点击容器的「终端」会新开本机终端：Linux 容器进入 sh/bash，Windows 容器进入 cmd.exe。此功能不安装或启动 Docker Desktop。

关闭最后一个窗口默认保持运行：启用托盘图标时隐藏到托盘，终端、SSH、转发与 AI 任务继续执行；最小化按钮仍进入任务栏。设置中可以选择关闭时退出，仍遵循已有的退出确认。关闭其他含会话窗口时沿用询问／移到其他窗口／断开策略。禁用托盘或托盘不可用时，关闭最后一个窗口会退回任务栏最小化；关闭前会重新确认托盘可用性；隐藏期间移除托盘或恢复注册失败，会先恢复窗口，避免失去操作入口。运行期间每 15 秒检查托盘可用性，Explorer 未重启但托盘已消失时也会恢复隐藏窗口。隐藏窗口暂停显示与本机监控采集，恢复后重新同步。托盘右键菜单使用 Windows 原生样式，应用内设置和标题栏继续共用 Flyme 12 风格。

## 验证

- 在 macOS 上运行工作区 Clippy 与测试，检查共享代码回归。
- Windows 托盘测试使用真实 Win32 接收窗口与菜单，模拟 Shell 注册失败、版本协商失败和 Explorer 重启，验证恢复消息、重试、鼠标/键盘回调、负坐标、菜单文字和资源释放；共享关闭策略测试覆盖托盘不可用时保留恢复入口。
- Windows 原生 Docker CLI 替身测试覆盖中文/空格/单引号路径、参数完整性、列表/统计/日志/操作、故障恢复、context 隔离、后台无控制台窗口、进程树退出及 PowerShell 5.1/7 交互命令；真实 Docker Desktop 与容器交互仍需 Windows 实机验收。
- 对 `x86_64-pc-windows-msvc` 运行全工作区、全部 target 的交叉类型检查和 Clippy。
- 本地交叉类型检查没有链接 Windows 可执行程序，GPUI 的资源编译步骤需要 Windows SDK 资源编译器；真实资源、HLSL 着色器编译与最终链接由 Windows 工作流执行。
- Windows 工作流运行共享库测试，以及本机监控可见性与进程身份校验、真实 TCP/UDP 双栈端口采集、端口与服务页生命周期、临时 SCM 服务的启动／重启／停止及清理、ConPTY / PowerShell 目录与完成标记、后台输出退出码、取消与路径测试，生成带项目图标的便携包。
- 使用真实 Windows 桌面完成最终视觉验收：浅/深主题，100%/150%/200% DPI，最大化/恢复/Snap，多窗口标签拖动，托盘隐藏/恢复与 Explorer 重启、退出确认，中文 IME，SSH 与本机并用，后台服务停止，重启恢复。交叉检查不能替代这部分验收。

便携包构建静态链接 MSVC 运行库，避免要求用户额外安装 VC++ Redistributable。构建命令见 `scripts/build-windows.ps1`，Windows 常规检查见 `.github/workflows/windows.yml`，后续标签发版会同时包含 Windows zip 与 macOS dmg。
