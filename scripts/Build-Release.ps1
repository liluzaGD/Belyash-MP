# Windows PowerShell 5.1 or PowerShell 7. Build and package only, never publish.
[CmdletBinding()]
param(
    [string] $Repository = $env:GITHUB_REPOSITORY,
    [ValidateSet('x86_64-pc-windows-msvc','x86_64-pc-windows-gnu')]
    [string] $Target = 'x86_64-pc-windows-msvc',
    [switch] $ExistingArchive,
    [switch] $WebInstaller
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $root
Add-Type -AssemblyName System.IO.Compression.FileSystem
Add-Type -AssemblyName System.IO.Compression
$utf8 = New-Object Text.UTF8Encoding($false)
$version = [regex]::Match((Get-Content -Raw -LiteralPath 'Cargo.toml'), '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
if (-not $version) { throw 'Expected a numeric version like 1.0.0 in Cargo.toml' }
$tag = 'v' + ($version -replace '\.0$','')
if ($Repository) {
    $Repository = $Repository.Trim().TrimEnd('/') -replace '^https://github\.com/', '' -replace '\.git$', ''
    if ($Repository -notmatch '^[A-Za-z0-9][A-Za-z0-9-]{0,38}/[A-Za-z0-9_][A-Za-z0-9_.-]{0,99}$' -or $Repository.Contains('..')) {
        throw 'Pass -Repository OWNER/REPO or the public HTTPS address on github.com'
    }
}
if ($env:GITHUB_ACTIONS -and -not $Repository) { throw 'Missing GITHUB_REPOSITORY' }
$cache = Join-Path $root 'target\compiler'
$output = Join-Path $root "dist\$tag"
$work = Join-Path $root ("target\package\" + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Force -Path $cache,$output,$work
$payload = 'Belyash-MP-win-x64.zip'
$archive = Join-Path $output $payload
$setup = Join-Path $output 'Belyash-MP-Setup.exe'
$checksums = Join-Path $output 'SHA256SUMS.txt'
$files = @('Belyash MP.exe','WebView2Loader.dll','THIRD-PARTY-NOTICES.txt','WebView2-LICENSE.txt','WebView2-NOTICE.txt')

function Get-BelyashSha256([string] $Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-BelyashPackage([string] $FileName, [string] $Url, [string] $Expected, [string] $Folder) {
    $file = Join-Path $cache $FileName
    if (!(Test-Path -LiteralPath $file) -or (Get-BelyashSha256 $file) -ne $Expected) {
        & curl.exe -fsSL --retry 3 --max-time 180 --proto '=https' --output $file $Url
        if ($LASTEXITCODE -ne 0) { throw "Download failed: $FileName" }
    }
    if ((Get-BelyashSha256 $file) -ne $Expected) { throw "Checksum mismatch: $FileName" }
    $path = Join-Path $work $Folder
    [IO.Compression.ZipFile]::ExtractToDirectory($file, $path)
    return $path
}

function Assert-BelyashPublisher([string] $Path, [string] $Publisher) {
    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.GetNameInfo('SimpleName',$false) -ne $Publisher) {
        throw "Unexpected publisher or invalid signature: $Path"
    }
}

# The compiler stays in target/. It is not installed on the developer's PC.
$compiler = Get-BelyashPackage 'tools.innosetup.6.7.3.nupkg' 'https://api.nuget.org/v3-flatcontainer/tools.innosetup/6.7.3/tools.innosetup.6.7.3.nupkg' 'f780898e402ff80612cc8d9fcb8c6e02932bd1cb4c900ffdaa31f9341cfb49f4' 'inno'
$iscc = Join-Path $compiler 'tools\ISCC.exe'
Assert-BelyashPublisher $iscc 'Pyrsys B.V.'
$runtime = Join-Path $cache 'MicrosoftEdgeWebview2Setup.exe'
if (!(Test-Path -LiteralPath $runtime)) {
    & curl.exe -fsSL --retry 3 --max-time 180 --proto '=https' --output $runtime 'https://go.microsoft.com/fwlink/p/?LinkId=2124703'
    if ($LASTEXITCODE -ne 0) { throw 'Could not download WebView2 Evergreen Bootstrapper' }
}
Assert-BelyashPublisher $runtime 'Microsoft Corporation'

if (!$ExistingArchive) {
    # Cargo tracks option_env! changes and rebuilds Belyash MP when the release source changes.
    $env:BELYASH_MP_REPOSITORY = $Repository
    & cargo build --locked --release --target $Target
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed' }
    $metadata = & cargo metadata --format-version 1 --locked --filter-platform $Target | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read Rust dependency list' }
    $binary = Join-Path $metadata.target_directory "$Target\release\belyash-mp.exe"
    if ((Get-Item -LiteralPath $binary).VersionInfo.ProductVersion -ne $version) { throw 'Unexpected Belyash MP binary version' }
    $sdk = Get-BelyashPackage 'webview2.nupkg' 'https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/1.0.3800.47/microsoft.web.webview2.1.0.3800.47.nupkg' '56c9f26bdd07916a2d1949fb58a5c7e434dfa1173577dca879206050c4e718db' 'sdk'
    $loader = Join-Path $sdk 'build\native\x64\WebView2Loader.dll'
    Assert-BelyashPublisher $loader 'Microsoft Corporation'
    $bindings = @($metadata.packages | Where-Object name -eq 'webview2-com-sys')
    if ($bindings.Count -ne 1 -or (Get-BelyashSha256 $loader) -ne (Get-BelyashSha256 (Join-Path (Split-Path $bindings[0].manifest_path) 'x64\WebView2Loader.dll'))) {
        throw 'Update the pinned Microsoft SDK to match the WebView2 loader used by Cargo.lock'
    }
    $notices = Join-Path $work 'THIRD-PARTY-NOTICES.txt'
    & (Join-Path $PSScriptRoot 'ThirdParty.ps1') -Packages $metadata.packages -Destination $notices
    $paths = @($binary,$loader,$notices,(Join-Path $sdk 'LICENSE.txt'),(Join-Path $sdk 'NOTICE.txt'))
    $zip = [IO.Compression.ZipFile]::Open((Join-Path $work $payload),'Create')
    try {
        for ($i=0; $i -lt $files.Count; $i++) {
            $entry = $zip.CreateEntry($files[$i], [IO.Compression.CompressionLevel]::Optimal)
            $entry.LastWriteTime = [DateTimeOffset]::Parse('2000-01-01T00:00:00Z')
            $from = [IO.File]::OpenRead($paths[$i])
            try {
                $to = $entry.Open()
                try { $from.CopyTo($to) } finally { $to.Dispose() }
            } finally { $from.Dispose() }
        }
    } finally { $zip.Dispose() }
    Copy-Item -LiteralPath (Join-Path $work $payload) -Destination $archive -Force
} else {
    $expected = (Get-Content -LiteralPath $checksums | Where-Object { $_.EndsWith("  $payload") })
    if ($expected -ne "$(Get-BelyashSha256 $archive)  $payload") { throw 'The local archive does not match SHA256SUMS.txt' }
}

$zip = [IO.Compression.ZipFile]::OpenRead($archive)
try {
    if (($zip.Entries.FullName -join '|') -cne ($files -join '|')) { throw 'Unexpected package contents' }
    $size = ($zip.Entries | Measure-Object -Property Length -Sum).Sum
} finally { $zip.Dispose() }

$hash = Get-BelyashSha256 $archive
$options = @('/Q',"/DPlayerVersion=$version","/DPlayerTag=$tag","/DUnpackedSize=$size","/DPayloadHash=$hash","/DOutput=$work","/DTools=$cache")
if ($Repository) {
    $options += "/DRepository=$Repository"
    Write-Host "Update repository: https://github.com/$Repository"
}
if (!$WebInstaller) {
    $bundle = Join-Path $work 'bundle'
    [IO.Compression.ZipFile]::ExtractToDirectory($archive, $bundle)
    if ((Get-Item -LiteralPath (Join-Path $bundle 'Belyash MP.exe')).VersionInfo.ProductVersion -ne $version) {
        throw 'Archive version does not match Cargo.toml'
    }
    $options += "/DBundleDir=$bundle"
    Write-Host 'Embedding all player files in the installer'
} elseif (!$Repository) {
    Write-Warning 'The web installer will ask for the GitHub project or use a matching local ZIP.'
}
& $iscc @options (Join-Path $root 'installer\Belyash-MP.iss')
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup compilation failed' }
Copy-Item -LiteralPath (Join-Path $work 'Belyash-MP-Setup.exe') -Destination $setup -Force
[IO.File]::WriteAllLines($checksums,[string[]]@("$(Get-BelyashSha256 $setup)  Belyash-MP-Setup.exe","$hash  $payload"),$utf8)
Write-Host "Release prepared in $output"
Get-Content -LiteralPath $checksums
