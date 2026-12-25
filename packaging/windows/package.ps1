# Makes the Windows files: a portable ZIP and a setup program for one account.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [ValidateSet('x64', 'arm64')] [string] $Architecture,
    [Parameter(Mandatory)] [string] $Program,
    [Parameter(Mandatory)] [string] $Documents,
    [Parameter(Mandatory)] [string] $Output,
    [Parameter(Mandatory)] [string] $Compiler
)
$ErrorActionPreference = 'Stop'
$folder = (New-Item -ItemType Directory -Force -Path $Output).FullName
$stage = [IO.Directory]::CreateTempSubdirectory('bootwiz-package-')
try {
    Copy-Item -LiteralPath $Program -Destination (Join-Path $stage 'bootwiz.exe')
    Copy-Item -Path (Join-Path $Documents '*') -Destination $stage
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath (Join-Path $folder "bootwiz-windows-$Architecture.zip") -Force
    & $Compiler "/DVersion=$Version" "/DArchitecture=$Architecture" "/DPackageDir=$stage" "/DOutputDir=$folder" (Join-Path $PSScriptRoot 'setup.iss')
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup ended with status $LASTEXITCODE." }
} finally {
    $stage.Delete($true)
}
