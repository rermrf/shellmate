Shellmate for Windows (x64)

要求：Windows 10 1809 或更新版本，支持 DirectX 11 的显卡。
便携版：解压整个文件夹后双击 Shellmate.exe，无需安装。
安装版：运行 Shellmate-<版本>-windows-x64-setup.exe，默认安装到 %LOCALAPPDATA%\Programs\Shellmate。
两种方式均无需管理员权限；安装版提供开始菜单入口和可选桌面快捷方式。
默认使用 PowerShell 7（若安装并位于 PATH），否则使用系统 Windows PowerShell。
主机、会话与设置：%LOCALAPPDATA%\Shellmate
凭据：Windows 凭据管理器或应用内主密码凭据库。

安装版更新：运行新版安装包，在 Shellmate 中确认退出后继续安装。取消退出会阻止升级。
便携版更新：退出 Shellmate，再解压替换程序文件夹。用户数据不在程序文件夹内。
卸载安装版默认保留配置、凭据、历史与 AI 会话，仅删除仍指向这次安装的快捷方式与右键入口。
本地终端复制/粘贴：Ctrl+Shift+C / Ctrl+Shift+V；Ctrl+C 保留为中断命令。

本机监控支持 CPU、内存、磁盘、网络与进程；进程操作包含结束与降低优先级。
端口页支持 TCP/UDP、IPv4/IPv6、搜索排序、复制地址、打开浏览器与结束所属进程。
服务页支持 Windows 服务状态、启动类型、PID、搜索与筛选，以及按权限启动、停止、重启；启动类型只读。
macOS 的 Finder、Touch ID 与菜单栏图标不适用于此版本。
远程 SSH、SFTP 和远程 Linux 监控不受此影响。

本机 Docker：需安装并启动 Docker Desktop，支持容器列表、资源统计、日志、启停、删除、镜像清理与容器终端。使用当前 Docker context 指向的本机命名管道；远程 context 请在 Docker 中切回本机引擎。

系统托盘：默认关闭最后一个窗口后保持运行，左键托盘图标恢复，右键切换会话或退出；最小化按钮仍进入任务栏。可在设置中选择关闭时退出，或关闭托盘图标后保留任务栏恢复入口。

再次运行 Shellmate.exe 会恢复已有窗口；使用 Shellmate.exe --cwd "D:\项目\demo" 可在指定目录打开新终端。
设置 → 本机终端可开启资源管理器右键菜单，支持文件夹、空白处和磁盘；Windows 11 可在“显示更多选项”中找到。移动便携版后，先从托盘完全退出旧实例，再从新位置启动并点击“更新入口”；删除前可先关闭该开关。
