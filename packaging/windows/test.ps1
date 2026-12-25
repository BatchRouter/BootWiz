# Checks the Windows files. It installs and removes BootWiz, so run it only on a computer for tests.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [ValidateSet('x64', 'arm64')] [string] $Architecture,
    [Parameter(Mandatory)] [string] $Files
)
$ErrorActionPreference = 'Stop'
$files = (Resolve-Path -LiteralPath $Files).Path
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$place = Join-Path $env:LOCALAPPDATA 'Programs\BootWiz'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'BootWiz.lnk'
$registration = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{AFDB706C-AF4A-4201-965F-495AFC94B56D}_is1'
$setup = "bootwiz-windows-$Architecture-setup.exe"
$quiet = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'

function Assert-Program([string] $Program) {
    # The pipeline makes PowerShell wait for a program that has a window.
    $says = (& $Program --version | Out-String).Trim()
    if ($says -ne "bootwiz $Version") { throw "$Program says '$says'." }
}

foreach ($left in $place, $shortcut, $registration) {
    if (Test-Path -LiteralPath $left) { throw "$left is here already." }
}
$stage = [IO.Directory]::CreateTempSubdirectory('bootwiz-test-')
try {
    Expand-Archive -LiteralPath (Join-Path $files "bootwiz-windows-$Architecture.zip") -DestinationPath $stage
    Assert-Program (Join-Path $stage 'bootwiz.exe')

    # Gives install.ps1 this build's setup program. The function runs inside install.ps1 and sees
    # that script's variables first, so it reads only names that install.ps1 does not use.
    $testProgram = Join-Path $files $setup
    $testWeb = "https://github.com/BatchRouter/BootWiz/releases/download/v$Version"
    $sum = (Get-FileHash -LiteralPath $testProgram -Algorithm SHA256).Hash.ToLowerInvariant()
    $testSums = "$sum  $setup"
    function Invoke-WebRequest {
        param([switch] $UseBasicParsing, [string] $Uri, [string] $OutFile)
        switch ($Uri) {
            "$testWeb/SHA256SUMS" { Set-Content -LiteralPath $OutFile -Value $testSums }
            "$testWeb/$(Split-Path $testProgram -Leaf)" { Copy-Item -LiteralPath $testProgram -Destination $OutFile }
            default { throw "install.ps1 asked for $Uri." }
        }
    }
    $env:BOOTWIZ_VERSION = "v$Version"
    # The second time replaces the first copy.
    foreach ($time in 1, 2) {
        & (Join-Path $root 'install.ps1')
        foreach ($document in Get-ChildItem -LiteralPath $stage -File) {
            $copy = Join-Path $place $document.Name
            if ((Get-FileHash -LiteralPath $copy).Hash -ne (Get-FileHash -LiteralPath $document.FullName).Hash) {
                throw "$copy is not the file in the ZIP."
            }
        }
        Assert-Program (Join-Path $place 'bootwiz.exe')
        $target = (New-Object -ComObject WScript.Shell).CreateShortcut($shortcut).TargetPath
        if ($target -ne (Join-Path $place 'bootwiz.exe')) { throw "The Start menu opens '$target'." }
        if ((Get-ItemProperty -LiteralPath $registration).DisplayVersion -ne $Version) { throw 'Windows lists another version.' }
    }
    $testSums = ('0' * 64) + "  $setup"
    $refused = $false
    try { & (Join-Path $root 'install.ps1') } catch { $refused = $_.Exception.Message -like '*damaged*' }
    if (-not $refused) { throw 'install.ps1 accepted a damaged download.' }

    $app = Start-Process -FilePath (Join-Path $place 'bootwiz.exe') -PassThru
    $window = 0
    for ($try = 0; $try -lt 60 -and $window -eq 0 -and -not $app.HasExited; $try++) {
        Start-Sleep -Milliseconds 500
        $app.Refresh()
        $window = $app.MainWindowHandle
    }
    if ($window -eq 0) { Write-Warning 'No window. A test computer without a graphics driver cannot show one.' }
    if (-not $app.HasExited) { $app.Kill(); $app.WaitForExit() }

    $removed = Start-Process -FilePath (Join-Path $place 'unins000.exe') -ArgumentList $quiet -Wait -PassThru
    if ($removed.ExitCode -ne 0) { throw "The uninstaller ended with status $($removed.ExitCode)." }
    foreach ($left in (Join-Path $place 'bootwiz.exe'), $shortcut, $registration) {
        if (Test-Path -LiteralPath $left) { throw "The uninstaller left $left." }
    }
    Write-Output 'The ZIP, the setup, install.ps1 and the uninstaller passed.'
} finally {
    $stage.Delete($true)
}
