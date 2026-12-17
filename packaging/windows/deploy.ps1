#Requires -Version 5.1
param(
 [Parameter(Mandatory=$true)][string]$Root,
 [ValidateSet('inspect','close','force','install','remove','forget')][string]$Action='install',
 [ValidateSet('install','remove')][string]$Purpose='install',
 [ValidateSet('skip','readonly','full')][string]$Mode='skip',
 [ValidatePattern('^[01]{4}$')][string]$Agents='0000',
 [string]$Desktop='1',[string]$Lab='0'
)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\maintenance.ps1"
if($Action -in 'install','remove'){$Purpose=$Action}
$root=[IO.Path]::GetFullPath($Root).TrimEnd('\')
$labMode=$Lab -eq '1'
$profileDir=$env:USERPROFILE
$menuBase=[Environment]::GetFolderPath('Programs')
$desktopDir=[Environment]::GetFolderPath('DesktopDirectory')
$key='Software\Microsoft\Windows\CurrentVersion\Uninstall\WiParse.Desktop'
if($labMode){
    $profileDir=Join-Path (Split-Path $root -Parent) 'isolated-profile'
    $menuBase=Join-Path $profileDir 'Programs'
    $desktopDir=Join-Path $profileDir 'Desktop'
    $env:CODEX_HOME=$env:CLAUDE_CONFIG_DIR=$null
    $env:APPDATA=$env:LOCALAPPDATA=$env:USERPROFILE=$profileDir
    [void][IO.Directory]::CreateDirectory($desktopDir)
}
$menu=Join-Path $menuBase 'WiParse'
$log=Join-Path $env:TEMP 'WiParse-Setup.log'
function Record([string]$s){
    try{Add-Content -LiteralPath $log -Encoding UTF8 -Value ("{0:s} {1}" -f [datetime]::Now,$s)}catch{Write-Warning 'Setup log unavailable'}
    Write-Output $s
}
$stateFile=Join-Path $root '.wiparse-setup.json'
$stage=$null
$back=$null
$installed=[Collections.Generic.List[string]]::new()
$moved=[Collections.Generic.List[string]]::new()
$created=[Collections.Generic.List[string]]::new()
$utf8=[Text.UTF8Encoding]::new($false)
$sha=[Security.Cryptography.SHA256]::Create()
function Digest($file){
    $f=[IO.File]::OpenRead($file)
    try{return [BitConverter]::ToString($sha.ComputeHash($f)).Replace('-','')}finally{$f.Dispose()}
}
function Check-LocalPath($path){
    if($path -notmatch '^[a-zA-Z]:\\.+'){throw "A local, dedicated folder is required"}
    while($path.Length -gt 3){
        if([IO.Directory]::Exists($path) -or [IO.File]::Exists($path)){
            if([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint){throw "Link in installation path: $path"}
        }
        $path=[IO.Path]::GetDirectoryName($path)
    }
}
function Test-Mutable($name){return ($name -eq 'config.json' -or $name -like 'recipes/*' -or $name -like 'test-tools/plugins/*/station.json')}
function Run-Node($folder,$mode){
    & "$folder\runtime\node\node.exe" "$PSScriptRoot\setup-mcp.cjs" $folder $profileDir $mode
    if($LASTEXITCODE -ne 0){throw "MCP $mode failed."}
}
$notes=[Collections.Generic.List[string]]::new()
$ownedLinks=@{}
$replaced=@{}
$tracked=@{}
function Add-Notice([string]$message){
    $notes.Add($message)
    Record $message
}
function Message-ForWizard([string]$message){
    [IO.File]::WriteAllText("$PSScriptRoot\status.txt",($message -replace '[\r\n]+',' '),[Text.UnicodeEncoding]::new($false,$false))
}
function Update-Agents($actionMode){
    if(!$nodeSource){$nodeSource=$root}
    $clients=@('codex','claude','vscode','cursor')
    $names=@('Codex','Claude Code','VS Code','Cursor')
    for($j=0;$j -lt $clients.Count;$j++){
        $id=$clients[$j]
        $old=$prior.agents.$id
        if(!$old -and $id -eq 'cursor' -and $prior.cursor -in 'readonly','full'){
            $old=@{mode="legacy-$($prior.cursor)";key='legacy'}
        }
        if($old){$tracked[$id]=$old}
        if($actionMode -eq 'remove'){
            if(!$old){continue}
        }elseif($Agents[$j] -ne '1' -or $actionMode -eq 'skip'){continue}
        $was=if($old){$old.mode}else{'skip'}
        $binding=if($old){$old.key}else{'none'}
        try{
            if((Digest "$nodeSource\runtime\node\node.exe") -ne $known['runtime/node/node.exe']){throw 'Cannot verify Node'}
            $configId=& "$nodeSource\runtime\node\node.exe" "$PSScriptRoot\agent-config.cjs" $root $profileDir $id $actionMode $was $binding
            if($LASTEXITCODE -or $configId -notmatch '^[a-f0-9]{64}$'){throw 'Conflict'}
            $tracked[$id]=@{mode=$actionMode;key=$configId}
            Record "MCP $id $actionMode OK"
        }catch{
            Add-Notice "$($names[$j]) 的 MCP 配置冲突或不可用，已跳过，请检查客户端配置。"
        }
    }
}
function Link-Path($dest,$index){
    if($index -eq 0){return $dest}
    $stem=[IO.Path]::GetFileNameWithoutExtension($dest)
    $suffix=if($index -eq 1){' 1.2.8'}else{" 1.2.8 ($index)"}
    return Join-Path ([IO.Path]::GetDirectoryName($dest)) ($stem+$suffix+'.lnk')
}
function Find-OwnedLink($dest,$target,$argv){
    if(!$prior){return}
    $names=foreach($idx in 0..30){
        $candidate=Link-Path $dest $idx
        $candidate
        if($idx -gt 0){Join-Path (Split-Path $dest -Parent) ([IO.Path]::GetFileName($candidate).Replace(' 1.2.8',' 1.2.7'))}
    }
    foreach($path in $names){
        if(![IO.File]::Exists($path)){continue}
        try{
            if([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint){continue}
            if($null -ne $prior.linkHashes){
                if($prior.linkHashes.$path -ne (Digest $path)){continue}
            }elseif($path -ne $dest){continue}
            $link=$wsh.CreateShortcut($path)
            if($link.TargetPath -eq $target -and $link.Arguments -eq $argv){return $path}
        }catch{continue}
    }
}
function Manage-Link($dest,$target,$argv,$icon,$enabled){
    $existing=Find-OwnedLink $dest $target $argv
    $replace=$null
    if(!$existing -and $prior -and $target -eq "$root\WiParse.exe"){
        $legacy=if($argv -eq '--stop'){$launch+' -StopService'}else{$launch}
        $replace=Find-OwnedLink $dest $ps $legacy
        if($replace -and $Action -eq 'remove'){[IO.File]::Delete($replace);return}
        if($replace){$enabled=$true}
    }
    if($existing){
        if($Action -eq 'remove'){[IO.File]::Delete($existing)}
        else{$ownedLinks[$existing]=Digest $existing}
        return
    }
    if(!$enabled -or $Action -eq 'remove'){return}
    $folder=[IO.Path]::GetDirectoryName($dest)
    Make-Directory $folder
    $tmpLink=Join-Path $folder ('.wp-'+[guid]::NewGuid().ToString('N')+'.lnk')
    try{
        $lnk=$wsh.CreateShortcut($tmpLink)
        $lnk.TargetPath=$target
        $lnk.Arguments=$argv
        $lnk.WorkingDirectory=$root
        $lnk.IconLocation=$icon
        $lnk.Save()
        $hash=Digest $tmpLink
        if($replace){
            $backup=Join-Path $folder ('.wp-'+[guid]::NewGuid().ToString('N')+'.bak')
            [IO.File]::Replace($tmpLink,$replace,$backup)
            $replaced[$replace]=$backup
            $ownedLinks[$replace]=$hash
            return
        }
        foreach($idx in 0..30){
            $path=Link-Path $dest $idx
            if([IO.File]::Exists($path) -or [IO.Directory]::Exists($path)){continue}
            if($idx -eq 0 -and $folder -eq $desktopDir -and !$labMode){
                $public=[Environment]::GetFolderPath('CommonDesktopDirectory')
                if($public -and [IO.File]::Exists((Join-Path $public 'WiParse.lnk'))){continue}
            }
            [IO.File]::Move($tmpLink,$path)
            $created.Add($path)
            $ownedLinks[$path]=$hash
            if($idx -gt 0){Add-Notice "已保留原快捷方式，新入口为 $([IO.Path]::GetFileName($path))。"}
            return
        }
        throw 'Too many existing shortcuts'
    }finally{if([IO.File]::Exists($tmpLink)){[IO.File]::Delete($tmpLink)}}
}
function Update-Links{
    if(!$wsh){Add-Notice '系统快捷方式组件不可用，请从安装目录启动。';return}
    foreach($l in $links){
        try{
            Manage-Link $l[0] $l[1] $l[2] "$root\bin\WiParse.exe,0" ($l[0] -ne "$desktopDir\WiParse.lnk" -or $Desktop -eq '1')
        }catch{Add-Notice "已跳过快捷方式 $([IO.Path]::GetFileName($l[0]))。";Record $_.Exception.Message}
    }
}
function Write-ClientSamples($dir){
    Make-Directory $dir
    $node="$root\runtime\node\node.exe".Replace('\','/')
    $script="$root\mcp\wiparse\dist\index.js".Replace('\','/')
    $entry=[ordered]@{command=$node;args=@($script);env=@{WIPARSE_URL='http://127.0.0.1:7878';WIPARSE_MCP_READ_ONLY='1'}}
    [IO.File]::WriteAllText("$dir\stdio.json",($entry|ConvertTo-Json -Depth 8),$utf8)
    [IO.File]::WriteAllText("$dir\mcpServers.json",(@{mcpServers=@{wiparse=$entry}}|ConvertTo-Json -Depth 8),$utf8)
    $entry.type='stdio'
    [IO.File]::WriteAllText("$dir\vscode.json",(@{servers=@{wiparse=$entry}}|ConvertTo-Json -Depth 8),$utf8)
    $toml=@('[mcp_servers.wiparse]',('command = "'+$node+'"'),('args = ["'+$script+'"]'),'[mcp_servers.wiparse.env]','WIPARSE_URL = "http://127.0.0.1:7878"','WIPARSE_MCP_READ_ONLY = "1"')
    [IO.File]::WriteAllLines("$dir\codex.toml",[string[]]$toml,$utf8)
}
function Make-Directory($dir){[void][IO.Directory]::CreateDirectory($dir)}
function Remove-Empty($dir){
    if([IO.Directory]::Exists($dir) -and [IO.Directory]::GetFileSystemEntries($dir).Length -eq 0){[IO.Directory]::Delete($dir,$false)}
}
function Register-App {
    if($labMode){[IO.File]::WriteAllText((Join-Path $env:TEMP 'lab-location.txt'),$root,[Text.UnicodeEncoding]::new($false,$false));return}
    $reg=[Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($key)
    try{
        $reg.SetValue('DisplayName','WiParse 1.2.8 (x64)')
        $reg.SetValue('DisplayVersion','1.2.8')
        $reg.SetValue('Publisher','WiParse')
        $reg.SetValue('InstallLocation',$root)
        $reg.SetValue('DisplayIcon',"$root\bin\WiParse.exe,0")
        $reg.SetValue('UninstallString',('"{0}\Uninstall.exe"' -f $root))
        $reg.SetValue('QuietUninstallString',('"{0}\Uninstall.exe" /S' -f $root))
        $reg.SetValue('EstimatedSize',317000,[Microsoft.Win32.RegistryValueKind]::DWord)
        $reg.SetValue('NoModify',1);$reg.SetValue('NoRepair',1)
    }finally{$reg.Close()}
}
try{
    Record "$Action $root isolated=$Lab purpose=$Purpose"
    $registered=Get-InstallRoot
    if($registered -and $registered -ne $root){throw "已安装在 $registered 。请选择原位升级，或先卸载旧版后再选择其他位置。"}
    if(!$root -or $root.Length -gt 124 -or $root -match '[%&!;]'){throw 'Choose a short local folder without %, &, ! or ;'}
    Check-LocalPath $root
    $env:NODE_PATH=$env:NODE_OPTIONS=''
    $env:PATH="$env:SystemRoot\System32;$env:SystemRoot"
    $env:WIPARSE_APP_ROOT=$root
    $env:WIPARSE_PROJECT_ROOT=$root
    $env:WIPARSE_CONFIG=Join-Path $root 'config.json'
    $prior=$null
    if($labMode -and !$root.StartsWith(([IO.Path]::GetFullPath($env:TEMP).TrimEnd('\')+'\'),[StringComparison]::OrdinalIgnoreCase)){throw '隔离测试目录必须位于本次临时目录内。'}
    if($Action -eq 'forget'){
        if(!$registered -or $root -ne $registered -or ![IO.Directory]::Exists([IO.Path]::GetPathRoot($root))){throw '未确认原磁盘或登记信息。'}
        if([IO.Directory]::Exists($root)){
            if([IO.Directory]::GetFileSystemEntries($root).Length){throw '旧目录非空，已保留原登记。'}
        }else{
            try{[void][IO.File]::GetAttributes($root);throw '原路径仍存在。'}
            catch [IO.FileNotFoundException]{}catch [IO.DirectoryNotFoundException]{}
        }
        Clear-Registration
        Record 'Cleared obsolete registration only'
        exit 0
    }
    if([IO.File]::Exists($stateFile)){
        Check-LocalPath $stateFile
        $prior=Get-Content -Raw -Encoding UTF8 -LiteralPath $stateFile|ConvertFrom-Json
        if($prior.product -ne 'WiParse.Desktop' -or $prior.directory -ne $root -or $prior.lab -ne $Lab){throw 'Installation identity mismatch'}
    }
    $retained=Join-Path $root '.wiparse-user-data.json'
    $resume=$false
    if(!$prior -and [IO.File]::Exists($retained)){
        Check-LocalPath $retained
        $info=Get-Content -Raw -Encoding UTF8 -LiteralPath $retained|ConvertFrom-Json
        $resume=($info.product -eq 'WiParse.Desktop' -and $info.directory -eq $root -and $info.lab -eq $Lab)
    }
    if($prior -and $prior.setup -gt 5){throw '本机安装器版本较新，请使用同版或更高版本维护。'}
    if(!$prior -and $Purpose -eq 'remove'){throw 'Not an installer-managed WiParse folder'}
    if(!$prior -and !$resume -and [IO.Directory]::Exists($root) -and [IO.Directory]::GetFileSystemEntries($root).Length){throw 'Non-empty folder. Choose a new folder and keep your portable installation.'}
    if($Action -in 'close','force'){
        if(!$prior){throw '未找到受管安装，未关闭程序。'}
        Request-Exit @(Get-AppProcesses) ($Action -eq 'force')
    }
    Assert-AppIdle
    if($prior -and $Purpose -eq 'install'){Save-StaleLock}
    Test-PathBudget
    if($Action -in 'inspect','close','force'){Record 'Preflight OK';exit 0}
    $legacy=Get-Content "$PSScriptRoot\legacy-hashes.json" -Raw -Encoding UTF8|ConvertFrom-Json
    $expected=Get-Content -Raw -Encoding UTF8 -LiteralPath "$PSScriptRoot\files.json" |ConvertFrom-Json
    $known=@{}
    foreach($item in $expected){
        $n=$item.path
        if($n -match '(^/|(^|/)\.{1,2}(/|$)|[:\\])' -or $known.ContainsKey($n)){throw 'Invalid installation inventory'}
        $known[$n]=$item.hash
    }
    $samples=@('stdio.json','mcpServers.json','vscode.json','codex.toml')
    foreach($sample in $samples){$known["mcp/clients/$sample"]='sample'}
    $known['Uninstall.exe']='uninstaller'
    $known['.wiparse-setup.json']='state'
    if($prior -or $resume){
        foreach($n in $known.Keys){ Check-LocalPath (Join-Path $root $n) }
    }
    if($resume){
        foreach($n in $known.Keys){
            if(!(Test-Mutable $n) -and [IO.File]::Exists((Join-Path $root $n))){throw "Non-data file conflicts with reinstall: $n"}
        }
    }
    try{$wsh=New-Object -ComObject WScript.Shell}catch{$wsh=$null}
    $ps="$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
    $launch='-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "'+$root+'\scripts\WiParse-Launch.ps1"'
    $links=@(
        @("$menu\WiParse.lnk","$root\WiParse.exe",''),
        @("$menu\停止 WiParse 服务.lnk","$root\WiParse.exe",'--stop'),
        @("$menu\WiParse CLI.lnk","$env:SystemRoot\System32\cmd.exe",('/D /K set "PATH='+$root+'\bin;'+$root+'\runtime\node;%PATH%"')),
        @("$menu\安装与维护.lnk","$env:SystemRoot\System32\notepad.exe",('"'+$root+'\scripts\安装与维护.txt"')),
        @("$menu\接口文档中心.lnk","$root\docs\developer\index.html",''),
        @("$menu\WiParse 文件夹.lnk","$env:SystemRoot\explorer.exe",('"'+$root+'"')),
        @("$menu\Agent 接入示例.lnk","$env:SystemRoot\explorer.exe",('"'+$root+'\mcp\clients"')),
        @("$desktopDir\WiParse.lnk","$root\WiParse.exe",'')
    )
    if($Action -eq 'remove'){
        $safe=[Collections.Generic.List[string]]::new()
        $folders=@{}
        foreach($item in $expected){
            $name=$item.path
            $file=Join-Path $root $name
            if([IO.File]::Exists($file)){
                $hash=Digest $file
                if($hash -eq $item.hash -or $hash -in $legacy.$name){$safe.Add($file)}
            }
            $dir=[IO.Path]::GetDirectoryName($file)
            while($dir.Length -gt $root.Length){$folders[$dir]=$true;$dir=[IO.Path]::GetDirectoryName($dir)}
        }
        Assert-AppIdle
        foreach($file in $safe){
            if($file -eq "$root\runtime\node\node.exe"){continue}
            if([IO.File]::GetAttributes($file) -band [IO.FileAttributes]::ReadOnly){throw "只读文件无法卸载，请解除只读后重试。$file"}
        }
        foreach($sample in $samples){
            $file=Join-Path $root "mcp\clients\$sample"
            if([IO.File]::Exists($file) -and $prior.samples.$sample -eq (Digest $file)){$safe.Add($file)}
        }
        # Move verified files aside first. Roll back moves on a sharing violation.
        $parent=[IO.Path]::GetDirectoryName($root)
        $back=Join-Path $parent ('.wp-remove-'+[guid]::NewGuid().ToString('N'))
        Make-Directory $back
        foreach($file in $safe){
            $n=$file.Substring($root.Length+1)
            $dst=Join-Path $back $n
            Make-Directory ([IO.Path]::GetDirectoryName($dst))
            [IO.File]::Move($file,$dst)
            $moved.Add($n)
        }
        $nodeSource=$back
        Update-Agents 'remove'
        Update-Links
        try{Remove-Empty $menu}catch{}
        Remove-Empty "$root\mcp\clients"
        foreach($dir in ($folders.Keys |Sort-Object Length -Descending)){Remove-Empty $dir}
        $remaining=@([IO.Directory]::GetFileSystemEntries($root) |Where-Object {$_ -ne $stateFile -and $_ -ne "$root\Uninstall.exe"})
        if($remaining.Count -gt 0 -and ![IO.File]::Exists($retained)){
            [IO.File]::WriteAllText($retained,(@{product='WiParse.Desktop';directory=$root;lab=$Lab}|ConvertTo-Json),$utf8)
        }
        Clear-Registration
        [IO.File]::Delete($stateFile)
        $moved.Clear()
        if([IO.Path]::GetDirectoryName($back) -eq $parent -and [IO.Path]::GetFileName($back) -match '^\.wp-remove-[a-f0-9]{32}$'){
            try{[IO.Directory]::Delete($back,$true)}catch{Add-Notice "卸载完成，暂存目录被占用，已保留 $back"}
        }
        if($remaining.Count){Add-Notice "已保留用户数据或修改过的文件，位置为 $root 。"}
        if($notes.Count){Message-ForWizard ($notes -join ' ')}
        Record 'Uninstall complete. Kept modified files and user data.'
        exit 0
    }
    $parent=[IO.Path]::GetDirectoryName($root)
    $stage=Join-Path $parent ('.wp-new-'+[guid]::NewGuid().ToString('N'))
    $back=Join-Path $parent ('.wp-old-'+[guid]::NewGuid().ToString('N'))
    Make-Directory $stage
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip="$PSScriptRoot\payload.zip"
    if((Digest $zip) -ne ([IO.File]::ReadAllText("$PSScriptRoot\payload.sha256")).Trim()){throw 'Invalid payload SHA256'}
    $archive=[IO.Compression.ZipFile]::OpenRead($zip)
    try{
        foreach($entry in $archive.Entries){
            $name=$entry.FullName.Split('/',2)[1]
            if(!$known.ContainsKey($name)){throw 'Unknown package entry'}
            $file=Join-Path $stage $name
            Make-Directory ([IO.Path]::GetDirectoryName($file))
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,$file)
        }
    }finally{$archive.Dispose()}
    [IO.File]::Copy("$PSScriptRoot\WiParse.exe","$stage\WiParse.exe")
    foreach($extra in 'WiParse-Launch.ps1','安装与维护.txt','mcp-agent.cjs','mcp-host.cjs'){[IO.File]::Copy("$PSScriptRoot\$extra","$stage\scripts\$extra")}
    [IO.File]::Copy("$PSScriptRoot\Uninstall.exe","$stage\Uninstall.exe")
    foreach($item in $expected){
        if((Digest (Join-Path $stage $item.path)) -ne $item.hash){throw "Invalid file $($item.path)"}
    }
    Record "Payload SHA256 and $($expected.Count) files verified"
    $vc=[Microsoft.Win32.Registry]::GetValue('HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64','Version','')
    if(!$vc -or [version]$vc.TrimStart('v') -lt [version]'14.44.35211.0' -or !(Test-Path "$env:SystemRoot\System32\vcruntime140.dll") -or !(Test-Path "$env:SystemRoot\System32\msvcp140.dll")){
        if($labMode){throw 'VC runtime missing, isolated test cannot elevate'}
        Record 'Installing Microsoft VC++ x64'
        $install=Start-Process -FilePath "$stage\runtime\vcredist\VC_redist.x64.exe" -Verb RunAs -ArgumentList '/install /quiet /norestart' -PassThru -Wait
        if($install.ExitCode -eq 3010){Record 'VC runtime requires reboot';exit 42}
        if($install.ExitCode -notin 0,1638){throw "VC++ installation failed $($install.ExitCode)"}
    }else{Record "VC++ $vc ready"}
    Run-Node $stage test
    $manifest=Get-Content "$stage\release-manifest.json" -Encoding UTF8 -Raw|ConvertFrom-Json
    Record '9 plugins and MCP stdio handshake OK'
    Write-ClientSamples "$stage\mcp\clients"
    $sampleHash=@{}
    foreach($sample in $samples){
        $sampleHash[$sample]=Digest "$stage\mcp\clients\$sample"
    }
    $state=@{product='WiParse.Desktop';directory=$root;lab=$Lab;setup=5;build=$manifest.build_id}
    [IO.File]::WriteAllText("$stage\.wiparse-setup.json",($state|ConvertTo-Json),$utf8)
    Assert-AppIdle
    Make-Directory $root
    if($prior){Make-Directory $back}
    foreach($n in $known.Keys){
        $file=Join-Path $root $n
        $from=Join-Path $stage $n
        if([IO.File]::Exists($file)){
            if(Test-Mutable $n){continue}
            if($known[$n] -eq 'sample'){
                $sample=[IO.Path]::GetFileName($file)
                if(!$prior.samples -or $prior.samples.$sample -ne (Digest $file)){
                    $sampleHash.Remove($sample)
                    continue
                }
            }
            if($known[$n] -eq (Digest $file)){continue}
            $save=Join-Path $back $n
            Make-Directory ([IO.Path]::GetDirectoryName($save))
            [IO.File]::Move($file,$save)
            $moved.Add($n)
        }
        Make-Directory ([IO.Path]::GetDirectoryName($file))
        [IO.File]::Move($from,$file)
        $installed.Add($n)
    }
    Update-Links
    $state.linkHashes=$ownedLinks
    $state.samples=$sampleHash
    Register-App
    Update-Agents $Mode
    $state.agents=$tracked
    [IO.File]::WriteAllText($stateFile,($state|ConvertTo-Json -Depth 5),$utf8)
    if($notes.Count){Message-ForWizard ($notes -join ' ')}
    if($resume){[IO.File]::Delete($retained)}
    Record "Installation complete. Agents=$Agents Mode=$Mode Desktop=$Desktop"
    foreach($backup in $replaced.Values){try{[IO.File]::Delete($backup)}catch{}}
    if([IO.Directory]::Exists($back) -and [IO.Path]::GetDirectoryName($back) -eq $parent -and [IO.Path]::GetFileName($back) -match '^\.wp-old-[a-f0-9]{32}$'){
        try{[IO.Directory]::Delete($back,$true)}catch{Write-Warning "Kept backup $back"}
    }
}catch{
    $msg=Get-ActionableError $_.Exception
    $msg=$msg.Substring(0,[Math]::Min(400,$msg.Length))
    $reason=switch -Wildcard ($msg){
        'Non-empty folder*' {'目标目录不是空目录，请另选新目录，保留原便携版。'}
        'Close WiParse*' {'安装文件正在使用，请先退出 WiParse 及相关 MCP 进程。若本机自动化服务仍在运行，请在任务结束后选择开始菜单中的“停止 WiParse 服务”。'}
        'Choose a short*' {'请选择较短的本地路径，避免使用 %、&、! 或分号。'}
        'MCP test failed*' {'离线插件或 MCP 自检未通过，请检查安装日志和运行库。'}
        'Invalid payload*' {'安装数据校验失败，请重新获取完整安装包并核对 SHA-256。'}
        'Invalid file*' {"安装文件校验失败，请检查磁盘及安装包。$msg"}
        'VC++ installation failed*' {"VC++ 运行库安装失败，请检查运行库安装记录并修复后重试。$msg"}
        'Link in installation path*' {"安装目录含符号链接或重解析点，请使用真实目录。$msg"}
        'Installation identity*' {'安装记录与目录不匹配，已停止修改。请核对 .wiparse-setup.json 和原安装位置。'}
        'Not an installer*' {'此处缺少有效安装记录，请核对原目录，无法安全卸载。'}
        'Non-data file*' {"旧程序有残留文件，请先备份并移出冲突文件。$msg"}
        'A local*' {'请选择本机磁盘上的独立文件夹。'}
        default {$msg}
    }
    Message-ForWizard $reason
    Record "Failed at line $($_.InvocationInfo.ScriptLineNumber) $msg"
    if($Action -eq 'remove' -and $moved.Count){
        foreach($n in $moved){
            $file=Join-Path $root $n
            Make-Directory ([IO.Path]::GetDirectoryName($file))
            [IO.File]::Move((Join-Path $back $n),$file)
        }
        Record 'Uninstall files restored after failure'
    }
    if($Action -eq 'install'){
        if(!$prior -and $installed.Count -and !$labMode -and !$registered -and [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$key",'InstallLocation','') -eq $root){
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($key,$false)
        }
        foreach($link in $replaced.Keys){[IO.File]::Replace($replaced[$link],$link,$null)}
        foreach($link in $created){[IO.File]::Delete($link)}
        foreach($n in $installed){[IO.File]::Delete((Join-Path $root $n))}
        foreach($n in $moved){[IO.File]::Move((Join-Path $back $n),(Join-Path $root $n))}
        if(!$prior -and $installed.Count){
            $folders=@{}
            foreach($n in $installed){
                $d=[IO.Path]::GetDirectoryName((Join-Path $root $n))
                while($d.Length -gt $root.Length){$folders[$d]=$true;$d=[IO.Path]::GetDirectoryName($d)}
            }
            foreach($dir in ($folders.Keys |Sort-Object Length -Descending)){Remove-Empty $dir}
            Remove-Empty $root
        }
    }
    exit 1
}finally{
    if($stage -and [IO.Path]::GetDirectoryName($stage) -eq $parent -and [IO.Directory]::Exists($stage) -and [IO.Path]::GetFileName($stage) -match '^\.wp-new-[a-f0-9]{32}$'){
       [IO.Directory]::Delete($stage,$true)
    }
}

