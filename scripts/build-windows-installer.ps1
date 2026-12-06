[CmdletBinding()]
param(
    [ValidateSet('debug','release')][string]$Profile='release',
    [string]$BuildDirectory=''
)
$ErrorActionPreference='Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $root=if ($BuildDirectory) { (Resolve-Path $BuildDirectory).Path }
          else { Join-Path (Get-Location) "target/x86_64-pc-windows-msvc/$Profile" }
    if (-not (Test-Path (Join-Path $root 'shellmate.exe'))) {
        throw 'Run scripts/build-windows.ps1 first.'
    }
    # Pin the official compiler and verify before executing; do not use a mutable runner version.
    $compilerVersion='7.1.1'
    $compilerHash='8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0'
    $tools=Join-Path (Get-Location) "target/installer-tools/inno-$compilerVersion"
    $iscc=Join-Path $tools 'ISCC.exe'
    if (-not (Test-Path $iscc)) {
        $download=Join-Path ([IO.Path]::GetTempPath()) "shellmate-inno-$([Guid]::NewGuid()).exe"
        try {
            Invoke-WebRequest "https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-$compilerVersion-x64.exe" -OutFile $download
            if ((Get-FileHash $download -Algorithm SHA256).Hash.ToLowerInvariant() -ne $compilerHash) {
                throw 'Inno Setup compiler checksum mismatch'
            }
            $install=Start-Process $download -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CURRENTUSER',"/DIR=`"$tools`"") -Wait -PassThru
            if ($install.ExitCode -ne 0) { throw "Inno Setup installation failed: $($install.ExitCode)" }
        } finally { Remove-Item $download -Force -ErrorAction SilentlyContinue }
    }
    $metadata=cargo metadata --no-deps --format-version 1 --locked | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read application version' }
    $version=($metadata.packages | Where-Object name -eq 'shellmate').version
    & $iscc "/DAppVersion=$version" "/DBuildDir=$root" 'windows/installer.iss'
    if ($LASTEXITCODE -ne 0) { throw 'Windows installer compilation failed' }
    $installer=Join-Path $root "Shellmate-$version-windows-x64-setup.exe"
    $hash=(Get-FileHash $installer -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path $installer -Leaf)" | Set-Content "$installer.sha256" -Encoding ascii
    Write-Host "Built $installer"
} finally { Pop-Location }
