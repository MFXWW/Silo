# Build the portable Silo package: compile the exe, then assemble release\Silo-<version>-win-x64[.zip].
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-portable.ps1
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot

# Finder-launched shells may not have rustup's bin directory on PATH yet.
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $candidates = @()
    if ($env:CARGO_HOME) { $candidates += (Join-Path $env:CARGO_HOME "bin\cargo.exe") }
    $candidates += (Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe")
    $cargo = $candidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $cargo) {
        throw "Rust toolchain not found. Install it from https://rustup.rs/ and reopen the terminal."
    }
    $env:Path = (Split-Path -Parent $cargo) + ";" + $env:Path
}

Push-Location $root
try {
    if (-not (Test-Path -LiteralPath (Join-Path $root "node_modules\@tauri-apps\cli"))) {
        Write-Host "[build] Installing Tauri CLI..."
        & npm.cmd install --no-audit --no-fund
        if ($LASTEXITCODE -ne 0) { throw "npm install failed." }
    }

    Write-Host "[build] Compiling (tauri build --no-bundle)..."
    & npx.cmd tauri build --no-bundle
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed." }

    & (Join-Path $PSScriptRoot "package-portable.ps1")
    if ($LASTEXITCODE -ne 0) { throw "portable packaging failed." }
} finally {
    Pop-Location
}
