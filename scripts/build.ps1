# Builds an implementation into bin/<impl>/locus.exe and runs its own checks.
#   .\scripts\build.ps1            # Go (default)
#   .\scripts\build.ps1 -Impl rust
param([ValidateSet('go', 'rust')][string]$Impl = 'go')

$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$out = Join-Path $root "bin\$Impl"
New-Item -ItemType Directory -Force $out | Out-Null

Push-Location (Join-Path $root "impl\$Impl")
try {
    switch ($Impl) {
        'go' {
            go build -o (Join-Path $out 'locus.exe') ./cmd/locus
            if (-not $?) { exit 1 }
            go vet ./...
            if (-not $?) { exit 1 }
            $unformatted = gofmt -l .
            if ($unformatted) { Write-Error "gofmt needed: $unformatted"; exit 1 }
            go test ./...
            if (-not $?) { exit 1 }
            # Again with every typed instruction checking its operands (verify.go).
            go test -tags locusverify ./...
            if (-not $?) { exit 1 }
        }
        'rust' {
            # Everything uses the release profile, so build, clippy and the tests share one set of
            # dependencies' artifacts and the tests run the VM at full speed.
            cargo fmt --check
            if (-not $?) { Write-Error "cargo fmt needed"; exit 1 }
            cargo build --release
            if (-not $?) { exit 1 }
            Copy-Item 'target\release\locus.exe' (Join-Path $out 'locus.exe') -Force
            cargo clippy --release -q -- -D warnings
            if (-not $?) { exit 1 }
            # Without the native tier, whose Cranelift would compile again for the test harness's unwinding;
            # conformance.ps1 with LOCUS_NATIVE=all tests it.
            cargo test --release -q --no-default-features
            if (-not $?) { exit 1 }
        }
    }
}
finally {
    Pop-Location
}
Write-Host "built $(Join-Path $out 'locus.exe')"
