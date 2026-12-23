<#
Optional. Tells Windows' own antivirus (Microsoft Defender) to leave Ruscord's
two files alone. The installer never does this, and Ruscord works without it
unless Defender blocks it.

It allows exactly these two files and nothing else:
  %LOCALAPPDATA%\Programs\Ruscord\ruscord.exe
  %LOCALAPPDATA%\Programs\Ruscord\ruscord.dll

Defender then no longer checks them, so only do this if you got Ruscord from
https://github.com/kneco6/ruscord. Windows asks for administrator rights.

  powershell -ExecutionPolicy Bypass -File .\allow-in-defender.ps1           allow
  powershell -ExecutionPolicy Bypass -File .\allow-in-defender.ps1 -Undo     take it back
#>
param(
  [switch]$Undo,
  # Set by the script itself: as administrator, LOCALAPPDATA can be another person's.
  [string]$Folder = "$env:LOCALAPPDATA\Programs\Ruscord",
  [switch]$Agreed
)
$ErrorActionPreference = 'Stop'
$files = "$Folder\ruscord.exe", "$Folder\ruscord.dll"

if (-not $Agreed) {
  if ($Undo) { 'Microsoft Defender will check these files again:' } else { 'Microsoft Defender will no longer check these files:' }
  $files | ForEach-Object { "  $_" }
  if ((Read-Host 'Go on? (y/n)') -ne 'y') { 'Nothing was changed.'; return }
}

$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  $again = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Folder `"$Folder`" -Agreed"
  if ($Undo) { $again += ' -Undo' }
  try { Start-Process powershell.exe -Verb RunAs -ArgumentList $again } catch { 'Nothing was changed: Windows did not give administrator rights.' }
  return
}

try {
  if (-not (Get-MpComputerStatus).AntivirusEnabled) { throw 'Microsoft Defender is off here. If you use another antivirus, add the two files to its exceptions yourself.' }
  if ($Undo) { Remove-MpPreference -ExclusionPath $files } else { Add-MpPreference -ExclusionPath $files }
  $now = @((Get-MpPreference).ExclusionPath)
  $wrong = @($files | Where-Object { ($now -contains $_) -eq [bool]$Undo })
  if ($wrong) { throw 'Defender did not take the change. Your organisation may manage it.' }
  if ($Undo) { 'Done. Defender checks both files again.' } else { 'Done. If a file is missing, run the Ruscord installer again and click Repair.' }
} catch {
  "It did not work: $($_.Exception.Message)"
}
Read-Host 'Press Enter to close' | Out-Null
