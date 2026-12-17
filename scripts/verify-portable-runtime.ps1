param([Parameter(Mandatory=$true)][string]$PackageRoot,[string]$PythonExe='')
$python=if($PythonExe){(Get-Command $PythonExe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source}
$env:WIPARSE_DISABLE_MCP='1'
$ErrorActionPreference='Stop'
$root=(Resolve-Path -LiteralPath $PackageRoot).Path
$repo=Split-Path -Parent $PSScriptRoot
$audit=Join-Path $repo ('tmp/portable-runtime-check-'+[Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $audit | Out-Null
$listener=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$listener.Start();$port=$listener.LocalEndpoint.Port;$listener.Stop()
foreach($name in @('WIPARSE_APP_ROOT','WIPARSE_PROJECT_ROOT','WCM_PROJECT_ROOT','WCM_CONFIG')) {
    Remove-Item -LiteralPath "Env:$name" -ErrorAction SilentlyContinue
}
$env:WIPARSE_API_BIND="127.0.0.1:$port"
$env:WIPARSE_CONFIG=Join-Path $audit 'config.json'
Copy-Item -LiteralPath (Join-Path $root 'config.json') -Destination $env:WIPARSE_CONFIG
$env:TEMP=$audit;$env:TMP=$audit
$env:WIPARSE_APP_ROOT=$audit;$env:WIPARSE_PROJECT_ROOT=$audit
$env:WIPARSE_SERVICE_ROOT=Join-Path $audit 'service'
# Deliberately exclude system Node/npm and all development toolchains.
$env:PATH=Join-Path $env:SystemRoot 'System32'
$gui=Start-Process -FilePath (Join-Path $root 'bin/WiParse.exe') -WorkingDirectory $audit -WindowStyle Hidden -PassThru -RedirectStandardOutput (Join-Path $audit 'gui.stdout.log') -RedirectStandardError (Join-Path $audit 'gui.stderr.log')
try {
    $base="http://127.0.0.1:$port";$health=$null;$deadline=[DateTime]::UtcNow.AddSeconds(25)
    while(-not $health -and [DateTime]::UtcNow -lt $deadline) {
        if($gui.HasExited){throw "GUI exited: $($gui.ExitCode)"}
        try {$health=Invoke-RestMethod "$base/v1/health" -TimeoutSec 1} catch {Start-Sleep -Milliseconds 100}
    }
    $expected=(Get-Content -LiteralPath (Join-Path $root 'mcp/wiparse/package.json') -Raw -Encoding UTF8|ConvertFrom-Json).version
    if(-not $health.ok -or $health.data.version -ne $expected){throw 'GUI health/version failed'}
    foreach($tab in @('serial','data_analysis','test_tool','test_report')) {
        $reply=Invoke-RestMethod "$base/v1/invoke" -Method Post -ContentType 'application/json' -Body (@{method='ui.show';params=@{tab=$tab}}|ConvertTo-Json -Depth 4)
        if(-not $reply.ok){throw "UI page failed: $tab"}
    }
    $cli=& (Join-Path $root 'bin/WiParse-CLI.exe') --url $base api health
    if($LASTEXITCODE -ne 0 -or -not (($cli -join "`n")|ConvertFrom-Json).ok){throw 'Bundled CLI could not reach GUI'}
    & (Join-Path $root 'bin/WiParse-Service.exe') --help *> (Join-Path $audit 'service-help.log')
    if($LASTEXITCODE -ne 0){throw 'Bundled Service could not start'}
    $node=Join-Path $root 'runtime/node/node.exe'
    & $node (Join-Path $root 'test-tools/runner.mjs') --list *> (Join-Path $audit 'plugins.log')
    if($LASTEXITCODE -ne 0){throw 'Bundled Node plugin discovery failed'}
    $d=Join-Path $root 'docs/developer'
    $methods=Get-Content "$d/agent.json" -Raw -Encoding UTF8|ConvertFrom-Json
    $cap=Invoke-RestMethod "$base/v1/capabilities" -TimeoutSec 5
    $actual=$cap.data.methods.method|Sort-Object -Unique
    $expectedMethods=$methods.methods|Where-Object {$_.gui}|ForEach-Object {$_.method}|Sort-Object -Unique
    if($actual.Count -ne $methods.gui_methods -or (Compare-Object $actual $expectedMethods)){throw 'Capability list mismatch'}
    $py='skipped'
    if($python){
        $py=& $python "$d/examples/read_version.py" $port
        if($LASTEXITCODE -ne 0 -or $py -ne $expected){throw 'Python example failed'}
    }
    $js=& $node "$d/examples/read_version.mjs" $port
    $posh=& "$d/examples/read_version.ps1" -Port $port
    if($js -ne $expected -or $posh -ne $expected){throw 'Version mismatch'}
    $catalog=& $node "$d/examples/catalog.mjs" $port
    if($LASTEXITCODE -ne 0){throw 'MCP example failed'}
    $env:WIPARSE_URL=$base
    foreach($step in 'preflight','run','stop'){
        & $node "$root/test-tools/runner.mjs" --plugins-root "$d/plugins" --plugin reference-demo --data-root "$audit/demo" --lifecycle $step *> "$audit/$step.log"
        if($LASTEXITCODE -ne 0){throw "Demo error $step"}
    }
    $summary=Get-ChildItem "$audit/demo" -Recurse -Filter summary.md
    if((Get-Content $summary.FullName -Raw) -notmatch '2750'){throw 'Demo result incomplete'}
    $catalog=$catalog | ConvertFrom-Json
    if(!$catalog.readonly -or $catalog.methods -ne $methods.gui_methods -or $catalog.tools -ne $methods.tools.Count){throw "MCP reference mismatch"}
    $ps=Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
    & $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'mcp/wiparse/setup-mcp.ps1') -VerifyOnly -SkipNpm -Url $base *> (Join-Path $audit 'mcp-setup.log')
    if($LASTEXITCODE -ne 0){throw 'Offline MCP setup failed'}
    & $ps -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'mcp/wiparse/setup-mcp.ps1') -ProjectDir $audit -SkipNpm -Url $base *> (Join-Path $audit 'mcp-generate.log')
    if($LASTEXITCODE -ne 0){throw 'Offline MCP example generation failed'}
    $registration=Get-Content -LiteralPath (Join-Path $audit '.cursor/mcp.json') -Raw -Encoding UTF8|ConvertFrom-Json
    if($registration.mcpServers.wiparse.command -ne $node.Replace('\','/')){throw 'MCP did not use the relocated bundled Node'}
    if($registration.mcpServers.wiparse.args[0] -ne (Join-Path $root 'mcp/wiparse/dist/index.js').Replace('\','/')){throw 'MCP points to the wrong machine/path'}
    if((Get-Content -LiteralPath (Join-Path $audit 'gui.stderr.log') -Raw -ErrorAction SilentlyContinue) -match 'Configuration load failed'){throw 'Portable configuration rejected'}
    @{ok=$true;root=$root;python=$py;catalog=$catalog;demo='passed';version=$health.data.version;gui='passed';cli='passed';service='passed';plugin_discovery='passed';mcp_offline_setup='passed';system_node_available=$false;user_cursor_modified=$false;audit=$audit}|ConvertTo-Json
} finally {
    if(-not $gui.HasExited){[void]$gui.CloseMainWindow();if(!$gui.WaitForExit(4000)){Stop-Process -Id $gui.Id -Force}}
}
