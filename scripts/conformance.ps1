# Runs the language-neutral conformance suite against a locus binary (see spec/CLI.md).
#   .\scripts\conformance.ps1                                  # bin\go\locus.exe
#   .\scripts\conformance.ps1 -Locus bin\rust\locus.exe
#   .\scripts\conformance.ps1 -Extra ..\AoC2026\locus          # also every solution's test blocks
#
# tests\conformance\pass\*.loc must pass `locus test`, run with the flags of an optional first line
# `// flags: --release`. tests\conformance\fail\*.loc begin with `// expect: E-CODE`, optionally followed
# by a `// flags: ...` line and `// fix: text` lines; that code must appear in `locus test --json` output
# (as a compile diagnostic or a test's runtime error), with exit code 1, and each `// fix:` text must be
# part of some diagnostic's `fix`. -Extra directories are searched recursively and every .loc file there
# must pass `locus test`.
param(
    [string]$Locus = (Join-Path $PSScriptRoot '..\bin\go\locus.exe'),
    [string[]]$Extra = @()
)

if (-not (Test-Path $Locus)) {
    Write-Error "No binary at $Locus. Build one first: .\scripts\build.ps1"
    exit 2
}
$Locus = (Resolve-Path $Locus).Path
$suite = Join-Path $PSScriptRoot '..\tests\conformance'
Write-Host (& $Locus version)

$failures = New-Object System.Collections.Generic.List[string]
$count = 0

function Get-JsonLines([string[]]$lines) {
    foreach ($l in $lines) {
        if ($l -and $l.TrimStart().StartsWith('{')) {
            try { $l | ConvertFrom-Json } catch { }
        }
    }
}

function Test-Passes([string]$file) {
    $flags = @()
    $first = Get-Content $file -TotalCount 1
    if ($first -match '^// flags: (.*)') { $flags = -split $Matches[1] }
    $out = & $Locus test --json @flags $file 2>$null
    if ($LASTEXITCODE -ne 0) {
        $bad = Get-JsonLines $out | Where-Object { $_.kind -eq 'diagnostic' -or $_.status -ne $null -and $_.status -ne 'pass' }
        $why = ($bad | ForEach-Object { if ($_.test) { "$($_.test): $($_.status) $($_.code)" } else { $_.code } }) -join '; '
        $failures.Add("$file (exit $LASTEXITCODE) $why")
    }
}

foreach ($f in Get-ChildItem (Join-Path $suite 'pass') -Filter *.loc) {
    $count++
    Test-Passes $f.FullName
}

foreach ($f in Get-ChildItem (Join-Path $suite 'fail') -Filter *.loc) {
    $count++
    $head = @(Get-Content $f.FullName -TotalCount 20 | Where-Object { $_ -match '^//' })
    if ($head.Count -eq 0 -or $head[0] -notmatch '^// expect: (\S+)') {
        $failures.Add("$($f.Name): first line must be // expect: E-CODE")
        continue
    }
    $want = $Matches[1]
    $flags = @()
    if ($head.Count -gt 1 -and $head[1] -match '^// flags: (.*)') { $flags = -split $Matches[1] }
    $fixes = @($head | Where-Object { $_ -match '^// fix: ' } | ForEach-Object { $_.Substring(8) })
    $out = & $Locus test --json @flags $f.FullName 2>$null
    $exit = $LASTEXITCODE
    $objs = @(Get-JsonLines $out)
    $codes = @($objs | Where-Object { $_.code } | ForEach-Object { $_.code })
    if ($exit -ne 1 -or $codes -notcontains $want) {
        $failures.Add("$($f.Name): want $want with exit 1, got exit $exit and [$($codes -join ', ')]")
        continue
    }
    $gotFixes = @($objs | Where-Object { $_.fix } | ForEach-Object { $_.fix })
    foreach ($fx in $fixes) {
        if (-not ($gotFixes | Where-Object { $_.Contains($fx) })) {
            $failures.Add("$($f.Name): no fix contains '$fx'; fixes: [$($gotFixes -join ' | ')]")
        }
    }
}

foreach ($dir in $Extra) {
    foreach ($f in Get-ChildItem $dir -Recurse -Filter *.loc) {
        $count++
        Test-Passes $f.FullName
    }
}

if ($failures.Count -gt 0) {
    Write-Host "$($failures.Count) of $count failed:" -ForegroundColor Red
    $failures | ForEach-Object { Write-Host "  $_" }
    exit 1
}
Write-Host "all $count conformance programs passed" -ForegroundColor Green
exit 0
