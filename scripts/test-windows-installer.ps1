# This integration test changes the disposable runner's per-user installation registration.
[CmdletBinding()]
param([string]$PackageDirectory='')
$ErrorActionPreference='Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Run installer lifecycle tests only on a disposable GitHub Windows runner.'
}
$repo=Split-Path $PSScriptRoot -Parent
$root=Join-Path $env:RUNNER_TEMP "Shellmate 安装 测试 $([Guid]::NewGuid())"
$install=Join-Path $root 'app'
$exe=Join-Path $install 'Shellmate.exe'
$uninstall=Join-Path $install 'unins000.exe'
$registration='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{5D858A18-E720-40F0-AD8F-75EB14640ED9}_is1'
$programLink=Join-Path ([Environment]::GetFolderPath('Programs')) 'Shellmate.lnk'
$desktopLink=Join-Path ([Environment]::GetFolderPath('Desktop')) 'Shellmate.lnk'
$verbs=@('Directory','Directory\Background','Drive') | ForEach-Object { "HKCU:\Software\Classes\$_\shell\Shellmate" }
foreach ($path in @($registration,$programLink,$desktopLink)+$verbs) {
    if (Test-Path -LiteralPath $path) { throw "Test requires a clean user profile: $path" }
}
if (-not $PackageDirectory) { $PackageDirectory=Join-Path $repo 'target/x86_64-pc-windows-msvc/release' }
$package=Get-ChildItem $PackageDirectory -Filter '*-windows-x64-setup.exe' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $package) { throw 'Build the installer first' }
New-Item -ItemType Directory -Path $root | Out-Null
$data=Join-Path $env:LOCALAPPDATA "Shellmate/installer-test-$([Guid]::NewGuid()).txt"
New-Item -ItemType Directory -Force (Split-Path $data) | Out-Null
Set-Content $data 'user data must survive' -Encoding utf8
$foreign=Join-Path $root 'portable/Shellmate.exe'
$locked=$null
$logIndex=0
function Assert-True($Condition,[string]$Message) { if (-not $Condition) { throw $Message } }
function Run-Setup([string]$Program,[string[]]$Extra=@(),[bool]$Success=$true) {
    $script:logIndex++
    $log=Join-Path $root "install-$script:logIndex.log"
    $arguments=@('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/LOG=`"$log`"")+$Extra
    $process=Start-Process $Program -ArgumentList $arguments -PassThru
    if (-not $process.WaitForExit(120000)) { $process.Kill(); throw "Installer timed out; log: $log" }
    if (($process.ExitCode -eq 0) -ne $Success) {
        Get-Content $log -Tail 80
        throw "Unexpected installer exit $($process.ExitCode); expected success=$Success"
    }
}
function Get-Shortcut([string]$Path) {
    $folder=$shell.NameSpace((Split-Path $Path))
    return $folder.ParseName((Split-Path $Path -Leaf)).GetLink
}
function Check-Data { Assert-True ((Get-Content $data -Raw).Trim() -eq 'user data must survive') 'User data changed' }
try {
    Run-Setup $package.FullName @("/DIR=`"$install`"",'/TASKS=desktopicon')
    Assert-True (Test-Path $exe) 'Missing installed application'
    $expectedHash=(Get-FileHash (Join-Path $package.DirectoryName 'shellmate.exe')).Hash
    Assert-True ((Get-FileHash $exe).Hash -eq $expectedHash) 'Installed binary differs'
    Assert-True (Test-Path $registration) 'Missing per-user uninstall registration'
    $shell=New-Object -ComObject Shell.Application
    foreach ($link in @($programLink,$desktopLink)) {
        $actualTarget=(Get-Shortcut $link).Path
        Assert-True ($actualTarget -eq $exe) "Wrong shortcut: $link; target=[$actualTarget]; expected=[$exe]"
    }
    # Emulate the app enabling Explorer entries, then a portable copy taking one of them over.
    foreach ($verb in $verbs) {
        New-Item $verb -Force | Out-Null
        New-ItemProperty $verb -Name ShellmateOwner -Value 'Shellmate.ContextMenu.v1' -PropertyType String | Out-Null
        New-ItemProperty $verb -Name ShellmateExecutable -Value $exe -PropertyType String | Out-Null
    }
    Set-ItemProperty $verbs[2] -Name ShellmateExecutable -Value $foreign
    $link=Get-Shortcut $programLink; $link.Path=$foreign; $link.Save()
    # A running image or other process holding this file must stop silent maintenance, not be killed.
    $locked=[IO.File]::Open($exe,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    Run-Setup $package.FullName @("/DIR=`"$install`"") $false
    Run-Setup $uninstall @() $false
    Assert-True ((Get-FileHash $exe).Hash -eq $expectedHash) 'Blocked upgrade modified application'
    Assert-True (Test-Path $desktopLink) 'Blocked uninstall removed shortcuts'
    Check-Data
    $locked.Dispose(); $locked=$null
    # Upgrade keeps registration, previous tasks and foreign shortcuts; no duplicate product entry.
    # The in-app updater denies writes/deletion of the verified setup until installation completes.
    $verifiedPackage=[IO.File]::Open($package.FullName,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
    try { Run-Setup $package.FullName } finally { $verifiedPackage.Dispose() }
    Assert-True ((Get-FileHash $exe).Hash -eq $expectedHash) 'Upgrade failed'
    Assert-True ((Get-Shortcut $programLink).Path -eq $foreign) 'Upgrade overwrote foreign shortcut'
    Assert-True (Test-Path $desktopLink) 'Upgrade forgot previous desktop choice'
    foreach ($verb in $verbs) { Assert-True (Test-Path $verb) 'Upgrade removed Explorer registration' }
    Check-Data
    Run-Setup $uninstall
    Assert-True (-not (Test-Path $exe)) 'Uninstall left application binary'
    Assert-True (-not (Test-Path $registration)) 'Uninstall registration remains'
    Assert-True (-not (Test-Path $desktopLink)) 'Owned desktop shortcut remains'
    Assert-True ((Get-Shortcut $programLink).Path -eq $foreign) 'Uninstall removed foreign shortcut'
    Assert-True (-not (Test-Path $verbs[0])) 'Owned folder menu remains'
    Assert-True (-not (Test-Path $verbs[1])) 'Owned background menu remains'
    Assert-True ((Get-ItemProperty $verbs[2]).ShellmateExecutable -eq $foreign) 'Foreign Explorer entry changed'
    Check-Data
    Remove-Item $programLink -Force
    Remove-Item $verbs[2] -Recurse -Force
    # Fresh install defaults to no desktop icon; unrelated menu ownership is preserved.
    New-Item $verbs[0] -Force | Out-Null
    New-ItemProperty $verbs[0] -Name ShellmateOwner -Value 'Foreign.Owner' | Out-Null
    New-ItemProperty $verbs[0] -Name ShellmateExecutable -Value $exe | Out-Null
    Run-Setup $package.FullName @("/DIR=`"$install`"")
    Assert-True (-not (Test-Path $desktopLink)) 'Desktop shortcut should be opt-in'
    Run-Setup $uninstall
    Assert-True (-not (Test-Path $programLink)) 'Owned Start Menu shortcut remains'
    Assert-True ((Get-ItemProperty $verbs[0]).ShellmateOwner -eq 'Foreign.Owner') 'Uninstaller removed foreign-owned menu'
    Check-Data
    Write-Host 'PASS: install, locked upgrade/uninstall refusal, upgrade, shortcuts, owned-menu cleanup and retained data'
} catch {
    Get-ChildItem $root -Filter '*.log' | ForEach-Object { Get-Content $_.FullName -Tail 60 }
    throw
} finally {
    if ($locked) { $locked.Dispose() }
    foreach ($path in @($programLink,$desktopLink,$data)+$verbs) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
    # Retain logs on failure; application data is never recursively deleted.
    Write-Host "Installer test logs: $root"
}
