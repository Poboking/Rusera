#requires -Version 5
<#
M0 oracle pipeline for CONTRACT-RUST-KERNEL §4 (JVM reference leg only).

Steps:
  1. generate fixtures/kernel-m0/m0_flow.erb + m0_big.erb
  2. compile both fixtures with the Kotlin-leg erbcc CLI into
     fixtures/kernel-m0/erbc-out (flow) and erbc-out-big (big)
  3. capture golden events/state from the JVM engine into
     fixtures/kernel-golden/m0 and fixtures/kernel-golden/m0-big
  4. self-check compare_golden.py (equal -> 0, mutated -> 1, usage -> 2)

Prerequisites (built once with the burn gate):
  ./gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar
  (installDist lib/ carries core-vm-testkit-jvm-*.jar via the vmdbg implementation dependency;
   capture_m0.py runs `vmdbg kernel-oracle` from those Gradle artifacts only.)

The Rust side (k0-exec) is replayed separately with m0_driver and checked with:
  python tools/kernel-oracle/compare_golden.py --golden fixtures/kernel-golden/m0 --actual <out>

Lane V1 suite mode (skips the legacy synthetic flow):
  .\run_oracle.ps1 -Suite real-erbc,real-turn,desktop-turn,real-turn-rust,builtins-sql-escape,builtins-dt,errors,mod,opcode-matrix,blocked-semantics [-Scope kotlin] [-UpdateGolden] [-RealErbc <dir>] [-RustDriver <exe>] [-RealTurnDriver <exe>]
  .\run_oracle.ps1 -Suite real-turn-rust [-RealTurnDriver <path\to\realturn-driver.exe>]
  .\run_oracle.ps1 -Suite builtins-dt    # Kotlin generator --check + Rust dt-vectors replay (prebuilt via $env:RUSERA_DT_RUNNER if set)
  .\run_oracle.ps1 -Suite errors -ErrorLibDir <jars dir> -ErrorRunner <error-vectors exe>   # error-family vectors: Kotlin generator --check + Rust error-text table leg
  .\run_oracle.ps1 -Suite mod -ModRunner <mod-vectors exe>   # M5b/K8b WASM-only mod runtime golden vectors (119 steps / 11 e2e cases, wasmi replay)
  .\run_oracle.ps1 -Suite all [-Scope kotlin]    # one command: every suite's PASS/FAIL/BLOCKED roster + red list
  Exit codes: 0 all PASS; 1 FAIL; 3 BLOCKED (missing real erbc artifact / golden / Rust driver; SKIP is never green).
#>
param(
    [switch]$SkipErbcCompile,
    [switch]$SkipCapture,
    [switch]$SelfTest,
    [string]$CorpusRoot = $(if ($env:RUSERA_GAMEDIR) { $env:RUSERA_GAMEDIR } else { 'D:\work\workspace\eraTW4.981-261116-EAGLOV3' }),
    # Suite dispatch: all | real-erbc | real-turn | desktop-turn | real-turn-rust | builtins-sql-escape | builtins-dt | errors | mod | opcode-matrix | blocked-semantics (comma separated).
    # When given, the legacy m0 synthetic flow below is skipped and tools/kernel-oracle/suite.py runs instead.
    [string]$Suite = '',
    [string]$RealErbc = '',
    [string]$Game = '',
    [string]$RustDriver = '',
    [string]$RealTurnDriver = '',
    [string]$ErrorLibDir = '',
    [string]$ErrorRunner = '',
    [string]$ModRunner = '',
    [ValidateSet('both', 'kotlin')][string]$Scope = 'both',
    [switch]$UpdateGolden
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path          # .../workspace-android
$fixtures = Join-Path $root 'fixtures\kernel-m0'
$goldenRoot = Join-Path $root 'fixtures\kernel-golden'
$buildDir = Join-Path $root 'tools\kernel-oracle\build'
$libDir = Join-Path $root 'tools\vmdbg\build\install\vmdbg\lib'
$javaExe = if ($env:JAVA_HOME) { Join-Path $env:JAVA_HOME 'bin\java.exe' } else { 'java' }
$python = if (Get-Command python -ErrorAction SilentlyContinue) { 'python' } elseif (Get-Command py -ErrorAction SilentlyContinue) { 'py' } else { $null }
if (-not $python) { throw 'python not found on PATH (dot-source burn_env.ps1 first)' }
if ($Suite) {
    $suiteArgs = @('--suite', $Suite, '--scope', $Scope)
    if ($RealErbc) { $suiteArgs += @('--real-erbc', $RealErbc) }
    if ($Game) { $suiteArgs += @('--game', $Game) }
    if ($RustDriver) { $suiteArgs += @('--rust-driver', $RustDriver) }
    if ($RealTurnDriver) { $suiteArgs += @('--real-turn-driver', $RealTurnDriver) }
    if ($ErrorLibDir) { $suiteArgs += @('--error-lib-dir', $ErrorLibDir) }
    if ($ErrorRunner) { $suiteArgs += @('--error-runner', $ErrorRunner) }
    if ($ModRunner) { $suiteArgs += @('--mod-runner', $ModRunner) }
    if ($UpdateGolden) { $suiteArgs += '--update-golden' }
    & $python (Join-Path $PSScriptRoot 'suite.py') @suiteArgs | Out-Host
    exit $LASTEXITCODE
}
if (-not (Test-Path $libDir)) {
    throw "missing $libDir; build first: ./gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar"
}
if (-not (Get-ChildItem $libDir -Filter 'core-vm-testkit*.jar' -ErrorAction SilentlyContinue)) {
    throw "missing core-vm-testkit jar in $libDir; build first: ./gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar"
}
New-Item -ItemType Directory -Force -Path $buildDir | Out-Null

# 1) fixtures
& $python (Join-Path $PSScriptRoot 'gen_m0_fixture.py')
if ($LASTEXITCODE -ne 0) { throw "gen_m0_fixture.py failed (exit $LASTEXITCODE)" }

function Compile-Fixture([string]$fixtureName, [string]$outDirName) {
    $staging = Join-Path $buildDir "staging-$fixtureName"
    $erbDir = Join-Path $staging 'ERB'
    if (Test-Path $staging) { Remove-Item -Recurse -Force $staging }
    New-Item -ItemType Directory -Force -Path $erbDir | Out-Null
    Copy-Item (Join-Path $fixtures "$fixtureName.erb") (Join-Path $erbDir "$fixtureName.erb")
    Copy-Item (Join-Path $fixtures 'M0KW.ERD') (Join-Path $erbDir 'M0KW.ERD')
    # erbcc --require-fold needs the CSV keyword data plane (read-only) beside ERB.
    $csvSrc = Join-Path $CorpusRoot 'CSV'
    if (-not (Test-Path $csvSrc)) { throw "CSV dir not found: $csvSrc (set -CorpusRoot or RUSERA_GAMEDIR)" }
    New-Item -ItemType Junction -Path (Join-Path $staging 'CSV') -Target $csvSrc | Out-Null
    $rawOut = Join-Path $buildDir "erbc-$fixtureName"
    if (Test-Path $rawOut) { Remove-Item -Recurse -Force $rawOut }
    New-Item -ItemType Directory -Force -Path $rawOut | Out-Null
    # erbcc CLI also comes from Gradle installDist lib (erbcc-*.jar), no class output dirs.
    $cp = "$libDir\*"
    & $javaExe -Xmx2g -cp $cp com.rusera.port.erbcc.MainKt compile --corpus $erbDir --out $rawOut --mode strict --require-fold
    if ($LASTEXITCODE -ne 0) { throw "erbcc compile failed for $fixtureName (exit $LASTEXITCODE)" }
    $artifactDir = Join-Path $rawOut 'erbc.v1'
    if (-not (Test-Path $artifactDir)) { throw "erbcc produced no erbc.v1 under $rawOut" }
    $dst = Join-Path $fixtures $outDirName
    if (Test-Path $dst) { Remove-Item -Recurse -Force $dst }
    New-Item -ItemType Directory -Force -Path $dst | Out-Null
    Copy-Item (Join-Path $artifactDir '*') $dst -Force
    Write-Host "[oracle] compiled $fixtureName -> $dst"
    Get-ChildItem $dst | ForEach-Object { Write-Host ("  {0} {1} bytes sha256={2}" -f $_.Name, $_.Length, (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()) }
}

if (-not $SkipErbcCompile) {
    Compile-Fixture 'm0_flow' 'erbc-out'
    Compile-Fixture 'm0_big' 'erbc-out-big'
}

function Capture-Golden([string]$fixtureName, [string]$goldenName) {
    $erbFile = Join-Path $fixtures "$fixtureName.erb"
    $outDir = Join-Path $goldenRoot $goldenName
    if (Test-Path $outDir) { Remove-Item -Recurse -Force $outDir }
    & $python (Join-Path $PSScriptRoot 'capture_m0.py') --fixture $erbFile --out $outDir --entry MAIN
    if ($LASTEXITCODE -ne 0) { throw "JVM capture failed for $fixtureName (exit $LASTEXITCODE)" }
    Write-Host "[oracle] golden $goldenName -> $outDir"
}

if (-not $SkipCapture) {
    Capture-Golden 'm0_flow' 'm0'
    Capture-Golden 'm0_big' 'm0-big'
}

function Invoke-Compare([string[]]$compareArgs, [int]$expectCode, [string]$label) {
    & $python (Join-Path $PSScriptRoot 'compare_golden.py') @compareArgs | Out-Host
    $code = $LASTEXITCODE
    if ($code -ne $expectCode) {
        throw "self-check '$label': expected exit $expectCode, got $code"
    }
    Write-Host "[oracle] self-check OK ($label): exit=$code"
}

$goldenM0 = Join-Path $goldenRoot 'm0'
if (-not $SkipCapture) {
    Invoke-Compare @('--golden', $goldenM0, '--actual', $goldenM0) 0 'golden vs itself'
}

if ($SelfTest) {
    if (-not (Test-Path $goldenM0)) { throw "no golden at $goldenM0; run without -SkipCapture first" }
    $bad = Join-Path $buildDir 'selftest-bad'
    if (Test-Path $bad) { Remove-Item -Recurse -Force $bad }
    New-Item -ItemType Directory -Force -Path $bad | Out-Null
    Copy-Item (Join-Path $goldenM0 '*') $bad -Force
    $statePath = Join-Path $bad 'state.json'
    $state = Get-Content $statePath -Raw | ConvertFrom-Json
    $state.return_int = [long]$state.return_int + 1
    ($state | ConvertTo-Json -Compress -Depth 8) + "`n" | Set-Content -Path $statePath -Encoding UTF8 -NoNewline
    Invoke-Compare @('--golden', $goldenM0, '--actual', $bad) 1 'mutated state must differ'
    Invoke-Compare @('--golden', $goldenM0, '--actual', (Join-Path $buildDir 'no-such-dir')) 3 'missing actual dir is BLOCKED (SKIP is not green)'
}

Write-Host '[oracle] done'
