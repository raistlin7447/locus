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
            cargo build --release
            if (-not $?) { exit 1 }
            Copy-Item 'target\release\locus.exe' (Join-Path $out 'locus.exe') -Force
            cargo test
            if (-not $?) { exit 1 }
        }
    }
}
finally {
    Pop-Location
}
Write-Host "built $(Join-Path $out 'locus.exe')"
