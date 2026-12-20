$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT' -or -not $env:LOCALAPPDATA) {
    throw 'LOCALAPPDATA is required to create a normal local package folder.'
}

$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$target = Join-Path $PSScriptRoot 'target'
$version = rustc -vV
if ($LASTEXITCODE -ne 0) {
    throw 'Failed to query the native Rust target.'
}
$hostLine = @($version | Where-Object { $_ -like 'host: *' })
if ($hostLine.Count -ne 1 -or $hostLine[0] -notmatch '^host: ([a-z0-9_]+-pc-windows-(?:msvc|gnu|gnullvm))$') {
    throw 'Run this script with a native Windows Rust toolchain.'
}
$windowsTarget = $Matches[1]
cargo build --release --locked --manifest-path $manifest --target-dir $target --target $windowsTarget
if ($LASTEXITCODE -ne 0) {
    throw 'json-format build failed.'
}
$exe = Join-Path $target ($windowsTarget + '/release/json-format.exe')
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    throw 'A Windows json-format.exe was not produced. Run this script with a native Windows Rust toolchain.'
}

$package = Join-Path $env:LOCALAPPDATA ('qingdock-json-format-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $package | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'plugin.json'), $exe -Destination $package
$package
