# Shared by setup, repair and the registered uninstaller. No process is stopped by a scan.
function Get-InstallRoot {
    if($labMode){
        $file=Join-Path $env:TEMP 'lab-location.txt'
        if([IO.File]::Exists($file)){ return [IO.File]::ReadAllText($file,[Text.Encoding]::Unicode).Trim() }
        return ''
    }
    return [Microsoft.Win32.Registry]::GetValue("HKEY_CURRENT_USER\$key",'InstallLocation','')
}
function Clear-Registration {
    if((Get-InstallRoot) -ne $root){return}
    if($labMode){[IO.File]::Delete((Join-Path $env:TEMP 'lab-location.txt'));return}
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($key,$false)
}
function Test-PathBudget {
    if([IO.File]::Exists($root)){throw '目标路径是文件，请选择独立文件夹。'}
    if($root -match '[:\\]([^\\]*[. ]\\|[^\\]*[. ]$)' -or $root.Substring(2).Contains(':')){throw '请去掉路径末尾的空格、点或多余的冒号。'}
    $volume=[IO.DriveInfo]::new([IO.Path]::GetPathRoot($root))
    if(!$volume.IsReady -or $volume.DriveType -notin 'Fixed','Removable'){throw '安装磁盘不可用。请接入原本地磁盘或检查盘符。'}
    if($Purpose -eq 'install'){
        $tempDrive=[IO.DriveInfo]::new([IO.Path]::GetPathRoot($env:TEMP))
        $reserve=if($Action -eq 'inspect'){160MB}else{0}
        $needed=400MB
        if($tempDrive.Name -eq $volume.Name){$needed+=$reserve}
        if($volume.AvailableFreeSpace -lt $needed -or $tempDrive.AvailableFreeSpace -lt $reserve){
            throw '磁盘空间不足。请为安装盘预留 400 MB、临时目录预留 160 MB 后重试。'
        }
    }
    $dir=if($Purpose -eq 'remove'){$root}else{[IO.Path]::GetDirectoryName($root)}
    while(![IO.Directory]::Exists($dir)){$dir=[IO.Path]::GetDirectoryName($dir)}
    $probe=Join-Path $dir ('.wp-write-'+[guid]::NewGuid().ToString('N'))
    try{
        $tmp=[IO.FileStream]::new($probe,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None,4096,[IO.FileOptions]::DeleteOnClose)
        $tmp.Dispose()
    }catch{throw "目录不可写，请检查磁盘和文件夹权限，或选择当前用户的目录。$dir"}
}
function Get-AppProcesses {
    $paths=@{
        "$root\bin\WiParse.exe"='主程序'
        "$root\bin\WiParse-CLI.exe"='CLI'
        "$root\bin\WiParse-Service.exe"='自动化服务'
        "$root\runtime\node\node.exe"='Node（插件或 MCP）'
        "$root\WiParse.exe"='启动器'
    }
    foreach($p in Get-Process -Name WiParse,WiParse-CLI,WiParse-Service,node -ErrorAction SilentlyContinue){
        try{
            $file=$p.Path
            if(!$file -or !$paths.ContainsKey($file)){continue}
            $stamp=$p.StartTime.ToUniversalTime().Ticks
            [pscustomobject]@{proc=$p;id=$p.Id;file=$file;label=$paths[$file];identity="$($p.Id)-$stamp-$file"}
        }catch{continue}
    }
}
function Test-ProcessIdentity($entry){
    $p=$entry.proc
    try{
        # Open a handle before checking the creation time to protect against PID reuse.
        $null=$p.Handle
        return (!$p.HasExited -and $p.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId -and $p.Path -eq $entry.file -and "$($p.Id)-$($p.StartTime.ToUniversalTime().Ticks)-$($p.Path)" -eq $entry.identity)
    }catch{return $false}
}
function Invoke-OwnedService($entry,$route){
    $lockPath="$root\automation-data\service.lock"
    $tokenPath="$root\automation-data\service-token.json"
    Check-LocalPath $lockPath
    Check-LocalPath $tokenPath
    if(!(Test-ProcessIdentity $entry) -or [IO.File]::ReadAllText($lockPath).Trim() -ne [string]$entry.id){throw '服务身份已改变，请重新检测。'}
    $auth=[IO.File]::ReadAllText($tokenPath)|ConvertFrom-Json
    $port=[int]$auth.port
    if((!$labMode -and $port -ne 7879) -or $port -lt 1 -or $port -gt 65535 -or !$auth.token){throw '服务端口或身份不匹配。'}
    $req=[Net.WebRequest]::Create("http://127.0.0.1:$port/v1/$route")
    $req.AllowAutoRedirect=$false
    $req.Proxy=$null
    $req.Timeout=2500
    $req.ReadWriteTimeout=2500
    if($route -eq 'stop'){$req.Method='POST';$req.ContentLength=0}
    $req.Headers['Authorization']='Bearer '+$auth.token
    $resp=$req.GetResponse()
    try{
        $reader=[IO.StreamReader]::new($resp.GetResponseStream())
        try{$body=$reader.ReadToEnd()|ConvertFrom-Json}finally{$reader.Dispose()}
    }finally{$resp.Dispose()}
    if(!$body.ok){throw '服务拒绝停止，请检查活动任务。'}
    return $body.data
}
function Request-Exit($items,$force){
    $snapshot="$PSScriptRoot\occupants.json"
    if(![IO.File]::Exists($snapshot)){throw '请重新检测占用进程。'}
    $seen=[IO.File]::ReadAllText($snapshot)|ConvertFrom-Json
    if($seen.root -ne $root){throw '安装位置已改变，请重新检测。'}
    foreach($x in $items){
        if($x.identity -notin $seen.ids -or !(Test-ProcessIdentity $x)){throw '进程或会话已经改变，请重新检测，未终止新进程。'}
    }
    foreach($x in $items){
        if($x.label -ne '自动化服务'){continue}
        try{$health=Invoke-OwnedService $x health}catch{throw '无法核验后台服务，未强制停止。请先在原程序中结束任务并停止服务，或重启电脑后重试。'}
        if($health.schema_version -ne 'wiparse.automation/1' -or $null -eq $health.service.active_jobs -or $health.service.active_jobs -ne 0){
            throw '服务有活动任务或状态未知。请在 WiParse 中结束任务后重试，未强制关闭。'
        }
    }
    foreach($x in $items){
        if(!(Test-ProcessIdentity $x)){continue}
        if($x.label -eq '主程序' -and !$force){
            [void]$x.proc.CloseMainWindow()
            Record "Requested GUI exit PID $($x.id)"
        }elseif($force -and $x.label -notin '自动化服务','启动器'){
            $x.proc.Kill()
            Record "Confirmed end PID $($x.id) $($x.label)"
        }
    }
    $until=[datetime]::UtcNow.AddSeconds(4)
    while([datetime]::UtcNow -lt $until -and @($items|Where-Object {$_.label -eq '主程序' -and !$_.proc.HasExited}).Count){Start-Sleep -Milliseconds 150}
    foreach($x in $items){
        if($x.label -ne '自动化服务' -or !(Test-ProcessIdentity $x)){continue}
        if(@(Get-AppProcesses|Where-Object label -eq '主程序').Count){continue}
        try{
            $result=Invoke-OwnedService $x stop
            if(!$result.stopped){throw 'busy'}
            Record "Idle service accepted stop PID $($x.id)"
        }catch{
            if(!$x.proc.WaitForExit(1000)){throw '服务未同意停止。请结束运行中的任务后重试。'}
        }
    }
    $until=[datetime]::UtcNow.AddSeconds(4)
    while([datetime]::UtcNow -lt $until -and @(Get-AppProcesses).Count){Start-Sleep -Milliseconds 200}
}
function Assert-AppIdle {
    $items=@(Get-AppProcesses)
    if($items.Count){
        $seen=@{root=$root;ids=@($items|ForEach-Object identity)}
        [IO.File]::WriteAllText("$PSScriptRoot\occupants.json",($seen|ConvertTo-Json),$utf8)
        $desc=($items|Select-Object -First 10|ForEach-Object {"$($_.label) PID $($_.id)"}) -join '、'
        $message="以下进程占用 $root 目录：$desc。请先保存工作并结束测试。"
        Record $message
        Message-ForWizard $message
        if($Action -eq 'close' -and @($items|Where-Object label -notin '自动化服务','启动器').Count){exit 21}
        exit 20
    }
}
function Save-StaleLock {
    $lockPath="$root\automation-data\service.lock"
    if(![IO.File]::Exists($lockPath)){return}
    Check-LocalPath $lockPath
    $owner=0
    $idText=[IO.File]::ReadAllText($lockPath).Trim()
    if(![int]::TryParse($idText,[ref]$owner) -or $owner -lt 1 -or (Get-Process -Id $owner -ErrorAction SilentlyContinue)){
        throw '服务锁仍被使用或无法核对。请检查 automation-data\service.lock 与服务状态，不要直接删除活动锁。'
    }
    if($Action -eq 'install'){
        if(@(Get-AppProcesses).Count -or [IO.File]::ReadAllText($lockPath).Trim() -ne $idText){throw '服务状态已变化，请重新检测。'}
        [IO.File]::Move($lockPath,$lockPath+'.old-'+[guid]::NewGuid().ToString('N'))
        Add-Notice '已备份退出进程遗留的服务锁，保留原始任务数据。'
    }
}
function Get-ActionableError($ex){
    $code=$ex.GetBaseException().HResult -band 0xffff
    if($code -in 32,33){return "文件被其他程序占用。请关闭相关程序或 Agent，稍后重试。$($ex.Message)"}
    if($code -in 5,13){return "访问被拒绝。请检查文件权限、只读状态和安全软件记录。$($ex.Message)"}
    if($code -eq 112){return '磁盘已满，请清理安装盘及临时目录后重试。'}
    if($code -eq 206){return '文件路径过长，请使用较短的安装目录。'}
    if($code -eq 1223){return '已取消运行库安装。请在 Windows 提示中允许安装 VC++ x64 运行库后重试。'}
    return $ex.Message
}
