# Evaluación local de Multilingual E5 Small

Se evaluó el [export oficial MIT de intfloat](https://huggingface.co/intfloat/multilingual-e5-small/tree/614241f622f53c4eeff9890bdc4f31cfecc418b3/onnx)
en un Snapdragon X2 Elite con Windows ML, ONNX Runtime 1.30.1 y QNN 2.2510.57.0.
El modelo preparado fija los tensores de entrada en `[1,128]`. El grafo incluye
el promedio con máscara y la normalización L2, y devuelve 384 dimensiones.
El corpus usa el tokenizador publicado por intfloat y antepone `query:` o
`passage:` según el tipo de texto.

La sesión solo registra QNN HTP. Tiene el fallback a CPU desactivado y el perfil
atribuyó los 42 eventos de ejecución de cada prueba a QNN. Se comparó el mismo
corpus con MiniLM-v2 en el mismo equipo. Contiene 18 pasajes y 24 consultas
sintéticas en español e inglés, con 18 cruces de idioma. Cada consulta tiene un
pasaje de referencia. Se mide si ese pasaje aparece primero o entre los tres
primeros al ordenar por similitud.

| Modelo y configuración | Primero | Entre los tres primeros | Cruces acertados en primer lugar | Mediana de inferencia |
|---|---:|---:|---:|---:|
| MiniLM-v2 W8A16 | 7/24 | 10/24 | 2/18 | 2,87 ms |
| E5 estático con FP16 HTP permitido | 6/24 | 8/24 | 2/18 | 4,29 ms |
| E5 estático con FP16 HTP desactivado | 6/24 | 8/24 | 2/18 | 3,20 ms |

Pulse Mail conserva MiniLM en el índice activo. Este protocolo E5 demuestra
compatibilidad de ejecución en el equipo, y en este corpus MiniLM recuperó más
pasajes con menor latencia. Las cifras de calidad corresponden al corpus
sintético. La comparación de latencia se realizó con una ejecución por texto y
excluye compilación, tokenización y clasificación. El rendimiento con corpus
reales y la cuantización calibrada requieren pruebas propias.

## Repetir la prueba

Guarda `onnx/model.onnx` y `tokenizer.json` de la revisión
`614241f622f53c4eeff9890bdc4f31cfecc418b3` de intfloat en una carpeta local.
El script comprueba sus SHA-256 y requiere `onnx==1.23.2` y
`tokenizers==0.23.3`. El modelo original pesa aproximadamente 470 MB.

```powershell
python .\FastMail.AI.Native\Prepare-E5.py .\e5-original .\e5-prueba
dotnet build .\FastMail.AI.Native\FastMail.AI.Native.csproj -c Release -p:RestoreLockedMode=true
$worker = '.\FastMail.AI.Native\bin\Release\net10.0-windows10.0.26100.0\win-arm64\FastMail.AI.Native.exe'
& $worker e5-eval .\e5-prueba\e5-static-128.onnx .\e5-prueba\synthetic-cases.json .\e5-perfiles
& $worker e5-eval .\e5-prueba\e5-static-128.onnx .\e5-prueba\synthetic-cases.json .\e5-perfiles --fp32
& $worker minilm-eval .\artifacts\PulseMail\0.2.25\ARM64\npu\models .\e5-prueba\synthetic-cases.json .\e5-perfiles
```
