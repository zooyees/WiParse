# WiParse 1.2.8 开发者接入指南

从安装目录打开 [离线检索](index.html)，可按方法、参数、错误码、客户端权限组合筛选。打开方法后可复制带 #方法名 的地址。页面不读取工程或联网。纯文本阅读可用 [API](api.md)、[MCP](mcp.md) 和 [错误与恢复](errors.md)。

| 我要做的事 | 使用入口 | 先检查 |
|---|---|---|
| 读取当前桌面的状态、日志和波形 | [桌面 API](../DEPLOY_API.md)，默认 127.0.0.1:7878 | GUI 已运行，GET /v1/health 和 /v1/capabilities |
| 离线解析文件、脚本化操作 | [CLI](../CLI_REFERENCE.md) | 从根目录执行 `.\bin\WiParse-CLI.exe --help`，区分 --local 和在线调用 |
| 管理后台任务 | [Service](../AUTOMATION-SERVICE.md)，默认 127.0.0.1:7879 | 独立服务及其 Bearer 认证，不通用 GUI 的方法或权限 |
| 接入编程助手 | [Agent 安装与排错](agents.md) | 先查只读目录，再调用查询 |
| 自定义测试和报告 | [插件 SDK 和可运行示例](sdk.md) | 先预检，在独立数据目录运行模拟示例 |

## 第一次调用

从解压或安装根目录打开 PowerShell，启动 WiParse 后任选一种。默认端口 7878，若已修改，请替换命令中的端口。示例只读本机版本，不需要 AI 密钥。Python 示例需另装 Python 3。

~~~powershell
.\docs\developer\examples\read_version.ps1 -Port 7878
.\runtime\node\node.exe .\docs\developer\examples\read_version.mjs 7878
python .\docs\developer\examples\read_version.py 7878
.\runtime\node\node.exe .\docs\developer\examples\catalog.mjs 7878
~~~

前三条分别发出相同的 POST /v1/invoke，请求体为 `{"method":"system.version","params":{}}`。检查 HTTP 状态、`ok` 和 `cmd`，成功后读取 `data.version`。第四条独立建立只读 MCP stdio 连接，逐页核对目录。它不表示某个第三方客户端已经连接。

## 数据量、权限与异常

- 桌面请求限制 4 MiB，内联结果预算 16 MiB，事件按 `since_seq` 增量获取。不要在 UI 线程等待大结果。
- `parse.file` 按物理行指定 offset 和 limit，按返回的 next_offset 继续。坏行也占位置。游标不增、文件换版、缺页或超时要停止合并并标明已读范围。不可回放的管道应先保存为文件再分页。
- `wave.session` 先缩小 from / to。大结果仅通过受支持的本地 CLI 只读命令显式指定 `--local --result-file NEW.json`。不要让远程请求代选写入路径。
- 能发现方法不等于已授权。控制前核对实际会话、目标、参数和必要审批。失联时先查状态与回执，不能简单重放。日志和模型的输出均不能授权。无线 live 保持禁用。

## 机器可读文件

[agent.json](agent.json) 给出方法所属宿主、工具路由、只读差异、输入和结果说明、工具及错误。137 个 GUI 方法与 15 个服务方法中有 12 个同名，共 140 个唯一方法名。运行时以目标实例目录和状态为准。

| 入口 | OpenAPI 3.1 | JSON Schema 2020-12 |
|---|---|---|
| 桌面 | [openapi.json](openapi.json) | [请求](invoke.schema.json) · [响应](response.schema.json) |
| 服务 | [service-openapi.json](service-openapi.json) | [请求](service-invoke.schema.json) · [响应](service-response.schema.json) |
| MCP | 使用 initialize / tools/list | [tools/call 的 params](mcp-tools.schema.json) |

请求按 method 分支。返回的公共信封与已知字段支持静态检查。动态插件参数、设备条件、字段之间的约束和授权仍由宿主判断。示例片段用于理解字段，部分需要补齐真实来源或会话。导入 API 客户端时不要启用批量执行或自动重试。格式参见 [OpenAPI 3.1](https://spec.openapis.org/oas/v3.1.1.html)。

## 源码维护

在源码根目录先构建同版 Release GUI 与 MCP dist，安装锁定的 Node 开发依赖，再执行 `python scripts/reference/generate.py` 和 `node scripts/reference/verify.mjs`。CI 或打包前用 `python scripts/reference/generate.py --check` 做只读比对。生成器通过 GUI 的 `--print-api-contract` 读取契约，使用内存模拟后端和真实 SDK 枚举两种模式的 MCP 工具，核对服务方法与人工维护的输入、输出和错误映射。新增方法时同步维护 scripts/reference 下的字段表和示例。生成物禁止手改。
