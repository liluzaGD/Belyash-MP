# Generate notices from the exact Cargo dependency graph without local paths.
param([Parameter(Mandatory)] $Packages, [Parameter(Mandatory)][string] $Destination)
$ErrorActionPreference = 'Stop'
$texts = [ordered]@{}
$notices = New-Object Text.StringBuilder
[void]$notices.AppendLine('Belyash music player (Belyash MP) - third-party notices')
[void]$notices.AppendLine('Package list includes build and test dependencies. See WebView2-LICENSE.txt and WebView2-NOTICE.txt for Microsoft components.')
[void]$notices.AppendLine('Installer built using Inno Setup by Jordan Russell and Martijn Laan (https://jrsoftware.org/).')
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
