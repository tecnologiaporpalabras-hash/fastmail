# Windows ML en FastMail.AI.Native

El auxiliar usa .NET 10 ARM64 y la edición autocontenida de Windows ML
`Microsoft.Windows.AI.MachineLearning 2.6.93`, que incluye ONNX Runtime 1.30.1.
El catálogo de proveedores acelerados requiere Windows 11 24H2. NuGet fija
versiones y hashes en `packages.lock.json`. La publicación conserva las licencias
de Windows ML y Tokenizers. [Instalación oficial](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/distributing-your-app?tabs=csharp) · [Paquete 2.6.93](https://www.nuget.org/packages/Microsoft.Windows.AI.MachineLearning/2.6.93)

Desde la raíz del repositorio, prepara el auxiliar junto a la compilación ARM64.
El parámetro autoriza descargar el artefacto de Qualcomm, su vocabulario y las
licencias. Para reutilizar los archivos oficiales, pasa `-ModelArchive` con el ZIP
y coloca junto a él `vocab.txt`, `NOTICE.MiniLM-v2.txt` y `LICENSE.Apache-2.0.txt`.

```powershell
dotnet build .\FluentMailCalendar.Reactor.sln -c Release -p:Platform=ARM64
$app = '.\artifacts\FluentMailCalendar.Reactor\Release\ARM64'
.\FastMail.AI.Native\Prepare-Npu.ps1 -Destination "$app\npu" -DownloadModel
& "$app\npu\FastMail.AI.Native.exe" probe
```

Para añadir Granite 97M al paquete ARM64, prepara sus archivos según la
[evaluación de Granite](GRANITE_EVALUATION.md) y añade
`-GraniteDirectory .\granite-preparado` a la llamada a `Prepare-Npu.ps1`.

Si el catálogo indica que QNN está ausente, `probe --acquire` autoriza instalarlo.
Una vez instalado, abre **Configuración → Inteligencia artificial local →
Probar NPU**. También puedes ejecutar el auxiliar directamente.

```powershell
& "$app\npu\FastMail.AI.Native.exe" benchmark "$app\npu\models" '.\artifacts\FastMail.AI.Native\bench'
& "$app\npu\FastMail.AI.Native.exe" negative-test
```

## Referencias consultadas

| Proyecto | Aplicación en esta hoja de ruta |
|---|---|
| [Windows ML Samples](https://github.com/microsoft/WindowsML/tree/main/Samples) | Catálogo, selección explícita de dispositivo y APIs de compilación. |
| [AI Dev Gallery](https://github.com/microsoft/ai-dev-gallery) y [Windows App SDK Samples](https://github.com/microsoft/WindowsAppSDK-Samples/tree/main/Samples) | Patrones de preparación de modelos Windows AI y UI WinUI. |
| [Qualcomm AI Hub Models](https://github.com/qualcomm/ai-hub-models) y [ficha de MiniLM-v2](https://huggingface.co/qualcomm/MiniLM-v2) | Exportación W8A16 y contrato de entradas y salidas. |
| [ONNX Runtime](https://onnxruntime.ai/docs/) y [QNN EP](https://onnxruntime.ai/docs/execution-providers/QNN-ExecutionProvider.html) | Sesión estricta, HTP, cuantización de E/S y perfil. |
| [ONNX Runtime GenAI](https://onnxruntime.ai/docs/genai/) y [receta de Windows ML CLI](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/command-line/samples/generative-model-bundle) | Candidatos para comprobar por separado el prefill y la generación de tokens. |
| [Olive](https://microsoft.github.io/Olive/) y [Windows ML CLI](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/command-line/tutorials/build-existing-model) | Preparación y cuantización de otros modelos ONNX, con calibración representativa. |
| [UniLM / MiniLM](https://github.com/microsoft/unilm/tree/master/minilm) | Arquitectura y entrenamiento de la familia MiniLM. |

[Phi Silica](https://learn.microsoft.com/en-us/windows/ai/apis/phi-silica) requiere
identidad de paquete, `systemAIModels`, disponibilidad del modelo y configuración de
Windows. Su prueba pertenece a la fase generativa. La disponibilidad de la API por
sí sola no acredita una sesión QNN HTP.
