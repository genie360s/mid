<#
.SYNOPSIS
  Build, test and install mid on Windows. (macOS/Linux: scripts/install.sh.)
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\install.ps1            # test, build, install, register browsers
  powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Check     # run every check and stop
  powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Service   # also start `mid daemon` at login
  powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -App       # also build the desktop app bundle
#>
param(
  [string]$Prefix = "$env:LOCALAPPDATA\mid",
  [switch]$Check,
  [switch]$SkipTests,
  [switch]$Service,
  [switch]$App,
  [switch]$NoBrowser
)
$ErrorActionPreference = "Stop"

function Step($msg) { Write-Host "`n==> $msg" -ForegroundColor Cyan }
function Have($cmd) { [bool](Get-Command $cmd -ErrorAction SilentlyContinue) }
# Run a native command and stop the script if it fails (PowerShell does not do that itself).
function Run {
  $exe = $args[0]
  $rest = @($args | Select-Object -Skip 1)
  & $exe @rest
  if ($LASTEXITCODE -ne 0) { throw "$exe $rest failed (exit $LASTEXITCODE)" }
}

Set-Location (Join-Path $PSScriptRoot "..")
Step "mid installer - windows $env:PROCESSOR_ARCHITECTURE"

# ---- prerequisites ----
if (-not (Have cargo)) { throw "Rust is required: https://rustup.rs" }
$node = (Have node) -and (Have npm)
if (-not $node) { Write-Warning "Node.js not found: skipping the UI build and extension tests" }
if ($App -and -not $node) { throw "-App needs Node.js 20+ (https://nodejs.org)" }

# ---- checks ----
if (-not $SkipTests) {
  Step "format check"
  Run cargo fmt --all --check
  Run cargo fmt --manifest-path src-tauri/Cargo.toml --check
  Step "lint (clippy, warnings are errors)"
  # Quoted: PowerShell swallows a bare `--` when calling a function.
  Run cargo clippy --workspace --all-targets --locked '--' -D warnings
  Step "engine + CLI tests"
  Run cargo test --workspace --locked
  if ($node) {
    Step "version sync"
    Run node scripts/version.mjs --check
    Step "browser extension tests"
    Run node --test tests/extension/unit.test.mjs
    Step "UI build"
    Run npm ci --no-audit --no-fund
    Run npm run build
  }
}
if ($Check) { Step "all checks passed"; exit 0 }

# ---- build + install ----
Step "release build"
Run cargo build --release --locked -p mid-cli
$bin = Join-Path $Prefix "bin"
New-Item -ItemType Directory -Force -Path $bin | Out-Null
$mid = Join-Path $bin "mid.exe"
# A running daemon locks its own exe: stop it first so the copy can replace the file.
if (Test-Path $mid) {
  try { & $mid shutdown *> $null } catch { }   # "not running" is fine
  Start-Sleep -Milliseconds 500
}
Copy-Item -Force "target\release\mid.exe" $mid
Step "installed $(& $mid --version) to $mid"
if (($env:PATH -split ";") -notcontains $bin) {
  Write-Warning "$bin is not on your PATH; add it under Settings > System > About > Advanced system settings > Environment Variables"
}

if (-not $NoBrowser) { Step "browser integration"; Run $mid browser install }
if ($Service) { Step "background service"; Run $mid service install }
if ($App) {
  Step "desktop app bundle"
  if (-not (Test-Path node_modules)) { Run npm ci --no-audit --no-fund }
  Run npm run tauri build
  Write-Host "bundles: src-tauri\target\release\bundle\"
}

Step "done"
Write-Host "  mid get <url>            download from the terminal"
Write-Host "  mid daemon --detach      run in the background (browser extension + CLI)"
Write-Host "  load extension\ in chrome://extensions or edge://extensions (Developer mode > Load unpacked)"
