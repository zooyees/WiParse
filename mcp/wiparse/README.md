# WiParse MCP Server 1.2.8

1.2.8 · [工具定义与调用示例](../../docs/developer/mcp.md) · [Agent 配置](../../docs/developer/agents.md) · [错误恢复](../../docs/developer/errors.md)

通过 [Model Context Protocol (MCP)](https://modelcontextprotocol.io/) 把 WiParse 暴露给 Agent。

Cursor 等客户端使用 stdio 启动 `dist/index.js`。MCP 再通过 `WIPARSE_URL` 访问已运行的 `bin/WiParse.exe`。GUI 的 REST 地址不能充当远程 MCP 端点。

**便携用户**请先读 [CLI、Cursor、ChatGPT 部署指南](../../docs/DEPLOY_MCP.md)。完整便携包自带 Node 和依赖。用户级注册可双击 `setup-mcp.cmd`，仅项目使用请运行 `setup-mcp.ps1 -ProjectDir <工程目录>`。新版 `-VerifyOnly` 只检查 stdio 握手、工具列表及 GUI 健康状态。ChatGPT 需要工作区权限与隧道或远程 MCP 端点，不能导入本地 JSON。

## 开发构建（源码检出，Node.js 18+）

```powershell
cd mcp/wiparse
npm ci
npm run build
npm test
```

## 环境变量

| 变量 | 说明 |
|------|------|
| `WIPARSE_MCP_READ_ONLY` | 设为 `1` 限制本进程派发动作，仍可读取日志和报告。注册可用 `-ReadOnly`。 |
| `WIPARSE_URL` | GUI API 根地址（默认 `http://127.0.0.1:7878`） |

## Cursor 配置

不要手写本仓库路径。在对机运行 `setup-mcp.ps1 -RegisterUser`，或不传参数执行 PS1 后将示例中的 `mcpServers.wiparse` 合入现有配置。

示例（路径按对机安装目录改）：[`cursor.mcp.example.json`](cursor.mcp.example.json)。

## MCP 工具（10 个）

| 工具 | 说明 |
|------|------|
| `wiparse_catalog` | 查询当前 GUI 的方法、参数、路由与限制，支持关键词和分页 |
| `wiparse_query` | 查询状态、读取证据、执行分析和按游标续读 |
| `wiparse_action` | 经用户授权后调整界面、绘图、启动解码或执行设备与测试动作 |
| `wiparse_batch` | 一次提交 1–8 个独立轻量查询，按输入顺序逐项返回 |
| `wiparse_brief` | 压缩会话事实（阶段、计数、告警、关键事件）。用 `since_row` 做 cursor。 |
| `wiparse_select` | 只改 GUI 口/波特率，**不打开**串口。监控已开时需先 stop。 |
| `wiparse_test` | `start` / `status` / `abort` / `pack`。`start` 需要计划 JSON。 |
| `wiparse_send` | 向 GUI 监控口排队 hex（优先用计划里的 macros）。 |
| `wiparse_report_pack` | 证据包摘要（路径 + brief + correlate）。据此写报告，不要读 `serial.txt`。 |
| `wiparse_ui` | 切页 / 面板 / 语言主题 / 各页参数。`op`：`show`、`instrument.overview`、`project.*`、`report.open`（不回传正文）、`test_tool.run` / `test_tool.stop`、`wave.bus`、`instrument.command` Probe*/Bridge*。可选 `tab` / `params`。 |

源码示例计划（部分预览包未附带）：[`docs/examples/qi_pt_smoke.json`](../../docs/examples/qi_pt_smoke.json)、[`docs/examples/ask71_waveform_source.json`](../../docs/examples/ask71_waveform_source.json)、[`docs/examples/ddsss_vctx.isf`](../../docs/examples/ddsss_vctx.isf)。工位说明：[`docs/WORKSTATION_CLOSED_LOOP.md`](../../docs/WORKSTATION_CLOSED_LOOP.md)（含离线 DDSSS 四行标注）。

Agent 约定：不要 `Read` 日志文件；不要订阅 `/v1/events`。

CLI 说明见 [`docs/CLI_REFERENCE.md`](../../docs/CLI_REFERENCE.md)。

## 测试报告使用

服务启动声明的版本直接读取 package.json，避免已编译代码和包版本不一致。保留原六个入口。通过 `wiparse_catalog` 检查 `desktop_contract=1` 后再使用新版桌面分析方法。

使用 `wiparse_ui` 的 `project.select` 选择 default，再通过 `report.open` 传入活动项目内的完整文件路径；省略 view 时按扩展名识别。MD 显示报告，JSON/JSONL 在报告工具内显示数据，ISF/WFM/CSV 打开波形，PNG 显示图片。报告内数据链接可普通单击，并用“返回报告”回到 MD。`report.open` 只返回操作状态。授权读取正文时可用 `wiparse_query` 的 `report.read` 分页，`report.search` 定位证据。

请使用当前项目里实际存在的报告文件，跨项目路径会被拒绝。

独立 WiParse-Service 的自动化开发接口及现场刺激限制见 `docs/AUTOMATION-SERVICE.md`；本 MCP 连接 GUI，不会自动代替该服务或批准实物运行。


### Testing Hub 配置工作区

`wiparse_ui` 新增 `test_tool.config.list/get/create/save/duplicate/archive/restore/import/export/batch/archives/validate`、`test_tool.matrix.get`、`test_tool.preflight.state`。

参数使用 `plugin` 或 `plugin_id`；单项使用 `config_id`。保存需要 `value`、`expected_revision` 和 `expected_sha256`。分页默认 100，硬上限 500；实际只有 5 项就返回 5 项。导入/导出传受控 `file`，不通过 MCP 传整个 bundle。返回值屏蔽本地绝对路径、敏感键和 schema.writeOnly 字段。

预检成功后读取 `test_tool.preflight.state`，运行时在 `test_matrix` 中传 `config_manifest_sha256`、`preflight_revision`、`selected_item_ids`。修改配置或选择集后应重新预检。
