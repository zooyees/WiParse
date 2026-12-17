# 错误处理

先区分传输、宿主与业务三层。桌面响应通常带 ok、cmd、ts，成功取 data，失败取 error.code、error.message 及可选 details。部分业务码在 message 的开头。表中收录全部当前 MCP 传输与策略码及常用宿主错误，插件和驱动还会返回自己的诊断。

| 现象 | 处理 |
|---|---|
| HTTP 400 / 403 | 读取响应体，核实参数、当前来源与直接客户端限制。浏览器不能替代受信任的本机客户端 |
| HTTP 401 | 仅适用于 Service。通过当前服务会话获取授权，令牌不得复制进报告、模型上下文或 URL |
| HTTP 413 / 503 | 413 可能发生在完成操作后，先核对 operation_ok。503 表示入口忙，减少并发 |
| Service HTTP 200 | 仍须检查 ok。失败取 error 字符串与 error_record，禁止套用 GUI 的对象格式 |
| MCP 工具失败 | 核对 isError、content 文本中的 ok 和 error.outcome。未知结果先查 job、run 或设备读数 |
| pending、gap、complete=false | 等待回执、按游标续读或明确标记覆盖缺口，禁止将部分结果解释为全量 |

建议对可重复、无副作用的查询设置总时限，遇临时忙碌可等待 250、500、1000 毫秒后重查。消费型游标、写入、采集和设备操作不适用此策略。只有明确未派发、检查原因并再次确认目标后才考虑重新提交。Service 的 command_id 对相同参数用于找回既有任务，禁止用新 ID 隐藏上次未知结果。


| 标识 | 建议 |
|---|---|
| ERROR | 通用业务错误。查看 message 的具体原因及 details，不能只按 HTTP 状态重试 |
| REQUEST.TOO_LARGE | GUI 请求超过 4 MiB，先拆分请求 |
| REQUEST.INCOMPLETE | 正文不足声明的长度，修正 Content-Length |
| RESULT.LOCAL_ONLY | 取消远程 result_file，分页读取或在 CLI 本机模式导出到新文件 |
| RESULT.TOO_LARGE | 响应超过 16 MiB，检查 operation_ok 和已有回执，缩小只读范围 |
| DESKTOP.DIRECT_CLIENT_REQUIRED | 工程接口拒绝浏览器来源，请使用受信任的本机 CLI 或 MCP |
| MCP.WRONG_TOOL | 按目录 tool 字段选择工具，不用操作入口代替查询 |
| MCP.READ_ONLY | 当前模式拒绝操作，保留只读策略，确有需求时由用户授权并重新连接 |
| MCP.NOT_ALLOWED | 未登记或限制的方法，按目录 reason 选择可用入口 |
| MCP.BUSY | 8 个请求在途，等待释放并降低并发 |
| MCP.PARTIAL | 逐项检查 data.results 及长度，保留成功项，仅补查失败的独立查询 |
| MCP.CANCELLED | 停止等待，检查 outcome，不能推定动作已撤销 |
| MCP.TIMEOUT | 等待超时，先查对应状态和回执 |
| MCP.TRANSPORT | 检查客户端、回环地址与进程，已提交动作的结果可能未知 |
| MCP.URL | 使用可信 HTTP 地址，移除内嵌凭据、查询和片段 |
| MCP.RESPONSE | 核对响应体积、方法和版本，动作先查结果 |
| MCP.SESSION_REQUIRED | 同时使用同一回执中的 job_id 与 job_session |
| MCP.INVALID_CATALOG | 检查 GUI 版本和接口目录，更新整套后重新发现 |
| MCP.PAGING_UNSUPPORTED | GUI 没有可靠游标，更新后从偏移 0 重新读取 |
| MCP.INVALID_PAGE | 检查分页起点、数量及上限 |
| MCP.BATCH_LIMIT | 单批请求不超过 256 KiB，减少条目及参数 |
| MCP.REQUEST_LIMIT | 单请求不超过 4 MiB，先缩小参数 |
| CONFIG.REVISION_CONFLICT | 重新读取配置，人工合并变化，禁止覆盖并发修改 |
| CONFIG.PLUGIN_NOT_FOUND | 检查当前插件目录和已安装插件 ID |
| CONFIG.REDACTED_VALUE | 不得回写脱敏占位符，返回本地编辑器核对 |
| RESULT.STALE_SELECTION | 重新读取矩阵并核对配置、运行与尝试 |
| DATA.CURSOR_EXPIRED | 统计游标失效，检查当前来源后重新启动统计 |
| DATA.SNAPSHOT_CHANGED | 丢弃旧分页，重新获取字段快照 |
| DATA.HASH_MISMATCH | 输入文件与摘要不符，核实原件，禁止继续拼接 |
| DATA.BUSY | 等待加载结束，检查来源一致后再读取 |
| DATA.DESTINATION_BUSY | 目标页忙，先确认分析会话，禁止擅自停止采集 |
| INSTRUMENT.PREVIOUS_SESSION | 旧会话结果未知，核对设备真实状态，禁止重放 |
| EVENTS.SESSION_CHANGED | 记录缺口，以 since_seq=0 重新订阅 |
| EVENTS.SEQUENCE_RESET | 记录序号重置，重取 epoch 和事件范围 |
| AUTOMATION.SERVICE_OFFLINE | 检查服务进程和 WIPARSE_SERVICE_ROOT，禁止把服务令牌发给模型 |
| JOB.COMMAND_ID_CONFLICT | 命令身份与已有参数冲突，先核对原任务 |
| DEVICE.BUSY | 确认资源租约与活动作业，勿强制抢占 |
| SERVICE.ACTIVE_JOBS_CANCEL_FIRST | 先检查在途作业，按授权完成或取消后再关闭服务 |
| SERIAL.VIEW_CHANGED | 切换标签或重新载入后先取 serial.view，禁止沿用旧行号 |
| SERIAL.NO_ACTIVE_TAB | 打开对应标签，核对来源和保留范围 |
| PLOT.SOURCE_OR_REQUEST_CHANGED | 丢弃旧响应，核对 view_id 和 plot_id 后读取 |
| PLOT.EXPLICIT_SCOPE_REQUIRED | 明确选择 all、range、selection 或 search |
| PLOT.INVALID_NATIVE_UNIT | 核对原生单位和倍率，功率显示使用 mW |
| PLOT.NO_MATCHING_DATA | 检查选区、物理行范围、字段选择器和单位 |
| WAVE.INVALID_PAGE | 使用正整数 limit 1–10000，offset 从 0 开始 |
| WAVE.GENERATION_REQUIRED | 使用最近成功提交的解码代次 |
| ANALYSIS.BUSY | 等待当前分析或查询已提交作业，避免重复提交 |
| ANALYSIS.INVALID_ARGUMENTS | 检查该方法允许的键，续读操作仅传指定标识 |
| API.PARAMS_OBJECT_REQUIRED | 服务 params 必须是 JSON 对象 |
| LEASE.INVALID_TTL | 按 1–3600 秒填写租期 |
| JOB.BUSY | 服务并行任务已满，先查询活动作业 |
| JOB.INVALID_DEADLINE | 按 1–3600000 毫秒填写截止预算 |
| JOB.INVALID_LIMIT | 服务列表每页 1–200 条 |
| JOB.INVALID_CURSOR | 传回上一页给出的字符串游标 |
