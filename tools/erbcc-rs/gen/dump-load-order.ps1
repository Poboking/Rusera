# R9-A 装载序数据资产生成器（一次性起 JVM；Rust 构建期/运行期不依赖 JVM）。
#
# 产出（默认写到 tools/erbcc-rs/data/）：
#   load-order-erb.txt          真实 Kotlin LabelTable.loadOrder 的相对路径序（.erb）
#   load-order-erh.txt          真实 Kotlin LabelTable.erhOrder 的相对路径序（.erh）
#   ja-jp-collation-keys.tsv   每个文件名/目录名 -> ja-JP TERTIARY CollationKey hex
#   load-order-manifest.json    输入哈希（键集合+collator+JDK）+ 产物哈希 + 计数/首末条
#
# 参照序必须来自真实 Kotlin 实现（core-vm 的 LabelTable$Companion），本脚本只做只读调用，
# 不允许用 Rust 自排序当参照。生成器会在 JVM 内实证「键字节序 == collator.compare 全序」，
# 不一致即非零退出、不写可信数据。
#
# 复跑：
#   pwsh -File gen/dump-load-order.ps1
#   pwsh -File gen/dump-load-order.ps1 -CorpusRoot <别的 ERB 根> -OutDir <别的输出目录>
#
# 前置：
#   - JDK17（默认 D:\work\jdk17）；
#   - 已由 Kotlin 侧构建的 installDist（默认复用 fixcore 工作树的只读产物，不跑 gradle）：
#       <ErbccInstallDist>\lib\core-vm-0.1.0-SNAPSHOT.jar + kotlin-stdlib-*.jar
#   - 语料根（默认闸脚本 rust6_gates.ps1 用的 staging 副本，ERB 子目录）。
#
# 代价/风险：语料新增/改名文件后，旧 data/ 键表缺该名 -> Rust 装载序会**退化**（告警 + UTF-16 码元序）
# 或在本脚本的尺子面 fail-closed；正解是补齐键表。注意两个脚本是一条链的两半：
#
#   本脚本（快照）      起 JVM 调真实 Kotlin：产参照序 + 全量键表（会**覆盖**键表！）
#   merge-collation-keys.ps1（增量/并集）  只依赖 JDK：读现有键表 + 只为表外名字算键 + 追加写回
#
# 第七批起键表是 4.980 ∪ 4.981 的并集：**别**用单语料快照覆盖它，请用 merge 脚本增量补齐，
# 否则另一份语料会重新退化成表外名字。运行期本身不依赖 JVM。

[CmdletBinding()]
param(
    [string]$CorpusRoot = 'D:\work\workspace\workspace-android\tools\erbcc\build\corpus-staging\42ae9e79a9b1340e\ERB',
    [string]$ErbccInstallDist = 'D:\work\workspace-android\workspace-android\tools\erbcc\build\install\erbcc',
    [string]$JdkHome = 'D:\work\jdk17',
    [string]$OutDir = (Join-Path $PSScriptRoot '..\data')
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

if (-not (Test-Path -LiteralPath $CorpusRoot -PathType Container)) {
    throw "语料根不存在：$CorpusRoot"
}
$libDir = Join-Path $ErbccInstallDist 'lib'
if (-not (Test-Path -LiteralPath $libDir -PathType Container)) {
    throw "installDist lib 目录不存在：$libDir（需先由 Kotlin 侧构建 erbcc installDist；本脚本不跑 gradle）"
}
$coreVmJar = Get-ChildItem -LiteralPath $libDir -Filter 'core-vm-*.jar' | Select-Object -First 1
if (-not $coreVmJar) { throw "在 $libDir 找不到 core-vm-*.jar" }
$kotlinStd = Get-ChildItem -LiteralPath $libDir -Filter 'kotlin-stdlib-*.jar' | Select-Object -First 1
if (-not $kotlinStd) { throw "在 $libDir 找不到 kotlin-stdlib-*.jar" }

$javaExe = Join-Path $JdkHome 'bin\java.exe'
$javacExe = Join-Path $JdkHome 'bin\javac.exe'
if (-not (Test-Path -LiteralPath $javaExe)) { throw "找不到 java：$javaExe" }
if (-not (Test-Path -LiteralPath $javacExe)) { throw "找不到 javac：$javacExe" }

$env:JAVA_HOME = $JdkHome
$env:PATH = (Join-Path $JdkHome 'bin') + ';' + $env:PATH

$classesDir = Join-Path $PSScriptRoot 'classes'
New-Item -ItemType Directory -Force -Path $classesDir | Out-Null
$javaSource = Join-Path $PSScriptRoot 'LoadOrderDump.java'

Write-Host "[gen] javac -> $classesDir"
& $javacExe -encoding UTF-8 -cp "$libDir\*" -d $classesDir $javaSource
if ($LASTEXITCODE -ne 0) { throw "javac 失败（exit $LASTEXITCODE）" }

$classPath = "$classesDir;$libDir\*"
Write-Host "[gen] java -cp $classPath"
Write-Host "[gen] corpus=$CorpusRoot"
Write-Host "[gen] out =$OutDir"
& $javaExe '-Dfile.encoding=UTF-8' '-Dstdout.encoding=UTF-8' '-Dstderr.encoding=UTF-8' `
    -cp $classPath LoadOrderDump $CorpusRoot $OutDir
if ($LASTEXITCODE -ne 0) { throw "LoadOrderDump 失败（exit $LASTEXITCODE）" }

Write-Host "[gen] 完成。产物："
Get-ChildItem -LiteralPath $OutDir -File | ForEach-Object {
    '{0,12}  {1}' -f $_.Length, $_.Name
}
