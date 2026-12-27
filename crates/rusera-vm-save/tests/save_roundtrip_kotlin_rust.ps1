param(
    [string]$InputSave = (Join-Path $PSScriptRoot "data\save_full\real\save03.sav"),
    [string]$WorkDir = (Join-Path ([System.IO.Path]::GetTempPath()) ("rusera-save-roundtrip-" + [guid]::NewGuid().ToString("N")))
)

$ErrorActionPreference = "Stop"
$root = if ($env:RUSERA_ROOT) { $env:RUSERA_ROOT } else { "D:\work\workspace" }
$lib = Join-Path $root "workspace-android\tools\vmdbg\build\install\vmdbg\lib"
$crate = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path (Split-Path -Parent $crate) "Cargo.toml"
$java = "D:\work\jdk17\bin\java.exe"
if (-not (Test-Path $java)) { $java = (Get-Command java).Source }
if (-not (Test-Path $lib)) { throw "missing Kotlin runtime classpath: $lib" }
$compiler = Get-ChildItem "D:\work\gradle-home\caches\modules-2\files-2.1\org.jetbrains.kotlin\kotlin-compiler-embeddable" -Recurse -Filter "kotlin-compiler-embeddable-*.jar" |
    Sort-Object Name | Select-Object -Last 1
$scriptRuntime = Get-ChildItem "D:\work\gradle-home\caches\modules-2\files-2.1\org.jetbrains.kotlin\kotlin-script-runtime" -Recurse -Filter "kotlin-script-runtime-*.jar" |
    Sort-Object Name | Select-Object -Last 1
$daemon = Get-ChildItem "D:\work\gradle-home\caches\modules-2\files-2.1\org.jetbrains.kotlin\kotlin-daemon-embeddable" -Recurse -Filter "kotlin-daemon-embeddable-*.jar" |
    Sort-Object Name | Select-Object -Last 1
$trove = Get-ChildItem "D:\work\gradle-home\caches\modules-2\files-2.1" -Recurse -Filter "trove4j-*.jar" |
    Sort-Object Name | Select-Object -Last 1
$coroutines = Get-ChildItem "D:\work\gradle-home\caches\modules-2\files-2.1\org.jetbrains.kotlinx\kotlinx-coroutines-core-jvm" -Recurse -Filter "*.jar" |
    Sort-Object Name | Select-Object -Last 1
if (-not $compiler -or -not $trove) { throw "Kotlin compiler jars not found under gradle-home caches" }

New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null
$classes = Join-Path $WorkDir "kotlin-classes"
New-Item -ItemType Directory -Path $classes -Force | Out-Null
$runtimeCp = ((Get-ChildItem $lib -Filter "*.jar" | ForEach-Object FullName) + @($scriptRuntime.FullName)) -join ";"
$compilerCp = (@($compiler.FullName, $scriptRuntime.FullName, $daemon.FullName, $trove.FullName, $coroutines.FullName) +
    (Get-ChildItem $lib -Filter "kotlin-stdlib-*.jar" | ForEach-Object FullName) +
    (Get-ChildItem $lib -Filter "annotations-*.jar" | ForEach-Object FullName)) -join ";"
$source = Join-Path $PSScriptRoot "kotlin\SaveRoundTripRunner.kt"
& $java -cp $compilerCp org.jetbrains.kotlin.cli.jvm.K2JVMCompiler -no-stdlib -no-reflect -cp $runtimeCp -d $classes $source
if ($LASTEXITCODE -ne 0) { throw "Kotlin runner compilation failed ($LASTEXITCODE)" }
$runCp = "$classes;$runtimeCp"

$kotlinSave = Join-Path $WorkDir "kotlin-to-rust.sav"
$rustSave = Join-Path $WorkDir "rust-to-kotlin.sav"
$before = & $java -cp $runCp savebridge.oracle.SaveRoundTripRunnerKt transcode $InputSave $kotlinSave
if ($LASTEXITCODE -ne 0) { throw "Kotlin write failed ($LASTEXITCODE)" }
$beforeHash = ($before | Where-Object { $_ -like "kotlin_payload_sha256=*" }).Split("=")[1]

$env:CARGO_TARGET_DIR = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "D:\work\cargo-target-w2-save" }
& cargo run --quiet --manifest-path $manifest -p rusera-vm-save --example save_codec_roundtrip -- $kotlinSave $rustSave
if ($LASTEXITCODE -ne 0) { throw "Rust transcode failed ($LASTEXITCODE)" }

$after = & $java -cp $runCp savebridge.oracle.SaveRoundTripRunnerKt hash $rustSave
if ($LASTEXITCODE -ne 0) { throw "Kotlin read-back failed ($LASTEXITCODE)" }
$afterHash = ($after | Where-Object { $_ -like "kotlin_payload_sha256=*" }).Split("=")[1]
if ($beforeHash -ne $afterHash) { throw "payload mismatch: $beforeHash != $afterHash" }
Write-Output "kotlin-rust-kotlin OK payload_sha256=$afterHash work=$WorkDir"
