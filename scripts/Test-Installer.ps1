# Run only a test build, with no registry entries, shortcuts, player launch or runtime install.
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Resolve-Path (Join-Path $PSScriptRoot '..'))
Add-Type -AssemblyName System.IO.Compression.FileSystem
$version = [regex]::Match((Get-Content -Raw Cargo.toml), '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
if (!$version) { throw 'No version' }
$tag = 'v' + ($version -replace '\.0$','')
$zipPath = (Resolve-Path "dist\$tag\Belyash-MP-win-x64.zip").Path
$compiler = (Get-ChildItem 'target\package\*\inno\tools\ISCC.exe' -File | Sort-Object CreationTimeUtc -Descending | Select-Object -First 1).FullName
$sig = Get-AuthenticodeSignature -LiteralPath $compiler
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.GetNameInfo('SimpleName',$false) -ne 'Pyrsys B.V.') { throw 'Compiler signature failed' }
$work = Join-Path (Get-Location).Path ('target\installer-smoke\' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
$zip = [IO.Compression.ZipFile]::OpenRead($zipPath)
try {
    $size = ($zip.Entries | Measure-Object -Property Length -Sum).Sum
    [IO.Compression.ZipFile]::ExtractToDirectory($zipPath, (Join-Path $work 'bundle'))
    node scripts/installer-smoke.cjs $compiler $version $zipPath $work $size $tag
    if ($LASTEXITCODE) { throw "Installer test failed. Logs in $work" }
    $sha = [Security.Cryptography.SHA256]::Create()
    foreach ($entry in $zip.Entries) {
        $stream = $entry.Open()
        try { $expected = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','') }
        finally { $stream.Dispose() }
        foreach ($mode in @('valid','local','standalone')) {
            $installed = Join-Path $work "$mode\$($entry.Name)"
            if ((Get-FileHash -LiteralPath $installed).Hash -ne $expected) { throw "Mismatch for $($entry.Name) in $mode mode" }
        }
    }
    $sha.Dispose()
    Write-Host "Verified all $($zip.Entries.Count) files in all three installation modes"
} finally { $zip.Dispose() }
