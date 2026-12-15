# SSH 网络代理

在「设置 → 连接与保活 → 默认 SSH 代理」中选择默认方式，点击保存。主机编辑页的「网络代理」可以覆盖默认方式。

- **跟随应用设置**：主机默认选项，每次新建连接或自动重连时读取应用默认值。
- **直接连接**：忽略应用默认代理、系统代理和代理环境变量。
- **使用系统代理** 遵循代理环境变量和绕过列表。macOS 和 Windows 还支持系统手动代理、PAC 脚本和自动发现（WPAD）。
- **指定代理**：选择 SOCKS5 或 HTTP CONNECT，分别填写域名／IP 和端口。例如本机代理软件的 `127.0.0.1` 与其监听端口。
- **ProxyCommand** 在本机运行指定的命令，用其标准输入和标准输出传输 SSH 数据。

应用默认值是「直接连接」，升级不会改变原有网络路径。设置保存后影响后续连接，不迁移已建立的连接。

## 连接路径

网络代理应用于目标主机整条 SSH 路径的第一站：

```text
本机 → 网络代理 → SSH 目标
本机 → 网络代理 → SSH 跳板机 1 → SSH 跳板机 2 → SSH 目标
```

TCP 代理由目标主机的「网络代理」设置决定。第一台跳板机配置了 `ProxyCommand` 时，目标选择「跟随应用设置」或「直接连接」可使用跳板机的命令。目标显式选择其他网络代理时会提示配置冲突。代理隧道建立后由 Shellmate 校验主机指纹并认证，终端、SFTP、监控和端口转发共用同一条 SSH 连接。

连接过程显示尝试的代理协议与地址。指定单个代理时，连接失败会显示该代理的错误。PAC 可以列出多条候选路线。超时与停止连接覆盖系统代理查询和代理握手。临时网络故障参与已有的自动重连，配置或认证错误停止自动重试。改变主机代理或应用默认值后，新建连接不会复用旧代理路径的连接。SOCKS5 和 HTTP CONNECT 都将目标主机交给代理。代理服务器本身的地址由本机解析。

## 系统代理规则

仅在选择「使用系统代理」时读取以下设置：

1. 先检查 `no_proxy`／`NO_PROXY`。支持域名后缀、IP、CIDR、通配符及带端口的规则；跳板机路径检查的是第一台跳板机。
2. 按 `all_proxy`／`ALL_PROXY`、`https_proxy`／`HTTPS_PROXY`、`http_proxy`／`HTTP_PROXY` 顺序选择首个非空值；同名小写变量优先。URL 支持 `socks5://`、`socks5h://`、`http://`。两种 SOCKS5 URL 都使用代理解析目标域名。
3. 没有环境代理时，macOS 和 Windows 检查当前系统代理的绕过列表和手动端点。手动端点依次选择 SOCKS、HTTPS 配置中的 HTTP CONNECT 端点、HTTP 端点。
4. 没有手动端点时，按当前网络的自动代理设置查询 PAC。固定的脚本地址优先。开启 WPAD 时，macOS 使用系统网络服务发现的脚本地址，Windows 通过 WinHTTP 按 DHCP、DNS 的顺序发现脚本。系统没有代理配置或自动检测确认网络没有发布 WPAD 时直连。其他操作系统使用环境变量。

系统的 HTTPS 手动设置项提供用于 HTTPS 请求的 HTTP 隧道代理。代理服务器本身支持的传输协议为明文 HTTP CONNECT 和 SOCKS5。

GUI 程序只能读取自身启动时继承的环境变量。在另一个终端中执行 `export` 不会改变已运行的 Shellmate 进程环境。

界面的自定义代理目前配置免认证端点。系统代理模式下，环境 URL 中的用户名密码支持 SOCKS5 用户名密码认证和 HTTP Basic 认证；它们仅用于当次连接，不写入主机数据库、配置包或连接日志。需要 NTLM、Kerberos 或 TLS 代理时应使用本机兼容代理端口。

### 使用 PAC 或 WPAD

在 macOS 的「系统设置 → 网络 → 当前网络服务 → 详细信息 → 代理」，或 Windows 的「设置 → 网络和 Internet → 代理」中填写 PAC 地址，或打开自动发现。Windows 使用 HTTP 或 HTTPS 脚本地址。然后在 Shellmate 为主机选择「使用系统代理」。采用 WPAD 的网络需要通过 DHCP 选项 252 下发 PAC 地址，或通过内网 DNS 的 `wpad` 主机提供 `/wpad.dat`。

每次新建 SSH 连接时，系统按 `https://第一跳主机:实际端口/` 执行 `FindProxyForURL`。该 URL 只用于匹配脚本，随后在选定的 TCP 路线上传输 SSH。下例让跳板机走 HTTP 代理，其余主机直连。

```javascript
function FindProxyForURL(url, host) {
    if (host === "bastion.corp.example") return "PROXY proxy.corp.example:8080";
    return "DIRECT";
}
```

脚本可以用 `SOCKS proxy.corp.example:1080` 指定支持 SOCKS5 的服务器。指令由系统 PAC 引擎识别，macOS 的 CFNetwork 使用 `SOCKS` 拼写。对于 `PROXY proxy.corp.example:8080; DIRECT`，代理不可达或超时后才尝试直连。只列代理时，候选用尽会显示错误。脚本执行失败、代理拒绝访问、SSH 指纹或认证失败都会结束本次尝试。

## OpenSSH 配置导入

导入窗口按主机显示生效的 `ProxyCommand`。例如，使用 Cloudflare Access 的主机可以这样配置。

```sshconfig
Host home-cf
    HostName ssh.example.com
    User alice
    ProxyCommand /opt/homebrew/bin/cloudflared access ssh --hostname %h
```

导入后点击 `home-cf` 即可连接。Shellmate 自动启动本机安装的 `cloudflared`，通过它校验远端主机指纹、认证并打开终端。文件、监控和端口转发共用这条连接。旧版本导入的主机可再次导入，勾选标有「更新连接方式」的同名同地址条目，原有主机 ID、凭据关联和转发规则会保留。

命令模板支持 `%h`（主机地址）、`%n`（主机别名）、`%p`（端口）、`%r`（远端用户名）和 `%%`（百分号）。macOS 和 Linux 使用用户的 shell，Windows 使用 `cmd.exe`。程序路径含空格时可加双引号。模板以普通主机配置保存，代理凭据可由本机程序或环境变量提供。连接日志只标记使用了 ProxyCommand。导入本身只保存配置，命令在连接、测试连接或重连时执行。

代理命令通过标准输入输出传输数据，标准错误单独输出。启动阶段最多等待首个字节 120 秒，给浏览器认证留出时间。收到数据后恢复常规 SSH 握手时限。取消、超时或断开连接会一并结束代理进程。仅支持标准输入输出模式。`ProxyUseFdpass` 的文件描述符传递模式尚未实现。

同一别名的 `ProxyCommand` 与 `ProxyJump` 按 OpenSSH 配置顺序选择。生效的 `ProxyCommand none` 会导入为「直接连接」。目标使用 `ProxyJump` 时，第一台跳板机可以有自己的 `ProxyCommand`。启动命令时占位符取该跳板机的值，后续 SSH 跳转走已建立的通道。

主机代理配置随主机保存在数据库及配置包中。旧数据库和旧配置包中的主机默认跟随应用设置。应用默认代理属于本机偏好，不随主机配置包迁移。

## 验证

自动测试覆盖配置继承、数据库迁移、新旧配置包、环境变量与绕过规则、代理认证、IPv6、HTTP CONNECT 响应边界，以及 SOCKS5 和 HTTP CONNECT 下直接 SSH 和 ProxyJump 的真实终端读写。原生 PAC 测试使用本机 HTTP 服务验证按主机与端口选路、按序使用备用代理、错误脚本和取消下载。真实网络的 DHCP／DNS 自动发现验收见 [手动测试](manual-tests.md#ssh-网络代理)。

桌面预览场景：`proto:set-proxy` 和 `proto:host-proxy`。可追加 `@980x620` 检查小窗口，并使用 `SHELLMATE_THEME=dark` 检查深色主题。预览使用内存数据库，不发起 SSH 连接。
