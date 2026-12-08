<#
.SYNOPSIS
    Compares Baguette `--release` binary runtime performance against `rustc -O`
    reference implementations (<= 5% runtime parity target).
#>
param(
    [ValidateSet("all", "core", "m7")]
    [string]$Suite = "all",
    [int]$Iterations = 5,
    [int]$Warmup = 1,
    [double]$MaxOverheadPct = 5.0,
    [string]$BagBin = ""
)

$ErrorActionPreference = "Stop"

$BenchRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProgramsDir = Join-Path $BenchRoot "programs"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("bag_bench_" + [System.Diagnostics.Process]::GetCurrentProcess().Id)
New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null

function Resolve-BagBinary {
    param([string]$Explicit)
    if ($Explicit -and (Test-Path $Explicit)) {
        return (Resolve-Path $Explicit).Path
    }
    $repoRoot = Split-Path -Parent $BenchRoot
    $candidates = @(
        (Join-Path $repoRoot "target\release\bag.exe"),
        (Join-Path $repoRoot "target\debug\bag.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path $c) { return $c }
    }
    $cmd = Get-Command "bag" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

function Measure-Binary {
    param(
        [string]$ExePath,
        [int]$WarmupRuns,
        [int]$TimedRuns
    )
    $stdoutRef = $null
    for ($w = 0; $w -lt $WarmupRuns; $w++) {
        $out = & $ExePath
        if ($LASTEXITCODE -ne 0) {
            throw "Binary $ExePath failed during warmup with exit code $LASTEXITCODE"
        }
        $stdoutRef = ($out -join "`n").Trim()
    }

    $samples = @()
    for ($i = 0; $i -lt $TimedRuns; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $out = & $ExePath
        $sw.Stop()
        if ($LASTEXITCODE -ne 0) {
            throw "Binary $ExePath failed with exit code $LASTEXITCODE"
        }
        if ($null -eq $stdoutRef) {
            $stdoutRef = ($out -join "`n").Trim()
        }
        $samples += $sw.Elapsed.TotalMilliseconds
    }

    $sorted = $samples | Sort-Object
    $mid = [int][Math]::Floor($sorted.Count / 2)
    $median = if ($sorted.Count % 2 -eq 1) {
        $sorted[$mid]
    } else {
        ($sorted[$mid - 1] + $sorted[$mid]) / 2.0
    }

    return [PSCustomObject]@{
        MedianMs = [Math]::Round($median, 3)
        MinMs    = [Math]::Round($sorted[0], 3)
        Stdout   = $stdoutRef
    }
}

try {
    $rustcVer = (& rustc --version)
    $resolvedBag = Resolve-BagBinary -Explicit $BagBin

    Write-Host "Baguette Benchmark Suite"
    Write-Host "  suite:      $Suite"
    Write-Host "  rustc:      $rustcVer"
    Write-Host "  bag:        $(if ($resolvedBag) { $resolvedBag } else { '<not found; running rustc reference baselines only>' })"
    Write-Host "  iterations: $Iterations (warmup: $Warmup), parity target: <= $MaxOverheadPct%"
    Write-Host ""

    $allRsFiles = Get-ChildItem -Path $ProgramsDir -Filter "*.rs" | Sort-Object Name
    $rsFiles = switch ($Suite) {
        "core" { $allRsFiles | Where-Object { -not $_.BaseName.StartsWith("m7_") } }
        "m7"   { $allRsFiles | Where-Object { $_.BaseName.StartsWith("m7_") } }
        default { $allRsFiles }
    }

    if (-not $rsFiles -or $rsFiles.Count -eq 0) {
        throw "No benchmark programs matched suite '$Suite' under $ProgramsDir"
    }

    $results = @()
    $parityFailed = $false

    foreach ($rsFile in $rsFiles) {
        $name = [System.IO.Path]::GetFileNameWithoutExtension($rsFile.Name)
        $bagFile = Join-Path $ProgramsDir "$name.bag"
        $rsExe = Join-Path $TmpDir "${name}_rs.exe"

        & rustc --edition 2021 -C opt-level=3 -C lto=fat -C codegen-units=1 $rsFile.FullName -o $rsExe
        if ($LASTEXITCODE -ne 0) {
            throw "rustc failed to compile $($rsFile.FullName)"
        }

        $rsStats = Measure-Binary -ExePath $rsExe -WarmupRuns $Warmup -TimedRuns $Iterations

        $bagMedian = "N/A"
        $overheadStr = "N/A"
        $status = "RS-ONLY"

        if ($resolvedBag -and (Test-Path $bagFile)) {
            $bagExe = Join-Path $TmpDir "${name}_bag.exe"
            & $resolvedBag build --release $bagFile -o $bagExe
            if ($LASTEXITCODE -ne 0) {
                $status = "BAG-BUILD-FAIL"
                $parityFailed = $true
            } else {
                $bagStats = Measure-Binary -ExePath $bagExe -WarmupRuns $Warmup -TimedRuns $Iterations
                $bagMedian = $bagStats.MedianMs

                if ($bagStats.Stdout -ne $rsStats.Stdout) {
                    $status = "STDOUT-MISMATCH"
                    $parityFailed = $true
                } else {
                    $overhead = (($bagStats.MedianMs - $rsStats.MedianMs) / [Math]::Max($rsStats.MedianMs, 0.001)) * 100.0
                    $overheadStr = "{0:+0.00;-0.00;0.00}%" -f $overhead
                    if ($overhead -gt $MaxOverheadPct) {
                        $status = "OVER-TARGET"
                        $parityFailed = $true
                    } else {
                        $status = "PASS"
                    }
                }
            }
        }

        $results += [PSCustomObject]@{
            Benchmark   = $name
            RustMedian  = "$($rsStats.MedianMs) ms"
            BagMedian   = if ($bagMedian -is [double]) { "$bagMedian ms" } else { $bagMedian }
            Overhead    = $overheadStr
            Status      = $status
            Stdout      = $rsStats.Stdout
        }
    }

    $results | Format-Table -AutoSize

    if ($parityFailed) {
        Write-Error "One or more Baguette benchmarks failed parity or stdout verification."
        exit 1
    }
}
finally {
    if (Test-Path $TmpDir) {
        Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
