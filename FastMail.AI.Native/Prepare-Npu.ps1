param(
    [Parameter(Mandatory)]
    [string]$Destination,
    [string]$ModelArchive,
    [switch]$DownloadModel,
    [string]$GraniteDirectory
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (-not $ModelArchive -and -not $DownloadModel) {
    throw 'Indica -ModelArchive o autoriza la descarga del modelo oficial con -DownloadModel.'
}

$out = [IO.Path]::GetFullPath($Destination)
$models = Join-Path $out 'models'
$temporary = Join-Path ([IO.Path]::GetTempPath()) "pulse-npu-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Force $temporary | Out-Null

function Assert-Hash([string]$Path, [string]$Hash) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Hash) {
        throw "SHA-256 inesperado para $([IO.Path]::GetFileName($Path))."
    }
}

try {
    if (-not $ModelArchive) {
        $ModelArchive = Join-Path $temporary 'minilm.zip'
        Invoke-WebRequest 'https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/minilm_v2/releases/v0.68.0/minilm_v2-onnx-w8a16.zip' -OutFile $ModelArchive
    }
    Assert-Hash $ModelArchive 'E41A6CE7844C706B4484846FE76D331C3D6D990F67B1FE00FE46D1632B4A867B'
    $archive = [IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath $ModelArchive).ProviderPath)
    try {
        foreach ($name in 'minilm_v2.onnx', 'minilm_v2.data') {
            $entry = $archive.GetEntry("minilm_v2-onnx-w8a16/minilm_v2_onnx/$name")
            if (-not $entry) { throw "Falta $name en el archivo oficial." }
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $temporary $name))
        }
    } finally { $archive.Dispose() }

    $vocab = Join-Path $temporary 'vocab.txt'
    $notice = Join-Path $temporary 'NOTICE.MiniLM-v2.txt'
    $license = Join-Path $temporary 'LICENSE.Apache-2.0.txt'
    # Una instalación sin red puede reutilizar los archivos verificados junto al ZIP.
    $existing = Split-Path -LiteralPath (Resolve-Path -LiteralPath $ModelArchive).ProviderPath
    $vocabUrl = 'https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/vocab.txt'
    $noticeUrl = 'https://huggingface.co/qualcomm/MiniLM-v2/resolve/debe3a00a91cfe56077e99b2468db2b709499145/LICENSE'
    foreach ($asset in @(
        @{ Name='vocab.txt'; Path=$vocab; Url=$vocabUrl },
        @{ Name='NOTICE.MiniLM-v2.txt'; Path=$notice; Url=$noticeUrl },
        @{ Name='LICENSE.Apache-2.0.txt'; Path=$license; Url='https://www.apache.org/licenses/LICENSE-2.0.txt' }
    )) {
        $path = Join-Path $existing $asset.Name
        if (Test-Path -LiteralPath $path) {
            Copy-Item -LiteralPath $path -Destination $asset.Path
        } elseif ($DownloadModel) {
            Invoke-WebRequest $asset.Url -OutFile $asset.Path
        } else {
            throw "Falta $($asset.Name) junto al ZIP. Coloca el archivo oficial o usa -DownloadModel."
        }
    }
    Assert-Hash $vocab '07ECED375CEC144D27C900241F3E339478DEC958F92FDDBC551F295C992038A3'
    Assert-Hash $notice '061E51CD9FA80721E5D8D0769AE8F3A742C98025CF0D7D5E069C49491481E89D'
    Assert-Hash $license 'CFC7749B96F63BD31C3C42B5C471BF756814053E847C10F3EB003417BC523D30'
    Assert-Hash (Join-Path $temporary 'minilm_v2.onnx') '6B7611561BEDE84D170A36B761E1568D1E2F5991047470185FB04C8BC0C2A11B'
    Assert-Hash (Join-Path $temporary 'minilm_v2.data') 'F3B7CAF86FA75B16E77A4074979A7DC9779442260974FE546C30846E89A8C0DF'
    if ($GraniteDirectory) {
        Assert-Hash (Join-Path $GraniteDirectory 'granite-static-128.onnx') '1C58F496EE1A473970C13404F7B88B39F2CE27CB93CC1D23128CAB397CD2C589'
        Assert-Hash (Join-Path $GraniteDirectory 'tokenizer.json') '4F2842D568E2724370AEC203652A42AC783C7937F8347A1A2CC7506D71F1582F'
        Assert-Hash (Join-Path $GraniteDirectory 'LICENSE') 'CFC7749B96F63BD31C3C42B5C471BF756814053E847C10F3EB003417BC523D30'
    }

    dotnet publish (Join-Path $PSScriptRoot 'FastMail.AI.Native.csproj') -c Release --self-contained false -p:RestoreLockedMode=true -o $out
    if ($LASTEXITCODE -ne 0) { throw 'No se pudo publicar el motor ARM64.' }
    New-Item -ItemType Directory -Force $models | Out-Null
    foreach ($name in 'vocab.txt', 'NOTICE.MiniLM-v2.txt', 'LICENSE.Apache-2.0.txt', 'minilm_v2.onnx', 'minilm_v2.data') {
        Copy-Item -LiteralPath (Join-Path $temporary $name) -Destination (Join-Path $models $name) -Force
    }
    if ($GraniteDirectory) {
        $granite = Join-Path $out 'granite'
        New-Item -ItemType Directory -Force $granite | Out-Null
        foreach ($name in 'granite-static-128.onnx', 'tokenizer.json', 'LICENSE') {
            Copy-Item -LiteralPath (Join-Path $GraniteDirectory $name) -Destination (Join-Path $granite $name) -Force
        }
    }
} finally {
    Get-ChildItem -LiteralPath $temporary -File | Remove-Item -Force
    Remove-Item -LiteralPath $temporary
}
