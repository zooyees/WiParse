# WiParse 1.2.8 发布验证 · 2026-12-17

本次基于 c4a3d76698c1778ff1f6ba63c5d92aa8ec2d1c82 开发。编译时身份为 `c4a3d76698c1/release/46ea9203ee2d3e11`。发布提交还包含生成文件、构建工具与本记录。[版本说明](../../releases/1.2.8.md) · [接入指南](../../developer/README.md)

## 交付校验

| 文件 | 字节 | SHA-256 |
|---|---:|---|
| WiParse-1.2.8-20261217-x64-Setup.exe | 139858111 | `2f70c2d53d32801f8b63d7ffb7ea460223798370071aa42ad2c46cc2c646cf72` |
| WiParse-1.2.8-20261217-Windows-x64.zip | 132090309 | `62bb57874ea90834d91c29726d24e30220fcd4ef2690c99dd47d29656e253f73` |

安装器文件版本 1.2.8.0，未签名。校验文件用于核对传输完整性，无法验证发行者身份。安装根目录的 WiParse.exe 是启动器，真正的 GUI 在 bin 子目录。三组符号按 RSDS GUID 与 age 核对，age 均为 1。

| bin 中程序 | SHA-256 | PDB GUID |
|---|---|---|
| WiParse.exe | `8ed6fedaf591ef8e5eb598d50028e23add75790dcf568806237f0252c00f6c50` | 74672870-2286-464e-a9cd-5d86dccb7218 |
| WiParse-CLI.exe | `9d38e45b9b3601311768a07688bc1bb9ca7cf30f5c864cd43c8a00d5fef337f8` | f6c2a5ae-928a-410e-b8d5-665bd5a2bc28 |
| WiParse-Service.exe | `e0cad97973a6007f0b47974b924a3629868f84576cd2dc5f0b604fe6a3f64cbe` | 8b1914df-c7ea-4188-84b2-b16132ff7393 |

## 实际执行与结果

1. Windows x64 离线 Release 构建 GUI、CLI、Service 用时 10 分 01 秒，成功，保留已有编译警告。另构建安装配置校验助手。锁定 Node 24.15.0、许可证、VC++ 和 FTDI 文件哈希。TypeScript 在独立目录重编译，产物逐个与当前 dist 比对。
2. GUI 契约导出与 SDK 双模式枚举一致。运行中 GUI 的 137 个唯一方法名与 agent.json 完全相同。Service 从源码分发表核对 15 个名称。去重后 140 个方法，另含 10 个工具和 54 条错误。共享接口的设备条件与动态字段仍需以宿主运行时判断。
3. 生成文件逐字节复验通过。AJV 检查两组请求/响应结构、OpenAPI 请求分支、10 个 MCP 示例、非法方法、错误参数类型、范围缺行、超过 8 个通道和租约上限。HTML 以模拟 DOM 执行真实脚本，204 项，检查检索、空结果、锚点与导航文件。未逐一调用 140 个方法，未做完整第三方 OpenAPI 客户端认证。各方法有输入输出说明，22 项另附返回字段结构，其余支持公共信封及成功数据说明。
4. MCP 本地模拟验收通过，包含 1 项任务回放、4 项报告、20 项 Hub 派发检查。并发批次峰值 3，在途上限 8，过载拒绝 8，只读写入 0，自动重放 0。
5. ZIP 共 3293 个条目，核对安全路径、CRC、3292 个清单文件的 SHA-256、9 个插件与 20 个 FPGA 示例引用。打包时 22 个开发者文件逐字节一致。提交前删除 SDK 指南、便携校验脚本和源码发现脚本末尾多余的空行，包内原件的校验值以包内清单为准。便携版独立解压，排除系统 Node，运行实际 GUI，检查串口、数据、集成、报告切页、CLI health、Service --help、插件发现及 MCP 注册样例。Python、JS、PowerShell 均返回 1.2.8。合成示例插件 preflight、run、stop 通过，Markdown 含 2750 mW。
6. 在独立临时配置中静默安装 1.2.7 R4，修改测试 config.json，原址升级 1.2.8。两次退出码均为 0。对照清单检查 3297 个非用户配置文件和原配置哈希。开始菜单链接指向本次 HTML。Codex、Claude Code、VS Code、Cursor 四份隔离配置均走只读入口，安装阶段插件发现与 MCP 握手成功。隔离卸载退出码 0，受管程序、文档入口文件和受管注册移除，修改的配置保留。

## 异常与边界

- 首轮搜索测试对错误码字典使用数组长度，期望值为 NaN。更正为键数后复验通过。
- 集成验收脚本初次同时找到 Python 安装和 Windows 别名。修正为仅使用首个解析路径后，从解压目录复验全流程通过，包括额外一次独立 MCP 分页。
- 首次沙箱运行 makensis 时报 WinError 623，未生成安装器。获准后在沙箱外从同一已核验 ZIP 构建成功。
- 首次解压运行的目录示例出现一次 MCP.TRANSPORT 连接错误，未取得底层异常。保持程序与示例不变，在新隔离实例 63177 端口首次成功，再换用 54828 端口连续五次独立 stdio 连接，均返回 tools=10、methods=137、readonly=true。原因尚未确认，未引入跨请求自动重放。
- 测试只使用本机回环、模拟数据与临时配置。未验证真实第三方客户端对话、ChatGPT 云端隧道、真实仪器动作、在线升级或生产用户环境。无线 live 继续禁用。未替换开发机日常安装和客户端配置。

## 源码复验入口

在已经安装锁定依赖、具备 NSIS 和 Windows 编译工具的源码目录执行。打包参数使用全新输出名，运行库从受信的本机离线目录传入，不能指向用户配置或工程。

~~~powershell
cargo build --locked --offline --release -p wiparse-gui -p wiparse-cli -p wiparse-service
node mcp/wiparse/node_modules/typescript/bin/tsc -p mcp/wiparse/tsconfig.json
python scripts/reference/generate.py --check
node scripts/reference/verify.mjs
node mcp/wiparse/test/smoke.mjs
node mcp/wiparse/test/resilience.mjs
python scripts/package-portable-release.py --current --node-dir "$runtime/node" --vc-redist "$runtime/vcredist/VC_redist.x64.exe" --output "dist/$name"
python scripts/archive-portable-release.py "dist/$name" --extract-to "tmp/$name"
node scripts/reference/verify.mjs "tmp/$name/$name"
.\scripts\verify-portable-runtime.ps1 -PackageRoot "tmp/$name/$name" -PythonExe python.exe
python packaging/windows/build.py "dist/$name.zip" "dist/$name-Setup.exe"
~~~
