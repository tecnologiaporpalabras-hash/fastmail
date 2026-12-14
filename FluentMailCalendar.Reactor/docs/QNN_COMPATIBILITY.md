# Compatibilidad QNN y política NpuOnly

El equipo de la prueba es un Snapdragon X2 Elite X2E78100 con Windows 11 compilación
28120, Hexagon NPU y controlador 30.0.226.0. Windows ML registró QNN
2.2510.57.0 y ONNX Runtime enumeró dispositivos QNN de tipo NPU y GPU.
El motor selecciona explícitamente el dispositivo NPU. El X Elite figura como
candidato en la ficha de Qualcomm y necesita una ejecución equivalente en ese
equipo para validarse en Pulse Mail. [Requisitos de Windows ML](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/supported-execution-providers)

La sesión solo añade QNN, con `backend_type=htp`,
`session.disable_cpu_ep_fallback=1` y `offload_graph_io_quantization=0`.
Un estado de catálogo correcto solo acredita disponibilidad. El estado
`verified` exige una inferencia real con perfil ONNX Runtime y atribución QNN en
todos los eventos de ejecución del grafo. El ONNX de prueba con `NonZero` y
salida dinámica debe ser rechazado con el fallback desactivado.
[Opciones QNN](https://onnxruntime.ai/docs/execution-providers/QNN-ExecutionProvider.html)

En esta combinación, la consulta C# independiente
`GetModelCompatibilityForEpDevices` produjo una excepción nativa
`0xC0000005` dentro de ONNX Runtime. La versión actual deja la validación del
contexto al cargador de la sesión estricta. Guarda el contexto únicamente
después de una ejecución con perfil válido, y comprueba su hash antes de
reutilizarlo. La clave incorpora modelo, versiones de runtime y proveedor,
controlador, dispositivo y Windows. Este QNN acepta el contexto cargado y lo
califica como subóptimo. [Compatibilidad de contextos EP](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/model-compilation)
