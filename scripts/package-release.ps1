param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [string]$BinDir = "target\release",
    [string]$OutDir = "dist",
    [string]$Arch = "x64",
    [string]$IsccPath = ""
)

$ErrorActionPreference = 'Stop'

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$binAbs = if ([System.IO.Path]::IsPathRooted($BinDir)) { $BinDir } else { Join-Path $root $BinDir }
$outAbs = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $root $OutDir }

$appExe = Join-Path $binAbs "everysearch.exe"
$cliExe = Join-Path $binAbs "es.exe"
$issFile = Join-Path $root "installer\everysearch.iss"

if (-not (Test-Path $appExe)) { throw "Missing binary: $appExe" }
if (-not (Test-Path $cliExe)) { throw "Missing binary: $cliExe" }
if (-not (Test-Path $issFile)) { throw "Missing Inno Setup script: $issFile" }

if ([string]::IsNullOrWhiteSpace($IsccPath)) {
    if (-not [string]::IsNullOrWhiteSpace($env:ISCC) -and (Test-Path $env:ISCC)) {
        $IsccPath = $env:ISCC
    } else {
        $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
        if ($cmd) { $IsccPath = $cmd.Source }
    }
}
if ([string]::IsNullOrWhiteSpace($IsccPath) -or -not (Test-Path $IsccPath)) {
    throw "ISCC.exe not found. Install Inno Setup 6.7.4+ or pass -IsccPath."
}

New-Item -ItemType Directory -Path $outAbs -Force | Out-Null

# 1. Portable ZIP bundle
$portableName = "everysearch-$Version-$Arch-portable.zip"
$portablePath = Join-Path $outAbs $portableName
$stageDir = Join-Path $outAbs "_portable_stage"
if (Test-Path $stageDir) { Remove-Item $stageDir -Recurse -Force }
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

Copy-Item $appExe (Join-Path $stageDir "everysearch.exe") -Force
Copy-Item $cliExe (Join-Path $stageDir "es.exe") -Force
Copy-Item (Join-Path $root "LICENSE") (Join-Path $stageDir "LICENSE") -Force
Copy-Item (Join-Path $root "README.md") (Join-Path $stageDir "README.md") -Force
Set-Content -Path (Join-Path $stageDir "portable.txt") -Value "Portable marker for EverySearch (stores data in ./data)." -Encoding UTF8

if (Test-Path $portablePath) { Remove-Item $portablePath -Force }
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $portablePath -CompressionLevel Optimal
Remove-Item $stageDir -Recurse -Force

# 2. Inno Setup installer
$isccArgs = @(
    "/DAppVersion=$Version",
    "/DArch=$Arch",
    "/DSourceApp=$appExe",
    "/DSourceCli=$cliExe",
    "/O$outAbs",
    $issFile
)
& $IsccPath @isccArgs
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$setupName = "everysearch-$Version-$Arch-setup.exe"
$setupPath = Join-Path $outAbs $setupName
if (-not (Test-Path $setupPath)) {
    throw "Expected installer was not produced: $setupPath"
}

# 3. SHA-256 manifests (used by manual verification and built-in auto-updater)
$artifacts = @($setupName, $portableName)
$sumLines = @()
foreach ($name in $artifacts) {
    $file = Join-Path $outAbs $name
    $hash = (Get-FileHash -Path $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $line = "$hash  $name"
    Set-Content -Path "$file.sha256" -Value $line -Encoding ascii
    $sumLines += $line
}
Set-Content -Path (Join-Path $outAbs "SHA256SUMS.txt") -Value ($sumLines -join "`n") -Encoding ascii

Write-Output "Packaged artifacts in $outAbs`:"
Get-ChildItem $outAbs | Select-Object Name, Length | Format-Table -AutoSize
