param(
    [Parameter(Mandatory)][string]$Version,
    [string]$ReleaseDir = "",
    [string]$DistDir = "",
    [switch]$Verify
)
$ErrorActionPreference = "Stop"
$root = (Resolve-Path "$PSScriptRoot/../..").Path
if (-not $ReleaseDir) { $ReleaseDir = Join-Path $root "target\release" }
if (-not $DistDir) { $DistDir = Join-Path $root "dist" }
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
    throw "version must look like 2026.1215.1, got '$Version'"
}
$release = (Resolve-Path $ReleaseDir).Path
$dist = $DistDir
$stage = Join-Path $release "bundle\stage"
$stem = "AirPack-$Version-windows-x64"

foreach ($name in @("airpack.exe", "airpack-app.exe", "airpack_shell.dll")) {
    if (-not (Test-Path (Join-Path $release $name))) { throw "missing $name in $release" }
}
$reported = (& (Join-Path $release "airpack.exe") version).Trim()
if ($reported -ne "AirPack $Version") { throw "unexpected version output: $reported" }

Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $stage -Force | Out-Null
New-Item -ItemType Directory -Path $dist -Force | Out-Null

foreach ($name in @("airpack.exe", "airpack-app.exe", "airpack_shell.dll")) {
    Copy-Item (Join-Path $release $name) (Join-Path $stage $name) -Force
}
$licenseFiles = @(
    (Join-Path $root "LICENSE-MIT")
    (Join-Path $root "LICENSE-APACHE")
    (Join-Path $root "THIRD_PARTY_NOTICES.md")
)
Copy-Item $licenseFiles $stage -Force
Copy-Item (Join-Path $root "release\icons\airpack.ico") (Join-Path $stage "airpack.ico") -Force

# WiX's license dialog consumes RTF.
function Convert-ToRtf([string]$text) {
    $text = $text.Replace('\', '\\').Replace('{', '\{').Replace('}', '\}')
    $text = $text.Replace("`r", "")
    return $text.Replace("`n", '\par ')
}
$mit = [IO.File]::ReadAllText((Join-Path $root "LICENSE-MIT"))
$apache = [IO.File]::ReadAllText((Join-Path $root "LICENSE-APACHE"))
$licenseText = "AirPack is available under either the MIT License or the Apache License 2.0.`n`n$mit`n`n$apache"
$utf8 = New-Object Text.UTF8Encoding $false
[IO.File]::WriteAllText((Join-Path $stage "license.rtf"), "{\rtf1\ansi " + (Convert-ToRtf $licenseText) + "}", $utf8)

# The Windows portable zip is also the self-update payload, so the three program files stay at its root.
$portable = Join-Path $dist "$stem-portable.zip"
Remove-Item -Force $portable -ErrorAction SilentlyContinue
$portableFiles = @(
    (Join-Path $stage "airpack.exe"),
    (Join-Path $stage "airpack-app.exe"),
    (Join-Path $stage "airpack_shell.dll"),
    (Join-Path $stage "airpack.ico"),
    (Join-Path $stage "LICENSE-MIT"),
    (Join-Path $stage "LICENSE-APACHE"),
    (Join-Path $stage "THIRD_PARTY_NOTICES.md")
)
Compress-Archive -Path $portableFiles -DestinationPath $portable -Force
& (Join-Path $stage "airpack.exe") t $portable
if ($LASTEXITCODE -ne 0) { throw "airpack failed to test $portable" }
$check = Join-Path $env:TEMP "airpack-portable-check"
Remove-Item -Recurse -Force $check -ErrorAction SilentlyContinue
Expand-Archive -Path $portable -DestinationPath $check
foreach ($name in @("airpack.exe", "airpack-app.exe", "airpack_shell.dll", "airpack.ico")) {
    if (-not (Test-Path (Join-Path $check $name))) { throw "$name is missing from $portable" }
}

# NSIS installer: per-user, matching airpack install's default directory.
$makensis = $null
foreach ($candidate in @(
    (Join-Path ${env:ProgramFiles(x86)} "NSIS\makensis.exe"),
    (Join-Path $env:ProgramFiles "NSIS\makensis.exe")
)) {
    if ($candidate -and (Test-Path $candidate)) { $makensis = $candidate; break }
}
if (-not $makensis) {
    $found = Get-Command makensis.exe -ErrorAction SilentlyContinue
    if ($null -ne $found) { $makensis = $found.Source }
}
if (-not $makensis) { throw "NSIS 3.11 (makensis.exe) is required" }
$setup = Join-Path $dist "$stem-setup.exe"
Remove-Item -Force $setup -ErrorAction SilentlyContinue
$viParts = @($Version.Split('.')) + @('0', '0', '0', '0')
$viVersion = ($viParts[0..3] -join '.')
& $makensis /V2 /INPUTCHARSET UTF8 "/DVERSION=$Version" "/DVIVERSION=$viVersion" "/DSOURCE=$stage\" "/DOUT_FILE=$setup" (Join-Path $PSScriptRoot "installer.nsi")
if ($LASTEXITCODE -ne 0) { throw "makensis failed with $LASTEXITCODE" }
if (-not (Test-Path $setup)) { throw "missing $setup" }

# MSI installer: per-user, with shell integration registered through the MSI Registry table.
$wix = $null
foreach ($candidate in @(
    (Join-Path ${env:ProgramFiles(x86)} "WiX Toolset v3.14\bin"),
    (Join-Path $env:ProgramFiles "WiX Toolset v3.14\bin")
)) {
    if ($candidate -and (Test-Path (Join-Path $candidate "candle.exe"))) { $wix = $candidate; break }
}
if (-not $wix) {
    $found = Get-Command candle.exe -ErrorAction SilentlyContinue
    if ($null -ne $found) { $wix = Split-Path $found.Source }
}
if (-not $wix) { throw "WiX Toolset 3.14 (candle.exe/light.exe) is required" }

# Windows Installer limits the first two ProductVersion fields to 255 and the build to 65535,
# so map the date version YYYY.MMDD.N to (year-2000).month.(day*2048+sequence), preserving order.
$match = [regex]::Match($Version, '^([0-9]{4})\.([1-9][0-9]*)\.([1-9][0-9]*)$')
if (-not $match.Success) { throw "unsupported MSI version: $Version" }
$year = [int]$match.Groups[1].Value
$monthDay = [int]$match.Groups[2].Value
$sequence = [int]$match.Groups[3].Value
$major = $year - 2000
$month = [math]::Floor($monthDay / 100)
$day = $monthDay % 100
if ($major -lt 0 -or $major -gt 255 -or $sequence -gt 2047) {
    throw "version $Version cannot be mapped to a valid MSI ProductVersion"
}
$msiVersion = "$major.$month.$($day * 2048 + $sequence)"
$msi = Join-Path $dist "$stem.msi"
Remove-Item -Force $msi -ErrorAction SilentlyContinue
$wixobj = Join-Path $stage "installer.wixobj"
# Shell classes are versioned so Explorer loads this release's DLL beside an older loaded one.
# Keep these base class ids in sync with crates/airpack-shell/src/lib.rs.
function New-VersionedClsid([string]$BaseGuid, [uint64]$Bits) {
    $hex = $BaseGuid.Replace('-', '').ToLowerInvariant()
    $all = $hex.Substring(0, 20) + $Bits.ToString('x12')
    return "{$($all.Substring(0,8))-$($all.Substring(8,4))-$($all.Substring(12,4))-$($all.Substring(16,4))-$($all.Substring(20,12))}"
}
$versionBits = ([uint64]$year -shl 32) -bor ([uint64]$monthDay -shl 16) -bor [uint64]$sequence
$baseGuids = @{
    GuidOpen = 'd98085ce-41d0-4321-a8a4-448b759dc2a6'
    GuidExtractTo = 'a2ff4b70-63ba-4cf7-81f6-ffe54892c88e'
    GuidExtractHere = '6150667a-9b39-4784-b74b-c70041a49430'
    GuidExtractToNamed = '966aed94-6685-4b3c-a571-bb4af4eca184'
    GuidAdd7z = '8438c444-7dc1-46d7-a698-e2aad9a536fe'
    GuidAddZip = '5e96449d-981d-4246-ae56-395eecc4135e'
    GuidCompress = '9c1f5e2a-7b3d-4a6e-8f10-2d4c6b8e0a13'
    GuidMenuFile = '23273a81-8ecf-4365-9ff1-879d62a8ceb0'
    GuidMenuDirectory = 'a2351a77-cc42-4179-8f84-843cb531a573'
}
$candleArgs = @(
    '-nologo', '-ext', 'WixUIExtension', '-arch', 'x64',
    "-dVersion=$msiVersion", "-dReleaseVersion=$Version", "-dSource=$stage", '-out', $wixobj
)
foreach ($name in $baseGuids.Keys) {
    $guid = New-VersionedClsid $baseGuids[$name] $versionBits
    $candleArgs += "-d${name}=$guid"
}
$candleArgs += (Join-Path $PSScriptRoot "installer.wxs")
& (Join-Path $wix "candle.exe") @candleArgs
if ($LASTEXITCODE -ne 0) { throw "candle failed with $LASTEXITCODE" }
& (Join-Path $wix "light.exe") -nologo -ext WixUIExtension -sice:ICE38 -sice:ICE64 -out $msi $wixobj
if ($LASTEXITCODE -ne 0) { throw "light failed with $LASTEXITCODE" }
if (-not (Test-Path $msi)) { throw "missing $msi" }
Remove-Item -Force ([IO.Path]::ChangeExtension($msi, ".wixpdb")) -ErrorAction SilentlyContinue

if ($Verify) {
    $integrationKey = "HKCU:\Software\Classes\*\shell\AirPack"
    $requiredFiles = @("airpack.exe", "airpack-app.exe", "airpack_shell.dll", "airpack_shell-$Version.dll", "LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.md")

    # NSIS silent install, integration check and silent uninstall.
    $nsisDir = Join-Path $env:TEMP "AirPack NSIS Test"
    if (Test-Path $nsisDir) { Remove-Item -Recurse -Force $nsisDir }
    $process = Start-Process -FilePath $setup -ArgumentList "/S /D=$nsisDir" -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "NSIS installation failed: $($process.ExitCode)" }
    foreach ($name in $requiredFiles) {
        if (-not (Test-Path (Join-Path $nsisDir $name))) { throw "NSIS: missing $name" }
    }
    if ((& (Join-Path $nsisDir "airpack.exe") version).Trim() -ne "AirPack $Version") {
        throw "NSIS: installed airpack reports the wrong version"
    }
    if (-not (Test-Path -LiteralPath $integrationKey)) { throw "NSIS: shell integration was not registered" }
    $process = Start-Process -FilePath (Join-Path $nsisDir "uninstall.exe") -ArgumentList "/S" -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "NSIS uninstallation failed: $($process.ExitCode)" }
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while ((Test-Path $nsisDir) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 200 }
    if (Test-Path $nsisDir) { throw "NSIS: installation directory still exists after uninstall" }
    if (Test-Path -LiteralPath $integrationKey) { throw "NSIS: shell integration was not removed" }

    # MSI silent install, integration check and silent uninstall.
    $msiDir = Join-Path $env:TEMP "AirPack MSI Test"
    if (Test-Path $msiDir) { Remove-Item -Recurse -Force $msiDir }
    $process = Start-Process msiexec.exe -ArgumentList "/i `"$msi`" /qn /norestart INSTALLFOLDER=`"$msiDir`"" -Wait -PassThru
    if ($process.ExitCode -notin @(0, 1641, 3010)) { throw "MSI installation failed: $($process.ExitCode)" }
    foreach ($name in $requiredFiles) {
        if (-not (Test-Path (Join-Path $msiDir $name))) { throw "MSI: missing $name" }
    }
    if ((& (Join-Path $msiDir "airpack.exe") version).Trim() -ne "AirPack $Version") {
        throw "MSI: installed airpack reports the wrong version"
    }
    if (-not (Test-Path -LiteralPath $integrationKey)) { throw "MSI: shell integration was not registered" }
    $process = Start-Process msiexec.exe -ArgumentList "/x `"$msi`" /qn /norestart" -Wait -PassThru
    if ($process.ExitCode -notin @(0, 1641, 3010)) { throw "MSI uninstallation failed: $($process.ExitCode)" }
    if (Test-Path -LiteralPath $integrationKey) { throw "MSI: shell integration was not removed" }
    foreach ($name in $requiredFiles) {
        if (Test-Path (Join-Path $msiDir $name)) { throw "MSI: uninstall left $name behind" }
    }
    if (Test-Path $msiDir) { Remove-Item -Recurse -Force $msiDir -ErrorAction SilentlyContinue }
}

Get-ChildItem $dist | Select-Object Name, Length
