# WiParse 1.2.8 · CLI 与 MCP 部署

1.2.8 · [四款客户端与 ChatGPT](developer/agents.md) · [10 个工具](developer/mcp.md) · [错误处理](developer/errors.md)

## Windows 安装版 1.2.8

在安装向导中按需勾选 Codex、Claude Code、VS Code 或 Cursor。新注册建议选只读。已有同名自定义配置发生冲突时，检查安装日志后手动合并。配置路径和权限说明见[客户端维护](developer/agents.md)。ChatGPT 的接入方式见下文。

从开始菜单启动 WiParse，等待 GUI 就绪。安装版的只读客户端优先通过本机管道连接，完整操作客户端各自启动 stdio 服务。请在客户端调用 `wiparse_catalog` 核对 `desktop_contract` 和 `read_only`，再用 `wiparse_query` 查询 `system.version`。只读也可能向客户端传递数据，请按工程授权选取内容。

若 Codex 显示“工具不可用”，先运行 `codex mcp get wiparse` 确认已启用，检查 Node 和脚本路径是否属于当前安装目录。若配置是在客户端运行期间写入，保存工作后完全退出并重开客户端，在新会话验证工具发现。只验证 `api health` 无法确认客户端已加载 MCP。请勿把 7878 或 7879 直接填作 MCP 地址。

## 便携版与手动配置

适用 Windows x64 便携目录。请从安装目录运行下文的 PowerShell 命令。复制到另一台电脑时保留完整目录结构，单独复制 EXE 或 index.js 会缺少配套资源。先在新目录验证，保留旧版与本机配置，勿将个人凭据、日志或工程放进共享包。

| 使用方式 | 谁启动什么 | 需要打开 WiParse GUI 吗 |
|---|---|---|
| CLI 本地解析 | `bin\WiParse-CLI.exe --local` | 离线文件解析无需 GUI |
| CLI 控制桌面 | CLI 通过回环 HTTP 访问 GUI | 需要 |
| Cursor 本机 Agent | Cursor 启动包内 Node，通过 stdio 调用 MCP，MCP 再访问 GUI | 需要 |
| ChatGPT 网页 | 具备相应权限的工作区通过 Secure MCP Tunnel 调用私有 stdio MCP，或使用另建的受保护 HTTPS MCP 服务 | 需要 |

**端口 7878 提供 WiParse GUI 的 HTTP API。** 它不能直接填入 ChatGPT 的 MCP URL，`/v1/events` 也不能作为 MCP SSE 地址。新版 10 个工具走 stdio。基本桌面分析无需启动 WiParse-Service，标注 `service_required` 的方法另需服务。连接 GUI 时，无需填写 WiParse 内置 AI 的模型 Key。MCP 处理过的数据可能交给所选客户端的模型，请遵守工程外发要求。

## 一、先验证 CLI 和 GUI

1. 双击 `bin\WiParse.exe`，保持此实例运行。若同机有多套 WiParse，确认没有误连已占用同一端口的旧实例。
2. 在安装目录空白处打开 PowerShell，执行下面的只读检查。

```powershell
.\bin\WiParse-CLI.exe version
.\bin\WiParse-CLI.exe api health
.\bin\WiParse-CLI.exe api capabilities
.\bin\WiParse-CLI.exe ui state
.\runtime\node\node.exe --version
```

`version` 显示 CLI 版本，`api health` 应返回 `ok=true` 和 GUI 版本。当前便携包自带 Node、MCP 入口 `mcp\wiparse\dist\index.js` 和依赖。无需 npm 安装或 TypeScript 编译。没有这些文件时先核对便携包完整性。命令树、分页和本地结果文件见 [CLI 参考](CLI_REFERENCE.md)。

## 二、Cursor 本机配置

**配套版本**　以下注册步骤适用于含 10 个工具的新版 MCP。2026 年 12 月 15 日的 1.2.7 预览包仅含 6 个工具。如继续使用旧包，请使用包内原脚本和旧入口。新版脚本会拒绝缺少新工具的包。只替换注册脚本不会升级功能。请同时更新 GUI 和整个 `mcp/wiparse` 目录，检查 `dist/policy.js` 和依赖是否齐全。`-PackageRoot` 指向便携根目录，源码构建使用仓库内脚本时可省略此参数。

```powershell
$setup = '.\mcp\wiparse\setup-mcp.ps1'
# 如使用外部新版脚本，将 $setup 改为其完整路径
powershell.exe -NoProfile -ExecutionPolicy Bypass -File $setup -PackageRoot . -VerifyOnly
```

检查输出应含 MCP 版本、10 个工具和 `GUI API OK`。新版 `-VerifyOnly` 不注册 Cursor、不写示例、不安装依赖。选择下面一种注册范围。

```powershell
# 仅让某个 Cursor 工作区加载，传入实际已存在的工程目录
powershell.exe -NoProfile -ExecutionPolicy Bypass -File $setup -PackageRoot . -ProjectDir "D:\Work\Bench"
```

```powershell
# 或为当前 Windows 用户注册，所有本机 Cursor 工程可用
powershell.exe -NoProfile -ExecutionPolicy Bypass -File $setup -PackageRoot . -RegisterUser
```

- 项目级写入 `<工程>\.cursor\mcp.json`，用户级写入 `%USERPROFILE%\.cursor\mcp.json`。优先项目级。请勿提交带本机路径、密钥的配置或备份。不要在两个范围重复配置同名服务器。
- 新版脚本合并 `mcpServers.wiparse`。已有有效配置发生变化时先在同目录备份，原文件含注释、尾逗号或结构无效时中止，改用手动合并。备份也可能含其他服务的密钥。未指定注册范围时，PS1 仅生成 `cursor.mcp.generated.json` 供手动合并。双击新版 `setup-mcp.cmd` 默认注册到用户级。
- **旧包**可直接调用其 PS1 的 `-ProjectDir` 或 `-RegisterUser`，不传 `-PackageRoot`。旧版会写生成文件，遇到无法解析的 JSON 可能重建配置，先自行备份。旧 CMD 默认追加用户注册，项目级请直接运行 PS1。
- 在 Cursor 的 MCP 设置中启用 `wiparse`，按提示确认本地命令。重载窗口，必要时退出重开。当前路径只在注册时解析，换目录或换电脑后重新注册。在远程开发窗口中，确保 MCP 子进程与 GUI 运行在同一台 Windows 主机。
- 卸载时从相应配置中只移除 `mcpServers.wiparse` 并重载。恢复备份前先核对其他服务器的后续更改。

### 手动配置

把下面的 `wiparse` 项合入已有的 `mcpServers`。将两处 `D:/Apps/WiParse` 改为实际安装目录。参数数组中含空格的路径保持单个字符串，无需再嵌套引号。

```json
{
  "mcpServers": {
    "wiparse": {
      "command": "D:/Apps/WiParse/runtime/node/node.exe",
      "args": ["D:/Apps/WiParse/mcp/wiparse/dist/index.js"],
      "env": {"WIPARSE_URL": "http://127.0.0.1:7878"}
    }
  }
}
```

如 GUI 改用了 `WIPARSE_API_BIND=127.0.0.1:7879`，注册时附加 `-Url http://127.0.0.1:7879`，CLI 也传 `--url http://127.0.0.1:7879`。不要将 GUI 地址指向 Service 端口。参见 [Cursor MCP 配置](https://cursor.com/docs/context/mcp)。

## 三、ChatGPT 网页接入

ChatGPT 网页不能读取本机 Cursor 配置。仅在账号和工作区允许添加自定义 MCP 时使用。完整支持范围及管理员权限以 [OpenAI 帮助中心](https://help.openai.com/en/articles/12584461-connecting-custom-mcp-servers-in-chatgpt) 为准。没有入口时先核对工作区与管理员授权。

### 私有工位使用 Secure MCP Tunnel

1. 在 [Platform 隧道设置](https://platform.openai.com/settings/organization/tunnels) 创建或取得隧道，关联目标 ChatGPT 工作区。管理需要 Tunnels 的 Read + Manage，使用需要 Read + Use。下载适配工位系统的官方 `tunnel-client`，另行在本机安全配置运行凭据 `CONTROL_PLANE_API_KEY`。不要将密钥写入项目、对话、MCP 配置或启动参数。安装目录不自带此客户端和凭据。
2. **先评估访问范围。** 默认模式可改变 GUI、发送串口数据、启动测试或控制仪器。`wiparse_ui` 同时含读取与写入操作。只准读的团队应先使用服务端只读白名单网关。请勿把全部工具直接共享给未获授权人员。初次联调只使用隔离的离线工位和合成数据。
3. 在已通过上述 CLI 检查的工位执行下面的 PowerShell 示例。示例使用无空格路径，替换为实际目录和隧道 ID，按客户端 `help quickstart` 核对参数。需要默认回环端口可达。使用其他端口时应核对隧道子进程的 `WIPARSE_URL`。

```powershell
tunnel-client init --sample sample_mcp_stdio_local --profile wiparse --tunnel-id tunnel_REPLACE_ME --mcp-command "D:/Apps/WiParse/runtime/node/node.exe D:/Apps/WiParse/mcp/wiparse/dist/index.js"
tunnel-client doctor --profile wiparse --explain
tunnel-client run --profile wiparse
```

4. 保持 GUI 和隧道客户端运行。在 [ChatGPT Plugins](https://chatgpt.com/plugins) 点 **＋ → Add custom MCP server → Connection → Tunnel**，选隧道或填 `tunnel_id`。按工作区要求配置认证，审核风险及工具，创建并安装插件。在会话中用 `@` 选择它。原生 stdio 服务未实现按用户区分的 OAuth 权限。隧道运行凭据只用于接入隧道；有身份鉴别或细粒度权限要求时先在受控网关实施。
5. 先执行下节只读试问。无需使用时停止隧道并撤销不再需要的授权。仅列出工具不证明 GUI 可达。参阅 [Secure MCP Tunnel](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels) 与 [自定义 MCP 接入说明](https://developers.openai.com/api/docs/guides/custom-mcp-server)。

如果没有隧道或客户端环境，另一个选项是由管理员部署具备认证、权限控制和审计的 HTTPS MCP 端点（Streamable HTTP 或 SSE）。当前包没有此端点。不要将 7878 做端口转发或直接暴露到公网。

## 四、联调与能力边界

在 Cursor Agent 或已安装插件的 ChatGPT 会话中发送下句。

> 仅调用 WiParse 的 wiparse_ui，参数 {"op":"state"}。告诉我当前页面和串口是否正在监控。不要切页、连接设备、发送数据或启动测试。

确认返回 `ok=true` 并核对当前活动页。如需验证切页，可以明确要求调用 `wiparse_ui` 并传 `{"op":"show","tab":"data_analysis"}`，然后重新读取状态。

| 工具 | 用途 |
|---|---|
| `wiparse_catalog` | 查询当前 GUI 的方法、参数、路由与限制，支持关键词和分页 |
| `wiparse_query` | 查询状态、读取证据、执行分析和按游标续读 |
| `wiparse_action` | 经用户授权后调整界面、绘图、启动解码或执行设备与测试动作 |
| `wiparse_batch` | 一次提交 1–8 个独立轻量查询，按输入顺序逐项返回 |
| `wiparse_ui` | 查询状态、切页、调整设置、项目与报告、仪器和测试操作 |
| `wiparse_brief` | 读取实时日志摘要，可按 `since_row` 增量查询 |
| `wiparse_select` | 设置串口及波特率，不打开串口 |
| `wiparse_send` | 向监控口发送十六进制数据 |
| `wiparse_test` | `start`、`status`、`abort`、`pack`，启动需计划 |
| `wiparse_report_pack` | 请求测试证据包摘要，可能产生本地工件 |

## 五、让 Agent 完成分析任务

### 发现能力和限定权限

先调用 `wiparse_catalog`，例如 `{"filter":"serial","limit":16,"refresh":true}`。按 `next_offset` 续页，直到为空。每页至多 32 个方法。目录缓存 30 秒，切换或升级 GUI 后请刷新。`desktop_contract=1` 表示已接入此次桌面分析接口。旧版返回 0 时只使用该实例已实现的方法。以每项的 `tool`、`schema` 和限制原因为准，示例参数不能代替真实的项目、会话、通道或文件 ID。

初次接入建议在上一节的注册命令中加 `-ReadOnly`，或给 MCP 子进程设置 `WIPARSE_MCP_READ_ONLY=1`。重新加载客户端，用目录的 `read_only` 核对。重新注册会保留原有只读设置，解除时须由用户显式修改该配置并重启。只读模式会拒绝所有操作入口的写操作、保留提取数据集、会保存工程的列表操作及可能初始化数据库的 `session.list`、`session.show`、`wave.session`。仍能访问日志和报告，外发须另行授权。此设置只约束这个 MCP 进程，无法控制其他直接访问 GUI HTTP 的程序。

### 串口选区绘图示例

下表的参数是工具收到的 JSON。将 17 和示例绘图 ID 替换成本次返回值。绘图会更新当前分屏，需要操作权限。

| 顺序 | 工具 | 参数 |
|---|---|---|
| 1 | `wiparse_query` | `{"method":"serial.view"}` |
| 2 | `wiparse_action` | `{"method":"serial.plot","params":{"view_id":17,"scope":"selection","fields":[{"name":"Power","rule":"key:Power","unit":"mW"}]}}` |
| 3 | `wiparse_query` | `{"method":"serial.plot.status","params":{"view_id":17,"plot_id":"示例ID","channel":0,"limit":32}}` |

等 `pending=false` 后再检查数据和错误。通道从 0 开始，样本是原始行号与数值。可省略 `fields` 自动探测，也可指定 1–8 项。`scope` 支持 `selection`、`all`、`search` 及 `range`。范围传从 1 开始、含两端的 `first_line` 和 `last_line`。若用 `serial.search`，先等 `serial.view.search_pending=false`。跳转用 `serial.jump` 并传 `view_id` 和 `line`。视图失效时重新读取来源，避免把旧位置套到新日志。

### 其他常用流程

- 数据分析页选择文件模式，`data.open` 传经用户选定的本机绝对路径。用返回的 `load_id` 检查 `data.open.status`。失败会保留此前视图，应停止后续分析。成功后 `data.inspect` 核对来源。用 `data.extract` 提取，如 `{"fields":["csv:2"],"units":["mV"],"retain_dataset":true}`。需展示时将 `query_id` 传给 `data.present`。`data.statistics` 返回 `pending=true` 时用 `data.statistics.next` 逐次传最新 `cursor`。完成前不要发起另一组统计。
- 波形页先读 `wave.channels`，再用 `wave.measure` 或 `wave.timing`。解码时 `wave.decode` 返回 `generation`，用它查 `wave.decode.status`，完成后按需读取 `wave.frames`。历史 `wave.session` 默认 500 行，最多 10000 行，跟随 `next_offset`。旧版忽略分页或游标异常会报 `MCP.PAGING_UNSUPPORTED`。升级后从第 0 行重新开始。
- 测试用 `testing.cases` 和 `testing.status` 查用例及运行情况。打开报告后用 `report.inspect` 核对来源，`report.search` 搜索，`report.read` 返回的 `next_cursor` 作为下次 `cursor`。页末与全量覆盖分开判断。计算器用 `calc.evaluate` 计算，需写入面板才选 `calc.apply`。
- 持续跟踪用 `events.page`。下次传原 `epoch` 和 `since_seq=上次 next_seq`。遇到缺口、重启或来源变化，重新读取实际状态。`log.lines.get` 从零基 `from_row` 开始，用 `next_row` 续读，勿与串口绝对行号混用。
- `wiparse_batch` 示例为 `{"calls":[{"method":"ui.state"},{"method":"log.brief"}]}`。只接受目录中 `batch=true` 的查询，最多并行 3 项。无原子快照保证。即使整批报错，也要逐项检查 `data.results`。

### 超时和受限能力

单个 MCP 进程最多 8 个 HTTP 请求在途。普通请求体上限 4 MiB、响应上限 16 MiB，批量输入和单项响应各限 256 KiB。大结果优先在本机聚合，按行、字段、时间范围或游标分段。`MCP.BUSY` 表示本地并发已满。取消或超时仅停止等待，`outcome=unknown` 时先查状态、任务或作业回执，禁止自动重发。`instrument.job.get` 须同时提供原回执的 `job_id` 和 `job_session`。不得将已接收请求当作硬件完成。

不通过 MCP 开放 `wave.export` 及 `result_file`，需要文件时由用户在本机使用 CLI。`scope.shot` 和 `scope.wave` 使用设备索引，改走绑定会话的 `instrument.capture` 和 `instrument.waveform`，由用户明确授权。保留 GUI 及服务原有的权限检查。

## 六、故障排查

| 现象 | 处理 |
|---|---|
| CLI 版本正常，health 失败 | 确认 GUI 已启动、端口一致且没有其他实例占用 |
| 工具已列出但调用失败 | 检查返回中的 `ok`、`error` 与 `WIPARSE_URL`，先做 CLI 健康检查 |
| Cursor 缺工具或仍指向旧包 | 核对项目级、用户级配置和路径，重新注册后重载 |
| ChatGPT 看不到隧道 | 核对目标工作区关联、创建插件权限、Tunnels 使用权限及客户端运行状态 |
| 结果过大 | 先用 CLI 分页。MCP 不接受 `result_file`，本地用户可使用 CLI `--result-file` 保存允许的结果 |

更多内容见 [GUI API](DEPLOY_API.md)、[MCP 操作示例](../mcp/wiparse/README.md) 和 [工位测试](WORKSTATION_CLOSED_LOOP.md)。
