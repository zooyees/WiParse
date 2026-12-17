# 测试工位落地：通用闭环（wait + 示波器停采 / 截图 / 波形源）

1.2.8 · [权限与恢复](developer/errors.md)。设备操作前核实会话和目标。结果未知时禁止自动重放。

适用 **WiParse 1.2.8**。以下命令从便携目录执行。部署前先完成 [CLI、Cursor 与 ChatGPT 只读检查](DEPLOY_MCP.md)。文中计划来自源码的 `docs/examples`，部分预览目录不含示例。设备步骤仅用于已授权的工位。

本文说明 **改了什么**、**怎么用**、**ASK 71 只是示例**。引擎不写死 `0x71`。

---

## 1. 改了什么（相对 1.1.4）

### 1.1 通用等待（上升沿）

| 步骤 | 含义 | 工位怎么写 |
|------|------|------------|
| `wait.packet` | 解码后的 Qi 包名（0x71 的名字是 **`ID`**，不是把 0x71 写进引擎） | `"packet": "ID"`，建议 `"rising": true` |
| `wait.header` | 任意 header 字节 | `"header": "0x71"` 或 `113` |
| `wait.phase` | 当前阶段（与以前相同，**不是**上升沿） | `"phase": "pt"` |
| `wait_line` | 对 **新出现** 的 live 行做正则 | `"regex": "ASK\\s+71"`，可选 `exclude` |

`rising: true`：进入该步骤时先拍快照，**之后新出现的包/头**才算命中。用来避免屏幕上已有旧 ASK 71 导致立刻 Pass。

`wait_line` 始终是上升沿：步骤开始时已在环形缓冲里的行不算。命中行会写入证据包摘要的 `last_hit_line`。

默认超时：`wait` 仍 8s；`wait_line` / 仪表步骤默认 **600s**（ISF 读取经常要 30–75s）。

### 1.2 仪表步骤（与触发解耦，执行器会阻塞）

| 步骤 | 行为 | 阻塞？ |
|------|------|--------|
| `instrument.command` | 与 GUI 控件同一套 `ControlCommand`。可用 `"ScopeStop"` 或 `{ "ScopeStop": null }` | 等到命令完成或 `timeout_s` |
| `capture_scope` + `"save": true` | 截 PNG **写到** `evidence/<run>/scope/<tag>.png` | 等到文件写出 |
| `capture_scope`（默认 `save: false`） | 请求入队后异步处理，排队不代表截图已完成，按对应请求回执核对结果 | 不阻塞 |
| `instrument.waveform_source` | 等同 GUI **「读取波形源文件」**：泰克用 **CURVe + WFMOutpre 组装 ISF**（屏幕时间窗），不是机内 `E:/`/`C:/` 源文件 | 等到落盘或超时 |

**不会做的事：**

- 不把泰克 `instrument.waveform_source` 改回机内 `SAVe:WAVEform` + `FILESystem:READFile`（3 Series MDO 无 Windows 盘符，会罚满超时）
- 不调用 `ui.wave.browser`，也不改波形分析页的 `waveform_browser_dir`
- 不把 40MB ISF 或点列塞进 MCP；只记 **路径 + 字节数**
- 不把 UIA 点按钮当产品路径
- 不用已废弃的 `scope.shot` 验收 MDO34 / MDO34E

### 1.3 配置（与分析浏览器目录分开）

`config.json` → `apps.instruments`：

```json
"waveform_browser_dir": "D:\\waves\\analysis",
"waveform_source_dir": "D:\\waves\\isf_out"
```

- `waveform_source_dir`：闭环 `instrument.waveform_source` 的默认目录（计划里可用占位符）。
- 空字符串 **不会** 回退去改分析页浏览器目录。未配 `dir` 时弹出「另存为」（不适合无人值守）。

计划 JSON 占位符：`{instruments.waveform_source_dir}`（`test.start` 时替换）。

### 1.4 API / CLI / MCP

- HTTP：`instrument.waveform_source`（立即 `{ accepted, job_id, device_id }`；完成看事件 `instrument.job_done`，含 `path` / `bytes`）
- CLI：`.\bin\WiParse-CLI.exe ui instrument waveform-source --id 1 --dir D:\isf --filename ask71.isf`
- MCP：`wiparse_ui` 增加 `op=instrument.waveform_source`
- `instrument.command` 接受 `"ScopeStop"` 字符串

闭环仍用 `wiparse_test start` + 计划 JSON；不要让模型去点 GUI，也不要 Read `serial.txt`。

---

## 2. 工位怎么换版本

1. 保存工作并关闭旧实例。将新版完整目录放到独立位置，保留旧目录和原有配置备份。
2. 核对工位端口、波特率、VISA 资源与可写的 `apps.instruments.waveform_source_dir`，不要覆盖原有配置或记录。
3. 启动 `bin\WiParse.exe`，按部署指南核对版本与健康状态。迁移目录后重新注册 MCP，并重载客户端。
4. 如需运行示例，先取得并审核 `docs\examples\ask71_waveform_source.json`，按工位调整测试参数并确认设备授权。

---

## 3. 示例：ASK 71 出现后停示波器并保存 ISF

引擎只认识「包名 ID / header / 行正则」，**ASK 71 不是写死逻辑**。下面这份计划是给工位抄的例子。

文件：[`docs/examples/ask71_waveform_source.json`](examples/ask71_waveform_source.json)

```json
{
  "id": "ask71_waveform_source",
  "abort": { "timeout_s": 900, "capture_scope": false },
  "steps": [
    { "wait": { "packet": "ID", "rising": true, "timeout_s": 600 } },
    { "instrument.command": { "command": "ScopeStop", "timeout_s": 15 } },
    { "capture_scope": { "tag": "ask71", "save": true, "timeout_s": 60 } },
    {
      "instrument.waveform_source": {
        "dir": "{instruments.waveform_source_dir}",
        "filename": "ask71.isf",
        "overwrite": false,
        "timeout_s": 600
      }
    }
  ]
}
```

若解码名不稳定、更想盯串口原文，把第一步换成：

```json
{ "wait_line": { "regex": "ASK\\s+71", "timeout_s": 600 } }
```

或 `"header": "0x71"`。三者都是通用原语，选一种即可。

`overwrite: false` 时若 `ask71.isf` 已存在，会写成 `ask71-2.isf`、`ask71-3.isf`…

跑法（GUI 已开、示波器已连、串口已选）：

```powershell
# 在包含 bin 和 docs 的 WiParse 部署目录执行
.\bin\WiParse-CLI.exe test run --plan docs\examples\ask71_waveform_source.json --port COM3 --baud 2000000
.\bin\WiParse-CLI.exe test status
.\bin\WiParse-CLI.exe test pack
```

MCP：`wiparse_test` `action=start`，`plan` 贴上述 JSON。轮询 `wiparse_brief` / `wiparse_test status`，结束用 `wiparse_report_pack`。

### 证据在哪

- 运行目录：`evidence\<时间戳>_ask71_waveform_source\`
- PNG：`scope\ask71.png`（仅 `save: true`）
- ISF：在 `waveform_source_dir`（或步骤里写死的 `dir`），**路径**记在 `correlate.json` / pack 摘要，默认不复制 40MB 进证据包
- `last_hit_line`：若用了 `wait_line`

旧的 `qi_pt_smoke.json` 不用改：`capture_scope` 默认仍是 fire-and-forget。

---

## 4. 单独调示波器（不跑整份计划）

示波器必须已在 GUI 仪表页连接。

```powershell
.\bin\WiParse-CLI.exe ui instrument list
.\bin\WiParse-CLI.exe --% ui instrument command --id 1 --json "\"ScopeStop\""
.\bin\WiParse-CLI.exe ui instrument waveform-source --id 1 --dir D:\isf --filename ask71.isf
```

MCP：`wiparse_ui` `op=instrument.command` / `instrument.waveform_source`，参数放在 `params`。

`dir` 省略会弹「另存为」；无人值守必须带 `dir` 或配好 `waveform_source_dir`。

---

## 5. 不要用的做法

- 不要用 UIA / 坐标去点「读取波形源文件」
- 不要把 ISF 路径塞进 `instrument.waveform`（实时采样预览，不是源文件落盘）
- 不要把 `capture_scope` 当成读波形源
- 不要让 Cursor 去 Read 串口 txt 或 40MB ISF
- Cursor 若显示 0 个 MCP 工具：那是宿主 IPC 问题，**完全退出 Cursor**，不是本功能的替代实现

---

## 6. 工位验收清单

1. 关于页 / `.\bin\WiParse-CLI.exe version` 为 **1.2.8**
2. `config.json` 已设 `waveform_source_dir`，且与 `waveform_browser_dir` 不是同一个需求混用
3. 示波器已连接；点一次 GUI「读取波形源文件」仍会弹另存为（按钮行为未改）
4. 跑 `ask71_waveform_source.json`：新出现 ID/ASK71 后示波器停止，PNG 在 evidence，ISF 在配置目录
5. 旧 `qi_pt_smoke.json` 仍能 Pass
6. Cursor 里 `wiparse_ui` 的 `op` 能选到 `instrument.waveform_source`；改 MCP 后必须全退 Cursor

---

## 7. 离线 DDSSS（波形页）

示波器采 **VCTX** 或 **ILTX**（线圈电压/电流也可以），把 ISF 加载进波形分析页，协议分析选 **DDSSS**，通道指到该曲线。默认合同是 SEQA、无 extension bit。CLI：`.\bin\WiParse-CLI.exe ui wave bus --kind ddsss --signal 0`。

波形标注贴在解码通道上沿（随 Y 轴拖动跟随，四行不叠）：

1. **包** — Qi 名（`CE`、`SS`…），点选后侧栏给出字段解码
2. **字节** — hex（`03` `00` `03`）
3. **chip→bit** — 每组 Nseq 个 chip 对应一位：`St` / `b0`–`b7` / `P` / `Sp`（够宽时带 `=0/1`）；每位一种颜色
4. **chip** — 极性校正后的 `0`/`1`（与 Table 4 扩频序列不一致标橙色 `x`），颜色与所属 bit 一致（`0` 略暗），时间窗对齐两周 FOP。SEQA 每 bit 31 chip，bit 行可见时即画 chip 竖线。

没有实采时，用仓库里的合成源 [`docs/examples/ddsss_vctx.isf`](examples/ddsss_vctx.isf)（5 个包：SS / CE / RP8 / CHS / ID），或带误码的 [`docs/examples/ddsss_vctx_errors.isf`](examples/ddsss_vctx_errors.isf)（更多 ASK 包；chip 翻转标 `x`，`CE P!` 奇偶错、`CHS!` 校验错）。一期不做串口 ASK 并行检出，也不跑 Ping/SRQ/DQM 状态机。
