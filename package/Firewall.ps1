#requires -Version 5.1
# Called only after the signed-in user opts in. This script never starts Luma Desk.
[CmdletBinding()]
param(
    [ValidateSet('Check', 'Add', 'Remove')][string]$Action = 'Check',
    [ValidatePattern('^S-1-[0-9]+(-[0-9]+)+$')][string]$OwnerSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$program = Join-Path $PSScriptRoot 'LumaDesk.exe'
$specs = @(
    @{Protocol = 'TCP'; Ports = @('8443','8444')},
    @{Protocol = 'UDP'; Ports = @('47778','5353')}
)
if ($Action -eq 'Check') {
    foreach ($spec in $specs) {
        Write-Host ('Inbound Private LocalSubnet {0} {1}   {2}' -f $spec.Protocol, ($spec.Ports -join ','), $program)
    }
    return
}

$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Changing Windows Firewall requires administrator approval.'
}

# Resolve the initiating user's real installation, including when an administrator
# uses a separate account for the UAC prompt. Never accept a caller-supplied EXE.
$folders = "Registry::HKEY_USERS\$OwnerSid\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders"
$local = Get-ItemPropertyValue -LiteralPath $folders -Name 'Local AppData'
if ($PSScriptRoot -ne (Join-Path $local 'Luma Desk')) { throw 'Unexpected Luma Desk install path.' }
foreach ($path in @($PSScriptRoot,$program)) {
    if ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Refusing to configure rules for a link or junction.'
    }
}
Import-Module (Join-Path $PSHOME 'Modules\NetSecurity\NetSecurity.psd1')
$group = "Luma Desk ($OwnerSid)"
$existing = @()
foreach ($spec in $specs) {
    $name = "LumaDesk-$OwnerSid-$($spec.Protocol)"
    $rule = Get-NetFirewallRule -PolicyStore PersistentStore -Name $name -ErrorAction SilentlyContinue
    if ($rule) {
        $filter = Get-NetFirewallApplicationFilter -AssociatedNetFirewallRule $rule
        if ($rule.Group -ne $group -or $filter.Program -ne $program) {
            throw "Refusing to change an unrelated rule called $name."
        }
        $existing += $name
    }
}

# Only our two exact per-user names and matching executable qualify for removal.
foreach ($name in $existing) {
    Remove-NetFirewallRule -Name $name -PolicyStore PersistentStore
}
if ($Action -eq 'Remove') { return }
$common = @{
    PolicyStore = 'PersistentStore'
    Program = $program
    Group = $group
    Profile = 'Private'
    Direction = 'Inbound'
    RemoteAddress = 'LocalSubnet'
    EdgeTraversalPolicy = 'Block'
    Action = 'Allow'
    Enabled = 'True'
}
$added = @()
try {
    foreach ($spec in $specs) {
        $name = "LumaDesk-$OwnerSid-$($spec.Protocol)"
        $display = "Luma Desk - Private $($spec.Protocol)"
        New-NetFirewallRule @common -Name $name -DisplayName $display -Protocol $spec.Protocol -LocalPort $spec.Ports | Out-Null
        $added += $name
    }
} catch {
    foreach ($name in $added) {
        Remove-NetFirewallRule -Name $name -PolicyStore PersistentStore -ErrorAction SilentlyContinue
    }
    throw
}
