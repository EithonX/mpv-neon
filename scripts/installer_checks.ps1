$ErrorActionPreference = 'Stop'
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot 'install.ps1'), [ref]$tokens, [ref]$errors
)
if ($errors.Count) { throw $errors[0] }
foreach ($name in 'Get-ReleaseVersionKey', 'Resolve-BetaTag', 'Test-ReleaseArchive') {
    $function = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $false)
    if (-not $function) { throw "Missing $name" }
    . ([scriptblock]::Create($function.Extent.Text))
}
function Invoke-RestMethod {
    param($TimeoutSec, $Uri, $Headers)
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

$Temp = Join-Path ([System.IO.Path]::GetTempPath()) ("neon-installer-test-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $Temp | Out-Null
try {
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
    }
} finally { Remove-Item -LiteralPath $Temp -Force -Recurse }
Write-Output "PowerShell installer checks passed"
