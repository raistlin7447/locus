# Samples a run of the Rust implementation's locus.exe and prints where its time went, by function and
# (with -Lines) by source line: Rust's counterpart of Go's --cpuprofile. Windows x64, no admin rights.
# Needs locus.pdb beside the exe, as scripts\build.ps1 -Impl rust leaves it (Cargo.toml's release profile
# has debug = "line-tables-only"). Everything after the options below is passed to locus:
#   .\scripts\profile.ps1 run ..\AoC2026\locus\day11\day11.loc --part 2 --release --repeat 20
#   .\scripts\profile.ps1 -Lines -Top 40 -Stacks 4 run day11.loc --release --repeat 20
#   .\scripts\profile.ps1 -Locus other\locus.exe -Folded day11.folded test day11.loc
# scripts\sampler.py does the work; `python scripts\sampler.py --help` lists its options.
[CmdletBinding(PositionalBinding = $false)]
param(
    [string]$Locus = (Join-Path $PSScriptRoot '..\bin\rust\locus.exe'),
    [int]$Top = 25, # rows per table
    [switch]$Lines, # also group by source line
    [int]$Stacks = 0, # also count the innermost N frames of each sample as one stack
    [string]$Folded = '', # write every stack as 'a;b;c count' lines, flame graph input
    [string]$Out = '', # write the report to this file instead of the console
    [Parameter(ValueFromRemainingArguments = $true)][string[]]$Rest # locus's command and arguments
)

$opts = @('--top', $Top)
if ($Lines) { $opts += '--lines' }
if ($Stacks) { $opts += '--stacks', $Stacks }
if ($Folded) { $opts += '--folded', $Folded }
if ($Out) { $opts += '--out', $Out }
$python = if (Get-Command python -ErrorAction SilentlyContinue) { 'python' } else { 'py' }
& $python -I (Join-Path $PSScriptRoot 'sampler.py') @opts (Resolve-Path $Locus).Path @Rest
exit $LASTEXITCODE
