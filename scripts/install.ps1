param(
    [ValidateSet("stable", "beta")]
    [string]$Channel = "stable",
    [string]$Dir = "$env:LOCALAPPDATA\Neon"
)

$ErrorActionPreference = "Stop"
$Repo = "EithonX/neon"
$Arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }
$Target = "$Arch-pc-windows-msvc"
$Archive = "neon-$Target.zip"
$BaseUrl = if ($Channel -eq "beta") {
    "https://github.com/$Repo/releases/download/beta"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Tmp -Force | Out-Null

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

    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $Dir -Force
    & (Join-Path $Dir "neon.exe") --dir $Dir install
} finally {
    Remove-Item -Path $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
