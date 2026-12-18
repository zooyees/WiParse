$ErrorActionPreference='Stop'
$lab=Join-Path (Get-Location) ('tmp\link128-'+[guid]::NewGuid().ToString('N').Substring(0,6))
$root=Join-Path $lab 'WiParse Lab'
$profileDir=Join-Path $lab 'isolated-profile'
[void][IO.Directory]::CreateDirectory($lab)
$env:TEMP=$env:TMP=$lab
$old=(Resolve-Path 'dist\WiParse-1.2.8-20261217-x64-Setup-R3.exe').Path
$new=(Resolve-Path 'dist\WiParse-1.2.8-20261218-x64-Setup-R4.exe').Path
Write-Output "Lab $lab"
function Install-IsolatedRelease([string]$file){
 if((Get-FileHash -LiteralPath $file).Hash -ne ((Get-Content "$file.sha256" -Raw).Trim() -split '\s+')[0]){throw 'Hash mismatch'}
 $proc=Start-Process -WindowStyle Hidden -Wait -PassThru -FilePath $file -ArgumentList "/S /ISOLATED /AGENTS=codex,claude,vscode,cursor /ACCESS=readonly /D=$root"
 Write-Output "Installer $file exit $($proc.ExitCode)"
 if($proc.ExitCode -ne 0){Get-Content "$lab\WiParse-Setup.log" -Tail 8;throw 'Setup failed'}
 $id=Get-Content -LiteralPath "$root\.wiparse-setup.json" -Raw -Encoding UTF8 | ConvertFrom-Json
 if($id.lab -ne '1' -or $id.directory -ne $root){throw 'Identity mismatch'}
 Write-Output "setup=$($id.setup) build=$($id.build)"
}
Install-IsolatedRelease $old
$cfg=Join-Path $root 'config.json'
[IO.File]::AppendAllText($cfg,"  ")
$before=(Get-FileHash $cfg).Hash
Install-IsolatedRelease $new
if((Get-FileHash $cfg).Hash -ne $before){throw 'User config overwritten'}
foreach ($rel in '.codex\config.toml','.cursor\mcp.json','.claude.json','Code\User\mcp.json'){
 $content=Get-Content (Join-Path $profileDir $rel) -Raw
 if($content -notmatch 'mcp-agent.cjs'){throw "Not readonly $rel"}
 Write-Output "readonly $rel"
}
$wsh=New-Object -ComObject WScript.Shell
$links=Get-ChildItem $profileDir -Recurse -Filter *.lnk | ForEach-Object {$wsh.CreateShortcut($_.FullName).TargetPath}
if($links -notcontains "$root\docs\developer\index.html"){throw 'No offline link'}
$files=Get-Content 'target\setup-128-scope\files.json' -Raw -Encoding UTF8|ConvertFrom-Json
$count=0
foreach($item in $files){
 if($item.path -eq 'config.json'){continue}
 if((Get-FileHash -LiteralPath (Join-Path $root $item.path)).Hash -ne $item.hash){throw "Mismatch $($item.path)"}
 $count++
}
Write-Output "PASS checked $count immutable files, start link and config preserved"

if((Get-Item $new).VersionInfo.FileVersion -ne '1.2.8.4'){throw 'Wrong installer'}
$exe=Join-Path $root 'bin/WiParse.exe'
if((Get-FileHash $exe).Hash -ne (Get-FileHash 'target/release/wiparse-gui.exe').Hash){throw 'Wrong release GUI'}
Write-Output "PASS installer 1.2.8.4 and new Release GUI"
