# Current-user launcher. No elevation, network discovery, device actions or service registration.
param([switch]$StopService)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
$dir=Join-Path $root 'automation-data'
$service=Join-Path $root 'bin\WiParse-Service.exe'
$gui=Join-Path $root 'bin\WiParse.exe'
$env:PATH=(Join-Path $root 'runtime\node')+';'+$env:PATH
$env:WIPARSE_SERVICE_ROOT=$dir
$servicePort=7879
if($env:WIPARSE_SETUP_HIDDEN -eq '1' -and (Get-Content -LiteralPath (Join-Path $root '.wiparse-setup.json') -Encoding UTF8 -Raw|ConvertFrom-Json).lab -eq '1'){
    $servicePort=38779
}
Set-Location -LiteralPath $root
function Show-WiParseNotice([string]$message) {
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show($message,'WiParse')
}
function Invoke-WiParseLocal([string]$route) {
    $credentials=Get-Content -Raw -LiteralPath (Join-Path $dir 'service-token.json') -Encoding UTF8 | ConvertFrom-Json
    if($credentials.port -ne $servicePort -or !$credentials.token){throw '服务端口或身份无效'}
    $request=[Net.WebRequest]::Create("http://127.0.0.1:$servicePort/v1/$route")
    $request.Proxy=$null
    $request.AllowAutoRedirect=$false
    $request.Timeout=2000
    if($route -eq 'stop'){$request.Method='POST';$request.ContentLength=0}
    $request.Headers['Authorization']='Bearer '+$credentials.token
    $response=$request.GetResponse()
    try{
        $reader=[IO.StreamReader]::new($response.GetResponseStream())
        try { $reply=($reader.ReadToEnd() | ConvertFrom-Json) } finally { $reader.Dispose() }
        if(!$reply.ok){throw $reply.error}
        return $reply.data
    }finally{$response.Dispose()}
}
function Get-WiParseOwner {
    $lock=Join-Path $dir 'service.lock'
    if(Test-Path -LiteralPath $lock){
        $proc=Get-Process -Id ([int](Get-Content -LiteralPath $lock -Raw)) -ErrorAction SilentlyContinue
        if(!$proc -or $proc.Path -ne $service){throw '服务锁不匹配，请核查 automation-data 目录和运行中的服务。'}
        return $proc
    }
}
if($StopService){
    try {
        if(Get-WiParseOwner){[void](Invoke-WiParseLocal stop)}
    }catch{Show-WiParseNotice "未停止服务。请先结束活动任务，并检查本机服务状态。$($_.Exception.Message)";exit 1}
    exit 0
}
$owned=$null
try{
    try{
        if(!(Get-WiParseOwner)){
            $info=[Diagnostics.ProcessStartInfo]::new($service,"--data-root automation-data --port $servicePort")
            $info.WorkingDirectory=$root
            $info.UseShellExecute=$false
            $info.CreateNoWindow=$true
            $owned=[Diagnostics.Process]::Start($info)
        }
        $ready=$false
        for($i=0;$i -lt 50;$i++){
            if($owned -and $owned.HasExited){break}
            try{
                $owner=Get-WiParseOwner
                if($owner -and (!$owned -or $owned.Id -eq $owner.Id) -and (Invoke-WiParseLocal health).schema_version -eq 'wiparse.automation/1'){$ready=$true;break}
            }catch{}
            Start-Sleep -Milliseconds 120
        }
        if(!$ready){throw '请检查 7879 端口、服务进程和数据目录。'}
    }catch{Show-WiParseNotice "本地自动化服务不可用，仍可使用主程序。$($_.Exception.Message)"}
    $guiInfo=[Diagnostics.ProcessStartInfo]::new($gui)
    $guiInfo.UseShellExecute=$false
    $guiInfo.WorkingDirectory=$root
    $guiInfo.CreateNoWindow=$true
    if($env:WIPARSE_SETUP_HIDDEN -eq '1'){$guiInfo.WindowStyle='Hidden'}
    $window=[Diagnostics.Process]::Start($guiInfo)
    $window.WaitForExit()
} catch { Show-WiParseNotice "启动失败。$($_.Exception.Message)" }
finally{
    if($owned -and !$owned.HasExited){
        try{
            if((Get-WiParseOwner).Id -eq $owned.Id -and !(Get-Process WiParse -ErrorAction SilentlyContinue | Where-Object Path -eq $gui)){
                [void](Invoke-WiParseLocal stop)
                [void]$owned.WaitForExit(3000)
            }
        }catch{ Show-WiParseNotice '服务忙或未响应，已保留进程。任务结束后可用开始菜单中的“停止 WiParse 服务”。' }
    }
}

