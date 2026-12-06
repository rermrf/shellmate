[CmdletBinding()]
param([ValidateSet('debug','release')][string]$Profile='release')
$ErrorActionPreference='Stop'
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $env:CARGO_INCREMENTAL='0'
    # A portable package must not require a separately installed MSVC runtime.
    $cargoArgs=@('build','--locked','-p','shellmate','--target','x86_64-pc-windows-msvc',
        '--config','target.x86_64-pc-windows-msvc.rustflags=["-C","target-feature=+crt-static"]')
    if ($Profile -eq 'release') { $cargoArgs+='--release' }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw 'Windows build failed' }
    $version=((Get-Content Cargo.toml -Raw) -split '\[workspace.package\]')[1] -split '\[workspace.dependencies\]' | Select-Object -First 1
    $version=[regex]::Match($version,'version\s*=\s*"([^"]+)"').Groups[1].Value
    $root=Join-Path 'target' "x86_64-pc-windows-msvc/$Profile"
    $stage=Join-Path $root 'Shellmate'
    New-Item -ItemType Directory -Force $stage | Out-Null
    Copy-Item (Join-Path $root 'shellmate.exe') (Join-Path $stage 'Shellmate.exe') -Force
    Copy-Item 'windows/README.txt' $stage -Force
    $archive=Join-Path $root "Shellmate-$version-windows-x64.zip"
    Compress-Archive -Path $stage -DestinationPath $archive -Force
    $hash=(Get-FileHash $archive -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $(Split-Path $archive -Leaf)" | Set-Content "$archive.sha256" -Encoding ascii
    Write-Host "Built $archive"
} finally { Pop-Location }
