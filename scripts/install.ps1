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
    param([string]$Title, [string]$Detail)
    Write-Host "$([char]0x250C)  $Title" -ForegroundColor DarkYellow
    Write-Host "$([char]0x2502)  $Detail" -ForegroundColor DarkGray
}

function Write-StatusLive {
    param([string]$Phase, [string]$Detail)
    if (-not [Console]::IsOutputRedirected) {
        $Padded = $Phase.PadRight(13)
        Write-Host ("`r" + [char]27 + "[2K") -NoNewline
        Write-Host "$([char]0x25C7)  " -ForegroundColor DarkYellow -NoNewline
        Write-Host "$Padded $Detail" -NoNewline
    }
}

function Clear-StatusLive {
    if (-not [Console]::IsOutputRedirected) {
        Write-Host ("`r" + [char]27 + "[2K") -NoNewline
    }
}

function Write-PhaseDone {
    param([string]$Phase, [string]$Summary)
    Clear-StatusLive
    $Padded = $Phase.PadRight(13)
    Write-Host "$([char]0x25CF)  " -ForegroundColor Green -NoNewline
    Write-Host "$Padded $Summary"
}

function Get-ReleaseFile {
    param([string]$Uri, [string]$OutFile)
    $Curl = Get-Command "curl.exe" -ErrorAction SilentlyContinue
    if ($Curl) {
        if ([Console]::IsOutputRedirected) {
            & $Curl.Source -fsSL --retry 3 --connect-timeout 15 -o $OutFile $Uri
        } else {
            & $Curl.Source -fL --progress-bar --retry 3 --connect-timeout 15 -o $OutFile $Uri
        }
        if ($LASTEXITCODE -ne 0) { throw "Download failed for $Uri (curl exit $LASTEXITCODE)." }
        return
    }
    $PrevPref = $ProgressPreference
    $ProgressPreference = if ([Console]::IsOutputRedirected) { "SilentlyContinue" } else { "Continue" }
    try {
        Invoke-WebRequest -UseBasicParsing -Uri $Uri -OutFile $OutFile
    } finally {
        $ProgressPreference = $PrevPref
    }
}

function Add-UserPathEntry {
    param([string]$TargetDir)
    $Normalized = [System.IO.Path]::GetFullPath($TargetDir).TrimEnd('\')
    $EnvKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    if (-not $EnvKey) { throw "Could not open the user environment registry key." }
    try {
        $RawPath = $EnvKey.GetValue("Path", $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $Kind = if ($null -ne $RawPath) { $EnvKey.GetValueKind("Path") } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $Entries = @()
        if (-not [string]::IsNullOrWhiteSpace([string]$RawPath)) {
            $Entries = @([string]$RawPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
        }
        $Present = $false
        foreach ($Entry in $Entries) {
            $Expanded = [Environment]::ExpandEnvironmentVariables($Entry.Trim().Trim('"')).TrimEnd('\')
            if ($Expanded -ieq $Normalized) {
                $Present = $true
                break
            }
        }
        if (-not $Present) {
            $NewUserPath = if ($Entries.Count -gt 0) { ($Entries + $Normalized) -join ';' } else { $Normalized }
            $EnvKey.SetValue("Path", $NewUserPath, $Kind)
            Write-PhaseDone "PATH" "added $Normalized to user PATH"
            try {
                if (-not ("Neon.NeonEnvBroadcast" -as [type])) {
                    $Sig = '[DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);'
                    $null = Add-Type -MemberDefinition $Sig -Name "NeonEnvBroadcast" -Namespace "Neon" -PassThru
                }
                $Result = [UIntPtr]::Zero
                $null = [Neon.NeonEnvBroadcast]::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, "Environment", 0x0002, 1000, [ref]$Result)
            } catch {
                Write-Verbose "Environment broadcast failed: $_"
            }
        }
    } finally {
        $EnvKey.Dispose()
    }
    $SessionEntries = @($env:Path -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $InSession = $false
    foreach ($Entry in $SessionEntries) {
        $Expanded = [Environment]::ExpandEnvironmentVariables($Entry.Trim().Trim('"')).TrimEnd('\')
        if ($Expanded -ieq $Normalized) {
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
function Resolve-BetaTag {
    param([string]$RepoName)
    $Headers = @{ "Accept" = "application/vnd.github+json"; "User-Agent" = "neon-installer" }
    $Fallback = $null
    foreach ($Page in 1..3) {
        $Releases = Invoke-RestMethod -Uri "https://api.github.com/repos/$RepoName/releases?per_page=100&page=$Page" -Headers $Headers
        if (@($Releases).Count -eq 0) { break }
        $Pre = @($Releases | Where-Object { (-not $_.draft) -and $_.prerelease -and ($_.tag_name -match '^[A-Za-z0-9._-]{1,64}$') })
        $Beta = $Pre | Where-Object { $_.tag_name -like '*-beta.*' } | Select-Object -First 1
        if ($Beta) { return $Beta.tag_name }
        $First = $Pre | Select-Object -First 1
        if ($First -and -not $Fallback) { $Fallback = $First.tag_name }
    }
    if ($Fallback) { return $Fallback }
    throw "No published beta prerelease found for $RepoName."
}


if ($env:NEON_CHANNEL -and $env:NEON_CHANNEL -notin @("stable", "beta") -and -not $PSBoundParameters.ContainsKey("Channel")) {
    throw "Invalid NEON_CHANNEL '$env:NEON_CHANNEL' (expected stable or beta)."
}
if ([string]::IsNullOrWhiteSpace($Dir) -or -not [System.IO.Path]::IsPathRooted($Dir)) {
    throw "Install directory must be an absolute path (got '$Dir'); set NEON_DIR or pass -Dir."
}

Write-Host ""
Write-Header "Neon ($Channel)" "$Target $([char]0x00B7) $Dir"

$InstallMutex = New-Object System.Threading.Mutex($false, "Local\NeonInstall")
$MutexHeld = $false
try {
    $MutexHeld = $InstallMutex.WaitOne(0)
} catch [System.Threading.AbandonedMutexException] {
    $MutexHeld = $true
}
if (-not $MutexHeld) {
    throw "Another neon install appears to be running; wait for it to finish and retry."
}

$ChannelExplicit = $PSBoundParameters.ContainsKey("Channel") -or (-not [string]::IsNullOrWhiteSpace($env:NEON_CHANNEL))
$ExePath = Join-Path $Dir "neon.exe"
if ((Test-Path -LiteralPath $ExePath) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\neon.toml")) -and (Test-Path -LiteralPath (Join-Path $Dir "portable_config\mpv.conf"))) {
    if (-not $NoPath) { Add-UserPathEntry -TargetDir $Dir }
    $env:NEON_NO_HEADER = "1"
    if ($ChannelExplicit) {
        & $ExePath --dir $Dir update --channel $Channel
    } else {
        & $ExePath --dir $Dir update
    }
    if ($LASTEXITCODE -ne 0) { throw "Neon update failed ($LASTEXITCODE)." }
    $InstallMutex.ReleaseMutex()
    return
}

$BaseUrl = if ($Channel -eq "beta") {
    $BetaTag = Resolve-BetaTag -RepoName $Repo
    "https://github.com/$Repo/releases/download/$BetaTag"
} else {
    "https://github.com/$Repo/releases/latest/download"
}

$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
$BundleDir = Join-Path $Tmp "bundle"
New-Item -ItemType Directory -Path $BundleDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $Tmp $Archive
    $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
    Write-StatusLive "Release" "downloading $Archive..."
    Get-ReleaseFile -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Get-ReleaseFile -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
    $SizeMiB = [Math]::Round((Get-Item $ArchivePath).Length / 1MB, 2)

    $Pattern = '^([0-9a-fA-F]{64})\s+\*?' + [regex]::Escape($Archive) + '$'
    $Entries = @(Get-Content $SumsPath | Where-Object { $_ -cmatch $Pattern })
    if ($Entries.Count -ne 1) { Clear-StatusLive; throw "Expected one checksum for $Archive." }
    $Expected = $Entries[0].Substring(0, 64)

    $Actual = (Get-FileHash -Algorithm SHA256 -Path $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected.ToLowerInvariant()) {
        Clear-StatusLive
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)."
    }

    if ((Get-Item $ArchivePath).Length -eq 0) { Clear-StatusLive; throw "Downloaded $Archive is empty; refusing to install." }
    Expand-Archive -Path $ArchivePath -DestinationPath $BundleDir -Force
    foreach ($Required in @("neon.exe", "neon.dll", "ui\neon_ui\main.lua")) {
        $RequiredPath = Join-Path $BundleDir $Required
        if (-not (Test-Path -LiteralPath $RequiredPath) -or (Get-Item -LiteralPath $RequiredPath).Length -eq 0) {
            Clear-StatusLive
            throw "Incomplete release archive: missing or empty $Required; refusing to install."
        }
    }
    New-Item -ItemType Directory -Path $Dir -Force | Out-Null
    Copy-Item -Path (Join-Path $BundleDir "neon.exe") -Destination $ExePath -Force
    Write-PhaseDone "Release" "$Archive ($SizeMiB MiB, sha256 $($Actual.Substring(0, 12)))"
    if (-not $NoPath) { Add-UserPathEntry -TargetDir $Dir }

    $env:NEON_NO_HEADER = "1"
    & $ExePath --dir $Dir install --channel $Channel --bundle-dir $BundleDir
    if ($LASTEXITCODE -ne 0) { throw "Neon install failed ($LASTEXITCODE)." }
} finally {
    Remove-Item -Path $Tmp -Recurse -Force -ErrorAction SilentlyContinue
}
$InstallMutex.ReleaseMutex()
