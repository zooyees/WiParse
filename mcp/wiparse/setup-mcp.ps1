#Requires -Version 5.1
<#
.SYNOPSIS
  Install WiParse MCP on this machine and write Cursor mcp.json with real paths.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\setup-mcp.ps1 -RegisterUser
#>
param(
    [switch]$RegisterUser,
    [string]$ProjectDir = "",
    [string]$Url = "http://127.0.0.1:7878",
    [switch]$ReadOnly,
    [switch]$SkipNpm,
    [switch]$VerifyOnly,
    [string]$PackageRoot = ""
)

$ErrorActionPreference = "Stop"
$McpDir = $PSScriptRoot
if ($PackageRoot) {
    $McpDir = (Resolve-Path -LiteralPath (Join-Path $PackageRoot 'mcp\wiparse')).Path
}
$IndexJs = Join-Path $McpDir "dist\index.js"
if ($VerifyOnly -and ($ProjectDir -or $RegisterUser)) { throw "VerifyOnly cannot register Cursor" }
if ($ProjectDir -and $RegisterUser) { throw "Choose project OR user registration" }
if ($ProjectDir) {
    if (-not (Test-Path -LiteralPath $ProjectDir -PathType Container)) { throw "Project directory does not exist" }
    $ProjectDir = (Resolve-Path -LiteralPath $ProjectDir).Path
}
$Url = $Url.TrimEnd('/')
$uri = [uri]$Url
if (-not $uri.IsAbsoluteUri -or $uri.Scheme -notin @('http','https') -or $uri.UserInfo -or $uri.Query -or $uri.Fragment) {
    throw "Use a GUI API base URL without credentials, query or fragment"
}

function Fail([string]$Message) {
    Write-Host "ERROR: $Message" -ForegroundColor Red
    exit 1
}

function Find-Node {
    # Resolve only at setup time; the shipped package contains no machine paths.
    $bundled = [IO.Path]::GetFullPath((Join-Path $McpDir '..\..\runtime\node\node.exe'))
    if (Test-Path -LiteralPath $bundled -PathType Leaf) { return $bundled }
    $cmd = Get-Command node -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source) {
        return $cmd.Source
    }
    $guesses = @(
        (Join-Path $env:ProgramFiles "nodejs\node.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "nodejs\node.exe"),
        (Join-Path $env:LOCALAPPDATA "Programs\nodejs\node.exe")
    )
    foreach ($g in $guesses) {
        if ($g -and (Test-Path -LiteralPath $g)) { return $g }
    }
    return $null
}

if (-not (Test-Path -LiteralPath $IndexJs -PathType Leaf)) {
    Fail "missing dist\index.js under $McpDir (copy the whole mcp\wiparse folder)"
}

$node = Find-Node
if (-not $node) {
    Fail "Node.js 18+ not found. Install LTS from https://nodejs.org and reopen the terminal."
}

$nodeVer = & $node -v
Write-Host "Node: $node $nodeVer"
if ($LASTEXITCODE -ne 0) { Fail "Node could not start" }
if ($nodeVer -match "v(\d+)") {
    $major = [int]$Matches[1]
    if ($major -lt 18) {
        Fail "Node $nodeVer is too old; need 18+"
    }
}

$sdk = Join-Path $McpDir "node_modules\@modelcontextprotocol\sdk"
if (-not (Test-Path -LiteralPath $sdk)) {
    if ($VerifyOnly -or $SkipNpm -or (Test-Path -LiteralPath (Join-Path $McpDir '..\..\runtime\node\node.exe'))) {
        Fail "Missing MCP dependencies. Restore the complete portable folder, or run npm ci in the source checkout."
    }
    $npm = Get-Command npm.cmd -ErrorAction SilentlyContinue
    if (-not $npm) { Fail "npm not found. Restore the complete portable folder." }
    Push-Location -LiteralPath $McpDir
    try {
        & $npm.Source install --omit=dev
        if ($LASTEXITCODE -ne 0) { Fail "npm install failed" }
    } finally { Pop-Location }
}
$action = "generate"
$dest = Join-Path $McpDir "cursor.mcp.generated.json"
if ($VerifyOnly) {
    $action = "verify"
} elseif ($RegisterUser) {
    $dest = Join-Path $env:USERPROFILE ".cursor\mcp.json"
    $action = "merge"
} elseif ($ProjectDir) {
    $dest = Join-Path $ProjectDir ".cursor\mcp.json"
    $action = "merge"
}

# Native arguments preserve Unicode paths on Windows PowerShell 5.1.
@'
const fs = require('node:fs');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const [index, url, action, dest, readOnly] = process.argv.slice(2);
const load = require('node:module').createRequire(index);
const { Client } = load('@modelcontextprotocol/sdk/client/index.js');
const { StdioClientTransport } = load('@modelcontextprotocol/sdk/client/stdio.js');
const posix = p => p.replaceAll('\\', '/');
const server = { command: posix(process.execPath), args: [posix(index)], env: { WIPARSE_URL: url, ...(readOnly==="True"?{WIPARSE_MCP_READ_ONLY:"1"}:{}) } };
const object = v => v !== null && typeof v === 'object' && !Array.isArray(v);
function save() {
  let config = {mcpServers:{}};
  let original;
  if (action === 'merge' && fs.existsSync(dest)) {
    original = fs.readFileSync(dest);
    try {
      config = JSON.parse(new TextDecoder('utf-8', {fatal:true}).decode(original));
    } catch {
      throw new Error('Invalid UTF-8/JSON. Existing Cursor config left unchanged. Merge manually.');
    }
    if (!object(config) || ('mcpServers' in config && !object(config.mcpServers))) {
      throw new Error('Invalid Cursor config structure. File left unchanged.');
    }
    config.mcpServers ??= {};
    if (config.mcpServers.wiparse?.env?.WIPARSE_MCP_READ_ONLY &&
        !server.env.WIPARSE_MCP_READ_ONLY) {
      server.env.WIPARSE_MCP_READ_ONLY = config.mcpServers.wiparse.env.WIPARSE_MCP_READ_ONLY;
    }
    if (JSON.stringify(config.mcpServers.wiparse) === JSON.stringify(server)) {
      console.log('Already registered:',dest);
      return;
    }
  }
  config.mcpServers.wiparse = server;
  fs.mkdirSync(path.dirname(dest), {recursive:true});
  const temp = dest + '.' + randomUUID() + '.tmp';
  try {
    fs.writeFileSync(temp, JSON.stringify(config,null,2)+'\n', {flag:'wx',mode:0o600});
    if (original) {
      if (!original.equals(fs.readFileSync(dest))) throw new Error('Config changed. Retry.');
      const backup = dest + '.' + randomUUID() + '.bak';
      fs.writeFileSync(backup, original, {flag:'wx',mode:0o600});
      console.log('Original saved:',backup);
    } else if (action === 'merge' && fs.existsSync(dest)) {
      throw new Error('Config created concurrently. Retry.');
    }
    fs.renameSync(temp, dest);
    console.log(action === 'merge' ? 'Registered:' : 'Example only:',dest);
  } finally { fs.rmSync(temp,{force:true}); }
}
async function check() {
  const transport = new StdioClientTransport({...server,env:server.env,stderr:'inherit'});
  const client = new Client({name:'wiparse-setup',version:'1.0.0'});
  const timeout = setTimeout(()=>{console.error('MCP startup timed out');process.exit(1)},15000);
  try {
    await client.connect(transport);
    const version = client.getServerVersion()?.version;
    const names = (await client.listTools()).tools.map(t=>t.name);
    const expected = ['brief','select','test','send','report_pack','ui','catalog','query','action','batch'].map(s=>'wiparse_'+s);
    if (version !== load('../package.json').version || !expected.every(n=>names.includes(n))) {
      throw new Error('MCP version or tool list mismatch');
    }
    console.log('MCP',version,names.length,'tools:',names.join(', '));
  } finally {await client.close();clearTimeout(timeout)}
  if (action !== 'verify') save();
}
check().catch(e=>{console.error(e.message);process.exitCode=1});
'@ | & $node - $IndexJs $Url $action $dest ($ReadOnly.IsPresent.ToString())
if ($LASTEXITCODE -ne 0) { Fail "MCP self-check or configuration failed" }
try {
    $health = Invoke-RestMethod -Uri "$Url/v1/health" -TimeoutSec 4 -MaximumRedirection 0
    if (-not $health.ok -or -not $health.data.version) { throw "Unexpected GUI health response" }
    $expected = (Get-Content -LiteralPath (Join-Path $McpDir "package.json") -Raw -Encoding UTF8 | ConvertFrom-Json).version
    Write-Host "GUI API OK: $Url version $($health.data.version)"
    if ($health.data.version -ne $expected) { Write-Warning "GUI version differs from MCP $expected" }
} catch {
    if ($VerifyOnly) { Fail "GUI API unavailable. Check WiParse.exe and -Url." }
    Write-Warning "GUI API unavailable. Check WiParse.exe and -Url before using MCP."
}
if ($action -eq 'merge') { Write-Host "Reload Cursor. Test wiparse_ui with op=state." }
