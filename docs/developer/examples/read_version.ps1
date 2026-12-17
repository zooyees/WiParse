param([ValidateRange(1,65535)][int]$Port=7878)
$ErrorActionPreference='Stop'
$body=@{method='system.version';params=@{}} | ConvertTo-Json -Compress
$response=Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:$Port/v1/invoke" -Body $body -ContentType 'application/json' -TimeoutSec 5 -MaximumRedirection 0
if($response.ok -ne $true -or $response.cmd -ne 'system.version'){throw "Unexpected reply: $($response.error.message)"}
$response.data.version
