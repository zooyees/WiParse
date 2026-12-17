# Run in a fresh, unmodified extraction before first use. No network or hardware calls.
$ErrorActionPreference='Stop'
$root=[IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot))
$manifest=Get-Content -LiteralPath (Join-Path $root 'release-manifest.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$count=0
$failed=@()
foreach($entry in $manifest.files){
  $full=[IO.Path]::GetFullPath((Join-Path $root $entry.path))
  if(-not $full.StartsWith($root+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'Unexpected path in manifest'}
  if(-not (Test-Path -LiteralPath $full -PathType Leaf) -or (Get-FileHash -Algorithm SHA256 -LiteralPath $full).Hash -ne $entry.sha256){$failed+=$entry.path}
  $count++
}
if($failed.Count){throw ('Modified or missing files: '+($failed -join ', '))}
Write-Output ("SHA256 verified for {0} files. WiParse {1}, build {2}" -f $count,$manifest.version,$manifest.build_id)
