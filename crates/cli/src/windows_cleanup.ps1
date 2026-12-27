$ErrorActionPreference = 'Stop'
$parentId = [int]$env:NEON_CLEANUP_PID
$parent = Get-Process -Id $parentId -ErrorAction SilentlyContinue
if ($parent -and -not $parent.WaitForExit(30000)) { exit 1 }

$root = Get-Item -LiteralPath $env:NEON_CLEANUP_ROOT -Force
if (-not $root.PSIsContainer -or ($root.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
$managerPath = Join-Path $root.FullName 'neon.exe'
$receiptPath = Join-Path $root.FullName 'portable_config/installed-versions.json'
if (Test-Path -LiteralPath $receiptPath) { exit 1 }
$manager = Get-Item -LiteralPath $managerPath -Force
if ($manager.PSIsContainer -or ($manager.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
if ((Get-FileHash -LiteralPath $managerPath -Algorithm SHA256).Hash -ine $env:NEON_CLEANUP_DIGEST) { exit 1 }
Remove-Item -LiteralPath $managerPath -Force
if (-not [IO.Directory]::EnumerateFileSystemEntries($root.FullName).GetEnumerator().MoveNext()) {
    [IO.Directory]::Delete($root.FullName, $false)
}
