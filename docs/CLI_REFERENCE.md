# WiParse CLI 参考

1.2.8 · [三种语言的调用示例](developer/README.md) · [接口目录](developer/api.md)。从发布根目录使用 bin/WiParse-CLI.exe。

## Windows 便携目录快速检查

在安装目录打开 PowerShell。`version` 可独立运行，后两条需要先打开 `bin\WiParse.exe`。不要把 GUI 当作 CLI。

```powershell
.\bin\WiParse-CLI.exe version
.\bin\WiParse-CLI.exe api health
.\bin\WiParse-CLI.exe ui state
```

下文 PowerShell 示例从便携目录执行，`.\bin\WiParse-CLI.exe` 对应源码构建的 `target\release\wiparse.exe`。命令行开关以 `--help` 为准。涉及设备的示例需要先确认目标与授权。

[Cursor 和 ChatGPT 部署](DEPLOY_MCP.md) · [GUI API](DEPLOY_API.md)

## 1.2.7 分页与本地结果引用

例如 `.\bin\WiParse-CLI.exe --local --quiet --result-file page1.json parse file --path sample.log --limit 100`。只在显式指定 --result-file 时将本次数据体写入新 JSON 文件，返回本地 result_ref（路径、字节数、SHA256、媒体类型和方法）。支持 parse、session 和 wave session，不覆盖已有文件。文件上限 256 MiB。

文件解析按物理行计数，空行也计入，非法 UTF-8 返回原行号。以 complete 判断是否到达 EOF。按下一页 next_offset 传入 --offset，在不变的源文件上继续读取。无 limit 时也可能分页，单行最多 1 MiB，单页最多 10000 行或约 8 MiB 结果项。管道隐式超限会失败，请先保存原输入再按文件分页。GUI HTTP 和 MCP 不接受 result_file。普通响应上限 16 MiB，超时或响应过大后先核实原任务状态，避免重复设备操作。

JSON CLI（`wiparse` / `WiParse-CLI.exe`）。**默认 attach** 到已启动的 `WiParse.exe`（`http://127.0.0.1:7878`）；`--local` 才在本进程开串口/示波器。

```powershell
.\bin\WiParse-CLI.exe --help
.\bin\WiParse-CLI.exe serial --help
```

## 全局选项

| 选项 | 说明 |
|------|------|
| `--result-file <新路径>` | 支持的只读查询将本页另存为本地文件 |
| `--pretty` | 美化 JSON |
| `--quiet` / `-q` | 只输出 `data` 或 `error` |
| `--config <path>` | 配置文件（`WCM_CONFIG`） |
| `--url <url>` | GUI API 地址 |
| `--local` | 不 attach，本进程独占设备 |

输出始终是 JSON 信封（stdout 成功 / stderr 失败 exit 1）。`serial stream` 与 `api events` 为 NDJSON，无信封。GUI 业务失败是 HTTP 400 + 同一信封；CLI 展开 `error.message`，只有真正连不上才提示 `Is WiParse.exe running?`。

```json
{ "ok": true, "cmd": "version", "ts": "...", "data": { } }
```

## 命令树

```
wiparse
├── version
├── ports
├── api                 # 需 GUI
│   ├── health | capabilities | invoke | events
├── serial
│   ├── start | stop | status | select
│   ├── read | send
│   └── stream                  # 仅 `--local` 长连接
├── log     (tabs | brief)      # 需 GUI；brief 为压缩摘要，不含原文
├── test    (run | status | abort | pack)  # 需 GUI；本地闭环 + 证据包
├── parse   (line | metrics | file | stdin)
├── session (list | show)
├── wave    (measure | live | session | export)
├── scope   (list | shot | wave)  # 本地 VISA；`shot` 已废弃，请用 ui instrument capture
├── probe   (list | connect | halt | run | reset | status | regs | flash | mem-read | mem-write | erase | speed | rtt-start | rtt-stop | rtt-read)
├── bridge  (list | connect | info | spi | i2c | gpio)
├── dongle  (list | connect | info | scan | ping | recover | write | read | writeread | uart-open | uart-write | uart-read | uart-close)
└── ui      # 需 GUI：切页 / 面板 / 参数
    ├── state | show | panels | prefs
    ├── serial (open | close | clear | filter | tab | name | browser)
    ├── wave   (open | close | select | browser | bus | cursor | fit)
    ├── calc   (get | set)
    ├── instrument (select | scan | list | overview | connect | connect-all | disconnect | measure | capture | waveform | waveform-source | command)
    ├── project (list | select | create | add-test | remove-test)
    ├── report (open)
    └── test-tool (config | matrix | preflight-state | run | stop)
```

仪表页也可用 `.\bin\WiParse-CLI.exe ui instrument ...`；复杂 SCPI/控件仍可用 `api invoke instrument.command`。`instrument.overview` 返回数字孪生面板数据（电源通道 LCD 的 V/A/W、示波器通道、DMM 读数等）。

---

## 日常（GUI 已开）

```powershell
.\bin\WiParse-CLI.exe api health
.\bin\WiParse-CLI.exe ports
.\bin\WiParse-CLI.exe serial select --port COM4 --baud 200000
.\bin\WiParse-CLI.exe serial start --port COM3 --baud 2000000
.\bin\WiParse-CLI.exe serial send --port COM3 --hex AA55
.\bin\WiParse-CLI.exe serial read --port COM3 --max-logs 50
.\bin\WiParse-CLI.exe serial stop
# `serial read` / `serial send` 需监控已开；停着时读缓冲用 `log tabs` 或 `api invoke log.lines.get`。

.\bin\WiParse-CLI.exe log brief --since 0
.\bin\WiParse-CLI.exe test run --plan docs/examples/qi_pt_smoke.json --port COM3 --baud 2000000
.\bin\WiParse-CLI.exe test status
.\bin\WiParse-CLI.exe test pack
.\bin\WiParse-CLI.exe test abort --reason user

.\bin\WiParse-CLI.exe api invoke serial.ports
.\bin\WiParse-CLI.exe api invoke serial.status
.\bin\WiParse-CLI.exe api invoke instrument.list
.\bin\WiParse-CLI.exe --% api invoke --method parse.line --params "{\"text\":\"ASK 02 00 F \"}"
```

Windows PowerShell 示例中的 `--%` 用于把后续带引号的 JSON 直接交给本机程序。该标记只在 Windows PowerShell 命令行中使用，勿复制到参数数组。

## 无 GUI / CI

```powershell
.\bin\WiParse-CLI.exe --local ports
.\bin\WiParse-CLI.exe --local serial read --port COM3 --duration 5 --max-logs 100
.\bin\WiParse-CLI.exe --local serial send --port COM3 --hex AA55
.\bin\WiParse-CLI.exe --local parse line --text "TX0:[12:00:00.000] ASK 02 00 F "
.\bin\WiParse-CLI.exe --local parse metrics --text "AA55:9000:1500:8500:1400:4000:3000:45:80:EDED"
.\bin\WiParse-CLI.exe --local parse file --path capture.log --limit 500
```

无 GUI 时必须加 `--local`（包括 `parse` / `session` / `wave` / `scope`）。缺省会 attach `127.0.0.1:7878`，不会悄悄打开本机串口。

本地 `serial read` 必须带 `--duration`、`--max-metrics`、`--max-logs` 或 `--demo`，否则会立刻结束。

---

## 其它命令

```powershell
.\bin\WiParse-CLI.exe session list --limit 20
.\bin\WiParse-CLI.exe session show --id 1
.\bin\WiParse-CLI.exe wave live --port COM3 --duration 5 --demo
.\bin\WiParse-CLI.exe wave session --session-id 1 --format json
.\bin\WiParse-CLI.exe wave export --session-id 1 --format csv --out wave.csv
.\bin\WiParse-CLI.exe scope list
# deprecated: 仅修到写出合法 PNG。3 Series / 仪表页请用：
.\bin\WiParse-CLI.exe ui instrument capture --id 1
.\bin\WiParse-CLI.exe scope wave --index 0 --channel CH1 --points 10000
.\bin\WiParse-CLI.exe api events --since-seq 0
```

`wave live` 始终在本进程开串口；GUI 已占用该口时加 `--local` 会失败，应改用 `serial start` + 事件流。

## GUI 页面控制（需 WiParse.exe）

切主标签、显隐工具、改语言/主题、以及各页参数。画面必须开着。

```powershell
.\bin\WiParse-CLI.exe ui state
.\bin\WiParse-CLI.exe ui show --tab serial
.\bin\WiParse-CLI.exe ui show --tab data_analysis
.\bin\WiParse-CLI.exe ui show --tab calculator
.\bin\WiParse-CLI.exe ui show --tab instruments
.\bin\WiParse-CLI.exe ui show --tab waveform
.\bin\WiParse-CLI.exe ui panels --serial true --waveform true
.\bin\WiParse-CLI.exe ui prefs --language zh --theme dark --debug false

.\bin\WiParse-CLI.exe ui serial open --path capture.txt
.\bin\WiParse-CLI.exe ui serial filter --query ASK --tab-id 0
.\bin\WiParse-CLI.exe ui serial tab --tab-id 0
.\bin\WiParse-CLI.exe ui serial clear
.\bin\WiParse-CLI.exe ui serial name --name "Live Packet Log"
.\bin\WiParse-CLI.exe ui serial browser --dir D:\logs

.\bin\WiParse-CLI.exe ui wave open --path scope.csv
.\bin\WiParse-CLI.exe ui wave select --index 0
.\bin\WiParse-CLI.exe ui wave bus --kind i2c --scl 0 --sda 1
.\bin\WiParse-CLI.exe ui wave bus --kind ddsss --signal 0 --sequence seqa

.\bin\WiParse-CLI.exe ui wave cursor --x1 0 --x2 0.001
.\bin\WiParse-CLI.exe ui wave fit
.\bin\WiParse-CLI.exe ui wave close

.\bin\WiParse-CLI.exe ui calc get
.\bin\WiParse-CLI.exe --% ui calc set --card lc --params "{\"inductance\":\"10\",\"capacitance\":\"100\"}"

.\bin\WiParse-CLI.exe ui instrument scan
.\bin\WiParse-CLI.exe ui instrument list
.\bin\WiParse-CLI.exe ui instrument list --kind dc_source
.\bin\WiParse-CLI.exe ui instrument overview
.\bin\WiParse-CLI.exe ui instrument connect --resource "TCPIP0::192.168.1.1::INSTR" --kind oscilloscope
.\bin\WiParse-CLI.exe ui instrument select --id 1
.\bin\WiParse-CLI.exe ui instrument select --overview
.\bin\WiParse-CLI.exe ui instrument select --kind dc_source
.\bin\WiParse-CLI.exe ui instrument measure --id 1
.\bin\WiParse-CLI.exe ui instrument capture --id 1
.\bin\WiParse-CLI.exe ui instrument waveform --id 1 --channel 1 --points 10000
.\bin\WiParse-CLI.exe ui instrument command --id 1 --query "*IDN?"
.\bin\WiParse-CLI.exe ui instrument connect-all

.\bin\WiParse-CLI.exe ui project list
.\bin\WiParse-CLI.exe ui project select --id default
.\bin\WiParse-CLI.exe ui project create --id lot-1 --name "Lot 1"
.\bin\WiParse-CLI.exe ui project add-test --id scope-serial-monitor
.\bin\WiParse-CLI.exe ui report open --path D:/data/projects/default/tests/scope-serial-monitor/runs/x/artifacts/reports/a.md
.\bin\WiParse-CLI.exe ui test-tool run --id scope-serial-monitor --preflight true
.\bin\WiParse-CLI.exe ui test-tool run --id scope-serial-monitor
.\bin\WiParse-CLI.exe --% ui test-tool run --id scope-serial-monitor --params "{\"port\":\"COM7\"}"
.\bin\WiParse-CLI.exe ui test-tool stop
.\bin\WiParse-CLI.exe ui instrument capture --id 1

.\bin\WiParse-CLI.exe probe list
.\bin\WiParse-CLI.exe probe connect --resource "probe://jlink/serial=..."
.\bin\WiParse-CLI.exe probe halt --id 1
.\bin\WiParse-CLI.exe probe status --id 1
.\bin\WiParse-CLI.exe probe speed --id 1 --khz 4000
.\bin\WiParse-CLI.exe probe rtt-start --id 1 --channel 0
.\bin\WiParse-CLI.exe probe flash --id 1 --path firmware.hex --verify
.\bin\WiParse-CLI.exe --local probe list
.\bin\WiParse-CLI.exe --local probe halt --resource "probe://jlink/serial=..." --chip STM32F103C8
.\bin\WiParse-CLI.exe --local probe status --demo

.\bin\WiParse-CLI.exe dongle list
.\bin\WiParse-CLI.exe dongle connect --resource "dongle://wiparse/serial=..."
.\bin\WiParse-CLI.exe dongle scan --id 3
.\bin\WiParse-CLI.exe dongle ping --id 3 --addr 50
.\bin\WiParse-CLI.exe --local dongle scan --demo
.\bin\WiParse-CLI.exe --local dongle info --demo
.\bin\WiParse-CLI.exe --local dongle scan --resource "dongle://wiparse/serial=..."
# I2C 优先 WinUSB MI_03，失败再 TCP :1236；DAP 连接时占用 USB，填 --chip 后再 Attach

.\bin\WiParse-CLI.exe bridge list
.\bin\WiParse-CLI.exe bridge spi --id 2 --write 9F --read-len 4
.\bin\WiParse-CLI.exe --local bridge list
.\bin\WiParse-CLI.exe --local bridge spi --resource "bridge://ft4222/serial=..." --write 9F --demo
```

串口监控仍用 `serial start/stop/select/send`。仪表读写也可用 `api invoke instrument.*`。

波形页 **DDSSS**：示波器采 VCTX 或 ILTX（线圈电压/电流亦可），加载 ISF 后协议分析选 `DDSSS`，通道指到该曲线。默认 SEQA、无 extension；`--sequence auto` 会试 A–D。可选 `--fop`（Hz，**85 kHz–1.78 MHz**）。波形顶部分四行标注（贴在解码通道上沿，随 Y 轴拖动跟随）：**包名**（如 `CE`）→ **字节** hex → **chip→bit**（`St` / `b0`–`b7` / `P` / `Sp`）→ **chip** 0/1（与扩频序列不一致的 chip 标橙色 `x`；Table 4 门限内 bit 仍解出）。点选数据包可看字段解码。合成检验文件：`docs/examples/ddsss_vctx.isf`（SS / CE / RP8 / CHS / ID）；带误码与更多消息：`docs/examples/ddsss_vctx_errors.isf`（chip `x`、`CHS!` 校验错，`CE P!` 奇偶错）。

### 示波器预览与源文件

- GUI 的 instrument.waveform 返回 accepted，即请求已受理。points 为正整数，省略或 null 时默认 1000，超过 10000 时将上限调至 10000。回执 requested_points 是请求值，points 是生效上限。
- 在 events.page 找到 instrument.waveform 事件，按 device_id 和 channel 核对。original_points 表示读取的原始点数，returned_points 是实际结果长度，downsampled 表示是否抽稀。抽稀点可能不等距，分桶极值保留原坐标。1 点取首点，2 点取两端，3 点另含相对首点偏差最大的一个内部点。需要完整采样请使用 instrument.waveform_source，并用同一 job_session 和 job_id 查询 instrument.job.get。派生 CSV 在保存时才生成，以成功保存回执为准。
- 事件历史最多 512 条且合计不超过 8 MiB。单页最多 512 KiB 事件数据。流订阅最多积压 1024 条或 12 MiB。断开后按最后消费的序号恢复，核对 gap、epoch 和 oversized_sequences。不要把空事件页当作采集完成，也不要自动重放状态未知的设备动作。

## 闭环测试（GUI）

执行器在 `WiParse.exe` 内跑：本地判定 / 宏白名单发送（默认可选 `allow_raw_hex`）/ 证据包落盘。AI 只看 `log brief` 和 `test pack` 摘要。

```powershell
.\bin\WiParse-CLI.exe test run --plan docs/examples/qi_pt_smoke.json --port COM3
.\bin\WiParse-CLI.exe log brief --since 0
.\bin\WiParse-CLI.exe test status
.\bin\WiParse-CLI.exe test pack
```

证据目录：`evidence/<时间戳>_<plan_id>/`（`manifest.json`、`serial.txt`、`metrics.csv`、`events.jsonl`、`correlate.json`、`brief_final.json`、`report.skeleton.md`）。

计划 JSON 字段：`id`、`macros`、`allow_raw_hex`、`abort`、`steps`。

步骤：`wait`（`phase` / `packet` / `header` / `rising`）、`wait_line`（`regex` / `exclude`）、`action`、`sleep`、`expect`、`capture_scope`（`save` 默认 false）、`instrument.command`、`instrument.waveform_source`。

`wait.packet` 用解码名（0x71 = `ID`）。`rising: true` 只计本步开始之后的新包。`capture_scope.save: true` 与 `instrument.waveform_source` 会阻塞到文件写出（ISF 可能 30–75s）。占位符 `{instruments.waveform_source_dir}`。工位说明：[`WORKSTATION_CLOSED_LOOP.md`](WORKSTATION_CLOSED_LOOP.md)。源码示例（部分预览包未附带）：[`examples/ask71_waveform_source.json`](examples/ask71_waveform_source.json)、[`examples/qi_pt_smoke.json`](examples/qi_pt_smoke.json)。

```powershell
.\bin\WiParse-CLI.exe ui instrument waveform-source --id 1 --dir D:\isf --filename wave.isf
.\bin\WiParse-CLI.exe test run --plan docs/examples/ask71_waveform_source.json --port COM3
```

`abort.timeout_s` 到期一律 Failed（空计划也不再算 Pass）。

## 环境变量

| 变量 | 说明 |
|------|------|
| `WIPARSE_URL` | GUI API 根 URL |
| `WCM_CONFIG` | 配置文件（同 `--config`） |

MCP：[`mcp/wiparse/README.md`](../mcp/wiparse/README.md)。部署：[`DEPLOY_API.md`](DEPLOY_API.md)。

## 本地复核示波器测量

`.\bin\WiParse-CLI.exe --local wave measure <源文件> --channel CH1 --threshold 1.0` 对归档的示波器数据运行与工程助手相同的波形算法。通道名按文件内标识匹配，命令返回 JSON。可以附加 `--start-s` 与 `--end-s` 限定分析窗口。测同一次采集的互补通道时指定 `--other-channel CH2 --other-threshold 1.0`。阈值单位为对应通道的原生幅度单位；两条同步通道和显式阈值是计算死区的必要输入。命令只读取指定文件。
