$ErrorActionPreference = 'Stop'
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot 'install.ps1'), [ref]$tokens, [ref]$errors
)
if ($errors.Count) { throw $errors[0] }
foreach ($name in 'Get-ReleaseVersionKey', 'Resolve-BetaTag', 'Resolve-StableTag', 'Test-InstalledManager', 'Test-ReleaseArchive', 'Format-LaunchCommand') {
    $function = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $false)
    if (-not $function) { throw "Missing $name" }
    . ([scriptblock]::Create($function.Extent.Text))
}
foreach ($Path in @("C:\Neon Player\neon.exe", "C:\O'Connor\Neon\neon.exe",
                    ("C:\O" + [char]0x2019 + "Connor\Neon\neon.exe"))) {
    $Launch = Format-LaunchCommand -Path $Path
    $LaunchAst = [System.Management.Automation.Language.Parser]::ParseInput($Launch, [ref]$tokens, [ref]$errors)
    if ($errors.Count) { throw $errors[0] }
    $Command = $LaunchAst.Find({param($node) $node -is [System.Management.Automation.Language.CommandAst]}, $false)
    if (-not $Command -or $Command.InvocationOperator -ne 'Ampersand' -or
        $Command.CommandElements.Count -ne 2 -or $Command.CommandElements[0].Value -cne $Path -or
        $Command.CommandElements[1].Value -cne 'open') {
        throw "Launch command did not preserve the exact manager path: $Launch"
    }
}
function Invoke-RestMethod {
    param($TimeoutSec, $Uri, $Headers)
    if ($Uri -match '/releases/latest$') {
        if ($null -eq $script:stable) { throw 'Fixture: missing release' }
        return $script:stable
    }
    if ($Uri -notmatch 'page=1$') { throw 'Unexpected additional request' }
    return $script:fixtures
}
$script:fixtures = @(
    @{ tag_name = 'v1.0.0-alpha.1'; draft = $false; prerelease = $true }
    @{ tag_name = 'v2.0.0-rc.9'; draft = $false; prerelease = $true }
    @{ tag_name = 'v9.0.0-beta.1'; draft = $true; prerelease = $true }
    @{ tag_name = 'v9.0.0-beta.1-dev'; draft = $false; prerelease = $true }
)
try {
    Resolve-BetaTag 'fixture'
    throw 'Wrong channel'
} catch {
    if ($_.Exception.Message -notlike 'No published beta*') { throw }
}
$script:fixtures += @(
    @{ tag_name = 'v0.1.0-beta.10'; draft = $false; prerelease = $true }
    @{ tag_name = 'v0.1.0-beta.9'; draft = $false; prerelease = $true }
)
if ((Resolve-BetaTag 'fixture') -ne 'v0.1.0-beta.10') { throw 'Wrong beta version' }

$script:stable = @{ tag_name = 'v0.2.0'; draft = $false; prerelease = $false }
if ((Resolve-StableTag 'fixture') -cne 'v0.2.0') { throw 'Wrong stable version' }
foreach ($Bad in @(
    @{ tag_name = 'v0.2.0-beta.1'; draft = $false; prerelease = $true },
    @{ tag_name = 'v0.2.0'; draft = $true; prerelease = $false },
    @{ tag_name = '../escape'; draft = $false; prerelease = $false },
    @{ tag_name = 'v0.2.0'; draft = 'false'; prerelease = $false },
    $null
)) {
    $script:stable = $Bad
    $Rejected = $false
    try { Resolve-StableTag 'fixture' } catch { $Rejected = $true }
    if (-not $Rejected) { throw 'Invalid stable response accepted' }
}

$Temp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-installer-test-[literal]-" + [Guid]::NewGuid())
[IO.Directory]::CreateDirectory($Temp) | Out-Null
try {
    $InstallRoot = Join-Path $Temp 'install'
    $Config = Join-Path $InstallRoot 'portable_config'
    [IO.Directory]::CreateDirectory($Config) | Out-Null
    $Manager = Join-Path $InstallRoot 'neon.exe'
    $Receipt = Join-Path $Config 'installed-versions.json'
    Set-Content -LiteralPath $Manager 'fixture manager'
    if (Test-InstalledManager $InstallRoot) { throw 'Manager without receipt accepted' }
    $Hash = (Get-FileHash -LiteralPath $Manager -Algorithm SHA256).Hash
    @{ files = @{ neon = @('legacy-version', $Hash) } } | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $Receipt
    if (-not (Test-InstalledManager $InstallRoot)) { throw 'Verified legacy receipt rejected' }
    Set-Content -LiteralPath $Manager 'unrelated manager'
    if (Test-InstalledManager $InstallRoot) { throw 'Tampered manager accepted' }
    Set-Content -LiteralPath $Receipt '{invalid'
    if (Test-InstalledManager $InstallRoot) { throw 'Corrupt receipt accepted' }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $Required = @("neon.exe", "neon.dll", "manifest.json", "ui/neon_ui/main.lua", "ui/neon_ui/pages.lua", "ui/neon_ui/renderer.lua", "ui/neon_ui/widgets.lua", "ui/neon_ui/neon_i18n.lua")
    foreach ($Case in 'valid', 'missing', 'traversal', 'duplicate', 'symlink', 'empty') {
        $Archive = Join-Path $Temp "$Case.zip"
        $Zip = [System.IO.Compression.ZipFile]::Open($Archive, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($Name in $Required) {
                if ($Case -eq 'missing' -and $Name -eq 'manifest.json') { continue }
                $Entry = $Zip.CreateEntry($Name)
                if ($Case -eq 'symlink' -and $Name -eq 'manifest.json') { $Entry.ExternalAttributes = -1610612736 }
                if ($Case -eq 'empty' -and $Name -eq 'manifest.json') { continue }
                $Writer = [System.IO.StreamWriter]::new($Entry.Open())
                try { $Writer.Write("fixture") } finally { $Writer.Dispose() }
            }
            if ($Case -in @('traversal', 'duplicate')) {
                $Name = if ($Case -eq 'traversal') { '../escape' } else { 'neon.exe' }
                $Writer = [System.IO.StreamWriter]::new($Zip.CreateEntry($Name).Open())
                try { $Writer.Write("fixture") } finally { $Writer.Dispose() }
            }
        } finally { $Zip.Dispose() }
        $Rejected = $false
        try { Test-ReleaseArchive -Path $Archive } catch { $Rejected = $true }
        if ($Rejected -ne ($Case -ne 'valid')) { throw "Archive validation failed for $Case" }
        if ($Case -eq 'valid') {
            $BundleDir = Join-Path $Temp 'bundle'
            Expand-Archive -LiteralPath $Archive -DestinationPath $BundleDir -Force
            $StagedExe = Join-Path $Temp 'staged.exe'
            Copy-Item -LiteralPath (Join-Path $BundleDir 'neon.exe') -Destination $StagedExe
            if ((Get-Content -LiteralPath $StagedExe) -ne 'fixture') { throw 'Literal archive extraction failed' }
        }
    }

    $Cleanup = Get-Content -LiteralPath (Join-Path $PSScriptRoot '../crates/cli/src/windows_cleanup.ps1') -Raw
    $CleanupRoot = Join-Path $Temp "cleanup[%PATH%]&'literal"
    [IO.Directory]::CreateDirectory($CleanupRoot) | Out-Null
    $CleanupManager = Join-Path $CleanupRoot 'neon.exe'
    $CleanupLock = Join-Path $CleanupRoot '.neon-manager'
    $UserFile = Join-Path $CleanupRoot 'personal.txt'
    Set-Content -LiteralPath $CleanupManager 'owned'
    Set-Content -LiteralPath $UserFile 'personal'
    $env:NEON_CLEANUP_ROOT = $CleanupRoot
    $env:NEON_CLEANUP_DIGEST = (Get-FileHash -LiteralPath $CleanupManager).Hash
    $env:NEON_CLEANUP_TOKEN = 'cleanup:123-456'
    [IO.File]::WriteAllText($CleanupLock, $env:NEON_CLEANUP_TOKEN, [Text.UTF8Encoding]::new($false))
    $PowerShell = (Get-Process -Id $PID).Path
    $Finished = Start-Process -FilePath $PowerShell -ArgumentList '-NoProfile', '-NonInteractive', '-Command', 'exit' -PassThru -Wait
    $env:NEON_CLEANUP_PID = [string]$Finished.Id
    Set-Content -LiteralPath $CleanupManager 'replaced'
    & $PowerShell -NoProfile -NonInteractive -Command $Cleanup
    if ($LASTEXITCODE -eq 0 -or -not (Test-Path -LiteralPath $CleanupManager)) { throw 'Unverified manager removed' }
    Set-Content -LiteralPath $CleanupManager 'owned'
    [IO.File]::WriteAllText($CleanupLock, 'cleanup:124-456', [Text.UTF8Encoding]::new($false))
    & $PowerShell -NoProfile -NonInteractive -Command $Cleanup
    if ($LASTEXITCODE -eq 0 -or -not (Test-Path -LiteralPath $CleanupManager)) { throw 'Stale cleanup generation removed manager' }
    [IO.File]::WriteAllText($CleanupLock, $env:NEON_CLEANUP_TOKEN, [Text.UTF8Encoding]::new($false))
    & $PowerShell -NoProfile -NonInteractive -Command $Cleanup
    if ($LASTEXITCODE -ne 0 -or (Test-Path -LiteralPath $CleanupManager) -or -not (Test-Path -LiteralPath $UserFile)) { throw 'Literal manager cleanup failed' }
    if (-not (Test-Path -LiteralPath $CleanupLock) -or (Get-Item -LiteralPath $CleanupLock -Force).Length -ne 0) { throw 'Cleanup must retain the same coordination file and consume its token' }
} finally {
    Remove-Item Env:NEON_CLEANUP_ROOT, Env:NEON_CLEANUP_PID, Env:NEON_CLEANUP_DIGEST, Env:NEON_CLEANUP_TOKEN -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $Temp -Force -Recurse
}
Write-Output "PowerShell installer checks passed"
