# Modelos locales

| Modelo | Estado |
|---|---|
| [Qualcomm MiniLM-v2](https://huggingface.co/qualcomm/MiniLM-v2) | Validado en el X2 Elite con el artefacto oficial W8A16 0.68.0, QAIRT 2.51 y 384 dimensiones. Apache-2.0. |
| [Multilingual E5 Small](https://huggingface.co/intfloat/multilingual-e5-small) | Encoder y pooling verificados en QNN HTP en el X2 Elite. La comparación sintética favorece a MiniLM para el índice activo. [Evaluación](E5_EVALUATION.md). |
| [DistilBERT](https://huggingface.co/distilbert/distilbert-base-uncased) | Candidato para ajuste supervisado de clasificación multietiqueta. Se necesita un corpus etiquetado y un pipeline de entrenamiento independiente. |
| [Qwen3 0.6B](https://huggingface.co/Qwen/Qwen3-0.6B) | Candidato generativo. La autorización NPU exige perfilar prefill y decodificación con el bundle compilado para QNN. |
| [Phi Silica](https://learn.microsoft.com/en-us/windows/ai/apis/phi-silica) | Candidato gestionado por Windows para texto. Requiere validar disponibilidad, identidad, permisos y política de aceleración. |

El [export de Qualcomm](https://huggingface.co/qualcomm/MiniLM-v2/blob/debe3a00a91cfe56077e99b2468db2b709499145/release_assets.json)
recibe IDs y máscara `int32[1,128]`. El vocabulario WordPiece procede de la revisión
`1110a243fdf4706b3f48f1d95db1a4f5529b4d41` de
[all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2).
La salida `uint16[1,384]` se interpreta según la escala
`6.748073701601243e-06` y el punto cero `34199` publicados en los metadatos del
artefacto. El host convierte el vector y calcula similitud coseno. Las operaciones
del grafo, incluida su cuantización de E/S, quedan en la sesión estricta.

La instalación verifica los SHA-256 del ZIP, ONNX, pesos y vocabulario. El auxiliar
vuelve a validar los archivos de inferencia antes de compilar o cargar el modelo.
El perfil sintético muestra una diferencia de calidad entre español e inglés que
motiva la evaluación de E5 antes de activar la clasificación automática.
