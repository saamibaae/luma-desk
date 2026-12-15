#requires -Version 5.1
[CmdletBinding()]
param(
    [string]$Destination = (Join-Path $PSScriptRoot '..\dist\Luma-Desk-Windows'),
    [string]$BuildCache = (Join-Path $env:TEMP 'luma-desk-release-build')
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
if (Test-Path -LiteralPath $out) { throw 'Choose a new, empty destination for this package.' }
$oldTarget = $env:CARGO_TARGET_DIR
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
$oldToolchain = $env:RUSTUP_TOOLCHAIN
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-gnu'
    $env:CARGO_TARGET_DIR = [IO.Path]::GetFullPath($BuildCache)
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=/builder"
    if (-not ($pwd.Path + '\').StartsWith($env:USERPROFILE + '\', [StringComparison]::OrdinalIgnoreCase)) {
        $env:CARGO_ENCODED_RUSTFLAGS += [char]31 + "--remap-path-prefix=$($pwd.Path)=/source"
    }
    cargo build --locked --release --no-default-features --bins
    if ($LASTEXITCODE) { throw 'Build failed.' }
    $bin = Join-Path $env:CARGO_TARGET_DIR 'release'
    $sysroot = rustc --print sysroot
    if ($LASTEXITCODE) { throw 'Cannot find Rust library notices.' }
    $library = Join-Path $sysroot 'share\doc\rust\COPYRIGHT-library.html'
    if (-not (Test-Path -LiteralPath $library)) { throw 'Install rust-docs for the selected toolchain.' }
    $notices = (Get-FileHash -LiteralPath THIRD-PARTY-NOTICES.txt).Hash
    python tools/notices.py
    if ($LASTEXITCODE) { throw 'Could not verify dependency notices.' }
    if ((Get-FileHash -LiteralPath THIRD-PARTY-NOTICES.txt).Hash -ne $notices) {
        throw 'Dependency notices changed. Review them before rebuilding.'
    }
    $map = @{
        'LumaDesk.exe' = Join-Path $bin 'luma-desk.exe'
        'LumaSwitch.exe' = Join-Path $bin 'luma-switch.exe'
        'RUST-LIBRARY.html' = $library
    }
    foreach ($file in @('LumaDesk.ico','Setup.ps1','Firewall.ps1','Install.cmd')) {
        $map[$file] = Join-Path $PSScriptRoot $file
    }
    foreach ($file in @('START-HERE.md','THIRD-PARTY-NOTICES.txt','LICENSE')) {
        $map[$file] = Join-Path $pwd $file
    }
    foreach ($name in @('LumaDesk.exe','LumaSwitch.exe')) {
        $bytes = [IO.File]::ReadAllBytes($map[$name])
        $text = [Text.Encoding]::UTF8.GetString($bytes)
        if ($text.Contains('luma-lab-') -or $text.Contains($env:USERPROFILE) -or $text.Contains($pwd.Path)) {
            throw "Found lab code or a local path in $name."
        }
    }
    [void][IO.Directory]::CreateDirectory($out)
    foreach ($name in $map.Keys) {
        [IO.File]::Copy($map[$name], (Join-Path $out $name), $false)
    }
    Write-Host "Built Luma Desk in $out"
} finally {
    Pop-Location
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
    $env:RUSTUP_TOOLCHAIN = $oldToolchain
}
