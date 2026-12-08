# 网页搜索与正文读取

状态：已实现。2026-11-26 初版，2026-12-08 增加 SearXNG。

## 范围与配置

- `web_search`：可选择 Tavily 或 SearXNG；沿用同一个工具和结果卡片。旧配置默认仍使用 Tavily Basic Search，关闭 auto_parameters、额外 AI 答案和原始正文；DuckDuckGo Lite 为可关闭的备用搜索。
- `web_fetch`：由本机直接获取公开 HTTP(S) 页面，提取正文。不依赖搜索服务；没有 Jina 或免 Key Tavily 实现。
- AI 设置新增“网页搜索与读取”开关、Tavily Key 保存/替换/移除、DuckDuckGo 备用开关。网页工具默认关闭；Tavily 搜索需要 Tavily Key；SearXNG 按实例要求使用独立鉴权，读取网页不需要搜索 Key。密钥使用原有 CredentialStore，普通设置表及模型日志不保存密钥。
- 使用 Tavily 的免费账户 Key；服务配额/计费由 Tavily 账户决定。应用固定使用 Basic，遇到限额不充值、不切换更高费用模式。DuckDuckGo 可能因限流或验证不可用。

## 执行与数据

- 网页能力独立于 terminal/background 执行能力；未绑定终端时也能使用。主代理和子代理使用同一搜索配置、缓存与网络服务。`/btw` 仍不提供工具。
- Tavily HTTP 401/403 明确报 Key 错误；429/432/433、5xx 或传输失败可使用 DuckDuckGo 备用。没有结果不会转成失败或反复查询。备用请求不携带 Tavily 密钥。
- 参数：搜索词、1–10 个结果、可选域名过滤；读取 URL、offset 和每段字符数。搜索统一返回标题、URL、摘要、服务来源、搜索时间和缓存标记；读取返回最终 URL、标题、正文片段、总字符数、next_offset、读取时间和缓存标记。
- 同一会话及其子任务共享最多 3 个在途网页操作；搜索请求串行去重。缓存最多 16 项、10 分钟。分页缓存过期会要求从 offset=0 重读，不拼接不同版本正文。
- 支持 HTML、纯文本、Markdown、JSON、XML。正文移除导航、脚本、表单等，保留标题/段落/代码/链接。页面不执行 JavaScript，不使用浏览器登录状态，不处理 PDF 等二进制文件。
- 网页读取与搜索结果链接只接受公开地址；网页 URL、每次跳转和实际 DNS 结果均校验，解析后地址直接交给连接器，避免绕过检查。不会向网页转发 Tavily Key 或终端凭据；搜索 API 不跟随重定向。使用本机直连，不读取环境代理配置。只有用户在设置中指定的 SearXNG 搜索接口允许本机和私网地址。
- 连接超时 8 秒，单次请求 25 秒，整个操作 55 秒，最多 4 次跳转，响应上限 2 MiB。超时、验证页面、无正文、类型不支持和超限都有明确错误，不伪造成功。
- 立即处理/停止回复会取消在途网页请求并记录工具结果；取消子任务或销毁执行循环也释放网络 future。网页调用计入已有工具步数。
- 搜索结果和正文片段作为结构化 JSON 保存在普通 Step 日志中，历史查看不联网。完整已提取正文使用原有输出文件体系保存，用户可展开全文；保存关闭及会话删除沿用原有清理策略。

## 界面

主、子对话共用“搜索网页”“读取网页”卡片。搜索默认展示两条来源，点击“展开全部来源”显示完整列表；标题在浏览器打开，摘要可选择复制。备用搜索和缓存有明确标记。读取卡片显示标题、读取时间和正文总字符数，展开使用原有全文阅读器。错误状态保留原因，运行中显示查询词或 URL。沿用现有 palette、圆角、字体及窄窗口换行。

## SearXNG 配置

在 AI 设置 → 网页搜索中开启网页工具，选择 SearXNG，填写实例地址、选择实例鉴权，测试连接后保存搜索配置。服务选择立即生效，地址、鉴权与备用开关使用草稿，点击保存后生效。测试使用当前草稿，不自动保存、不使用备用、不写入搜索缓存。

- 支持本机、局域网、公网 HTTP(S) 实例及反向代理路径前缀，例如 `http://127.0.0.1:8080`、`https://search.example.com/tools/search`。`127.0.0.1` 指运行 Shellmate 的电脑，和当前 SSH 终端无关。
- 实例必须允许 JSON 格式。合并到实例已有的 `settings.yml` 后按部署方式重启：

  ```yaml
  search:
    formats:
      - html
      - json
  ```

- 请求使用 POST 表单 `q=...&format=json`。不在 URL 中放查询词。搜索引擎、语言等沿用实例设置；域名参数转为查询提示并在客户端再次过滤。
- 无鉴权实例不需要任何搜索 Key。支持 Bearer Token、Basic 用户名和密码；凭据单独保存在现有凭据存储，按规范化地址、鉴权方式和 Basic 用户名隔离。切换地址或鉴权时清空未保存凭据，避免发往其他实例。
- Tavily 原备用偏好保留；SearXNG 备用默认关闭。显式开启后，仅网络失败、超时、429、5xx 可切换 DuckDuckGo；备用不携带实例凭据。401、403、404/405、重定向、非 JSON 响应等直接提示问题。403 同时提示检查访问权限和 `search.formats`。
- 正常零结果是成功；部分引擎失败仍展示结果并提示可能不完整。缓存按服务、配置、凭据摘要隔离，凭据在缓存命中前重新读取。
- 连接测试可以取消；修改配置、凭据或切换服务会取消旧测试，旧结果不能覆盖新草稿。凭据库锁定时沿用解锁流程。
- 不自动挑选公共实例，不安装或托管 SearXNG。使用者提供的实例可能需要独立部署和维护。

接口依据：SearXNG 官方 Search API 与 Search settings 文档（`docs.searxng.org/dev/search_api.html`、`docs.searxng.org/admin/settings/settings_search.html`）。

## SearXNG 验证（2026-12-08）

- 新增 12 项专项测试，覆盖本机 HTTP POST 表单、三种鉴权、地址与凭据隔离、域名过滤、HTML 清理、备用条件矩阵、服务与实例缓存隔离、响应大小限制、主/子代理共享服务和停止回复取消。
- `cargo test -p shellmate -p shellmate-ai`：1,103 项通过，4 项既有忽略；`cargo clippy -p shellmate --all-targets -- -D warnings`、应用构建及 `git diff --check` 通过。
- 原生样本覆盖 SearXNG 无鉴权、Basic、403 提示及统一搜索卡片，亮暗主题、1440×900 与 980×620。通过 GPUI 的实际鼠标分发验证测试连接、保存配置和切回 Tavily。界面启动检查发现并修复了设置字段初始化期间的数据库锁重入。
- 验证使用本地 HTTP 假服务、内存数据库和隔离样本。原生测试连接按钮使用演示响应；真实 POST/JSON 协议由本机 TCP 测试覆盖。未访问用户实例或读取用户凭据。
- 截图与检查报告：`target/searxng-review/`。构建仍有既有 macOS 链接器 `__eh_frame section too large` 警告；Clippy 无警告。所有 Cargo 命令使用 `CARGO_INCREMENTAL=0`。

## 初版验证（2026-11-26）

- AI/app/store/core 全量离线测试 1129 项通过，5 项既有忽略。新增 13 项测试覆盖参数校验、主/子代理两条 provider wire、无终端可用性、关闭能力后不执行、主搜索与备用、Key 错误、额度受限、缓存、DNS/URL 检查、正文提取、Unicode 分页、短 JSON、分页过期、历史全文读取、请求取消。
- workspace/all-target Clippy `-D warnings`、离线构建、`git diff --check` 通过。
- 原生场景：`ai-web-search`、`ai-web-fetch`、`ai-web-fallback`、`ai-web-error`、`set-ai-web`，含亮暗主题及 980×620 窄抽屉。所有运行验证使用假服务/临时库，没有读取用户 Key、连接真实模型/SSH 或消耗 Tavily 额度。
- 日志与截图：`/private/tmp/shellmate-web-tools/`。

## 构建空间处理

用户要求先清理 target 后继续。确认两工作目录共用 `shellmate-agent/target` 且没有运行中的 Cargo 后，清理约 24 GiB 的 `debug/incremental` 可重建缓存，保留依赖、应用构建及验收记录。可用空间从约 2.6 GiB 增至 23 GiB；后续本轮验证使用 `CARGO_INCREMENTAL=0`，未永久更改项目编译配置。
