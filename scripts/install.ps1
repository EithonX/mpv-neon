param(
    [ValidateSet("stable", "beta")]
    [string]$Channel = "stable",
    [string]$Dir = "$env:LOCALAPPDATA\Neon"
)

$ErrorActionPreference = "Stop"
$Repo = "EithonX/mpv-neon"
# Windows ARM64 uses x86_64 emulation until native aarch64-pc-windows-msvc releases are published.
$Target = "x86_64-pc-windows-msvc"
$Archive = "neon-$Target.zip"
$BaseUrl = if ($Channel -eq "beta") {
    "https://github.com/$Repo/releases/download/beta"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

$ExePath = Join-Path $Dir "neon.exe"
if ((Test-Path -LiteralPath $ExePath) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\neon.toml")) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\mpv.conf"))) {
    & $ExePath --dir $Dir update --channel $Channel
    if ($LASTEXITCODE -ne 0) { throw "Neon update failed ($LASTEXITCODE)." }
    return
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
$BundleDir = Join-Path $Tmp "bundle"
New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $Tmp $Archive
    $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
    Write-Host "Downloading $Archive ($Channel)..."
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $Pattern = '^([0-9a-fA-F]{64})\s+\*?' + [regex]::Escape($Archive) + '$'
    $Entries = @(Get-Content $SumsPath | Where-Object { $_ -cmatch $Pattern })
    if ($Entries.Count -ne 1) { throw "Expected one checksum for $Archive." }
    $Expected = $Entries[0].Substring(0, 64)

    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)."
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $BundleDir -Force
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Copy-Item -Path (Join-Path $BundleDir "neon.exe") -Destination (Join-Path $Dir "neon.exe") -Force
    & (Join-Path $Dir "neon.exe") --dir $Dir install --bundle-dir $BundleDir
    if ($LASTEXITCODE -ne 0) { throw "Neon install failed ($LASTEXITCODE)." }
    Write-Host "Add $Dir to PATH to run neon."
} finally {
    Remove-Item -Path $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
