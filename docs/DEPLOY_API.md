# WiParse 1.2.8 本机 API 部署

1.2.8 · [方法与返回值](developer/api.md) · [桌面 OpenAPI](developer/openapi.json) · [错误恢复](developer/errors.md)

- **长驻进程**：`WiParse.exe` 独占串口 / 仪器，画面走进程内通道（不经网络）。
- **嵌入式 API**：默认 `http://127.0.0.1:7878`
- **CLI**：默认 attach `WIPARSE_URL` / `--url` / `http://127.0.0.1:7878`；GUI 未运行则报连接错误，不会悄悄打开本机串口。`--local` 才在本进程独占设备。
- **MCP**：`WIPARSE_URL` + `wiparse_catalog` / `wiparse_query` / `wiparse_action` / `wiparse_batch` / `wiparse_brief` / `wiparse_select` / `wiparse_test` / `wiparse_send` / `wiparse_report_pack` / `wiparse_ui`（客户端通过 stdio 启动 Node，Node 通过本机 HTTP 访问 GUI）。

桌面 API 内嵌于 GUI。独立自动化服务另见 [Service](AUTOMATION-SERVICE.md)。

---

## 1. 产物与目录

以下路径以便携目录为工作目录。启动 GUI 即可使用内嵌 API，独立 Service 的接口见 [自动化服务](AUTOMATION-SERVICE.md)。

```text
bin\WiParse.exe
bin\WiParse-CLI.exe
bin\WiParse-Service.exe
runtime\node\node.exe
mcp\wiparse\dist\index.js
```

保留整个便携目录。仅从源码构建 GUI、CLI 时用 `cargo build --release -p wiparse-gui -p wiparse-cli`，编译输出位于 `target\release`，不含全部工位资源。

---

## 2. 日常启动

1. **先启动 GUI**（必须长驻）  
   双击 `bin/WiParse.exe`，或：

   ```powershell
   .\bin\WiParse.exe
   ```

2. API 默认监听 `127.0.0.1:7878`。改绑定：

   ```powershell
   $env:WIPARSE_API_BIND = "127.0.0.1:7879"
   .\bin\WiParse.exe
   ```

3. 健康检查：

   ```powershell
   .\bin\WiParse-CLI.exe api health
   # 或
   curl http://127.0.0.1:7878/v1/health
   ```

---

## 3. 环境变量

| 变量 | 作用 | 默认 |
|------|------|------|
| `WIPARSE_API_BIND` | GUI 内嵌 API 监听地址（仅 GUI） | `127.0.0.1:7878` |
| `WIPARSE_URL` | CLI / MCP 连接的 API 根 URL | `http://127.0.0.1:7878` |

---

## 4. HTTP API

### `GET /v1/health`

进程存活与简要状态。

### `GET /v1/capabilities`

方法目录、参数示例、事件类型。

### `POST /v1/invoke`

```json
{ "method": "serial.ports", "params": {} }
```

响应信封：

```json
{
  "ok": true,
  "cmd": "serial.ports",
  "ts": "...",
  "data": { }
}
```

失败的 invoke 返回 **HTTP 400** 与同一信封（`ok: false` + `error.message`）。CLI 会展开该字段；只有 TCP 连不上才提示 GUI 未运行。

**有状态方法**（需 GUI 主线程，共享会话）示例：

- `serial.monitor.start` / `stop` / `status`（`serial.status` 为 status 别名）
- `serial.select`（只改口/波特率，不打开；监控已开时需先 stop）
- `serial.send` / `serial.read`（需先 `monitor.start`；停着时读缓冲用 `log.lines.get`）
- `log.lines.get`：`from_row` 为会话绝对序号；`total` 为下一序号（FIFO 后继续增长）。另有 `dropped`（已挤出窗口的行数）、`window`（当前缓冲长度）、`next_row`、`truncated`（游标已被挤掉）。实时页窗口仍是 5000 行。
- `instrument.*`（含 `instrument.overview` / `instrument.connect_all` / `instrument.waveform_source`）、`log.tabs.list`、`log.lines.get`、`log.brief`、`system.ui.state`
- `ui.show` / `ui.panels` / `ui.prefs` / `ui.serial.*` / `ui.wave.*`（`ui.wave.bus` 支持 `kind=ddsss`） / `ui.calc.*` / `ui.instrument.select`（`overview` / `kind` / `device_id`）
- `test.start` / `status` / `abort` / `pack`（闭环执行器 + 证据包）

无状态方法（parse / session / scope / wave 等）可在 API 线程直接执行。

### `GET /v1/events?since_seq=0`

NDJSON 事件流（Agent 订阅用），例如 `serial.line`、`instrument.measurements`。

CLI：

```powershell
.\bin\WiParse-CLI.exe api events --since-seq 0
```

---

## 5. CLI 用法（attach）

缺省 attach 默认 API（不先做 health 探测）。GUI 未开时会连接失败，而不是改走 `--local`。也可显式指定：

```powershell
$env:WIPARSE_URL = "http://127.0.0.1:7878"

.\bin\WiParse-CLI.exe api health
.\bin\WiParse-CLI.exe api capabilities
.\bin\WiParse-CLI.exe ui state
```

下列示例会操作设备，执行前确认授权、目标和参数。

```powershell
.\bin\WiParse-CLI.exe serial select --port COM4 --baud 200000
.\bin\WiParse-CLI.exe serial start --port COM3 --baud 2000000
.\bin\WiParse-CLI.exe serial send --port COM3 --hex AA55
.\bin\WiParse-CLI.exe serial read --port COM3 --max-logs 50
.\bin\WiParse-CLI.exe serial stop

.\bin\WiParse-CLI.exe ui show --tab serial
.\bin\WiParse-CLI.exe ui state
.\bin\WiParse-CLI.exe api invoke serial.ports
.\bin\WiParse-CLI.exe api invoke --method serial.ports --params "{}"
```

强制本地（不 attach、自己开串口）：

```powershell
.\bin\WiParse-CLI.exe --local ports
```

## 6. MCP 客户端通过 stdio 接入

`mcp/wiparse` 提供 [10 个工具及分步调用指南](DEPLOY_MCP.md)，使用 stdio 传递紧凑 JSON。`wiparse_catalog`、`wiparse_query`、`wiparse_action`、`wiparse_batch`、`wiparse_brief`、`wiparse_select`、`wiparse_test`、`wiparse_send`、`wiparse_report_pack`、`wiparse_ui`。不要把 `serial.txt` 或 ISF 点列读进模型。`wiparse_ui` 的 `op=instrument.overview` 返回孪生面板状态（无波形点列）；`op=instrument.waveform_source` 只返回路径/字节数。`op=project.*` / `report.open` 操作测试报告项目索引（路径须在当前项目 jail 内，**不**回传文件正文）。`op=test_tool.run` / `test_tool.stop` 驱动 Testing Hub 插件。

闭环计划与工位步骤见 [`WORKSTATION_CLOSED_LOOP.md`](WORKSTATION_CLOSED_LOOP.md)。

对机部署（含安装脚本）：见 [`DEPLOY_MCP.md`](DEPLOY_MCP.md)。不要把本仓库开发路径写进对机的 Cursor 配置。

Cursor / MCP 配置由 `mcp/wiparse/setup-mcp.ps1 -RegisterUser` 按对机真实路径生成；示例见 `mcp/wiparse/cursor.mcp.example.json`。

开发机重新编译 MCP：

```powershell
cd mcp\wiparse
npm ci
npm run build
```

Agent 推荐：`wiparse_ui` 切到串口页 → `wiparse_select` 选口（不打开）→ `wiparse_test start` → 轮询 `wiparse_brief` → `wiparse_report_pack` 写报告。

---

## 7. 约束与注意

1. **必须先开 GUI**：有状态串口/仪器与画面共享同一进程。
2. **本机回环**：默认只绑 `127.0.0.1`，不要对公网暴露。
3. **串口互斥**：GUI 已 `monitor.start` 时，勿再用 `--local` 抢同一端口。
4. **仪器异步**：`instrument.measure` / `waveform` 等多为 `{ accepted: true }`，结果看 `/v1/events`。
5. 无 GUI 的 CI/脚本可继续 `--local` 或旧 headless 流程。

---

## 8. 快速验收清单

- [ ] 打开 `bin\WiParse.exe` 后，`.\bin\WiParse-CLI.exe api health` 返回 `ok: true`。
- [ ] `.\bin\WiParse-CLI.exe api capabilities` 返回方法目录，`.\bin\WiParse-CLI.exe ui state` 与当前界面一致。
- [ ] MCP 能列出 10 项工具，并可用 `wiparse_ui` 的 `state` 读取当前状态。
- [ ] 对照清单核验 GUI、CLI、MCP 版本和构建标识。只读联调无需选口、发数或运行测试。
