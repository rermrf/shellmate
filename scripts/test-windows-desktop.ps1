# A disposable Windows desktop exercises the real release executable, without debug UI hooks.
# Screenshots contain only the fixture window; reports exclude the isolated profile/database.
#Requires -Version 7.0
[CmdletBinding()]
param([string]$PackageDirectory='', [string]$OutputDirectory='', [switch]$ValidateOnly)
$ErrorActionPreference='Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows') {
    throw 'Run desktop automation only on a disposable GitHub Windows runner.'
}
Add-Type -Path (Join-Path $PSScriptRoot 'windows-desktop.cs')
if ($ValidateOnly) { Write-Host 'Desktop automation compiled'; return }
$repo=Split-Path $PSScriptRoot -Parent
if (-not $PackageDirectory) { $PackageDirectory=Join-Path $repo 'target/windows-dist' }
if (-not $OutputDirectory) { $OutputDirectory=Join-Path $repo 'target/windows-desktop' }
if (Test-Path -LiteralPath $OutputDirectory) { throw 'Use a new report directory for each desktop run.' }
New-Item -ItemType Directory -Path $OutputDirectory | Out-Null
$output=(Resolve-Path -LiteralPath $OutputDirectory).Path
$root=Join-Path $env:RUNNER_TEMP "Shellmate 桌面 测试's $([Guid]::NewGuid())"
New-Item -ItemType Directory -Path $root | Out-Null
$themeKey='HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
$themeBefore=Get-ItemProperty -LiteralPath $themeKey -Name AppsUseLightTheme -ErrorAction SilentlyContinue
$report=[ordered]@{
    status='running'; started=(Get-Date).ToUniversalTime().ToString('o')
    os=[Environment]::OSVersion.VersionString; powershell=$PSVersionTable.PSVersion.ToString()
    package=$null; sha256=$null; cases=@(); screenshots=@(); error=$null
    manualPending=@('Physical 100/150/200% DPI and mixed-DPI monitors','Caption mouse hitboxes and Windows Snap','Chinese IME composition','Physical tray and Explorer restart interaction','Interactive installer/update on a user desktop')
}
$script:owned=[Collections.Generic.List[Diagnostics.Process]]::new()
$script:app=$null
$script:hwnd=[IntPtr]::Zero
$script:profile=''
$script:executable=''
function Assert-True($Condition,[string]$Message) { if (-not $Condition) { throw $Message } }
function Wait-For([scriptblock]$Condition,[string]$Message,[int]$Seconds=15) {
    $deadline=[DateTime]::UtcNow.AddSeconds($Seconds)
    do {
        if (& $Condition) { return }
        if ($script:app -and $script:app.HasExited) { throw "Application exited ($($script:app.ExitCode)): $Message" }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out: $Message"
}
function Start-Fixture([string[]]$AppArguments=@()) {
    $info=[Diagnostics.ProcessStartInfo]::new($script:executable)
    $info.UseShellExecute=$false
    $info.WorkingDirectory=$root
    foreach ($arg in $AppArguments) { $info.ArgumentList.Add($arg) }
    $info.Environment['SHELLMATE_DATA_DIR']=$script:profile
    $info.Environment['SHELLMATE_DB']=Join-Path $script:profile 'shellmate.db'
    $info.Environment['SHELLMATE_LOG_DIR']=Join-Path $script:profile 'logs'
    $info.Environment['SHELLMATE_CACHE_DIR']=Join-Path $script:profile 'cache'
    $info.Environment['RUST_LOG']='info'
    $info.RedirectStandardError=$true
    $info.RedirectStandardOutput=$true
    $process=[Diagnostics.Process]::Start($info)
    $script:owned.Add($process)
    # Async drains avoid filling pipes while the GPUI application is running.
    $process | Add-Member -NotePropertyName CapturedError -NotePropertyValue $process.StandardError.ReadToEndAsync()
    $process | Add-Member -NotePropertyName CapturedOutput -NotePropertyValue $process.StandardOutput.ReadToEndAsync()
    return $process
}
function Forward([string[]]$AppArguments=@()) {
    $child=Start-Fixture $AppArguments
    Assert-True ($child.WaitForExit(10000)) 'Forwarded request created a second persistent instance'
    Assert-True ($child.ExitCode -eq 0) "Forwarded request failed ($($child.ExitCode))"
}
function Shot([string]$Name) {
    [ShellmateDesktop.Native]::Responsive($script:hwnd)
    [ShellmateDesktop.Native]::Foreground($script:hwnd)
    Start-Sleep -Milliseconds 600
    $capture=[ShellmateDesktop.Native]::Capture($script:hwnd,$script:app.Id,(Join-Path $output "$Name.bmp"))
    $report.screenshots+=@{name="$Name.bmp";width=$capture.Width;height=$capture.Height;dpi=$capture.Dpi;sampledColors=$capture.SampledColors}
}
function Pass([string]$Name,[string]$Detail='') {
    $report.cases+=@{name=$Name;status='passed';detail=$Detail}
    Write-Host "PASS: $Name $Detail"
}
try {
    $packages=@(Get-ChildItem -LiteralPath $PackageDirectory -Filter '*-windows-x64.zip')
    Assert-True ($packages.Count -eq 1) 'Expected exactly one verified portable package'
    $package=$packages[0]
    $sum=((Get-Content -LiteralPath ($package.FullName+'.sha256') -Raw).Trim() -split '\s+',2)
    Assert-True ($sum.Count -eq 2 -and $sum[1] -eq $package.Name) 'Checksum filename does not match archive'
    $hash=(Get-FileHash -LiteralPath $package.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    Assert-True ($hash -eq $sum[0].ToLowerInvariant()) 'Package SHA-256 mismatch'
    $report.package=$package.Name; $report.sha256=$hash
    Expand-Archive -LiteralPath $package.FullName -DestinationPath (Join-Path $root 'package')
    $script:executable=Join-Path $root 'package/Shellmate/Shellmate.exe'
    Assert-True (Test-Path -LiteralPath $script:executable) 'Missing portable application'
    if (-not (Test-Path -LiteralPath $themeKey)) { New-Item -Path $themeKey -Force | Out-Null }
    foreach ($theme in @('light','dark')) {
        New-ItemProperty -LiteralPath $themeKey -Name AppsUseLightTheme -PropertyType DWord -Value ([int]($theme -eq 'light')) -Force | Out-Null
        $script:profile=Join-Path $root "profile-$theme"
        $first=Join-Path $root "$theme 初始目录"
        $second=Join-Path $root "$theme 第二目录's"
        New-Item -ItemType Directory -Path $script:profile,$first,$second | Out-Null
        $script:app=Start-Fixture @('--cwd',$first)
        Wait-For { $script:hwnd=[ShellmateDesktop.Native]::Find($script:app.Id); $script:hwnd -ne [IntPtr]::Zero } 'GPUI main window' 45
        [ShellmateDesktop.Native]::Fit($script:hwnd)
        Start-Sleep -Seconds 2
        Shot "$theme-main"
        Pass "$theme-startup-and-render"
        [ShellmateDesktop.Native]::CheckCaption($script:hwnd,(Join-Path $output "$theme-main.bmp"))
        Pass "$theme-windowed-caption-hit-test"
        $dpi=[ShellmateDesktop.Native]::GetDpiForWindow($script:hwnd)
        $basePixels=[ShellmateDesktop.Native]::SetupPixels((Join-Path $output "$theme-main.bmp"),$dpi)
        foreach ($state in @('open','closed','reopened','closed-again')) {
            [ShellmateDesktop.Native]::ClickAi($script:hwnd,$script:app.Id)
            Start-Sleep -Milliseconds 500
            if ($script:app.HasExited) { throw "AI $state terminated Shellmate, exit code $($script:app.ExitCode)" }
            Shot "$theme-ai-$state"
            $pixels=[ShellmateDesktop.Native]::SetupPixels((Join-Path $output "$theme-ai-$state.bmp"),$dpi)
            $expectOpen=$state -in @('open','reopened')
            Assert-True ((($pixels - $basePixels) -gt 300) -eq $expectOpen) "AI drawer did not change to $state ($pixels vs $basePixels)"
        }
        Pass "$theme-ai-open-close-reopen"
        $initialMarker=Join-Path $root "$theme-initial-directory.json"
        $initialLiteral=$initialMarker.Replace("'","''")
        [ShellmateDesktop.Native]::Text($script:hwnd,"@{cwd=(Get-Location).Path} | ConvertTo-Json -Compress | Set-Content -LiteralPath '$initialLiteral' -Encoding utf8")
        [ShellmateDesktop.Native]::Key($script:hwnd,13)
        Wait-For {
            try {
                $script:initial=Get-Content -LiteralPath $initialMarker -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
                return $null -ne $script:initial.cwd
            } catch { return $false }
        } 'Cold startup terminal command' 20
        Assert-True ($script:initial.cwd -eq $first) "Wrong initial directory: $($script:initial.cwd)"
        Pass "$theme-cold-start-unicode-cwd"
        [ShellmateDesktop.Native]::Post($script:hwnd,0x112,0xf030)
        Wait-For { [ShellmateDesktop.Native]::IsZoomed($script:hwnd) } 'Maximize'
        Shot "$theme-maximized"
        [ShellmateDesktop.Native]::CheckCaption($script:hwnd,(Join-Path $output "$theme-maximized.bmp"))
        Pass "$theme-maximized-caption-hit-test"
        [ShellmateDesktop.Native]::Post($script:hwnd,0x112,0xf120)
        Wait-For { -not [ShellmateDesktop.Native]::IsZoomed($script:hwnd) } 'Restore maximized window'
        [ShellmateDesktop.Native]::Post($script:hwnd,0x112,0xf020)
        Wait-For { [ShellmateDesktop.Native]::IsIconic($script:hwnd) } 'Minimize'
        Forward
        Wait-For { [ShellmateDesktop.Native]::IsWindowVisible($script:hwnd) -and -not [ShellmateDesktop.Native]::IsIconic($script:hwnd) } 'Reopen minimized window'
        Pass "$theme-maximize-minimize-reopen"
        [ShellmateDesktop.Native]::Post($script:hwnd,0x10,0)
        Wait-For { -not [ShellmateDesktop.Native]::IsWindowVisible($script:hwnd) -or [ShellmateDesktop.Native]::IsIconic($script:hwnd) } 'Close to tray/taskbar'
        Assert-True (-not $script:app.HasExited) 'Closing last window terminated application'
        $mode=if ([ShellmateDesktop.Native]::IsIconic($script:hwnd)) { 'taskbar fallback' } else { 'hidden' }
        Forward @('--cwd',$second)
        Wait-For { [ShellmateDesktop.Native]::IsWindowVisible($script:hwnd) -and -not [ShellmateDesktop.Native]::IsIconic($script:hwnd) } 'Restore closed window'
        Start-Sleep -Seconds 2
        Shot "$theme-reopened"
        Pass "$theme-close-and-reopen" $mode
        $marker=Join-Path $root "$theme-terminal.json"
        $literal=$marker.Replace("'","''")
        $command="@{cwd=(Get-Location).Path;shellPid=`$PID} | ConvertTo-Json -Compress | Set-Content -LiteralPath '$literal' -Encoding utf8; Start-Sleep -Seconds 90"
        [ShellmateDesktop.Native]::Text($script:hwnd,$command)
        [ShellmateDesktop.Native]::Key($script:hwnd,13)
        $script:terminal=$null
        Wait-For {
            try {
                $script:terminal=Get-Content -LiteralPath $marker -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
                return $null -ne $script:terminal.shellPid
            } catch { return $false }
        } 'Terminal command execution in forwarded directory' 20
        $terminal=$script:terminal
        Assert-True ($terminal.cwd -eq $second) "Wrong terminal directory: $($terminal.cwd)"
        $shellProcess=Get-Process -Id $terminal.shellPid
        Pass "$theme-terminal-input-and-unicode-cwd"
        Forward @('--quit-for-maintenance')
        Start-Sleep -Seconds 1
        Assert-True (-not $script:app.HasExited) 'Quit confirmation was bypassed while terminal was busy'
        Shot "$theme-quit-confirmation"
        [ShellmateDesktop.Native]::Key($script:hwnd,27)
        Start-Sleep -Milliseconds 600
        Assert-True (-not $script:app.HasExited) 'Cancelling quit terminated application'
        Shot "$theme-quit-cancelled"
        Forward @('--quit-for-maintenance')
        Start-Sleep -Milliseconds 600
        [ShellmateDesktop.Native]::Key($script:hwnd,13)
        Assert-True ($script:app.WaitForExit(15000)) 'Confirmed quit did not terminate application'
        Assert-True ($shellProcess.WaitForExit(10000)) 'Confirmed quit left its local terminal process running'
        Pass "$theme-quit-cancel-confirm-and-pty-cleanup"
        $script:app=$null
    }
    $report.status='passed'
} catch {
    $report.status='failed'; $report.error=$_.Exception.ToString()
    if ($script:app -and -not $script:app.HasExited -and $script:hwnd -ne [IntPtr]::Zero) {
        try { Shot 'failure' } catch { Write-Warning "Failure screenshot unavailable: $_" }
    }
    throw
} finally {
    foreach ($process in $script:owned) {
        try {
            if (-not $process.HasExited) { $process.Kill($true); $null=$process.WaitForExit(5000) }
            if ($process.CapturedError.Wait(3000)) { [IO.File]::WriteAllText((Join-Path $output "process-$($process.Id).stderr.log"),$process.CapturedError.Result) }
            if ($process.CapturedOutput.Wait(3000)) { [IO.File]::WriteAllText((Join-Path $output "process-$($process.Id).stdout.log"),$process.CapturedOutput.Result) }
        } catch { Write-Warning "Fixture cleanup: $_" }
        finally { $process.Dispose() }
    }
    if ($null -ne $themeBefore) {
        New-ItemProperty -LiteralPath $themeKey -Name AppsUseLightTheme -PropertyType DWord -Value $themeBefore.AppsUseLightTheme -Force | Out-Null
    } else { Remove-ItemProperty -LiteralPath $themeKey -Name AppsUseLightTheme -ErrorAction SilentlyContinue }
    $report.finished=(Get-Date).ToUniversalTime().ToString('o')
    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $output 'report.json') -Encoding utf8
    Write-Host "Desktop evidence: $output"
}
