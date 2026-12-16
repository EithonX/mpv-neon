param(
    [ValidateSet("stable", "beta")]
    [string]$Channel = $(if ($env:NEON_CHANNEL -in @("stable", "beta")) { $env:NEON_CHANNEL } else { "stable" }),
    [string]$Dir = $(if ($env:NEON_DIR) { $env:NEON_DIR } else { "$env:LOCALAPPDATA\Neon" }),
    [switch]$NoPath
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

function Write-Header {
    param([string]$Title)
    Write-Host "┌  $Title" -ForegroundColor DarkYellow
    Write-Host "│" -ForegroundColor DarkGray
}

function Write-Section {
    param([string]$Title)
    Write-Host "│" -ForegroundColor DarkGray
    Write-Host "◇  $Title" -ForegroundColor DarkYellow
}

function Write-Ok {
    param([string]$Message)
    Write-Host "│  " -ForegroundColor DarkGray -NoNewline
    Write-Host "● " -ForegroundColor Green -NoNewline
    Write-Host $Message
}

function Write-Info {
    param([string]$Message)
    Write-Host "│  " -ForegroundColor DarkGray -NoNewline
    Write-Host "○ " -ForegroundColor DarkGray -NoNewline
    Write-Host $Message
}

function Download-File {
    param([string]$Uri, [string]$OutFile)
    $Curl = Get-Command "curl.exe" -ErrorAction SilentlyContinue
    if ($Curl) {
        & $Curl.Source -fsSL --retry 3 --connect-timeout 15 -o $OutFile $Uri
        if ($LASTEXITCODE -ne 0) { throw "Download failed for $Uri (curl exit $LASTEXITCODE)." }
        return
    }
    $PrevPref = $ProgressPreference
    $ProgressPreference = "SilentlyContinue"
    try {
        Invoke-WebRequest -UseBasicParsing -Uri $Uri -OutFile $OutFile
    } finally {
        $ProgressPreference = $PrevPref
    }
}

function Ensure-UserPath {
    param([string]$TargetDir)
    $Normalized = [System.IO.Path]::GetFullPath($TargetDir).TrimEnd('\')
    $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $Entries = @()
    if (-not [string]::IsNullOrWhiteSpace($UserPath)) {
        $Entries = @($UserPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    }
    $Present = $false
    foreach ($Entry in $Entries) {
        if ($Entry.Trim().TrimEnd('\') -ieq $Normalized) {
            $Present = $true
            break
        }
    }
    if (-not $Present) {
        $NewUserPath = if ($Entries.Count -gt 0) { ($Entries + $Normalized) -join ';' } else { $Normalized }
        [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
        Write-Ok "Added $Normalized to user PATH"
        try {
            if (-not ("Neon.NeonEnvBroadcast" -as [type])) {
                $Sig = '[DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);'
                $null = Add-Type -MemberDefinition $Sig -Name "NeonEnvBroadcast" -Namespace "Neon" -PassThru
            }
            $Result = [UIntPtr]::Zero
            $null = [Neon.NeonEnvBroadcast]::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, "Environment", 0x0002, 1000, [ref]$Result)
        } catch {
        }
    } else {
        Write-Info "PATH already contains $Normalized"
    }
    $SessionEntries = @($env:Path -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $InSession = $false
    foreach ($Entry in $SessionEntries) {
        if ($Entry.Trim().TrimEnd('\') -ieq $Normalized) {
            $InSession = $true
            break
        }
    }
    if (-not $InSession) {
        $env:Path = "$Normalized;$env:Path"
    }
}

$Repo = "EithonX/mpv-neon"
# Windows ARM64 uses x86_64 emulation until native aarch64-pc-windows-msvc releases are published.
$Target = "x86_64-pc-windows-msvc"
$Archive = "neon-$Target.zip"
$BaseUrl = if ($Channel -eq "beta") {
    "https://github.com/$Repo/releases/download/beta"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

Write-Host ""
Write-Header "Neon ($Channel)"
Write-Info "target: $Target"
Write-Info "dir:    $Dir"

$ExePath = Join-Path $Dir "neon.exe"
if ((Test-Path -LiteralPath $ExePath) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\neon.toml")) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\mpv.conf"))) {
    Write-Section "Existing installation"
    if (-not $NoPath) { Ensure-UserPath -TargetDir $Dir }
    & $ExePath --dir $Dir update --channel $Channel --no-header
    if ($LASTEXITCODE -ne 0) { throw "Neon update failed ($LASTEXITCODE)." }
    return
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
$BundleDir = Join-Path $Tmp "bundle"
New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $Tmp $Archive
    $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
    Write-Section "Downloading release ($Channel)"
    Write-Info "fetching $Archive..."
    Download-File -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Download-File -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
    $SizeMiB = [Math]::Round((Get-Item $ArchivePath).Length / 1MB, 2)
    Write-Ok "$Archive  $SizeMiB MiB"

    $Pattern = '^([0-9a-fA-F]{64})\s+\*?' + [regex]::Escape($Archive) + '$'
    $Entries = @(Get-Content $SumsPath | Where-Object { $_ -cmatch $Pattern })
    if ($Entries.Count -ne 1) { throw "Expected one checksum for $Archive." }
    $Expected = $Entries[0].Substring(0, 64)

    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)."
    }
    Write-Ok "SHA-256 verified ($($Actual.Substring(0, 12)))"

    Expand-Archive -Path $ArchivePath -DestinationPath $BundleDir -Force
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Copy-Item -Path (Join-Path $BundleDir "neon.exe") -Destination $ExePath -Force
    if (-not $NoPath) { Ensure-UserPath -TargetDir $Dir }

    & $ExePath --dir $Dir install --channel $Channel --bundle-dir $BundleDir --no-header
    if ($LASTEXITCODE -ne 0) { throw "Neon install failed ($LASTEXITCODE)." }
} finally {
    Remove-Item -Path $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
