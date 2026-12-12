# Live smoke of a built daemon on Windows: CI's `windows` job runs it, and so
# can anyone on a Windows machine after `cargo build -p chimaera`:
#
#   pwsh scripts/smoke-windows.ps1 -Daemon target/debug/chimaera.exe
#
# Two daemon runs on one isolated CHIMAERA_HOME:
#   1. start, open a workspace whose path has spaces and non-ASCII letters,
#      run a command in a terminal, read it back from a second connection's
#      replay, then stop the daemon WITH the terminal still open;
#   2. start again, find the same terminal restored, run a command in it,
#      clean up, stop.
# Each run must end by itself with exit code 0 and remove its manifest: a
# crash at shutdown fails the smoke, which a "the request was accepted" check
# cannot see.
#
# Works in Windows PowerShell 5.1 and PowerShell 7. This file is ASCII on
# purpose (5.1 reads a script without a BOM in the ANSI code page), so the
# non-ASCII path is built from code points.
param(
  [Parameter(Mandatory = $true)][string]$Daemon,
  # Where the isolated home, the workspace and the logs go. A fresh folder
  # under it is used, and removed when the smoke passes.
  [string]$Scratch = $env:TEMP
)

$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path $Daemon).Path
$smoke = Join-Path $PSScriptRoot 'smoke-daemon.mjs'
$root = Join-Path $Scratch ("chimaera-smoke-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
# "smoke work space" with o-umlaut, a-ring and two CJK letters.
$workspace = Join-Path $root ("smoke w" + [char]0x00F6 + "rk sp" + [char]0x00E5 + "ce " + [char]0x4F5C + [char]0x696D)
$env:CHIMAERA_HOME = Join-Path $root 'home'
$manifest = Join-Path $env:CHIMAERA_HOME 'data\manifest.json'
$state = Join-Path $root 'kept.json'
New-Item -ItemType Directory -Force $env:CHIMAERA_HOME, $workspace | Out-Null

function Show-Log([string]$name) {
  foreach ($stream in 'out', 'err') {
    $file = Join-Path $root "$name.$stream"
    if (Test-Path $file) {
      Write-Host "--- $name.$stream"
      # The first lines hold the sign-in URL; a log on a failed CI run must not.
      Get-Content $file | ForEach-Object { $_ -replace 'token=[A-Za-z0-9_-]+', 'token=<hidden>' }
    }
  }
}

function Start-Daemon([string]$name) {
  if (Test-Path $manifest) { throw "a manifest is already there before the $name start" }
  $proc = Start-Process -FilePath $exe -ArgumentList 'serve' -PassThru -NoNewWindow `
    -RedirectStandardOutput (Join-Path $root "$name.out") `
    -RedirectStandardError (Join-Path $root "$name.err")
  # Without a handle taken while it runs, ExitCode reads as empty afterwards.
  $null = $proc.Handle
  $deadline = (Get-Date).AddSeconds(60)
  while (-not (Test-Path $manifest)) {
    if ($proc.HasExited -or (Get-Date) -gt $deadline) {
      if (-not $proc.HasExited) { $proc.Kill() }
      Show-Log $name
      throw "the $name daemon did not write its manifest"
    }
    Start-Sleep -Milliseconds 250
  }
  return $proc
}

# Runs the node smoke against the daemon, which its last step asks to stop;
# then the process must exit by itself, cleanly.
function Complete-Run($proc, [string]$name, [string[]]$smokeArgs) {
  & node $smoke $manifest $workspace @smokeArgs --stop
  if ($LASTEXITCODE -ne 0) {
    if (-not $proc.HasExited) { $proc.Kill() }
    Show-Log $name
    throw "the smoke failed against the $name daemon"
  }
  if (-not $proc.WaitForExit(20000)) {
    $proc.Kill()
    Show-Log $name
    throw "the $name daemon was still running 20 s after /api/v1/stop"
  }
  # WaitForExit(ms) can return before the exit code is readable.
  $proc.WaitForExit()
  if ($proc.ExitCode -ne 0) {
    Show-Log $name
    throw "the $name daemon exited with code $($proc.ExitCode)"
  }
  if (Test-Path $manifest) {
    Show-Log $name
    throw "the $name daemon left its manifest behind"
  }
  Write-Host "the $name daemon stopped by itself with exit code 0"
}

$first = Start-Daemon 'first'
Complete-Run $first 'first' @('--keep', $state)

$second = Start-Daemon 'second'
Complete-Run $second 'second' @('--resume', $state)

Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
Write-Host 'native daemon smoke passed'
