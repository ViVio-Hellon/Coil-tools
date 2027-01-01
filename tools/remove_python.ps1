# Actions の Windows から Python を取り除く(**使い捨ての試験機だけ**。Actions の外では何もしない)
# 取り除いたあと、python・py・pythonw がどこからも起こせず、登録も無いことを確かめる。残っていれば失敗
param([switch]$CheckOnly)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'GitHub Actions only' }
$names = 'python', 'python3', 'pythonw', 'py', 'pyw'
$keys = 'HKLM:\SOFTWARE\Python', 'HKLM:\SOFTWARE\WOW6432Node\Python', 'HKCU:\SOFTWARE\Python'
function Find-All { $names | ForEach-Object { Get-Command $_ -All -CommandType Application -ErrorAction SilentlyContinue } | ForEach-Object { $_.Source } }
if (-not $CheckOnly) {
    Remove-Item "$env:RUNNER_TOOL_CACHE\Python", "$env:RUNNER_TOOL_CACHE\PyPy" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $keys -Recurse -Force -ErrorAction SilentlyContinue
    foreach ($at in @(Find-All)) { Write-Host "remove: $at"; Remove-Item $at -Force }
}
$left = @(Find-All) + @($keys | Where-Object { Test-Path $_ })
if ($left) { Write-Host "left: $($left -join ', ')"; exit 1 }
Write-Host 'OK  no Python on this machine'
exit 0
