# Installs BootWiz for this account on Windows.
#   irm https://github.com/BatchRouter/BootWiz/releases/latest/download/install.ps1 | iex
# A specific version: set $env:BOOTWIZ_VERSION to a tag such as v0.1.0 first.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $version = $env:BOOTWIZ_VERSION
    if ($version -and $version -notmatch '\Av[0-9]+\.[0-9]+\.[0-9]+\z') { throw 'Write the version like v0.1.0.' }
    $processor = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    $file = switch ($processor) {
        'AMD64' { 'bootwiz-windows-x64-setup.exe' }
        'ARM64' { 'bootwiz-windows-arm64-setup.exe' }
        default { throw 'BootWiz needs a 64-bit Windows.' }
    }
    $base = 'https://github.com/BatchRouter/BootWiz/releases'
    $source = if ($version) { "$base/download/$version" } else { "$base/latest/download" }
    $protocols = [Net.ServicePointManager]::SecurityProtocol
    $folder = [IO.Directory]::CreateDirectory((Join-Path ([IO.Path]::GetTempPath()) "bootwiz-$([Guid]::NewGuid())"))
    try {
        # An older PowerShell does not offer TLS 1.2 by itself.
        [Net.ServicePointManager]::SecurityProtocol = $protocols -bor [Net.SecurityProtocolType]::Tls12
        $setup = Join-Path $folder.FullName $file
        $list = Join-Path $folder.FullName 'SHA256SUMS'
        Invoke-WebRequest -UseBasicParsing -Uri "$source/SHA256SUMS" -OutFile $list
        Invoke-WebRequest -UseBasicParsing -Uri "$source/$file" -OutFile $setup
        $expected = foreach ($line in [IO.File]::ReadAllLines($list)) {
            $sum, $name = $line -split '\s+', 2
            if ($name -ceq $file) { $sum }
        }
        if (-not $expected -or (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash -ne $expected) {
            throw 'The download is damaged. Nothing was installed.'
        }
        $process = Start-Process -FilePath $setup -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait -PassThru
        if ($process.ExitCode -ne 0) { throw "The setup ended with status $($process.ExitCode)." }
        Write-Host 'BootWiz is installed. You find it in the Start menu.'
    } finally {
        [Net.ServicePointManager]::SecurityProtocol = $protocols
        $folder.Delete($true)
    }
}
