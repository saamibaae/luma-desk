#requires -Version 5.1
[CmdletBinding()]
param([ValidateSet('Check','Install','Uninstall')][string]$Mode = 'Check')

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Luma Desk'
$app = Join-Path $root 'LumaDesk.exe'
$switchApp = Join-Path $root 'LumaSwitch.exe'
$desktop = [Environment]::GetFolderPath('DesktopDirectory')
$switchLink = Join-Path $desktop 'Luma Desk Switch.lnk'
$setup = Join-Path $root 'Setup.ps1'
$icon = Join-Path $root 'LumaDesk.ico'
$firewall = Join-Path $root 'Firewall.ps1'
$marker = Join-Path $root 'private-rules.enabled'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'Luma Desk'
$openLink = Join-Path $menu 'Luma Desk.lnk'
$removeLink = Join-Path $menu 'Uninstall Luma Desk.lnk'
$startup = Join-Path ([Environment]::GetFolderPath('Startup')) 'Luma Desk.lnk'
$psExe = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$uninstallArgs = '-NoLogo -NoProfile -ExecutionPolicy RemoteSigned -File "' + $setup + '" -Mode Uninstall'
$ownerSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$notices = @('LICENSE','THIRD-PARTY-NOTICES.txt','RUST-LIBRARY.html')
$files = @('LumaDesk.exe', 'LumaSwitch.exe', 'Setup.ps1', 'Firewall.ps1') + $notices

function Confirm-LumaChoice([string]$Question) {
    return (Read-Host "$Question [y/N]") -match '^(y|yes)$'
}

function Assert-LumaPlainPath([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        $item = Get-Item -LiteralPath $Path -Force
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Setup will not modify a link or junction at $Path"
        }
    }
}

function Test-LumaPackage {
    foreach ($name in $files) {
        $source = Join-Path $PSScriptRoot $name
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "Missing $name. Extract the complete Luma Desk package and retry."
        }
    }
    $ffmpeg = Get-Command ffmpeg.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $ffmpeg) {
        throw 'FFmpeg was not found on PATH. Install a Windows build with ddagrab and H.264 support, then reopen setup.'
    }
    Write-Host "Using FFmpeg from $($ffmpeg.Source)"
    Write-Host "Installation folder  $root"
    Write-Host "Start menu folder    $menu"
}

function Assert-LumaShortcut([string]$Path, [string]$Target, [string]$Arguments) {
    Assert-LumaPlainPath $Path
    if (Test-Path -LiteralPath $Path -PathType Leaf) {
        $link = $shell.CreateShortcut($Path)
        if ($link.TargetPath -ne $Target -or $link.Arguments -ne $Arguments) {
            throw "An unrelated shortcut already uses $Path. Rename it before running setup."
        }
    }
}

function Set-LumaShortcut([string]$Path, [string]$Target, [string]$Arguments) {
    $link = $shell.CreateShortcut($Path)
    $link.TargetPath = $Target
    $link.Arguments = $Arguments
    $link.WorkingDirectory = $root
    if (Test-Path -LiteralPath $icon -PathType Leaf) { $link.IconLocation = "$icon,0" }
    $link.Save()
}

function Invoke-LumaFirewall([string]$Action) {
    # Only this dedicated helper receives elevation. Keep the app and setup in
    # the original user's session, including when UAC uses another account.
    $arguments = '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "' + $firewall +
        '" -Action ' + $Action + ' -OwnerSid ' + $ownerSid
    try {
        $job = Start-Process -FilePath $psExe -ArgumentList $arguments -Verb RunAs -Wait -PassThru -WindowStyle Hidden
        if ($job.ExitCode -ne 0) { throw "Firewall helper returned $($job.ExitCode)." }
        return $true
    } catch {
        Write-Warning "Windows could not finish the requested firewall changes. $($_.Exception.Message)"
        return $false
    }
}

function Install-LumaDesk {
    if (-not (Confirm-LumaChoice 'Install or update Luma Desk for this Windows account?')) { return }
    $login = Confirm-LumaChoice 'Start the tray app automatically when you sign in?'
    $shortcut = Confirm-LumaChoice 'Put Luma Desk Switch on your desktop to start and stop hosting?'
    if ($shortcut) { Assert-LumaShortcut $switchLink $switchApp '' }
    Write-Host ''
    Write-Host 'Optional firewall access applies only to the installed LumaDesk.exe.'
    Write-Host 'Allow inbound connections from your local subnet on Private networks.'
    Write-Host 'TCP 8443 and 8444 serve the phone and setup. UDP 47778 and 5353 carry WebRTC and local discovery.'
    Write-Host 'The laptop dashboard stays on loopback. Skipping this step leaves current firewall rules unchanged.'
    $allow = Confirm-LumaChoice 'Add these Private firewall rules? Windows will request administrator approval.'

    [void][IO.Directory]::CreateDirectory($root)
    [void][IO.Directory]::CreateDirectory($menu)
    $payload = $files
    if (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'LumaDesk.ico') -PathType Leaf) {
        $payload += 'LumaDesk.ico'
    }
    foreach ($name in $payload) {
        $source = Join-Path $PSScriptRoot $name
        $dest = Join-Path $root $name
        if ($source -eq $dest) { continue }
        $tmp = Join-Path $root ([IO.Path]::GetRandomFileName())
        try {
            [IO.File]::Copy($source, $tmp, $false)
            if ((Get-FileHash -LiteralPath $tmp).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
                throw "Copy verification failed for $name."
            }
            if ([IO.File]::Exists($dest)) { [IO.File]::Replace($tmp, $dest, [System.Management.Automation.Language.NullString]::Value) }
            else { [IO.File]::Move($tmp, $dest) }
        } finally {
            if ([IO.File]::Exists($tmp)) { [IO.File]::Delete($tmp) }
        }
    }
    Set-LumaShortcut $openLink $app ''
    Set-LumaShortcut $removeLink $psExe $uninstallArgs
    if ($shortcut) { Set-LumaShortcut $switchLink $switchApp '' }
    if ($login) { Set-LumaShortcut $startup $app '--background' }
    elseif ([IO.File]::Exists($startup)) { [IO.File]::Delete($startup) }

    if ($allow) {
        if (Invoke-LumaFirewall 'Add') {
            [IO.File]::WriteAllText($marker, $ownerSid)
            Write-Host 'Private firewall rules configured.'
        } else {
            Write-Warning 'The app is installed. A phone may be unable to connect. Run Install.cmd again to retry.'
        }
    }
    Write-Host ''
    Write-Host 'Installed. Open Luma Desk from Start to select your home network and pair the phone.'
    Write-Host 'To remove the app later, choose Uninstall Luma Desk from Start.'
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) -and
            (Confirm-LumaChoice 'Open Luma Desk now?')) {
        Start-Process -FilePath $app -WorkingDirectory $root -WindowStyle Hidden
    }
}

function Uninstall-LumaDesk {
    if ($PSScriptRoot -ne $root) { throw 'Use the Uninstall Luma Desk shortcut in Start.' }
    Write-Host "Remove Luma Desk from $root and delete its shortcuts."
    Write-Host 'The data folder, saved identity and pairing will be kept. Revoke the phone in the dashboard first to forget it.'
    if (-not (Confirm-LumaChoice 'Continue with uninstall?')) { return }
    if ([IO.File]::Exists($marker)) {
        if (Confirm-LumaChoice 'Remove the dedicated Private firewall rules? Windows will request administrator approval.') {
            if (-not (Invoke-LumaFirewall 'Remove')) { throw 'Uninstall paused. Run it again to retry.' }
            [IO.File]::Delete($marker)
        } else {
            Write-Warning 'The previously configured firewall rules remain. They are listed under Luma Desk in Windows Firewall.'
        }
    }
    # Delete only files installed by this package. Preserve data, other files
    # and directories, including any separately installed copy of FFmpeg.
    if ([IO.File]::Exists($switchLink)) {
        try {
            Assert-LumaShortcut $switchLink $switchApp ''
            [IO.File]::Delete($switchLink)
        } catch { Write-Warning 'Leaving an unrelated or modified desktop shortcut in place.' }
    }
    foreach ($name in $notices) {
        $path = Join-Path $root $name
        if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
    }
    foreach ($path in @($app,$switchApp,$startup,$openLink,$removeLink,$icon,$firewall,$setup)) {
        if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
    }
    foreach ($folder in @($menu,$root)) {
        if ([IO.Directory]::Exists($folder) -and [IO.Directory]::GetFileSystemEntries($folder).Length -eq 0) {
            [IO.Directory]::Delete($folder, $false)
        }
    }
    Write-Host 'Luma Desk was removed. Remove its trusted profile separately on your phone as described in the guide.'
}

try {
    if ($Mode -ne 'Uninstall') { Test-LumaPackage }
    if ($Mode -eq 'Check') { return }
    if (Get-Process -Name LumaDesk,LumaSwitch -ErrorAction SilentlyContinue | Where-Object { $_.Path -in @($app,$switchApp) }) {
        throw 'Quit Luma Desk from its tray menu and close Luma Desk Switch, then run setup again.'
    }
    foreach ($path in @($root,$menu,$app,$switchApp,$icon,$setup,$firewall,$marker)) { Assert-LumaPlainPath $path }
    foreach ($name in $notices) { Assert-LumaPlainPath (Join-Path $root $name) }
    $shell = New-Object -ComObject WScript.Shell
    Assert-LumaShortcut $openLink $app ''
    Assert-LumaShortcut $removeLink $psExe $uninstallArgs
    Assert-LumaShortcut $startup $app '--background'
    if ($Mode -eq 'Install') { Install-LumaDesk } else { Uninstall-LumaDesk }
} catch {
    Write-Host $_.Exception.Message -ForegroundColor Red
    exit 1
} finally {
    if ($Mode -eq 'Uninstall') { [void](Read-Host 'Press Enter to close') }
}
