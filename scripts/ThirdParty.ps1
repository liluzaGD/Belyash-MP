# Generate notices from the exact Cargo dependency graph without local paths.
param([Parameter(Mandatory)] $Packages, [Parameter(Mandatory)][string] $Destination)
$ErrorActionPreference = 'Stop'
$texts = [ordered]@{}
$notices = New-Object Text.StringBuilder
[void]$notices.AppendLine('Belyash music player (Belyash MP) - third-party notices')
[void]$notices.AppendLine('Package list includes build and test dependencies. See WebView2-LICENSE.txt and WebView2-NOTICE.txt for Microsoft components.')
[void]$notices.AppendLine('Installer built using Inno Setup by Jordan Russell and Martijn Laan (https://jrsoftware.org/).')
[void]$notices.AppendLine('Onest | https://github.com/google/fonts/tree/main/ofl/onest')
[void]$notices.AppendLine([IO.File]::ReadAllText((Join-Path $PSScriptRoot '../assets/onest/OFL.txt')))
[void]$notices.AppendLine('Phosphor Icons (@phosphor-icons/core 2.1.1) | https://github.com/phosphor-icons/core')
[void]$notices.AppendLine([IO.File]::ReadAllText((Join-Path $PSScriptRoot '../assets/phosphor/LICENSE')))
foreach ($package in ($Packages | Where-Object { $_.source } | Sort-Object name,version)) {
    $id = "$($package.name) $($package.version)"
    [void]$notices.AppendLine("$id | $($package.license) | https://crates.io/crates/$($package.name)/$($package.version)")
    $folder = Split-Path -Parent $package.manifest_path
    $licenses = Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE|COPYRIGHT)([-_.].*)?$' }
    foreach ($license in $licenses) {
        $key = (Get-FileHash -LiteralPath $license.FullName).Hash
        if (!$texts.Contains($key)) { $texts[$key] = @{ Text = [IO.File]::ReadAllText($license.FullName); Packages = @() } }
        $texts[$key].Packages += "$id ($($license.Name))"
    }
}
foreach ($record in $texts.Values) {
    [void]$notices.AppendLine()
    [void]$notices.AppendLine(('=' * 70))
    [void]$notices.AppendLine(($record.Packages -join ', '))
    [void]$notices.AppendLine($record.Text)
}
[IO.File]::WriteAllText($Destination, $notices.ToString(), (New-Object Text.UTF8Encoding($false)))
