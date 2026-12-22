<#
.SYNOPSIS
  Crea el paquete MSIX de Pulse Mail para subirlo a la Microsoft Store.

.DESCRIPTION
  Compila la app en Release (salvo con -SkipBuild), junta el ejecutable, el runtime de Windows App SDK,
  el manifiesto y los iconos de package\Assets, genera resources.pri (para que Windows elija el icono
  de cada escala) y empaqueta con MakeAppx. Con varias plataformas, además las agrupa en un .msixbundle.

  El paquete sale sin firmar: la Store lo firma al publicarlo. Para instalarlo en tu equipo antes,
  hay que firmarlo con un certificado de prueba cuyo sujeto coincida con -Publisher.

.EXAMPLE
  .\tools\build-msix.ps1 -IdentityName "12345Nombre.FluentMail" -Publisher "CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX" -PublisherDisplayName "Tu nombre"
#>
param(
    # Los tres valores salen del Centro de partners: Administración del producto > Identidad del producto.
    [string]$IdentityName = '64881Luskao.PulseMail',
    [string]$Publisher = 'CN=DB0BB816-1A30-4B49-A152-2B18E749B5C6',
    [string]$PublisherDisplayName = 'Luskao',
    [ValidateSet('ARM64', 'x64')]
    [string[]]$Platforms = @('ARM64', 'x64'),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$project = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent $project
$output = Join-Path $repo 'artifacts\msix'

# La Store exige que la cuarta cifra de la versión sea 0.
$cargoVersion = (Select-String -Path (Join-Path $project 'Cargo.toml') -Pattern '^version\s*=\s*"([0-9.]+)"').Matches[0].Groups[1].Value
$version = "$cargoVersion.0"

$kits = 'C:\Program Files (x86)\Windows Kits\10\bin'
$sdk = Get-ChildItem $kits -Directory | Where-Object { $_.Name -match '^10\.' } | Sort-Object Name -Descending |
    ForEach-Object { foreach ($arch in 'arm64', 'x64', 'x86') { Join-Path $_.FullName $arch } } |
    Where-Object { Test-Path (Join-Path $_ 'makeappx.exe') } | Select-Object -First 1
if (-not $sdk) { throw 'No se encontró MakeAppx: instala el Windows SDK.' }
$makeappx = Join-Path $sdk 'makeappx.exe'
$makepri = Join-Path $sdk 'makepri.exe'

function Get-PeMachine([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    $reader = [IO.BinaryReader]::new($stream)
    try {
        $stream.Position = 0x3c
        $stream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Cabecera PE inválida: $Path" }
        return $reader.ReadUInt16()
    } finally {
        $reader.Dispose()
    }
}

New-Item -ItemType Directory -Force $output | Out-Null
$stagingRoot = (Resolve-Path -LiteralPath $output).ProviderPath
if ((Get-Item -LiteralPath $stagingRoot).Attributes -band [IO.FileAttributes]::ReparsePoint) {
    throw "La carpeta de salida MSIX es un enlace: $stagingRoot"
}

function Remove-StagingDirectory([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $resolved = (Resolve-Path -LiteralPath $Path).ProviderPath
    $item = Get-Item -LiteralPath $resolved
    if (-not $resolved.StartsWith("$stagingRoot\", [StringComparison]::OrdinalIgnoreCase) -or
        -not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "La carpeta temporal MSIX queda fuera de su destino: $resolved"
    }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}

$packages = @()
foreach ($platform in $Platforms) {
    if (-not $SkipBuild) {
        dotnet build (Join-Path $repo 'FluentMailCalendar.Reactor.sln') -c Release "-p:Platform=$platform" -nologo -v:quiet
        if ($LASTEXITCODE -ne 0) { throw "Falló la compilación para $platform (¿está la app abierta?)." }
    }
    $app = Join-Path $repo "artifacts\FluentMailCalendar.Reactor\Release\$platform"
    if (-not (Test-Path (Join-Path $app 'fluent-mail-calendar-reactor.exe'))) { throw "No está compilada la app en $app." }
    $machine = if ($platform -eq 'ARM64') { 0xAA64 } else { 0x8664 }
    foreach ($name in 'fluent-mail-calendar-reactor.exe', 'Microsoft.ui.xaml.dll', 'Microsoft.Web.WebView2.Core.dll') {
        if ((Get-PeMachine (Join-Path $app $name)) -ne $machine) {
            throw "$name no corresponde a $platform. Vuelve a compilar el runtime de esa plataforma."
        }
    }

    $layout = Join-Path $output "layout-$platform"
    Remove-StagingDirectory $layout
    Copy-Item -Recurse $app $layout
    # El modelo MiniLM-v2 (90 MB) no va en el paquete: la app lo descarga desde Configuración si se
    # activa la IA local. El motor de la carpeta npu sí va.
    Remove-StagingDirectory (Join-Path $layout 'npu\models')
    # Los simbolos de depuracion no hacen falta para ejecutar y llevan rutas de este equipo.
    Get-ChildItem -LiteralPath $layout -Recurse -File -Filter '*.pdb' | Remove-Item -Force
    Copy-Item -Recurse (Join-Path $project 'package\Assets') (Join-Path $layout 'Assets')

    $manifest = (Get-Content -Raw -Encoding UTF8 (Join-Path $project 'package\Package.appxmanifest')).
        Replace('{IdentityName}', [Security.SecurityElement]::Escape($IdentityName)).
        Replace('{Publisher}', [Security.SecurityElement]::Escape($Publisher)).
        Replace('{PublisherDisplayName}', [Security.SecurityElement]::Escape($PublisherDisplayName)).
        Replace('{Version}', $version).
        Replace('{Architecture}', $platform.ToLowerInvariant())
    [IO.File]::WriteAllText((Join-Path $layout 'AppxManifest.xml'), $manifest, [Text.UTF8Encoding]::new($false))

    # resources.pri: sin él, Windows no sabe que Square44x44Logo.png tiene versiones por escala y tamaño.
    # La app ya trae uno con los recursos de WinUI. Se indexan solo los iconos y se fusionan con ese:
    # indexar toda la carpeta duplicaría los recursos de WinUI y MakePri falla (PRI277).
    $priConfig = Join-Path $output "priconfig-$platform.xml"
    $priInput = Join-Path $output "pri-$platform"
    Remove-StagingDirectory $priInput
    New-Item -ItemType Directory $priInput | Out-Null
    Copy-Item -Recurse (Join-Path $project 'package\Assets') (Join-Path $priInput 'Assets')
    Copy-Item (Join-Path $app 'resources.pri') (Join-Path $priInput 'winui.pri')
    & $makepri createconfig /cf $priConfig /dq es-ES /pv 10.0.0 /o | Out-Null
    # Sin <packaging>, todo queda en un solo resources.pri: los .pri sueltos por idioma o escala solo
    # sirven en paquetes de recursos aparte, y aquí harían desaparecer los iconos de 125 a 400 %.
    $config = Get-Content -Raw $priConfig
    [IO.File]::WriteAllText($priConfig, ($config -replace '(?s)<packaging>.*?</packaging>', ''), [Text.UTF8Encoding]::new($false))
    & $makepri new /pr $priInput /cf $priConfig /mn (Join-Path $layout 'AppxManifest.xml') /of (Join-Path $layout 'resources.pri') /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'MakePri no pudo generar resources.pri.' }
    Remove-StagingDirectory $priInput

    $package = Join-Path $output "PulseMail_${version}_$platform.msix"
    & $makeappx pack /d $layout /p $package /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx no pudo crear $package." }
    $packages += $package
    Write-Host "Paquete: $package"
}

if ($packages.Count -gt 1) {
    $bundleDir = Join-Path $output 'bundle'
    Remove-StagingDirectory $bundleDir
    New-Item -ItemType Directory $bundleDir | Out-Null
    $packages | ForEach-Object { Copy-Item $_ $bundleDir }
    $bundle = Join-Path $output "PulseMail_$version.msixbundle"
    & $makeappx bundle /d $bundleDir /p $bundle /bv $version /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'MakeAppx no pudo crear el bundle.' }
    Write-Host "Bundle: $bundle"
}
