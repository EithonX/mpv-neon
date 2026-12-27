$ErrorActionPreference = 'Stop'
$parentId = [int]$env:NEON_CLEANUP_PID
$parent = Get-Process -Id $parentId -ErrorAction SilentlyContinue
if ($parent -and -not $parent.WaitForExit(30000)) { exit 1 }

$root = Get-Item -LiteralPath $env:NEON_CLEANUP_ROOT -Force
if (-not $root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
$lockPath = Join-Path $root.FullName '.neon-manager'
$lockEntry = Get-Item -LiteralPath $lockPath -Force
if ($lockEntry.PSIsContainer -or ($lockEntry.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
$lock = [IO.File]::Open($lockPath, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::ReadWrite)
try {
    $lock.Lock(0, [long]::MaxValue)
    if ($lock.Length -le 0 -or $lock.Length -gt 128) { exit 1 }
    $token = [byte[]]::new([int]$lock.Length)
    $read = $lock.Read($token, 0, $token.Length)
    if ($read -ne $token.Length -or [Text.Encoding]::UTF8.GetString($token) -cne $env:NEON_CLEANUP_TOKEN) { exit 1 }
    $config = Join-Path $root.FullName 'portable_config'
    if (Test-Path -LiteralPath $config) {
        $configEntry = Get-Item -LiteralPath $config -Force
        if (-not $configEntry.PSIsContainer -or ($configEntry.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
    }
    foreach ($marker in @('portable_config/installed-versions.json', 'portable_config/.neon-ownership.json', '.neon-tx.json')) {
        if (Test-Path -LiteralPath (Join-Path $root.FullName $marker)) { exit 1 }
    }
    $managerPath = Join-Path $root.FullName 'neon.exe'
    $manager = Get-Item -LiteralPath $managerPath -Force
    if ($manager.PSIsContainer -or ($manager.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
    $sha256 = [Security.Cryptography.SHA256]::Create()
    try {
        $managerStream = [IO.File]::OpenRead($managerPath)
        try {
            $digest = [BitConverter]::ToString($sha256.ComputeHash($managerStream)).Replace('-', '')
        } finally {
            $managerStream.Dispose()
        }
    } finally {
        $sha256.Dispose()
    }
    if ($digest -ine $env:NEON_CLEANUP_DIGEST) { exit 1 }
    $lock.SetLength(0)
    $lock.Flush($true)
    Remove-Item -LiteralPath $managerPath -Force
} finally {
    $lock.Dispose()
}
