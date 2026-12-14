# IBM Granite 97M Multilingual R2 en Pulse Mail

Pulse Mail 0.2.26 usa Granite para la búsqueda por significado del correo descargado
en ARM64. El resultado indica el motor que se ha usado. La configuración de Inteligencia
artificial local muestra el progreso del índice. Para buscar se usa MiniLM-v2 mientras el índice
de Granite se completa para las cuentas incluidas en la consulta. La Bandeja inteligente aplica
las sugerencias de temas de MiniLM-v2 desde su propio índice.

## Evaluación en Snapdragon X2 Elite

Se probaron 18 pasajes y 24 consultas sintéticas de correo en español e inglés. En 18 consultas
el idioma del pasaje esperado era distinto del idioma de la consulta. El perfil de Granite
atribuyó las 42 inferencias a QNN HTP. ONNX Runtime 1.30.1 con QNN 2.2510.57.0 rechazó el grafo
de control diseñado para requerir fallback a CPU.

| Modelo | Primero | Entre los tres primeros | Cruces acertados en primer lugar | Mediana de inferencia |
|---|---:|---:|---:|---:|
| MiniLM-v2 W8A16 | 7/24 | 10/24 | 2/18 | 2,87 ms |
| Multilingual E5 Small, FP16 HTP permitido | 6/24 | 8/24 | 2/18 | 4,29 ms |
| IBM Granite 97M Multilingual R2, FP16 HTP permitido | 24/24 | 24/24 | 18/18 | 4,61 ms |

La mediana mide solo la inferencia. Las posiciones miden relevancia en este corpus sintético.
La aplicación puntúa los mensajes del índice de Granite mediante coseno y muestra hasta 30
resultados. El grafo usa 128 posiciones, con los tokens especiales incluidos.

## Preparar el modelo y repetir la prueba

Descarga [onnx/model.onnx, tokenizer.json y LICENSE de IBM](https://huggingface.co/ibm-granite/granite-embedding-97m-multilingual-r2/tree/d0638e6c9b1f30388df3fd3187951b547c422883)
y guárdalos como `model.onnx`, `tokenizer.json` y `LICENSE` dentro de `granite-original`.
La preparación usa `onnx==1.23.2`, `numpy==2.5.5` y `tokenizers==0.23.3`.
El script verifica los SHA-256 de los archivos de entrada y adapta el grafo para la NPU.

```powershell
python .\FastMail.AI.Native\Prepare-Granite.py .\granite-original .\granite-preparado
Copy-Item .\granite-original\tokenizer.json, .\granite-original\LICENSE .\granite-preparado
dotnet build .\FastMail.AI.Native\FastMail.AI.Native.csproj -c Release -p:RestoreLockedMode=true
$worker = '.\FastMail.AI.Native\bin\Release\net10.0-windows10.0.26100.0\win-arm64\FastMail.AI.Native.exe'
& $worker granite-eval .\granite-preparado\granite-static-128.onnx .\granite-preparado\synthetic-cases.json .\granite-perfiles
```

Para empaquetar el motor junto al ejecutable ARM64, ejecuta `Prepare-Npu.ps1`
con `-Destination` apuntando a la carpeta `npu` junto a Pulse Mail y
`-GraniteDirectory .\granite-preparado`. El script valida el grafo preparado y el
tokenizador antes de copiarlos. La preparación de MiniLM sigue admitiendo
`-ModelArchive` o `-DownloadModel`.
