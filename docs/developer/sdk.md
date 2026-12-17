# 插件 SDK 与最小工程

[SDK 入口](sdk.mjs) 复用随包的测试工具库。[清单](plugins/reference-demo/plugin.json) 定义标识、生命周期、权限和产物。[实现](plugins/reference-demo/index.mjs) 使用合成输入，验证 W 到 mW 的换算，生成 Markdown 报告。它位于独立插件根目录，默认九个插件保持不变。

## 在安装目录运行

~~~powershell
$demo = Join-Path $env:TEMP ("WiParse-demo-" + [guid]::NewGuid())
foreach ($step in 'preflight','run','stop') {
  .\runtime\node\node.exe .\test-tools\runner.mjs --plugins-root .\docs\developer\plugins --plugin reference-demo --data-root $demo --lifecycle $step
  if ($LASTEXITCODE -ne 0) { throw "Runner failed at $step" }
}
Get-ChildItem -LiteralPath $demo -Recurse -Filter summary.md
~~~

预检应返回 synthetic_units。run 产生 run.json 与 artifacts/reports/summary.md，包含 0、1500、2750 mW。stop 返回 no_hardware。GUI 未启动时 runner 可能提示无法确认版本。此例无硬件判定，也不等同于实际设备急停验证。

## 扩展与排错

- 在自己的插件目录使用唯一 id。复制示例后按相对位置调整 SDK 导入。内置库在根目录 test-tools/lib。`createHttpClient({url})` 面向运行中的 GUI，`createClient` 使用 CLI。先查 health，再核对命令和参数。
- 使用 ctx.layout.artifacts_dir 存放本次结果。通过 writeReportWithEvidence、attachArtifacts 和 normalizeResult 生成可定位的正文、附件和统一回执。不要引用上一次任务的文件。若未显示，核对 outputs 的 dir、include 与 view，以及 run.json 中的相对路径和当前项目。
- 参数用 [插件规范](../../test-tools/PLUGIN_SPEC.md) 和 [字段契约](../HUB_UI_FIELDS_CONTRACT.md) 描述。检查缺参、非法值、重入、取消、超时和无正文情形。依赖设备时显式声明权限，预检区分模拟和实机。停止逻辑须可重复调用并释放已获得的资源。
- 调试时保留 runner 退出码、步骤、任务 ID、报错和最小脱敏样例。排查[工作区](../TESTING_HUB_WORKSPACE.md)与[项目配置](../HUB_PROJECT_CONFIG_CONTRACT.md)，切勿在插件或日志中保存访问令牌。
