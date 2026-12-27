# 从只读游戏语料抽取「正文满屏 / 立绘+文字」两个固定样本的源文本。
# 标题屏样本 src/title.txt 是 TITLE.ERB 静态字面量的人工固定（见 SOURCES.md），不走本脚本。
#
# 用法（在任意目录，PowerShell 7）：
#   pwsh -File extract_corpus_samples.ps1
#   pwsh -File extract_corpus_samples.ps1 -CorpusRoot D:\work\workspace\eraTW4.981-261116-EAGLOV3
#
# 产物（UTF-8 无 BOM、LF，逐字节确定）：
#   src/body.txt      正文满屏（约 1000 字，连续切片到换行边界）
#   src/portrait.txt  立绘+文字（约 300 字，紧随 body 的连续切片）
# 抽取后由 `cargo run -p rusera-tools --bin bench_text -- --dump-fir` 编码成 .fir 样本。
param(
    [string]$CorpusRoot = $(if ($env:RUSERA_ROOT) { Join-Path $env:RUSERA_ROOT 'eraTW4.981-261116-EAGLOV3' } else { 'D:\work\workspace\eraTW4.981-261116-EAGLOV3' })
)

$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$srcDir = Join-Path $here 'src'
New-Item -ItemType Directory -Force -Path $srcDir | Out-Null

# 中性技术中文长文（更新记录，UTF-8），避免成人向口上内容；只取文字排版性能样本。
$source = Join-Path $CorpusRoot '魔改版更新记录文档\画蛇又添足版自改emuera相关说明.txt'
if (-not (Test-Path -LiteralPath $source)) { throw "找不到语料源文件：$source（用 -CorpusRoot 指定 261116 语料根）" }

$raw = [System.IO.File]::ReadAllText($source, [System.Text.UTF8Encoding]::new($false))
$raw = $raw -replace "`r`n", "`n"
$raw = $raw -replace "`r", "`n"

function Cut-At-Newline([string]$text, [int]$target, [int]$min) {
    if ($text.Length -le $target) { return $text.TrimEnd("`n") + "`n" }
    $cut = $text.IndexOf("`n", $target)
    if ($cut -lt 0 -or $cut -lt $min) { $cut = $target }
    return $text.Substring(0, $cut + 1)
}

# body：从头取约 1100 字符，回退到换行边界（>=800）。
$body = Cut-At-Newline $raw 1100 800
# portrait：从 body 末尾继续取约 360 字符，回退到换行边界（>=200）。
$rest = $raw.Substring($body.Length)
$portrait = Cut-At-Newline $rest 360 200

$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText((Join-Path $srcDir 'body.txt'), $body, $utf8NoBom)
[System.IO.File]::WriteAllText((Join-Path $srcDir 'portrait.txt'), $portrait, $utf8NoBom)

$bodyHash = (Get-FileHash -Algorithm SHA256 (Join-Path $srcDir 'body.txt')).Hash
$portHash = (Get-FileHash -Algorithm SHA256 (Join-Path $srcDir 'portrait.txt')).Hash
Write-Host ("body.txt      {0} chars  sha256={1}" -f $body.Length, $bodyHash)
Write-Host ("portrait.txt  {0} chars  sha256={1}" -f $portrait.Length, $portHash)
Write-Host "source: $source"
