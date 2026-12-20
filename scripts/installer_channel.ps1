$ErrorActionPreference = 'Stop'
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot 'install.ps1'), [ref]$tokens, [ref]$errors
)
if ($errors.Count) { throw $errors[0] }
foreach ($name in 'Get-ReleaseVersionKey', 'Resolve-BetaTag') {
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
