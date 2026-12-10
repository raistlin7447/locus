# Runs the language-neutral conformance suite against a locus binary (see spec/CLI.md).
#   .\scripts\conformance.ps1                                  # bin\go\locus.exe
#   .\scripts\conformance.ps1 -Locus bin\rust\locus.exe
#   .\scripts\conformance.ps1 -Extra ..\AoC2026\locus          # also every solution's test blocks
#
# tests\conformance\pass\*.loc must pass `locus test`, run with the flags of an optional first line
# `// flags: --release`. tests\conformance\fail\*.loc begin with `// expect: E-CODE`, optionally followed
# by a `// flags: ...` line and `// fix: text` lines; that code must appear in `locus test --json` output
# (as a compile diagnostic or a test's runtime error), with exit code 1, each `// fix:` text must be
# part of some diagnostic's `fix`, and each `// message:` text must be some diagnostic's or runtime error's
# whole `message`. tests\conformance\tools\X.expect scripts commands (query, view, rename, run,
# test...) against a scratch copy of X.loc (and of X_input.txt, if there is one); see the format at
# the top of tools\queries.expect. -Extra
# directories are searched recursively and every .loc file there must pass `locus test`.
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
    $messages = @($head | Where-Object { $_ -match '^// message: ' } | ForEach-Object { $_.Substring(12) })
    $gotMessages = @($objs | Where-Object { $_.message } | ForEach-Object { $_.message })
    foreach ($ms in $messages) {
        if ($gotMessages -cnotcontains $ms) {
            $failures.Add("$($f.Name): no message is '$ms'; messages: [$($gotMessages -join ' | ')]")
        }
    }
}

# A JSON object matches when it has every field of the expected one with an equal value (recursively);
# arrays must have the same length, and anything else must be equal.
function Test-Subset($want, $got) {
    if ($want -is [System.Management.Automation.PSCustomObject]) {
        if ($got -isnot [System.Management.Automation.PSCustomObject]) { return $false }
        foreach ($p in $want.PSObject.Properties) {
            $g = $got.PSObject.Properties[$p.Name]
            if ($null -eq $g -or -not (Test-Subset $p.Value $g.Value)) { return $false }
        }
        return $true
    }
    if ($want -is [array]) {
        $ga = @($got)
        if ($ga.Count -ne $want.Count) { return $false }
        for ($i = 0; $i -lt $want.Count; $i++) {
            if (-not (Test-Subset $want[$i] $ga[$i])) { return $false }
        }
        return $true
    }
    return "$want" -ceq "$got"
}

# Why a step's output differs from what it expects, or $null when it matches.
function Compare-Step($step, [string[]]$out, [int]$exit) {
    if ($exit -ne $step.exit) { return "exit $exit, want $($step.exit)" }
    $want = $step.want
    if ($out.Count -ne $want.Count) { return "$($out.Count) output lines, want $($want.Count): $($out -join ' | ')" }
    for ($i = 0; $i -lt $want.Count; $i++) {
        $w, $g = $want[$i], $out[$i]
        if ($w.StartsWith('{')) {
            try { $gj = $g | ConvertFrom-Json } catch { return "line $($i + 1) is not JSON: $g" }
            if (-not (Test-Subset ($w | ConvertFrom-Json) $gj)) { return "line $($i + 1): got $g, want $w" }
        } elseif ($g.TrimEnd() -cne $w.TrimEnd()) {
            return "line $($i + 1): got '$g', want '$w'"
        }
    }
    return $null
}

foreach ($exp in Get-ChildItem (Join-Path $suite 'tools') -Filter *.expect) {
    $count++
    $loc = [IO.Path]::ChangeExtension($exp.FullName, '.loc')
    $name = Split-Path $loc -Leaf
    $steps = New-Object System.Collections.Generic.List[object]
    $envs = @{}
    $cur = $null
    foreach ($line in Get-Content $exp.FullName) {
        if (-not $cur -and $line -match '^# env (\w+)=(.*)$') {
            $envs[$Matches[1]] = $Matches[2]
        } elseif ($line -match '^\$ locus (.*)$') {
            $want = New-Object System.Collections.Generic.List[string]
            $cur = @{ args = @(-split $Matches[1]); exit = 0; want = $want }
            $steps.Add($cur)
        } elseif ($cur -and $cur.want.Count -eq 0 -and $line -match '^# exit (\d+)$') {
            $cur.exit = [int]$Matches[1]
        } elseif ($cur -and $line.Trim() -ne '' -and -not $line.StartsWith('#')) {
            $cur.want.Add($line)
        }
    }
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("locus-tools-" + [guid]::NewGuid())
    New-Item -ItemType Directory $tmp | Out-Null
    Copy-Item $loc $tmp
    $inputFile = $exp.FullName -replace '\.expect$', '_input.txt'
    if (Test-Path $inputFile) { Copy-Item $inputFile $tmp }
    $saved = @{}
    foreach ($k in $envs.Keys) {
        $saved[$k] = [Environment]::GetEnvironmentVariable($k)
        [Environment]::SetEnvironmentVariable($k, $envs[$k].Replace('{dir}', $tmp))
    }
    Push-Location $tmp
    try {
        foreach ($s in $steps) {
            $out = @(& $Locus @($s.args) $name 2>$null | Where-Object { $_.Trim() -ne '' })
            $why = Compare-Step $s $out $LASTEXITCODE
            if ($why) {
                $failures.Add("$($exp.Name): locus $($s.args -join ' '): $why")
                break
            }
        }
    }
    finally {
        Pop-Location
        foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
        Remove-Item -Recurse -Force $tmp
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
