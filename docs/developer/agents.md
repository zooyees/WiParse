# Windows 上让 Agent 调用 WiParse

## 安装版

1. 关掉准备配置的客户端，运行 1.2.8 安装器，按需选择一个或多个 Agent。默认不修改客户端。建议先选只读。未勾选项保留已有设置。
2. 从开始菜单启动 WiParse。只读连接通过本机管道，无法使用时可回退至独立 stdio。完整操作使用独立进程。允许读取仍可能将工程内容发给模型，应先确定数据范围。
3. 完全重启客户端并在新会话确认工具发现。请它“仅调用 wiparse_catalog，报告 read_only 和 desktop_contract，再用 wiparse_query 读取 system.version，禁止其他操作”。预期为当前实例版本与所选权限。不会自动批准设备控制。
4. 同名自定义配置冲突时先备份，查看 %TEMP%\WiParse-Setup.log 和下表，手动合并对应项。移动目录后更新路径。不把一个客户端的权限推断给另一个。

| 客户端 | Windows 用户配置 | 检查方式 |
|---|---|---|
| [Codex](https://developers.openai.com/codex/mcp/) | %USERPROFILE%\.codex\config.toml 或 CODEX_HOME 下 config.toml | `codex mcp get wiparse`，再检查新会话 |
| [Claude Code](https://code.claude.com/docs/en/mcp) | %USERPROFILE%\.claude.json | `claude mcp list`，在会话中检查 /mcp |
| [VS Code](https://code.visualstudio.com/docs/copilot/customization/mcp-servers) | %APPDATA%\Code\User\mcp.json | MCP: List Servers，查看输出与信任提示 |
| [Cursor](https://cursor.com/docs/context/mcp) | %USERPROFILE%\.cursor\mcp.json | 在 MCP 设置中启用并刷新，核对工具列表 |

自动配置针对本机默认 Windows 环境。远程工作区、WSL、其他配置文件或组织策略需要单独核对。客户端显示开关已启用仍需验证实际发现与调用。

## 便携版与手动接入

先启动 bin\WiParse.exe。在解压根目录执行以下 PowerShell。只打印适配当前目录的配置，不写文件。将输出中的 wiparse 项合入已有文件，保留其他服务器。Codex 的 TOML 如已有同名表，应编辑该表。若修改过端口，同步修改 WIPARSE_URL。

~~~powershell
$node = (Resolve-Path .\runtime\node\node.exe).Path
$entry = (Resolve-Path .\mcp\wiparse\dist\index.js).Path
$server = @{command=$node; args=@($entry); env=@{WIPARSE_URL='http://127.0.0.1:7878'; WIPARSE_MCP_READ_ONLY='1'}}
# Claude Code 和 Cursor
@{mcpServers=@{wiparse=$server}} | ConvertTo-Json -Depth 6
# VS Code
@{servers=@{wiparse=(@{type='stdio'}+$server)}} | ConvertTo-Json -Depth 6
# Codex
'[mcp_servers.wiparse]'
'command = ' + (ConvertTo-Json -InputObject $node -Compress)
'args = [' + (ConvertTo-Json -InputObject $entry -Compress) + ']'
'env = { WIPARSE_MCP_READ_ONLY = "1", WIPARSE_URL = "http://127.0.0.1:7878" }'
~~~

## ChatGPT

本机 stdio 不能直接填入 ChatGPT 的远程服务器地址。先确认工作区允许自定义 MCP，再按[隧道与受控网关步骤](../DEPLOY_MCP.md)部署只读连接，或按 [OpenAI 接入指南](https://developers.openai.com/apps-sdk/deploy/connect-chatgpt/)接入受控的远程 MCP。安装包不内置云端账号、隧道客户端或令牌。禁止将 7878 和 7879 直接对公网开放。

## 工具不可用时

先运行 [catalog.mjs](examples/catalog.mjs) 以区分主机与客户端问题。若失败，检查 GUI、端口、Node 和 dist 文件是否同版。若脚本成功但客户端不可用，检查生效配置、信任提示、客户端输出、进程重启和同名冲突。若仅个别操作不可用，检查 [权限和错误](errors.md)，不要通过关闭审批绕过限制。
