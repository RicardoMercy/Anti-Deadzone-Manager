$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
& (Join-Path $root 'native\build.bat')
if ($LASTEXITCODE -ne 0) { throw 'Native build failed' }

# Avoid recording local profile and checkout names in compiled Rust paths.
$priorFlags = $env:CARGO_ENCODED_RUSTFLAGS
$flags = @()
if ($priorFlags) {
    $flags += $priorFlags
} elseif ($env:RUSTFLAGS) {
    $flags += $env:RUSTFLAGS -split ' ' | Where-Object { $_ }
} else {
    $flags += @('-C', 'target-feature=+crt-static')
}
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } elseif ($env:USERPROFILE) { Join-Path $env:USERPROFILE '.cargo' } else { '' }
if ($env:USERPROFILE) { $flags += "--remap-path-prefix=$env:USERPROFILE=/user" }
if ($cargoHome) { $flags += "--remap-path-prefix=$cargoHome=/cargo" }
$flags += "--remap-path-prefix=$root=/src"
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
    foreach ($project in @('manager', 'installer')) {
        Push-Location (Join-Path $root $project)
        try {
            cargo build --release --locked
            if ($LASTEXITCODE -ne 0) { throw "Build failed for $project" }
        } finally {
            Pop-Location
        }
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $priorFlags
}
