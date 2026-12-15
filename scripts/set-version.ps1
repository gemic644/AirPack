# Updates the workspace version, Cargo.lock and the MSIX manifest for a release build.
# Usage: pwsh -NoProfile -File scripts/set-version.ps1 -Version 2026.1215.1
param(
    [Parameter(Mandatory = $true)]
    [string]$Version
)

$ErrorActionPreference = "Stop"

if ($Version -notmatch '^([0-9]{4})\.([1-9][0-9]{0,3})\.([1-9][0-9]*)$') {
    throw "version must look like 2026.1215.1 (year.monthday.sequence, no leading zeros), got '$Version'"
}
$year = [int]$Matches[1]
$monthDay = [int]$Matches[2]
$sequence = [int]$Matches[3]
if ($year -lt 2026 -or $year -gt 9999) {
    throw "year $year is out of range (2026-9999)"
}
$month = [math]::Floor($monthDay / 100)
$day = $monthDay % 100
if ($month -lt 1 -or $month -gt 12 -or $day -lt 1 -or $day -gt [DateTime]::DaysInMonth($year, [int]$month)) {
    throw "month/day $monthDay is not a valid date in $year"
}
if ($sequence -gt 65535) {
    throw "sequence $sequence is greater than 65535"
}

$repo = Split-Path -Parent $PSScriptRoot
$utf8 = [System.Text.UTF8Encoding]::new($false)

$cargoPath = Join-Path $repo "Cargo.toml"
$cargo = [System.IO.File]::ReadAllText($cargoPath)
$cargoPattern = '(?ms)(^\[workspace\.package\]\r?\n(?:.*\r?\n)*?version\s*=\s*")[^"]+(")'
$cargoRegex = [regex]::new($cargoPattern)
if ($cargoRegex.Matches($cargo).Count -ne 1) {
    throw "could not find [workspace.package] version in $cargoPath"
}
$cargo = $cargoRegex.Replace($cargo, { param($m) $m.Groups[1].Value + $Version + $m.Groups[2].Value }, 1)
[System.IO.File]::WriteAllText($cargoPath, $cargo, $utf8)

$lockPath = Join-Path $repo "Cargo.lock"
$lock = [System.IO.File]::ReadAllText($lockPath)
$lockPattern = '(?m)(^\[\[package\]\]\r?\nname = "(?:airpack-core|airpack-cli|airpack-app|airpack-shell|airpack-release)"\r?\nversion = ")[^"]+(")'
$lockRegex = [regex]::new($lockPattern)
if ($lockRegex.Matches($lock).Count -ne 5) {
    throw "expected 5 AirPack packages in $lockPath"
}
$lock = $lockRegex.Replace($lock, { param($m) $m.Groups[1].Value + $Version + $m.Groups[2].Value })
[System.IO.File]::WriteAllText($lockPath, $lock, $utf8)

$manifestPath = Join-Path $repo "crates/airpack-shell/packaging/AppxManifest.xml"
$manifest = [System.IO.File]::ReadAllText($manifestPath)
$manifestPattern = '(<Identity\b[^>]*\bVersion=")[^"]+(")'
$manifestRegex = [regex]::new($manifestPattern)
if ($manifestRegex.Matches($manifest).Count -ne 1) {
    throw "could not find Identity Version in $manifestPath"
}
$manifest = $manifestRegex.Replace($manifest, { param($m) $m.Groups[1].Value + "$Version.0" + $m.Groups[2].Value }, 1)
[System.IO.File]::WriteAllText($manifestPath, $manifest, $utf8)

Write-Host "Set version to $Version (MSIX $Version.0)"
