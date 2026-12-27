# R9-A 冻结键表**并集**补齐器（第七批；只依赖 JDK，不依赖 Kotlin installDist）。
#
# 与 dump-load-order.ps1 的分工：
#   dump-load-order.ps1      全量快照：起 JVM 调**真实 Kotlin** LabelTable 产参照序 + 键表（换语料 = 覆盖）。
#   本脚本（merge）          只补键表：读现有 data/ja-jp-collation-keys.tsv，对给定语料根里**表外**
#                            的文件/目录名算 ja-JP TERTIARY CollationKey 后**追加**写回（并集）。
#
# 为什么并集：表本质是「名字 → ja-JP 排序键」的映射，不是「某版语料的名字列表」。4.980 与 4.981
# 各有 53 个互不相交的名字；做成并集后两边都能 Frozen（各自拿到正确排序键），谁也不会顶掉谁。
# 参照序文件（load-order-erb.txt / load-order-erh.txt）**不动**：它们仍是 4.981 那一版 Kotlin 真序，
# 供 tests/load_order_parity.rs 对拍。
#
# 复跑：
#   pwsh -File gen/merge-collation-keys.ps1 -CorpusRoot 'D:\work\workspace\reference-editionrusera4.980\ERB'
#   pwsh -File gen/merge-collation-keys.ps1 -CorpusRoot <另一个 ERB 根> -WhatIfPrint （只报数不写）
#
# 之后必须做：把 data/load-order-manifest.json 的 artifactHashes.ja-jp-collation-keys.tsv 与新 sha 对齐，
# 并在 keyTableUnion 段登记本次新增条数（脚本会把 sha 打在最后一行）。

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string[]]$CorpusRoot,
    [string]$JdkHome = 'D:\work\jdk17',
    [string]$Tsv = (Join-Path $PSScriptRoot '..\data\ja-jp-collation-keys.tsv'),
    [switch]$WhatIfPrint
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$javaExe = Join-Path $JdkHome 'bin\java.exe'
$javacExe = Join-Path $JdkHome 'bin\javac.exe'
if (-not (Test-Path -LiteralPath $javaExe)) { throw "找不到 java：$javaExe" }
if (-not (Test-Path -LiteralPath $javacExe)) { throw "找不到 javac：$javacExe" }

$classesDir = Join-Path $PSScriptRoot 'classes'
New-Item -ItemType Directory -Force -Path $classesDir | Out-Null
$source = Join-Path $PSScriptRoot 'CollationKeyMerge.java'

Write-Host "[merge] javac -> $classesDir"
& $javacExe -encoding UTF-8 -d $classesDir $source
if ($LASTEXITCODE -ne 0) { throw "javac 失败（exit $LASTEXITCODE）" }

$out = if ($WhatIfPrint) { Join-Path $env:TEMP 'ja-jp-collation-keys.union.preview.tsv' } else { $Tsv }
Write-Host "[merge] tsv=$Tsv"
Write-Host "[merge] out=$out"
& $javaExe '-Dfile.encoding=UTF-8' '-Dstdout.encoding=UTF-8' -cp $classesDir CollationKeyMerge $Tsv $out @CorpusRoot
if ($LASTEXITCODE -ne 0) { throw "CollationKeyMerge 失败（exit $LASTEXITCODE）" }

if (-not $WhatIfPrint) {
    $sha = (Get-FileHash -LiteralPath $Tsv -Algorithm SHA256).Hash.ToLower()
    Write-Host "[merge] ja-jp-collation-keys.tsv sha256=$sha"
    Write-Host "[merge] 记得把 load-order-manifest.json 的 artifactHashes 与 keyTableUnion 一并对齐。"
}