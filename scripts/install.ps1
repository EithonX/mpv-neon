param(
    [ValidateSet("stable", "beta")]
    [string]$Channel = "stable",
    [string]$Dir = "$env:LOCALAPPDATA\Neon"
)

$ErrorActionPreference = "Stop"
$Repo = "EithonX/neon"
# Windows ARM64 uses x86_64 emulation until native aarch64-pc-windows-msvc releases are published.
$Target = "x86_64-pc-windows-msvc"
$Archive = "neon-$Target.zip"
$BaseUrl = if ($Channel -eq "beta") {
    "https://github.com/$Repo/releases/download/beta"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
$BundleDir = Join-Path $Tmp "bundle"
New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $Tmp $Archive
    $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
    Write-Host "Downloading $Archive ($Channel)..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $Expected = (Get-Content $SumsPath | Where-Object { $_ -match [regex]::Escape($Archive) } | Select-Object -First 1) -split "\s+" | Select-Object -First 1
    if (-not $Expected) { throw "Checksum entry for $Archive not found." }

    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)."
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $BundleDir -Force
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Copy-Item -Path (Join-Path $BundleDir "neon.exe") -Destination (Join-Path $Dir "neon.exe") -Force
    & (Join-Path $Dir "neon.exe") --dir $Dir install --bundle-dir $BundleDir
} finally {
    Remove-Item -Path $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
