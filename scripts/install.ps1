param(
    [ValidateSet("stable", "beta")]
    [string]$Channel = $(if ($env:NEON_CHANNEL -in @("stable", "beta")) { $env:NEON_CHANNEL } else { "stable" }),
    [string]$Dir = $(if ($env:NEON_DIR) { $env:NEON_DIR } else { "$env:LOCALAPPDATA\Neon" }),
    [switch]$NoPath
)

$ErrorActionPreference = "Stop"
$InteractiveTerminal = -not [Console]::IsOutputRedirected -and -not [Console]::IsErrorRedirected -and $Host.UI.SupportsVirtualTerminal -and -not (Test-Path Env:NO_COLOR) -and $env:CLICOLOR -ne "0"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

function Format-LaunchCommand {
    param([string]$Path)
    $Quoted = $Path -replace '[\u0027\u2018\u2019]', '$0$0'
    return ("& '{0}' open" -f $Quoted)
}

function Get-ReleaseFile {
    param([string]$Uri, [string]$OutFile)
    $Curl = Get-Command "curl.exe" -ErrorAction SilentlyContinue
    if ($Curl) {
        & $Curl.Source -fsSL --retry 3 --connect-timeout 15 --max-time 120 --retry-max-time 180 -o $OutFile $Uri
        if ($LASTEXITCODE -ne 0) { throw "Download failed for $Uri (curl exit $LASTEXITCODE)." }
        return
    }
    $PrevPref = $ProgressPreference
    $ProgressPreference = "SilentlyContinue"
    try {
        Invoke-WebRequest -UseBasicParsing -TimeoutSec 120 -Uri $Uri -OutFile $OutFile
    } finally {
        $ProgressPreference = $PrevPref
    }
}

function Test-ReleaseArchive {
    param([string]$Path)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $Required = @("neon.exe", "neon.dll", "manifest.json", "ui/neon_ui/main.lua", "ui/neon_ui/pages.lua", "ui/neon_ui/renderer.lua", "ui/neon_ui/widgets.lua", "ui/neon_ui/neon_i18n.lua")
    $Allowed = $Required + @("LICENSE", "THIRD_PARTY_NOTICES.txt")
    $Seen = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $Zip = [System.IO.Compression.ZipFile]::OpenRead($Path)
    try {
        foreach ($Item in $Zip.Entries) {
            $Name = $Item.FullName.Replace([char]92, [char]47)
            if ($Name -cin @("ui/", "ui/neon_ui/")) {
                if ($Item.Length -ne 0) { throw "Invalid archive directory: $Name" }
                continue
            }
            if ($Name -cnotin $Allowed -or -not $Seen.Add($Name) -or $Item.Length -le 0 -or $Item.Length -gt 128MB -or
                (($Item.ExternalAttributes -shr 16) -band 0xF000) -eq 0xA000) {
                throw "Unexpected, duplicate, linked or oversized archive member: $Name"
            }
        }
        foreach ($Name in $Required) {
            if (-not $Seen.Contains($Name)) { throw "Incomplete release archive: missing $Name" }
        }
    } finally {
        $Zip.Dispose()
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
            $env:NEON_PATH_SUMMARY = "added $Normalized to user PATH"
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
$Target = "x86_64-pc-windows-msvc"
$Archive = "neon-$Target.zip"
function Get-ReleaseVersionKey {
    param([string]$Tag)
    $Core = $Tag.TrimStart("v")
    $Version = $Core
    $Beta = 0
    if ($Core -match "^(.+)-beta\.(\d+)$") {
        $Version = $Matches[1]
        $Beta = [int]$Matches[2]
    } elseif ($Core.Contains("-")) {
        $Version = $Core.Split("-")[0]
    }
    $Parts = @($Version.Split(".") | ForEach-Object { if ($_ -match "^\d+$") { [int]$_ } else { 0 } })
    while ($Parts.Count -lt 3) { $Parts += 0 }
    return ("{0:D10}.{1:D10}.{2:D10}.{3:D10}.{4}" -f $Parts[0], $Parts[1], $Parts[2], $Beta, $Tag)
}

function Resolve-BetaTag {
    param([string]$RepoName)
    $Headers = @{ "Accept" = "application/vnd.github+json"; "User-Agent" = "neon-installer" }
    $Beta = $null
    foreach ($Page in 1..3) {
        $Releases = Invoke-RestMethod -TimeoutSec 60 -Uri "https://api.github.com/repos/$RepoName/releases?per_page=100&page=$Page" -Headers $Headers
        if (@($Releases).Count -eq 0) { break }
        $Pre = @($Releases | Where-Object { ($_.draft -eq $false) -and ($_.prerelease -eq $true) -and ($_.tag_name -match '^[A-Za-z0-9._-]{1,64}$') })
        foreach ($Release in $Pre) {
            if ($Release.tag_name -cmatch '^v(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})-beta\.[1-9][0-9]{0,8}$') {
                if (-not $Beta -or (Get-ReleaseVersionKey $Release.tag_name) -gt (Get-ReleaseVersionKey $Beta)) {
                    $Beta = $Release.tag_name
                }
            }
        }
        if (@($Releases).Count -lt 100) { break }
    }
    if ($Beta) { return $Beta }
    throw "No published beta prerelease found for $RepoName."
}


function Test-InstalledManager {
    param([string]$RootDir)
    try {
        $Config = Get-Item -LiteralPath (Join-Path $RootDir "portable_config") -ErrorAction Stop
        $Manager = Get-Item -LiteralPath (Join-Path $RootDir "neon.exe") -ErrorAction Stop
        $Receipt = Get-Item -LiteralPath (Join-Path $Config.FullName "installed-versions.json") -ErrorAction Stop
        if (-not $Config.PSIsContainer -or $Manager.PSIsContainer -or $Receipt.PSIsContainer -or
            $Config.Attributes.HasFlag([System.IO.FileAttributes]::ReparsePoint) -or
            $Manager.Attributes.HasFlag([System.IO.FileAttributes]::ReparsePoint) -or
            $Receipt.Attributes.HasFlag([System.IO.FileAttributes]::ReparsePoint) -or $Receipt.Length -gt 1MB) {
            return $false
        }
        $Data = Get-Content -LiteralPath $Receipt.FullName -Raw | ConvertFrom-Json -ErrorAction Stop
        if ($Data.files.neon -isnot [array] -or $Data.files.neon.Count -ne 2 -or
            $Data.files.neon[1] -isnot [string] -or $Data.files.neon[1] -cnotmatch '^[0-9a-fA-F]{64}$') {
            return $false
        }
        return (Get-FileHash -LiteralPath $Manager.FullName -Algorithm SHA256).Hash -ieq $Data.files.neon[1]
    } catch {
        return $false
    }
}

function Resolve-StableTag {
    param([string]$RepoName)
    $Headers = @{ "Accept" = "application/vnd.github+json"; "User-Agent" = "neon-installer" }
    try {
        $Release = Invoke-RestMethod -TimeoutSec 60 -Uri "https://api.github.com/repos/$RepoName/releases/latest" -Headers $Headers
    } catch {
        throw "Stable release lookup failed: $($_.Exception.Message). If only betas are published, set NEON_CHANNEL=beta."
    }
    if ($Release.draft -isnot [bool] -or $Release.draft -or $Release.prerelease -isnot [bool] -or $Release.prerelease -or
        $Release.tag_name -isnot [string] -or $Release.tag_name -cnotmatch '^v(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$') {
        throw "No valid published stable release; select beta if desired."
    }
    return $Release.tag_name
}

if ($env:NEON_CHANNEL -and $env:NEON_CHANNEL -notin @("stable", "beta") -and -not $PSBoundParameters.ContainsKey("Channel")) {
    throw "Invalid NEON_CHANNEL '$env:NEON_CHANNEL' (expected stable or beta)."
}
if ([string]::IsNullOrWhiteSpace($Dir) -or -not [System.IO.Path]::IsPathRooted($Dir) -or [System.IO.Path]::GetPathRoot($Dir).Length -lt 3) {
    throw "Install directory must be an absolute path (got '$Dir'); set NEON_DIR or pass -Dir."
}
$Dir = $Dir.TrimEnd('\')
if ($Dir -match '^[A-Za-z]:$') { $Dir = "$Dir\" }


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

$Tmp = $null
$StagedExe = $null
$Downloading = $false
Remove-Item Env:NEON_PATH_SUMMARY -ErrorAction SilentlyContinue
try {
    $ChannelExplicit = $PSBoundParameters.ContainsKey("Channel") -or (-not [string]::IsNullOrWhiteSpace($env:NEON_CHANNEL))
    $ExePath = Join-Path $Dir "neon.exe"
    $HasExistingInstall = (
        (Test-Path -LiteralPath (Join-Path $Dir "portable_config\.neon-ownership.json")) -or
        (Test-Path -LiteralPath (Join-Path $Dir "portable_config\installed-versions.json")) -or
        ((Test-Path -LiteralPath (Join-Path $Dir "portable_config\neon.toml") -PathType Leaf) -and
         (Test-Path -LiteralPath (Join-Path $Dir "portable_config\mpv.conf") -PathType Leaf))
    )
    if ($HasExistingInstall) {
        if (-not (Test-InstalledManager $Dir)) {
            throw "Existing manager does not match the installed receipt; run the manager from a verified release bundle with --dir <installation> repair, or choose a new directory if the receipt is missing."
        }
        if ($ChannelExplicit) {
            & $ExePath --dir $Dir update --channel $Channel
        } else {
            & $ExePath --dir $Dir update
        }
        if ($LASTEXITCODE -eq 130) { return }
        if ($LASTEXITCODE -ne 0) { throw "Neon update failed ($LASTEXITCODE)." }
        if (-not $NoPath) {
            Add-UserPathEntry -TargetDir $Dir
            if ($env:NEON_PATH_SUMMARY) { Write-Host "PATH  $env:NEON_PATH_SUMMARY" }
        }
        return
    }

    if (Get-Item -LiteralPath $ExePath -Force -ErrorAction SilentlyContinue) {
        throw "Existing unrelated manager in $Dir; choose another install directory."
    }
    $ReleaseTag = if ($Channel -eq "beta") {
        Resolve-BetaTag -RepoName $Repo
    } else {
        Resolve-StableTag -RepoName $Repo
    }
    $BaseUrl = "https://github.com/$Repo/releases/download/$ReleaseTag"

    $Tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-boot-" + [System.Guid]::NewGuid().ToString("N"))
    $BundleDir = Join-Path $Tmp "bundle"
    [System.IO.Directory]::CreateDirectory($BundleDir) | Out-Null

    $ArchivePath = Join-Path $Tmp $Archive
    $SumsPath = Join-Path $Tmp "SHA256SUMS.txt"
    if ($InteractiveTerminal) { Write-Host "Preparing Neon..." -NoNewline; $Downloading = $true }
    Get-ReleaseFile -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Get-ReleaseFile -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath
    $SizeMiB = [Math]::Round((Get-Item -LiteralPath $ArchivePath).Length / 1MB, 2)

    $Pattern = '^([0-9a-fA-F]{64})\s+\*?' + [regex]::Escape($Archive) + '$'
    $Entries = @(Get-Content -LiteralPath $SumsPath | Where-Object { $_ -cmatch $Pattern })
    if ($Entries.Count -ne 1) { throw "Expected one checksum for $Archive." }
    $Expected = $Entries[0].Substring(0, 64)

    $Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected.ToLowerInvariant()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)."
    }

    if ((Get-Item -LiteralPath $ArchivePath).Length -eq 0) { throw "Downloaded $Archive is empty; refusing to install." }
    Test-ReleaseArchive -Path $ArchivePath
    Expand-Archive -LiteralPath $ArchivePath -DestinationPath $BundleDir -Force
    foreach ($Required in @("neon.exe", "neon.dll", "manifest.json", "ui\neon_ui\main.lua", "ui\neon_ui\pages.lua", "ui\neon_ui\renderer.lua", "ui\neon_ui\widgets.lua", "ui\neon_ui\neon_i18n.lua")) {
        $RequiredPath = Join-Path $BundleDir $Required
        if (-not (Test-Path -LiteralPath $RequiredPath) -or (Get-Item -LiteralPath $RequiredPath).Length -eq 0) {
            throw "Incomplete release archive: missing or empty $Required; refusing to install."
        }
    }
    if (Test-Path -LiteralPath $ExePath) {
        $Existing = [System.IO.File]::Open($ExePath, "Open", "Write", "None")
        $Existing.Dispose()
    }
    $StagedExe = Join-Path $Tmp (".neon-install-" + [System.Guid]::NewGuid().ToString("N") + ".exe")
    Copy-Item -LiteralPath (Join-Path $BundleDir "neon.exe") -Destination $StagedExe
    $PreviousSummary = $env:NEON_RELEASE_SUMMARY
    $env:NEON_RELEASE_SUMMARY = "$Archive ($SizeMiB MiB, sha256 $($Actual.Substring(0, 12)))"
    if ($InteractiveTerminal) { Write-Host ("`r" + [char]27 + "[2K") -NoNewline; $Downloading = $false }
    $PreviousDigest = $env:NEON_BUNDLE_SHA256
    $PreviousTag = $env:NEON_BUNDLE_TAG
    $PreviousHandoff = $env:NEON_BOOTSTRAP_HANDOFF
    try {
        $env:NEON_BOOTSTRAP_HANDOFF = "1"
        $env:NEON_BUNDLE_SHA256 = $Actual
        $env:NEON_BUNDLE_TAG = $ReleaseTag
        $InstallArgs = @("--dir", $Dir, "install", "--bundle-dir", $BundleDir)
        if ($ChannelExplicit) {
            $InstallArgs += @("--channel", $Channel)
        }
        & $StagedExe @InstallArgs
    } finally {
        $env:NEON_BUNDLE_SHA256 = $PreviousDigest
        $env:NEON_BUNDLE_TAG = $PreviousTag
        $env:NEON_BOOTSTRAP_HANDOFF = $PreviousHandoff
        $env:NEON_RELEASE_SUMMARY = $PreviousSummary
    }
    if ($LASTEXITCODE -eq 130) { return }
    if ($LASTEXITCODE -ne 0) { throw "Neon setup stopped ($LASTEXITCODE). Review the output above before retrying; PATH was not changed." }
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf) -or
        (Get-Item -LiteralPath $ExePath).Attributes.HasFlag([System.IO.FileAttributes]::ReparsePoint) -or
        (Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash -ne (Get-FileHash -LiteralPath $StagedExe -Algorithm SHA256).Hash) {
        throw "Setup returned without installing the expected manager. PATH was not changed."
    }
    if (-not $NoPath) {
        Add-UserPathEntry -TargetDir $Dir
        if ($env:NEON_PATH_SUMMARY) { Write-Host "PATH  $env:NEON_PATH_SUMMARY" }
    }
    Write-Host "Neon installed. Launch with:"
    Write-Host ("  " + (Format-LaunchCommand -Path $ExePath))
} finally {
    if ($Downloading) { Write-Host ("`r" + [char]27 + "[2K") -NoNewline }
    if ($StagedExe) { Remove-Item -LiteralPath $StagedExe -Force -ErrorAction SilentlyContinue }
    if ($Tmp) { Remove-Item -LiteralPath $Tmp -Recurse -Force -ErrorAction SilentlyContinue }
    $InstallMutex.ReleaseMutex()
    $InstallMutex.Dispose()
}
