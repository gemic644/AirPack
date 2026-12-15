# Builds and optionally signs an MSIX that gives AirPack package identity and puts its
# commands in the Windows 11 top-level context menu.
#
# Run on Windows with the Windows SDK (MakeAppx, SignTool) installed:
#   powershell -ExecutionPolicy Bypass -File build-msix.ps1 [-Sign] [-OutDir <dir>]
# -Sign creates a self-signed certificate for CN=AirPack and installs it in CurrentUser\My;
# trust the exported .cer in LocalMachine\TrustedPeople before adding the package.
param(
    [switch]$Sign,
    [string]$OutDir
)

$ErrorActionPreference = "Stop"
$repo = (Resolve-Path "$PSScriptRoot\..\..\..").Path
if ($OutDir) {
    $out = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path (Get-Location).Path $OutDir }
} else {
    $out = Join-Path $PSScriptRoot "out"
}
$layout = Join-Path $out "layout"

function Find-SdkTool {
    param([string]$Name)
    $command = Get-Command $Name -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    $roots = @()
    if (${env:ProgramFiles(x86)}) { $roots += (Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin") }
    if ($env:ProgramFiles) { $roots += (Join-Path $env:ProgramFiles "Windows Kits\10\bin") }
    foreach ($root in $roots) {
        if (-not (Test-Path $root)) { continue }
        $versions = Get-ChildItem $root -Directory |
            Where-Object { $_.Name -match '^10\.\d+\.\d+\.\d+$' } |
            Sort-Object { [version]$_.Name } -Descending
        foreach ($version in $versions) {
            $path = Join-Path $version.FullName "x64\$Name"
            if (Test-Path $path) { return $path }
        }
    }
    throw "$Name was not found; install the Windows 10/11 SDK"
}

$makeAppx = Find-SdkTool "makeappx.exe"

$cargoToml = [System.IO.File]::ReadAllText((Join-Path $repo "Cargo.toml"))
$cargoVersionMatch = [regex]::Match($cargoToml, '(?ms)^\[workspace\.package\]\r?\n(?:.*\r?\n)*?version\s*=\s*"([^"]+)"')
if (-not $cargoVersionMatch.Success) { throw "could not read the workspace version from Cargo.toml" }
$cargoVersion = $cargoVersionMatch.Groups[1].Value
$appxManifest = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "AppxManifest.xml"))
$msixVersionMatch = [regex]::Match($appxManifest, '<Identity\b[^>]*\bVersion="([^"]+)"')
if (-not $msixVersionMatch.Success) { throw "could not read Identity Version from AppxManifest.xml" }
$msixVersion = $msixVersionMatch.Groups[1].Value
if ($msixVersion -ne "$cargoVersion.0") {
    throw "AppxManifest.xml Version '$msixVersion' does not match Cargo version '$cargoVersion.0'; run scripts/set-version.ps1"
}
$publisherMatch = [regex]::Match($appxManifest, '<Identity\b[^>]*\bPublisher="([^"]+)"')
if (-not $publisherMatch.Success) { throw "could not read Publisher from AppxManifest.xml" }
$publisher = $publisherMatch.Groups[1].Value

cargo build --release --locked --manifest-path (Join-Path $repo "Cargo.toml") -p airpack-cli -p airpack-app -p airpack-shell
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

Remove-Item -Recurse -Force $layout -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path "$layout\Assets" -Force | Out-Null

Copy-Item "$repo\target\release\airpack.exe" $layout
Copy-Item "$repo\target\release\airpack-app.exe" $layout
Copy-Item "$repo\target\release\airpack_shell.dll" $layout
Copy-Item "$PSScriptRoot\AppxManifest.xml" $layout
Copy-Item "$PSScriptRoot\assets\*.png" "$layout\Assets"
Copy-Item "$repo\LICENSE-MIT" $layout
Copy-Item "$repo\LICENSE-APACHE" $layout
Copy-Item "$repo\THIRD_PARTY_NOTICES.md" $layout

$msix = Join-Path $out "AirPack.msix"
& $makeAppx pack /d $layout /p $msix /o
if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed" }

if ($Sign) {
    $signTool = Find-SdkTool "signtool.exe"
    $cert = New-SelfSignedCertificate -Type Custom -Subject "CN=AirPack" `
        -KeyUsage DigitalSignature -KeyExportPolicy Exportable -FriendlyName "AirPack MSIX" `
        -CertStoreLocation "Cert:\CurrentUser\My" `
        -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
    $pfx = Join-Path $out "AirPack.pfx"
    try {
        if ($cert.Subject -ne $publisher) {
            throw "certificate subject '$($cert.Subject)' does not match Publisher '$publisher'"
        }
        $secret = [guid]::NewGuid().ToString("N")
        $secure = ConvertTo-SecureString -String $secret -Force -AsPlainText
        Export-PfxCertificate -Cert $cert -FilePath $pfx -Password $secure | Out-Null
        Export-Certificate -Cert $cert -FilePath (Join-Path $out "AirPack.cer") | Out-Null
        & $signTool sign /fd SHA256 /f $pfx /p $secret $msix
        if ($LASTEXITCODE -ne 0) { throw "SignTool failed" }
        $signature = Get-AuthenticodeSignature $msix
        if (-not $signature.SignerCertificate -or $signature.SignerCertificate.Subject -ne $publisher) {
            throw "MSIX signature is missing or does not match Publisher '$publisher'"
        }
    } finally {
        Remove-Item -Force $pfx -ErrorAction SilentlyContinue
        Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -ErrorAction SilentlyContinue
    }
    Write-Host "Trust the certificate for the local machine (elevated PowerShell), then install:"
    Write-Host "  Import-Certificate -FilePath (Join-Path '$out' 'AirPack.cer') -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
    Write-Host "  Add-AppxPackage $msix"
} else {
    Write-Host "Unsigned package: $msix"
    Write-Host "In Developer Mode: Add-AppxPackage -AllowUnsigned $msix"
}
