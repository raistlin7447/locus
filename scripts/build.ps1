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
            # Its line tables, for scripts\profile.ps1: the profiler looks beside the exe first, and the
            # path inside the exe names target\, which the next build overwrites.
            Copy-Item 'target\release\locus.pdb' (Join-Path $out 'locus.pdb') -Force
            cargo clippy --release -q -- -D warnings
            if (-not $?) { exit 1 }
            # Without the native tier, whose Cranelift would compile again for the test harness's unwinding;
            # conformance.ps1 with LOCUS_NATIVE=all tests it.
            cargo test --release -q --no-default-features
            if (-not $?) { exit 1 }
            # The native code cache: a second run takes all its code from what the first one saved
            # (tests\conformance\tools\native_cache.expect checks that both print the same).
            $vars = 'LOCUS_CACHE', 'LOCUS_NATIVE', 'LOCUS_NATIVE_STATS'
            $saved = @{}
            foreach ($v in $vars) { $saved[$v] = [Environment]::GetEnvironmentVariable($v) }
            $cache = Join-Path ([IO.Path]::GetTempPath()) ("locus-cache-" + [guid]::NewGuid())
            $env:LOCUS_CACHE = $cache
            $env:LOCUS_NATIVE = 'all'
            $env:LOCUS_NATIVE_STATS = '1'
            $prog = Join-Path $root 'tests\conformance\tools\native_cache.loc'
            $runs = foreach ($i in 1..2) {
                (& (Join-Path $out 'locus.exe') run --release $prog 2>&1 | ForEach-Object { "$_" }) -join "`n"
            }
            foreach ($v in $vars) { [Environment]::SetEnvironmentVariable($v, $saved[$v]) }
            Remove-Item -Recurse -Force $cache -ErrorAction SilentlyContinue
            if ($runs[1] -notmatch 'compiled 0 of \d+ functions .*; \d+ from the cache') {
                Write-Error "the second run did not take its native code from the cache:`n$($runs[1])"
                exit 1
            }
            $global:LASTEXITCODE = 0 # the program ends in a runtime error on purpose
        }
    }
}
finally {
    Pop-Location
}
Write-Host "built $(Join-Path $out 'locus.exe')"
