# Builds two standalone .NET Framework EXEs for acceptance only.
# No QingDock product sources, restore, downloads, or package installation.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $Destination
)

$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT' -or $Destination -notmatch '^[A-Za-z]:[\\/]') {
    throw 'Use a new absolute Windows path on a local drive.'
}
$destinationPath = [System.IO.Path]::GetFullPath($Destination)
$parentPath = Split-Path -Parent $destinationPath
if (-not $parentPath -or -not (Test-Path -LiteralPath $parentPath -PathType Container) -or
    (Test-Path -LiteralPath $destinationPath)) {
    throw 'The fixture destination must not exist, and its parent must exist.'
}
$drive = [System.IO.DriveInfo]::new([System.IO.Path]::GetPathRoot($destinationPath))
if ($drive.DriveType -ne [System.IO.DriveType]::Fixed) {
    throw 'The fixture destination must be on a fixed local drive.'
}
$ancestor = Get-Item -LiteralPath $parentPath
while ($null -ne $ancestor) {
    if (($ancestor.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw 'The fixture destination cannot be under a reparse point.'
    }
    $ancestor = $ancestor.Parent
}

$frameworks = @(
    (Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'),
    (Join-Path $env:WINDIR 'Microsoft.NET\Framework\v4.0.30319')
)
$compiler = $null
$framework = $null
foreach ($candidate in $frameworks) {
    $candidateCompiler = Join-Path $candidate 'csc.exe'
    if ((Test-Path -LiteralPath $candidateCompiler -PathType Leaf) -and
        (Test-Path -LiteralPath (Join-Path $candidate 'System.Windows.Forms.dll') -PathType Leaf) -and
        (Test-Path -LiteralPath (Join-Path $candidate 'System.Drawing.dll') -PathType Leaf) -and
        (Test-Path -LiteralPath (Join-Path $candidate 'System.Web.Extensions.dll') -PathType Leaf)) {
        $compiler = $candidateCompiler
        $framework = $candidate
        break
    }
}
if ($null -eq $compiler) {
    throw 'The installed .NET Framework C# compiler and reference assemblies are required.'
}
$source = Join-Path $PSScriptRoot 'Fixture.cs'
$manifest = Join-Path $PSScriptRoot 'plugin.json'
[System.IO.Directory]::CreateDirectory($destinationPath) | Out-Null
$window = Join-Path $destinationPath 'fixture-window.exe'
$process = Join-Path $destinationPath 'fixture-process.exe'
$forms = Join-Path $framework 'System.Windows.Forms.dll'
$drawing = Join-Path $framework 'System.Drawing.dll'
$web = Join-Path $framework 'System.Web.Extensions.dll'

& $compiler '/nologo' '/optimize+' '/target:winexe' '/define:FIXTURE_WINDOW' "/out:$window" "/reference:$forms" "/reference:$drawing" $source
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $window -PathType Leaf)) {
    throw 'The external Window fixture did not compile.'
}
& $compiler '/nologo' '/optimize+' '/target:exe' "/out:$process" "/reference:$web" $source
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $process -PathType Leaf)) {
    throw 'The external Process fixture did not compile.'
}
Copy-Item -LiteralPath $manifest -Destination (Join-Path $destinationPath 'plugin.json')
