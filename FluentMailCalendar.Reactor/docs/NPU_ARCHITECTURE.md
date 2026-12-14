# Inteligencia artificial local en Pulse Mail

Pulse Mail mantiene su cliente de correo Rust con Windows Reactor, WinUI 3 y SQLite.
`FastMail.AI.Native` es un ejecutable C# ARM64 independiente. Usa Windows ML y ONNX
Runtime para operar MiniLM-v2 con QNN HTP. La vista **Configuración → Inteligencia
artificial local** ejecuta el benchmark en un hilo de trabajo. El ejecutable auxiliar
vive junto al cliente, en `npu`, y devuelve un diagnóstico JSON mediante una tubería
heredada. El cliente valida la política, el proveedor y el perfil antes de mostrar
un resultado verificado. La prueba tiene un plazo de 60 segundos.

La sección funciona con los mensajes sintéticos incluidos en el auxiliar. El motor
recibe rutas locales y el corpus; carece de acceso a la caché de correo, OAuth y las
claves de IA del cliente. El benchmark desactiva la telemetría de ONNX Runtime. La
preparación de QNN instalado añade la dependencia al proceso, y la adquisición de
un proveedor ausente requiere el comando explícito `probe --acquire`. No hay un
servidor HTTP de inferencia.

El paquete MSIX lleva el motor (`npu`) pero no el modelo: `tools/build-msix.ps1` quita
`npu\models`. El botón **Descargar modelo** de la misma tarjeta (`intelligence/npu_model.rs`)
baja el ZIP oficial de Qualcomm AI Hub y el vocabulario y las licencias de Hugging Face y
Apache, comprueba el SHA-256 de todo (los mismos valores que `Prepare-Npu.ps1`), extrae los
dos archivos con `tar.exe` y deja el conjunto en `%APPDATA%\FluentMailCalendarReactor\npu\models`.
Se monta en `models.partial` y solo se renombra al final, así que un fallo a medias no deja un
modelo roto. `npu.rs` usa esa carpeta y, si no está completa, la de junto a la app (compilaciones
de desarrollo preparadas con `Prepare-Npu.ps1`).

`QnnRuntime` selecciona el dispositivo y construye la sesión estricta. `MiniLm`
valida la firma del modelo, tokeniza y reutiliza una sesión para todas las
inferencias de la ejecución. El equipo conserva el contexto compilado si conoce
el controlador y la versión de QNN. El cliente guarda los perfiles y el contexto
en su directorio de datos, bajo `npu/diagnostics`.

## Clasificación y búsqueda de correo

Al activar **Clasificación y búsqueda por significado**, un hilo indexa el
correo descargado de las cuentas seleccionadas. Prioriza los mensajes recientes y
reutiliza una sesión NPU validada con una entrada sintética por proceso. El
auxiliar recibe lotes por su entrada estándar, devuelve vectores por la salida
estándar y deja de atender al cerrar Pulse Mail. Las trazas de validación solo
usan la entrada sintética.

SQLite guarda un vector por cuenta, mensaje y versión de modelo. El índice
descarta borradores, spam y papelera. Cambiar el asunto, la vista previa o el
cuerpo invalida el vector. El borrado de la caché o de una cuenta elimina sus
vectores. El texto enviado al motor incluye el asunto y el principio del cuerpo
descargado o de la vista previa. MiniLM procesa hasta 128 tokens por mensaje.

La Bandeja inteligente consulta el índice para sugerir temas cuando sus reglas
dejan el correo en **Otros**. Requiere similitud suficiente y separación entre
los dos primeros candidatos. Las prioridades, estados de conversación y
correcciones conservan la lógica existente. Los umbrales son heurísticos y no
se presentan como probabilidades.

**Buscar por significado** devuelve hasta 30 resultados ordenados por similitud.
Admite `cuenta:`, `desde:`, `hasta:` y `adjunto:sí/no` con texto libre.
Funciona en el modo sin conexión de la aplicación con el modelo y QNN
instalados. Se puede desactivar, excluir cuentas o borrar el índice desde
**Configuración → Inteligencia artificial local**.

[Instalación](WINDOWS_ML.md) · [Modelos](LOCAL_MODELS.md) · [Compatibilidad](QNN_COMPATIBILITY.md) · [Mediciones](NPU_BENCHMARKS.md)
