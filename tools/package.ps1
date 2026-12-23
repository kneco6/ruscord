<#
Builds the programs of a release and puts them into a new folder, without
debug info and without anything about this PC, together with LICENSE,
CREDITS.md and the optional allow-in-defender.ps1. Their debug info goes to another folder, which is never published.

  .\tools\package.ps1 -Out <folder> -Symbols <folder>
#>
param(
  [Parameter(Mandatory)][string]$Out,
  [Parameter(Mandatory)][string]$Symbols
)
$ErrorActionPreference = 'Stop'
# The installer comes last, because the other two go into it.
$files = 'ruscord.dll', 'ruscord.exe', 'RuscordInstaller.exe'
$texts = 'LICENSE', 'CREDITS.md', 'tools\allow-in-defender.ps1'

foreach ($folder in $Out, $Symbols) {
  if (Test-Path $folder) { throw "$folder is there already" }
}

$repo = Split-Path $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
$oldFiles = $env:RUSCORD_FILES
$env:RUSCORD_FILES = $null
Push-Location $repo
try {
  $sysroot = rustc --print sysroot
  if ($LASTEXITCODE) { throw 'rustc does not run' }
  $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
  # Rust writes the paths of source files into programs, for panic messages.
  # The last one that fits counts, so the user folder comes first.
  $remap = @("$env:USERPROFILE=home", "$cargoHome=cargo", "$cargoHome\registry\src=crates", "$sysroot=rust", "$repo=ruscord")
  # Unlike RUSTFLAGS, this allows spaces in paths.
  $env:CARGO_ENCODED_RUSTFLAGS = ($remap | ForEach-Object { "--remap-path-prefix=$_" }) -join [char]0x1F
  # Part of the pinned toolchain; it has no strip program of its own.
  $objcopy = "$sysroot\lib\rustlib\x86_64-pc-windows-gnu\bin\rust-objcopy.exe"
  if (-not (Test-Path $objcopy)) { throw "$objcopy is missing" }

  New-Item -ItemType Directory $Out, $Symbols | Out-Null
  Copy-Item ($texts | ForEach-Object { "$repo\$_" }) $Out
  $Out, $Symbols = $Out, $Symbols | ForEach-Object { (Resolve-Path $_).ProviderPath }
  foreach ($f in $files) {
    $what = if ($f -eq 'ruscord.dll') { '-p', 'ruscord-dll' } else { '-p', 'ruscord-setup', '--bin', ($f -replace '\.exe$') }
    if ($f -eq 'RuscordInstaller.exe') { $env:RUSCORD_FILES = $Out }
    # Cargo reports on stderr, which PowerShell 5 takes for errors if redirected.
    $ErrorActionPreference = 'Continue'
    cargo build --release $what
    $ErrorActionPreference = 'Stop'
    if ($LASTEXITCODE) { throw 'the build failed' }
    # From the same build, so that the addresses in both are the same.
    & $objcopy --only-keep-debug "$target\release\$f" "$Symbols\$f.debug"
    if ($LASTEXITCODE) { throw "no debug info from $f" }
    & $objcopy --strip-all "$target\release\$f" "$Out\$f"
    if ($LASTEXITCODE) { throw "$f could not be stripped" }
  }
} finally {
  $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
  $env:RUSCORD_FILES = $oldFiles
  Pop-Location
}

# Whoever takes it now could offer files there. In parts, so that a search for
# it finds only real uses.
$oldAccount = 'Kron' + 'ex6'

# What must not be in a shipped file, in any case, in ASCII or UTF-16.
function Find-Personal([string]$File) {
  $text = Read-Bytes $File
  $words = @{ 'the user name' = $env:USERNAME; 'the user folder' = Split-Path $env:USERPROFILE -Leaf; 'the computer name' = $env:COMPUTERNAME; 'a Users path' = 'Users\'; 'a Users path with /' = 'Users/'; 'the old name of the GitHub account' = $oldAccount }
  foreach ($what in $words.Keys) {
    foreach ($encoding in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode) {
      $bytes = [Text.Encoding]::GetEncoding(28591).GetString($encoding.GetBytes($words[$what]))
      $at = $text.IndexOf($bytes, [StringComparison]::OrdinalIgnoreCase)
      if ($at -ge 0) {
        $from = [math]::Max(0, $at - 40)
        $near = $text.Substring($from, [math]::Min(120, $text.Length - $from)) -replace '[^\x20-\x7E]', '.'
        "$(Split-Path $File -Leaf) holds $what ($($encoding.WebName)): $near"
      }
    }
  }
}

# One character for each byte.
function Read-Bytes([string]$File) { [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($File)) }
$installer = Read-Bytes "$Out\RuscordInstaller.exe"
foreach ($f in 'ruscord.exe', 'ruscord.dll') {
  if ($installer.IndexOf((Read-Bytes "$Out\$f"), [StringComparison]::Ordinal) -lt 0) { throw "$f is not in the installer" }
}
# The Restart button in ruscord.dll looks for these words, and an optimised
# build could do without them.
$program = Read-Bytes "$Out\ruscord.exe"
if ($program.IndexOf('restart-now', [StringComparison]::Ordinal) -lt 0) { throw 'ruscord.exe does not hold restart-now' }
if ($program.IndexOf('usage: ruscord [', [StringComparison]::Ordinal) -ge 0) { throw 'ruscord.exe looks like the old launcher' }
$found = @($files + $texts | ForEach-Object { Find-Personal "$Out\$(Split-Path $_ -Leaf)" })
if ($found) {
  # So that nobody publishes them all the same.
  Remove-Item $Out -Recurse
  throw "Not packaged:`n" + ($found -join "`n")
}
foreach ($f in $files) {
  [pscustomobject]@{
    File = $f
    'Shipped MB' = [math]::Round((Get-Item "$Out\$f").Length / 1MB, 2)
    'Symbols MB' = [math]::Round((Get-Item "$Symbols\$f.debug").Length / 1MB, 1)
  }
}
