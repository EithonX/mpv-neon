param(
    [ValidateSet("stable", "beta")]
    [string]$Channel = $(if ($env:NEON_CHANNEL -in @("stable", "beta")) { $env:NEON_CHANNEL } else { "stable" }),
    [string]$Dir = $(if ($env:NEON_DIR) { $env:NEON_DIR } else { "$env:LOCALAPPDATA\Neon" }),
    [switch]$NoPath
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

function Write-Step {
    param([string]$Index, [string]$Message)
    Write-Host ""
    Write-Host "[$Index] " -ForegroundColor DarkYellow -NoNewline
    Write-Host $Message -ForegroundColor White
}

function Write-Ok {
    param([string]$Message)
    Write-Host "  ok  " -ForegroundColor Green -NoNewline
    Write-Host $Message
}

function Write-Info {
    param([string]$Message)
    Write-Host "  ->  " -ForegroundColor DarkGray -NoNewline
    Write-Host $Message
}

function Download-File {
    param([string]$Uri, [string]$OutFile, [switch]$ShowProgress)
    $Curl = Get-Command "curl.exe" -ErrorAction SilentlyContinue
    if ($Curl) {
        $Args = @("-fSL", "--retry", "3", "--connect-timeout", "15", "-o", $OutFile, $Uri)
        if ($ShowProgress) {
            $Args = @("--progress-bar") + $Args
        } else {
            $Args = @("-sS") + $Args
        }
        & $Curl.Source @Args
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
            $Sig = '[DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);'
            $Win32 = Add-Type -MemberDefinition $Sig -Name "NeonEnvBroadcast" -Namespace "Neon" -PassThru
            $Result = [UIntPtr]::Zero
            $null = $Win32::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, "Environment", 0x0002, 1000, [ref]$Result)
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
Write-Host "Neon Installer" -ForegroundColor DarkYellow
Write-Info "target:  $Target"
Write-Info "channel: $Channel"
Write-Info "dir:     $Dir"

$ExePath = Join-Path $Dir "neon.exe"
if ((Test-Path -LiteralPath $ExePath) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\neon.toml")) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\mpv.conf"))) {
    Write-Step "1/2" "Existing installation detected"
    if (-not $NoPath) { Ensure-UserPath -TargetDir $Dir }
    Write-Step "2/2" "Updating Neon ($Channel)"
    & $ExePath --dir $Dir update --channel $Channel
    if ($LASTEXITCODE -ne 0) { throw "Neon update failed ($LASTEXITCODE)." }
    Write-Ok "Neon updated. Run 'neon doctor' to verify."
    return
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
$BundleDir = Join-Path $Tmp "bundle"
New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $Tmp $Archive
    $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
    Write-Step "1/4" "Downloading $Archive ($Channel)"
    Download-File -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -ShowProgress
    Download-File -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
    $SizeMiB = [Math]::Round((Get-Item $ArchivePath).Length / 1MB, 2)
    Write-Ok "Downloaded $Archive ($SizeMiB MiB)"

    Write-Step "2/4" "Verifying SHA-256 checksum"
    $Pattern = '^([0-9a-fA-F]{64})\s+\*?' + [regex]::Escape($Archive) + '$'
    $Entries = @(Get-Content $SumsPath | Where-Object { $_ -cmatch $Pattern })
    if ($Entries.Count -ne 1) { throw "Expected one checksum for $Archive." }
    $Expected = $Entries[0].Substring(0, 64)

    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)."
    }
    Write-Ok "Checksum verified ($($Actual.Substring(0, 12))...)"

    Write-Step "3/4" "Extracting bundle and configuring PATH"
    Expand-Archive -Path $ArchivePath -DestinationPath $BundleDir -Force
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Copy-Item -Path (Join-Path $BundleDir "neon.exe") -Destination $ExePath -Force
    Write-Ok "Installed neon.exe to $Dir"
    if (-not $NoPath) { Ensure-UserPath -TargetDir $Dir }

    Write-Step "4/4" "Running neon install --channel $Channel"
    & $ExePath --dir $Dir install --channel $Channel --bundle-dir $BundleDir
    if ($LASTEXITCODE -ne 0) { throw "Neon install failed ($LASTEXITCODE)." }
    Write-Host ""
    Write-Ok "Setup complete. Run 'neon doctor' to verify your installation."
    Write-Info "Config: $(Join-Path $Dir 'portable_config\neon.toml')"
} finally {
    Remove-Item -Path $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
