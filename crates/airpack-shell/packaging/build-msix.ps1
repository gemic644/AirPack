# Builds and optionally signs an MSIX that gives AirPack package identity and puts its
# commands in the Windows 11 top-level context menu.
#
# Run on Windows with the Windows SDK (MakeAppx, SignTool) on PATH:
#   powershell -ExecutionPolicy Bypass -File build-msix.ps1 [-Sign]
# -Sign creates a self-signed certificate for CN=AirPack and installs it in CurrentUser\My;
# install the .cer into Trusted People before adding the package.
param([switch]$Sign)

$ErrorActionPreference = "Stop"
$repo = Resolve-Path "$PSScriptRoot\..\..\.."
$out = Join-Path $PSScriptRoot "out"
$layout = Join-Path $out "layout"

cargo build --release -p airpack-cli -p airpack-app -p airpack-shell
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

Remove-Item -Recurse -Force $layout -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path "$layout\Assets" -Force | Out-Null

Copy-Item "$repo\target\release\airpack.exe" $layout
Copy-Item "$repo\target\release\airpack-app.exe" $layout
Copy-Item "$repo\target\release\airpack_shell.dll" $layout
Copy-Item "$PSScriptRoot\AppxManifest.xml" $layout
Copy-Item "$PSScriptRoot\assets\*.png" "$layout\Assets"

$msix = Join-Path $out "AirPack.msix"
MakeAppx pack /d $layout /p $msix /o
if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed" }

if ($Sign) {
    $cert = New-SelfSignedCertificate -Type Custom -Subject "CN=AirPack" `
        -KeyUsage DigitalSignature -FriendlyName "AirPack MSIX" `
        -CertStoreLocation "Cert:\CurrentUser\My" `
        -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
    $password = ConvertTo-SecureString -String "AirPack" -Force -AsPlainText
    $pfx = Join-Path $out "AirPack.pfx"
    Export-PfxCertificate -Cert $cert -FilePath $pfx -Password $password | Out-Null
    Export-Certificate -Cert $cert -FilePath (Join-Path $out "AirPack.cer") | Out-Null
    SignTool sign /fd SHA256 /f $pfx /p AirPack $msix
    Write-Host "Install AirPack.cer into Trusted People, then:"
    Write-Host "  Add-AppxPackage $msix"
} else {
    Write-Host "Unsigned package: $msix"
    Write-Host "In Developer Mode: Add-AppxPackage -AllowUnsigned $msix"
}
