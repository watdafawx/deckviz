# Build the visualizer, copy it into the plugin, and restart the plugin so it relaunches with the new exe.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$plugin = Join-Path $root 'plugin\com.deckviz.visualizer.sdPlugin'

Get-Process deckviz -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500

Push-Location (Join-Path $root 'app')
cargo build --release
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { throw "cargo build failed ($code)" }

$bin = Join-Path $plugin 'bin'
New-Item -ItemType Directory -Force $bin | Out-Null
# The plugin may have relaunched the old exe already; a running exe can be renamed but not overwritten.
Remove-Item (Join-Path $bin 'deckviz.old.exe') -Force -ErrorAction SilentlyContinue
if (Test-Path (Join-Path $bin 'deckviz.exe')) { Move-Item (Join-Path $bin 'deckviz.exe') (Join-Path $bin 'deckviz.old.exe') -Force }
Copy-Item (Join-Path $root 'app\target\release\deckviz.exe') (Join-Path $bin 'deckviz.exe') -Force
Get-Process deckviz -ErrorAction SilentlyContinue | Stop-Process -Force

# Killing the plugin's Node process makes the Elgato app relaunch it (picks up plugin.js changes too).
Get-CimInstance Win32_Process |
  Where-Object { $_.Name -eq 'node.exe' -and $_.CommandLine -match 'com\.deckviz\.visualizer' } |
  ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
Write-Host 'Installed. Plugin relaunching; it starts deckviz.exe (settings: tray icon / %APPDATA%\deckviz\settings.json).'
