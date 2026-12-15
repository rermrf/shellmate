<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="crates/shellmate/assets/app-icon/dock-dark.png">
    <img alt="Shellmate 图标" src="crates/shellmate/assets/app-icon/dock-light.png" width="128" height="128">
  </picture>
</p>

<h1 align="center">Shellmate</h1>

<p align="center">
  一款基于 GPUI 的原生 SSH 客户端，支持 macOS 与 Windows：终端、文件、端口转发、服务器监控和 AI 助手集中在一个窗口里。<br>
  基于 Rust 与 <a href="https://github.com/zed-industries/zed/tree/main/crates/gpui">GPUI</a> 编写，完全原生渲染，不依赖 WebView。
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/hero-dark.png">
  <img alt="Shellmate 主界面" src="docs/images/hero.png">
</picture>

> 文中截图均使用内置的演示数据，主机名、地址和输出都是虚构的。

## 目录

- [功能一览](#功能一览)
- [安装](#安装)
- [快速上手](#快速上手)
- [功能详解](#功能详解)
- [键盘快捷键](#键盘快捷键)
- [数据与隐私](#数据与隐私)
- [从源码构建](#从源码构建)
- [开发](#开发)
- [许可证](#许可证)

## 功能一览

| 方面 | 内容 |
|---|---|
| 连接 | SSH、Mosh、Telnet、串口、本机终端；ProxyJump 跳板机、ProxyCommand、系统代理（含 PAC 和 WPAD）与指定 SOCKS5 / HTTP CONNECT 代理；密码、私钥、ssh-agent、键盘交互（含双因素验证码） |
| 终端 | 基于 alacritty_terminal 的真彩终端；中文宽字符；滚动缓冲搜索；括号粘贴；选中即复制；分屏；标签显示程序设置的标题；字号可调、按窗口缩放 |
| 提醒与恢复 | 后台标签响铃或发出通知（OSC 9 / OSC 777）、本机长命令结束时提醒，Shellmate 不在前台时发系统通知；重启后恢复窗口和标签 |
| 多窗口 | 标签可拖动排序、拖出成独立窗口、拖进其他窗口合并；连接和终端内容在窗口间移动时保持不断 |
| 主机管理 | 分组、收藏、最近使用；从 `~/.ssh/config` 导入；主机指纹校验 |
| 凭据 | 存入系统凭据存储（macOS 钥匙串 / Windows 凭据管理器），或主密码加密的本地库（Argon2id + XChaCha20-Poly1305），支持 Touch ID 解锁与闲置自动锁定 |
| 文件 | SFTP 浏览、上传下载队列（可续传）、拖拽、内置文本编辑器（冲突检测、原子保存）、跟随终端目录 |
| 端口转发 | 本地 / 远程 / 动态（SOCKS5）转发规则，按主机保存，随连接自动启动 |
| 监控 | Linux 服务器免安装监控：概览、进程、systemd 服务、Docker / Podman；本机 macOS：概览、进程、监听端口、launchd 服务、Docker；本机 Windows：概览、进程、监听端口、Windows 服务、Docker |
| 效率 | 命令面板（含 `user@host` 快速连接）、快捷命令、广播输入、跨主机命令历史、危险命令发送确认 |
| 会话记录 | 录制回放（asciicast v2，可导出 `.cast`）与纯文本会话日志 |
| AI 助手 | OpenAI Chat Completions、Responses 与 Anthropic Messages；多对话并行、子代理、跨终端任务、网页搜索与读取（Tavily / SearXNG）、从 Base URL 获取模型列表、记忆和长任务管理；按审批规则执行命令 |
| 备份 | 加密配置包导出与导入（含导入前差异预览） |
| 更新 | 应用内检查与下载；macOS 和 Windows 安装版支持重启安装，Windows 便携版下载 ZIP；校验 SHA-256，macOS 另核对代码签名 |

## 安装

### macOS

**系统要求**：macOS 13 及以上，Apple 芯片或 Intel 处理器。

1. 从 [Releases](https://github.com/rermrf/shellmate/releases) 下载对应的安装包，打开后把 Shellmate 拖进「应用程序」：
   - Apple 芯片（M1 及以后）：`Shellmate-<版本>-arm64.dmg`，体积更小；
   - Intel 处理器：`Shellmate-<版本>-universal.dmg`，同时包含 Apple 芯片与 Intel 两种架构。
2. 安装包使用项目固定的自签名证书，没有经过 Apple 公证，第一次打开时 macOS 会提示无法验证开发者：
   - macOS 15 及以上：打开「系统设置 → 隐私与安全性」，在页面下方找到 Shellmate，点「仍要打开」并确认；
   - macOS 13 / 14：在「应用程序」里**右键 Shellmate → 打开**，在弹出的对话框中再点「打开」；
   - 若提示「已损坏，无法打开」，在终端执行下面这行后再打开：
     ```sh
     xattr -dr com.apple.quarantine /Applications/Shellmate.app
     ```

   dmg 里也附带了一份「首次打开说明」。
3. 之后的版本可以在应用内更新：Shellmate 启动后和每天会自动检查一次（可在「设置 › 软件更新」关闭），也可以在菜单「Shellmate › 检查更新…」手动检查。有新版本时，标签栏右侧会出现提示，点开即可下载并重启更新。

使用 Mosh 需要本机安装 `mosh-client`（例如 `brew install mosh`），远端安装 `mosh-server`。

### Windows x64

需要 Windows 10 1809 或更高版本和支持 DirectX 11 的显卡。请从 [Releases](https://github.com/rermrf/shellmate/releases/latest) 下载并核对 SHA-256。Windows 版暂未使用 Authenticode 签名。

推荐下载 `Shellmate-<版本>-windows-x64-setup.exe`，默认安装到当前用户，无需管理员权限，提供开始菜单入口和可选桌面快捷方式。也可下载 `Shellmate-<版本>-windows-x64.zip`，解压后打开 `Shellmate.exe`。界面沿用现有主题与布局，窗口控制位于右上角，支持系统拖动、最大化与关闭确认。

新版安装包可覆盖升级，运行中的应用沿用原有退出确认；取消退出时不会替换程序。卸载默认保留配置、凭据、历史和 AI 会话，只清理仍属于该安装位置的快捷方式与右键入口。

重复启动会恢复已有窗口；`Shellmate.exe --cwd "D:\项目\demo"` 会在指定目录新增终端。可在「设置 → 本机终端」开启资源管理器右键菜单；移动便携版后，完全退出旧实例并从新位置启动，即可更新入口，删除前可关闭入口。

默认使用 PATH 中的 PowerShell 7，否则使用系统 Windows PowerShell。本机复制和粘贴为 `Ctrl+Shift+C` / `Ctrl+Shift+V`，`Ctrl+C`、方向键和 `Ctrl+R` 保留给 Shell。用户配置与主机数据位于 `%LOCALAPPDATA%\Shellmate`，更新程序不会覆盖这些数据。

Windows 首版覆盖本机终端、SSH/SFTP、端口转发、远程 Linux 监控、串口/Telnet、AI 与独立 PTY。Finder、Touch ID、macOS 菜单栏图标与 macOS 本机监控属于平台专有功能；Windows 本机监控现支持 CPU、内存、磁盘、网络与进程列表，含结束进程和降低优先级；端口页支持 TCP/UDP、IPv4/IPv6、搜索与定位所属进程。服务页支持原生服务列表、搜索与筛选，以及按权限启动、停止和重启服务。Docker 页支持本机容器列表、资源统计、日志、启停、删除、镜像清理与容器终端；需先安装并启动 Docker Desktop，远程 Docker context 不纳入本机监控。Windows 托盘支持恢复窗口、切换会话和退出；默认关闭最后一个窗口后保持后台运行，可在设置中改为退出，最小化按钮仍进入任务栏。应用内更新沿用同一套界面：安装版下载并校验后选择「安装并重启」，确认退出后由独立更新进程安装并重新打开；取消退出保留下载，不会在以后退出时自动安装。便携版下载并校验 ZIP 后选择「打开文件位置」，退出应用再解压替换，不会自动转成安装版。

## 快速上手

1. **添加主机**：点侧边栏的「新建主机」（⌘N），或「从 ~/.ssh/config 导入」。
2. **连接**：双击主机，或在命令面板（⌘K）里搜主机名；也可以直接输入 `user@host:port` 快速连接，不写入主机列表。
3. **切换面板**：每个 SSH 会话右上角都有「终端 / 文件 / 端口转发 / 监控」四个面板（⌥⌘1–4）。
4. **本机终端**：⌘T 打开。本机会话同样有文件和监控面板。
5. **从访达进入**：在访达的文件夹或空白处右键，选择「进入 Shellmate」，会在该目录打开本机终端；把文件夹拖到 Shellmate 图标上也一样。第一次使用前，需要在「设置 › 本地终端 › 访达右键菜单」点「在系统设置中打开」，启用 Shellmate 的访达扩展。

<img alt="新建主机" src="docs/images/host-editor.png">

## 功能详解

### 终端与会话

- 多标签会话，标签等宽排列，宽度随最长的标题调整，鼠标停在标签栏上时标签不会挪动；标签过多时自动收进「N 个会话」菜单；⌘1–⌘9 直接切换。
- 标签栏的「+」（⇧⌘T）基于当前会话新建同类会话：本机会话在同一目录打开，远程会话连到同一台主机并进入同一目录。
- 标签标题优先显示程序设置的标题（如 Claude Code 的「✳ Claude Code」），否则本机会话显示「目录 — 前台程序」。
- 在 Claude Code、Codex、Vim 等全屏程序里，可以用鼠标滚轮或触控板上下滚动。
- **本次执行**：终端底部打开当前连接的命令记录，查看目录、退出状态与用时，悬浮后可复制命令、复制输出或定位原位置。需 Shell Integration，记录仅驻留内存。动态交互程序不截取画面，超长输出明确标注截取范围，详见[命令记录](docs/plans/terminal-command-records.md)。
- 点击命令展开／折叠单次输出，可搜索、选择复制，或将整次执行／选中片段引用到 AI 输入框。引用不会自动发送，主代理和子代理均可使用；消息保留命令与输出快照，点击可定位原执行，原终端关闭或位置失效后仍可查看快照。
- 关闭标签、窗口或退出时按实际情况确认：空闲的 shell 直接关闭，有程序在运行或有远程连接时才提示。
- 分屏（⌘D）同时查看两个会话，输入焦点清晰标出。
- 断线自动重连，状态显示在标签上；重连后自动恢复文件会话和端口转发。
- 终端内搜索（⌘F / ⌘G / ⇧⌘G）、提示符高亮、括号粘贴、右键粘贴等，可在「设置 › 终端」调整。
- ⌃R 始终交给 shell 自己的反向搜索；应用的跨主机命令历史用 ⌘Y 打开。
- **命令续写**：输入至少两个字符后，用淡色文字显示同主机历史中的匹配命令，优先当前目录。按 → 补全文字，按回车才执行；Tab、上下方向键仍由 shell 处理。可在「设置 › 终端」关闭，⌘⇧空格暂停或恢复当前终端。
- 有建议时，⌥↑ / ⌥↓ 切换历史或路径候选，⌥→ 接受下一个参数，→ 接受全部；引号和转义空格不会被截断。空间足够时显示候选序号，按参数接受后继续显示所选命令的剩余部分。
- 新建本机和 SSH zsh/bash 会话自动加载临时 Shell Integration，不改写用户配置。粘贴单行命令、上下键调出历史、光标回到行尾后，续写会按真实回显恢复；支持输入自动折行，建议不进入终端输出、录制或 Agent 读屏。
- 没有匹配历史时提供路径续写：`cd pro` 补目录，`cat ./REA` 补文件；支持相对路径、绝对路径和 `~/`，空格、中文与引号自动转义。本机使用本机目录，SSH 使用远程 SFTP 元数据，目录优先、同类按名称排序。Tab 仍交给 shell。
- **AI 命令续写**默认关闭，在「设置 › 终端」开启后，历史和路径都无匹配时可由当前 AI 模型补全参数。仅发送当前输入、目录和本机／SSH 类型，不附带终端输出或对话；继续输入会取消请求，按 → 仍只补文字。使用现有 API Key，可能产生费用；更换服务地址会自动关闭，需要重新开启。
- 在「设置 › AI 助手 › 终端 AI 续写」选择跟随主模型或指定独立模型，沿用当前服务地址、协议和 API Key；适合主 Agent 使用强模型、续写使用快速模型。保存续写设置不会更改主模型。
- SSH 不支持集成时使用普通 shell；没有标记的本机终端保留标准提示符和独立 `❯` / `➜` 等符号识别。关闭或清空命令历史也会清除续写缓存。bash 登录配置的兼容范围与禁用集成方式见[支持范围](docs/plans/terminal-ghost-suggestions.md)。
- 终端字号在「设置 › 终端」里调整；⌘+ / ⌘− 临时放大缩小当前窗口，⌘0 回到默认字号。
- 「帮助 › 键盘快捷键」（⌘/）列出全部快捷键。

### 后台提醒

- 你没在看的标签里，程序响铃、发出终端通知（OSC 9 / OSC 777），或本机命令运行超过 30 秒后结束时，标签上会出现小圆点，菜单栏图标和 Dock 图标也会提示；切到这个标签后提醒消失。
- Shellmate 不在前台或窗口已隐藏时，同时发一条系统通知，点通知直接回到那个标签。
- 终端支持焦点报告（DECSET 1004），程序可以据此判断你是否正在看着它。
- 以上都可以在「设置 › 终端」里分别关闭。

### 恢复窗口和标签

- 退出或应用内更新重启后，下次启动会按原样恢复窗口位置、标签顺序和各自的面板：本机会话在原目录重新打开，远程会话重新连接并回到原目录（远端 shell 报告过目录时）。
- 远程标签只在第一次切到时才连接，避免启动时一起弹出密码或验证码；串口标签要按回车才打开。
- 正在运行的程序和屏幕内容不会恢复。可在「设置 › 连接与保活」关闭此功能。

### 多窗口

- 「会话 › 新建窗口」（⇧⌘N）打开新窗口；每个窗口有自己的侧边栏、AI 助手、快捷命令、广播和分屏。
- 拖动标签：在标签栏内调整顺序；拖离标签栏松手，在松手位置成为独立窗口；拖到其他窗口的标签栏，按插入位置合并进去。窗口只有一个标签时，拖标签就是拖动整个窗口。
- 也可以在标签右键菜单里选「移到新窗口」或「移到窗口 ›」。会话在窗口间移动时，SSH 连接、终端内容和文件、监控面板的状态都会保留。
- 关闭一个还有其他窗口、且里面有会话的窗口时，可以按需询问、把会话移到其他窗口，或直接断开并关闭（「设置 › 连接与保活 › 关闭含会话的窗口」）。关闭最后一个窗口仍按「关闭窗口时」的设置处理。

<img alt="分屏" src="docs/images/split.png">

### 主机与凭据

- 主机支持分组、收藏、最近使用和搜索；连接方式包括 SSH、Mosh、Telnet、串口（可选波特率、十六进制视图）。
- SSH 认证支持密码、私钥（含口令）、ssh-agent、键盘交互；可配置多级 ProxyJump。
- 在主机的「网络代理」中选择「使用系统代理」，即可使用 macOS 或 Windows 配置的 PAC 脚本和自动发现（WPAD）。带跳板机的连接按第一跳选择代理。
- 导入使用 `ProxyCommand` 的 SSH 主机后，点击主机即可通过本机代理命令连接。例如 `cloudflared access ssh --hostname %h`。也可在主机编辑页的「网络代理」中填写命令。[SSH 代理配置](docs/ssh-proxy.md)
- 服务器已安装 `tmux` 时，在 SSH 主机的「⋯」菜单选择「打开持久终端」。新建时沿用普通 SSH 的 Bash/Zsh 启动配置。关闭标签只会分离终端，稍后从主机「⋯ › 持久终端 N › 继续终端」接回。断网重连时会尝试恢复原会话。
- 从主机菜单选择持久终端，可以重命名、查看最近连接时间并通过已有 SSH 连接检查状态。「移除本地记录」不会结束远端程序，移除后无法从菜单接回。
- 要结束持久终端，点击标题旁「结束远端…」或右键标签选择「结束远端会话…」。已关闭标签时，选择主机「⋯ › 持久终端 N › 接回并结束…」。确认前请核对主机、账号和编号。结束后无法接回，单独启动的后台服务可能仍在运行。
- 首次连接与指纹变化时会提示核对主机指纹。
- 凭据存储可在「设置 › 凭据与安全」二选一：
  - **系统凭据存储**使用 macOS 钥匙串或 Windows 凭据管理器。
  - **主密码加密本地库**：Argon2id 派生密钥 + XChaCha20-Poly1305 加密，可用 Touch ID 解锁、闲置 15 分钟自动锁定，Shellmate 菜单里可以「锁定凭据库」。

<img alt="凭据与安全设置" src="docs/images/settings-security.png">

### 文件

- SFTP 浏览远端目录，目录在前、自然排序，显示大小、时间、权限和属主；可修改权限（chmod）。
- 上传 / 下载队列：拖拽即可上传，支持续传、冲突处理（替换 / 保留两者 / 跳过）。
- 内置文本编辑器：打开远端文本文件直接修改，保存时检测外部修改并原子替换，保留权限和换行风格。
- 「跟随终端目录」：终端里 `cd` 之后，文件面板自动跳到同一目录。
- 本机和远端都可以输入路径或按文件名筛选。手动跳转成功后会暂停跟随终端，按 Esc 可取消筛选。
- SSH 连接后会在后台预先列出起始目录，高延迟主机上打开文件面板也无需等待（可在「设置 › 连接与保活」关闭）。
- 本机会话的文件面板：删除会移到废纸篓；从 Finder 拖入即复制；可「在 Finder 中显示」「用默认应用打开」。

<img alt="文件面板" src="docs/images/files.png">

### 端口转发

- 支持本地转发（L）、远程转发（R）和动态转发（D，SOCKS5）。
- 可以编辑和复制规则。选择「仅保存」会让规则保持停用。停用正在运行的规则会中断已有连接。
- 规则按主机保存，可设为随连接自动启动，实时显示连接数和流量；端口冲突会给出明确提示。

<img alt="端口转发" src="docs/images/forward.png">

### 监控

远程 Linux 服务器**无需安装任何代理**：Shellmate 通过 SSH 执行一段只读脚本采集 `/proc` 与 `/sys` 数据。持续采集只在你打开监控页时进行；连接后只做一次轻量探测，让监控页打开时不用等待。

- **概览**：CPU（含各核）、内存、磁盘、网络、负载与「需要关注」的问题汇总。
- **进程**：按 CPU / 内存 / PID 排序、树形视图、发送信号、降低优先级；需要 sudo 的操作会把命令填进终端，由你输入密码。
- **服务**：systemd 服务列表、启动 / 停止 / 重启 / 重载、开机自启开关、跟随日志、失败原因。
- **Docker**：容器列表、资源占用、日志、启停与清理，支持 Docker 与 Podman。

<img alt="监控概览" src="docs/images/monitor-overview.png">

<img alt="进程" src="docs/images/monitor-processes.png">

<img alt="服务" src="docs/images/monitor-services.png">

<img alt="Docker" src="docs/images/monitor-docker.png">

本机终端的监控用 macOS 原生接口采集，提供概览、进程、**监听端口**、**launchd 服务**（Homebrew 服务优先显示）和 Docker。

<img alt="本机监听端口" src="docs/images/local-ports.png">

### 效率工具

- **命令面板**（⌘K）：切换会话、搜索主机、执行快捷命令和应用操作，输入 `user@host` 快速连接。
- **快捷命令**：按分组整理常用命令，一键发送到当前会话；危险命令发送前会二次确认。
- **广播输入**：勾选多个会话，一条命令同时发送。
- **命令历史**（⌘Y）：跨主机检索执行过的命令，可在设置里关闭记录或清空。

<img alt="命令面板" src="docs/images/palette.png">

<img alt="广播输入与快捷命令" src="docs/images/broadcast.png">

### 会话记录

- 录制会话并回放，支持倍速、拖动进度、显示时间轴，导出为 asciicast v2（`.cast`）。
- 可按标题、主机和日期筛选录制，录制中可直接返回所在终端。
- 可开启纯文本会话日志，按主机与日期归档。

<img alt="会话回放" src="docs/images/replay.png">

### AI 助手

- 支持 OpenAI Chat Completions、OpenAI Responses 和 Anthropic Messages，均可配置 Base URL、模型、API Key 和思考等级。旧 OpenAI 兼容设置仍使用 Chat Completions；Responses 在设置中单独选择并保存，默认使用 `/v1/responses`。
- 自动带上当前会话的最近终端输出作为上下文；终端出现报错时可以一键「解释报错」。
- 可以在终端里或后台执行命令（远程会话通过 SSH，本机会话在本机），三档权限：
  - **每步审批**：每条命令都需要你确认；
  - **自动审批**：只读命令直接执行，其余需要确认；
  - **完全访问**：直接执行。
  危险命令（如 `rm -rf`、`sudo`）在任何档位下都会单独标红并要求确认。
- 多段对话可同时运行，等待命令或子代理时仍可追加消息、立即处理或结束等待；长任务支持暂停与继续。
- 主代理和子代理都可发现已打开的终端，按任务选择本机/SSH 资源、页面 shell 或独立执行通道。切换终端标签不会改变对话的默认目标。目录差异、日志核对等跨终端任务由代理组合通用工具完成。
- 主/子代理可操作已打开的本机或 SSH 终端中的 TUI：读取当前画面（光标、高亮和行列）、输入文字、按键以及程序支持的鼠标点击/滚动/拖拽，等待文字/画面变化。你可以直接输入和操作终端，旧画面引用随人工输入失效，Agent 重新观察后即可继续，无需切换控制模式。首次输入按目标权限审批，获批后的导航键可连续操作，文字、回车等仍按权限处理。
- 动态 TUI 支持明确的输入前置条件与输入后短观察，等待使用同一画面基准。界面区分已发送、条件满足与超时，连续命令、日志读取与终端操作可折叠查看，摘要突出目的和结果；没有观察到变化时不会自动重发按键。
- 对话运行时仍可「停止回复」或排队发送追问。点击排队条数可展开队列，复制、编辑或撤回消息。已启动的命令可从对话底部或 `/tasks` 查看和单独停止。
- 主代理和子代理可按任务选择「终端内」或「独立通道」，并决定等待结果或异步运行。审批时可查看来源、修改或恢复选项。等待到期后可继续在原通道跟踪仍在运行的命令。
- 点击「我来接管」可暂停 AI 对当前终端的输入，程序继续运行。点击「允许 AI 输入」即可交回。
- AI 输入框支持 Enter 发送、Shift+Enter 换行；运行中发送自动进入队列。空输入按 ↑ 可浏览当前对话已接收的输入，↓ 返回较新的输入或原草稿；多行内容优先移动光标，历史中的临时修改、图片和光标位置会保留。主代理与子代理的输入历史相互隔离。
- 输入 `@` 在输入框上方选择可用终端，可按名称、协议、目录或窗口筛选；↑/↓ 选择，Enter/Tab 确认，Esc 或点击外部关闭。选中后在句中插入蓝色终端引用，输入框上方不另放标签；发送后的消息保留相同位置，点击可定位对应窗口的终端。引用支持整体删除和撤销，可在一句话中引用多个终端；不会切换默认终端或改变权限。主对话和子代理均支持，排队消息编辑、撤回时保留引用；输入历史会恢复正文和引用；已失效的引用会在发送前提示重新选择，历史消息仍保留发送时名称。输入框下方的「@ 引用终端」（窄栏为「@」）是同一弹层的快捷入口，可搜索并引用终端，草稿保持原样。终端由 Agent 根据任务自主选择，`@` 用于明确任务对象；操作范围由整条指令决定，引用本身不限制全部可用资源，也不增加权限。
- 对话独立于终端连接保存。开启终端恢复时，重启后会自动认回原标签；主动关闭的终端保留为历史环境，主对话和子代理仍可继续分析。任务需要时 Agent 可通过 `open_terminal` 连接原 SSH 标签或为历史本机／SSH 环境新建 shell，按目标权限审批，不抢当前终端焦点。原进程和临时环境不会恢复，目录变化会交给 Agent 重新确认。打开历史对话本身不会连接终端或重发旧命令。
- 点击侧栏标题「AI 助手」打开「切换对话」弹层，查看当前会话、运行状态和草稿；↑/↓ 选择、Enter 切换，Esc、点击外部或再次点击入口关闭。弹层不挤占消息区，切换保留各自草稿和滚动位置，并提供停止、关闭与历史对话入口。
- Agent 可在本机或已有 SSH 连接中创建独立交互终端，默认后台运行，不占用当前终端。运行任务和工具卡片提供「查看终端」；收起窗口保持进程，停止程序保留画面，关闭终端释放资源。子代理创建的终端由主会话继续管理，停止回复不会结束程序。
- 子代理有独立对话，可查看完整委派提示词、工具调用、输出和报告，并追加指令或继续任务。
- 主代理和子代理可用 `ask_user` 提出问题：单选、多选或自定义文字，点击「提交回答」后继续。问题可以等待答案，或让 Agent 先处理无关工作；等待时仍可操作终端、切换对话和追加要求。问题和答案随历史保存，已填写草稿自动保存。跳过、取消与未回答都不代表同意，不替代命令审批。
- 模型返回的可读思考内容显示为默认折叠的「思考过程」或「思考摘要」，主代理和子代理一致，支持实时展开、选择复制和历史回看。仅有加密数据时不生成空白思考区域；「复制回复」只复制正式回答。Responses 默认请求公开摘要，网关不支持该参数时自动重试一次。
- 主代理和子代理均支持图片：粘贴截图（⌘V）、拖入 PNG/JPEG/WebP，或点击输入框旁的「＋」选图。可只发图片；缩略图支持预览、移除，预览内可复制图片。每条消息最多 8 张，每张处理前后均不超过 5 MB；单次模型请求的图片合计最多 32 MB。
- 图片随排队消息、历史和子代理记录保存，压缩上下文后可用 `view_image` 重新查看。已知纯文本模型会明确提示；自定义模型是否支持视觉取决于服务端。附件保存为会话内快照，原文件修改或移动不影响已发送的图片。
- 开发服务器等持续服务由对话管理，支持启动检查、查看日志和停止；子代理完成后服务可继续运行。
- 在设置中启用网页工具后，可用 Tavily Key 搜索，DuckDuckGo 作为备用，并读取网页正文。
- 支持全局/主机说明和自动记忆；长上下文自动压缩，提供上下文占比与斜杠命令。
- 工具输出可展开完整保留内容、搜索和复制；用户消息可拖选复制或整条复制，每轮任务显示结束时间与运行时长。
- 对话保存在本机，可在设置中关闭保存。问题、添加的图片、选取的终端上下文及工具结果会发送到配置的 AI 服务，不自动脱敏。

<img alt="AI 助手" src="docs/images/ai-agent.png">

## 键盘快捷键

| 快捷键 | 操作 |
|---|---|
| ⌘T | 新建本机终端 |
| ⇧⌘N | 新建窗口 |
| ⇧⌘W | 关闭窗口 |
| ⌘N | 新建连接 |
| ⇧⌘T | 复制当前会话 |
| ⌘W | 关闭会话 |
| ⌘1 … ⌘9 | 切到第 N 个会话（⌘9 为最后一个） |
| ⇧⌘[ / ⇧⌘] | 上一个 / 下一个会话 |
| ⌘D | 分屏 |
| ⌥⌘1 … ⌥⌘4 | 终端 / 文件 / 端口转发 / 监控 |
| ⌘K | 命令面板 |
| ⌘Y | 命令历史 |
| ⌘⇧空格 | 暂停 / 恢复当前终端的命令续写 |
| ⌘F / ⌘G / ⇧⌘G | 终端内查找 / 下一个 / 上一个 |
| ⌃⌘S | 显示 / 隐藏侧边栏 |
| ⌘, | 设置 |
| ⌃⌘F | 进入全屏幕 |
| ⌘+ / ⌘− / ⌘0 | 当前窗口放大 / 缩小 / 实际大小 |
| ⌘/ | 键盘快捷键一览 |

## 数据与隐私

| 内容 | 位置 |
|---|---|
| AI 图片快照与缩略图（随对话删除） | `~/Library/Application Support/Shellmate/ai-outputs/<会话>/images/` |
| 主机、设置、命令历史、AI 对话、上次的窗口和标签 | `~/Library/Application Support/Shellmate/shellmate.db` |
| 会话录制 | `~/Library/Application Support/Shellmate/recordings/` |
| 会话日志与运行日志 | `~/Library/Logs/Shellmate/` |
| 密码与私钥口令 | macOS 钥匙串，或主密码加密的本地库 |

- 主机库中不保存任何明文凭据。
- Shellmate 不收集遥测数据。使用 AI 助手时，问题、添加的图片、选取的终端上下文及执行过程中的工具结果会发送到你配置的 AI 服务，不自动脱敏。启用网页工具后，搜索词会发送到搜索服务，网页读取会访问对应站点。
- 检查更新只访问 GitHub 的发布接口（`api.github.com`），请求中只带应用版本号；关闭「自动检查更新」后，只在你手动检查时访问。
- 加密配置包可用于在设备之间迁移主机、分组、快捷命令、端口转发规则，以及（可选的）凭据；导入前会显示差异预览。

## 从源码构建

需要：macOS 13+、Xcode 命令行工具、最新稳定版 Rust（项目使用 Rust 2024 edition）。

```sh
# 调试运行
cargo run -p shellmate

# 生成本机架构的 Shellmate.app 与 dmg
scripts/bundle-macos.sh release
# 输出：target/release/Shellmate.app、target/release/Shellmate-<版本>-arm64.dmg

# 发布用的两个版本（最低 macOS 13）
rustup target add aarch64-apple-darwin x86_64-apple-darwin
scripts/bundle-macos.sh release --universal   # Apple 芯片 + Intel 通用版
# 输出：target/release/Shellmate-<版本>-universal.dmg
scripts/bundle-macos.sh release --arm64       # 仅 Apple 芯片，复用上一步编好的 arm64 部分
# 输出：target/release/Shellmate-<版本>-arm64.dmg
```

签名：钥匙串里有项目的自签名证书「Shellmate Code Signing」时自动用它签名，否则使用临时签名；也可以用 `SIGN_IDENTITY` 指定签名身份。证书的生成、备份、GitHub 配置与更换见 [`docs/signing.md`](docs/signing.md)。

### 在 Windows 构建

安装 Rust MSVC 工具链、Visual Studio 2022 的“使用 C++ 的桌面开发”组件及 Windows SDK（包含 `fxc.exe`），从 Developer PowerShell 执行：

```powershell
cargo run -p shellmate
./scripts/build-windows.ps1
# 输出 target/x86_64-pc-windows-msvc/release/Shellmate-<版本>-windows-x64.zip
```

Windows CI 会检查所有 target，运行平台测试，再构建便携包。更多实现与验收范围见 [Windows 适配](docs/windows.md)。

## 开发

### 目录结构

| crate | 作用 |
|---|---|
| `shellmate` | 应用本体：窗口、面板、对话框、菜单（GPUI） |
| `shellmate-core` | 公共类型：主机、协议、认证方式等 |
| `shellmate-term` | 终端仿真与视图（alacritty_terminal）、PTY、录制与日志 |
| `shellmate-ssh` | SSH 连接、认证、主机指纹、exec / subsystem 通道、ProxyJump、Mosh 引导 |
| `shellmate-sftp` | SFTP 会话、目录缓存、传输队列、远程文本读写 |
| `shellmate-forward` | 端口转发引擎 |
| `shellmate-monitor` | 远程 Linux 采集脚本与解析、macOS 本机采样、服务与 Docker |
| `shellmate-store` | SQLite 存储、凭据存储协调、加密配置包 |
| `shellmate-vault` | 主密码库加密与 Touch ID |
| `shellmate-ai` | AI 客户端、代理循环、命令风险分级、脱敏 |
| `shellmate-telnet` / `shellmate-serial` | Telnet 与串口连接 |

`vendor/russh` 是随仓库提供的 russh 副本，作为依赖编译，不参与工作区的检查与测试。

### 测试与检查

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

需要真实 OpenSSH 服务器的端到端测试默认忽略（`#[ignore]`），运行方式和所需环境变量见各 crate `tests/` 下的模块说明，例如：

```sh
SHELLMATE_E2E_KEY=/path/to/key cargo test -p shellmate-sftp --test sftp e2e -- --ignored
```

`crates/shellmate-monitor/tests/latency` 提供了带人为延迟的首次打开耗时基准（同样默认忽略）。

### 持续集成与发版

- `.github/workflows/ci.yml`：推送到 `main` 和提交 PR 时，在 macOS 上运行 clippy（警告视为错误）与全部测试，并编译访达扩展（Swift，位于 `macos/FinderExtension`，不在 cargo 工作区内，由 `scripts/build-finder-extension.sh` 编译）。
- `.github/workflows/windows.yml`：Windows MSVC 严格 Clippy、共享库与 Windows 进程/路径测试、便携包构建。
- `.github/workflows/release.yml` 收到与 `Cargo.toml` 版本一致的 `v*` 标签后，并行构建 macOS Apple 芯片版、通用版和 Windows x64 安装版、便携版。校验完成后上传四个包和对应的 SHA-256 文件，默认保留草稿。可用[附注标签授权单次自动发布](docs/signing.md#单次版本自动发布)。

发版步骤：

```sh
# 1. 修改 Cargo.toml 中 [workspace.package] 的 version 并提交（Cargo.lock 随之更新）
# 2. 打标签并推送，标签必须是 v + 版本号，例如：
git tag v0.1.8
git push origin main v0.1.8
```

### 演示场景

调试构建可以用内置的演示数据直接打开某个界面，便于截图和比对（发布版不包含这些代码）：

```sh
SHELLMATE_DEMO=proto:mon-ov cargo run -p shellmate               # 监控概览
SHELLMATE_DEMO=proto:files@1200x760 cargo run -p shellmate        # 指定窗口大小
SHELLMATE_THEME=dark SHELLMATE_DEMO=proto:main cargo run -p shellmate
```

场景列表见 `crates/shellmate/src/proto/mod.rs`。配合 `SHELLMATE_DB`、`SHELLMATE_DATA_DIR`、`SHELLMATE_LOG_DIR` 可以把数据写到临时目录，不影响自己的配置。

手工测试清单见 [`docs/manual-tests.md`](docs/manual-tests.md)，各阶段设计文档在 [`docs/plans/`](docs/plans/)。

## 许可证

MIT OR Apache-2.0（见 `Cargo.toml` 中的 `workspace.package.license`）。
