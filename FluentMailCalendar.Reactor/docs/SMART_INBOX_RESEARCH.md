# Smart Inbox: investigación de repositorios

Fecha: 4 de diciembre de 2026. Clones superficiales (`--depth 1`) en una carpeta temporal fuera del
proyecto; no se ejecutó nada de ellos. Licencia leída con la API de GitHub y, en los dudosos, en el
propio `LICENSE`.

**Punto de partida de la decisión:** esta app es Rust + WinUI 3 (Windows Reactor), sin Node ni
navegador permanente. Lo reutilizable de verdad es lógica (reglas, esquemas, prompts propios,
tests) y, en el caso de EmailOps, código Rust. Los componentes React/TypeScript solo sirven como
referencia de comportamiento.

## Resumen

| Repositorio | Commit | Lenguaje | Licencia | Uso |
| --- | --- | --- | --- | --- |
| elie222/inbox-zero | `21a33f1b36` | TypeScript | AGPL-3.0 **+ restricciones comerciales** | Solo referencia funcional. No copiar código ni prompts. |
| emailops/emailops | `9af1a87d1e` | **Rust** (Tauri) | Apache-2.0 | La más reutilizable: misma tecnología. |
| avihaymenahem/velo | `ec47a7a509` | TypeScript (Tauri) | Apache-2.0 | Portar a Rust la lógica de reglas, con atribución. |
| nathangrove/signalbox | `e1a884fbbb` | TypeScript + Python | MIT | Idea de clasificador entrenado; no encaja (Docker, Postgres, XGBoost). |
| intelliswarm-ai/intelli-mailbox | `0c2db632ff` | Java | Apache-2.0 | Sin revisar en detalle: Java + Ollama, nada portable directamente. |
| Reaper1994/sift | `fd84cc4bd6` | Go | **Sin licencia** | Solo ideas. Sin licencia, el código no se puede reutilizar. |
| codefuturist/email-mcp | `7d31cd5eac` | TypeScript | LGPL-3.0 | Referencia para la fase MCP; el servidor MCP propio se hará en Rust. |
| Franck-T/gmail_classifier | `3249bd163c` | Python | **Sin licencia** | Descartado. |
| huggingface/transformers.js | `367b140f27` | JavaScript | Apache-2.0 | No encaja en el proceso nativo; los mismos modelos ONNX se pueden usar desde Rust. |

## Inbox Zero

- **Licencia:** el `LICENSE` es AGPL-3.0 con términos añadidos: prohíbe usarlo o derivarlo en un
  producto que se venda sin permiso escrito de Inbox Zero Inc., y exige licencia de empresa a
  organizaciones con 5 o más usuarios. **Conclusión: ni código ni prompts.** Solo ideas, que no
  están protegidas.
- **Ideas que se implementarán de forma independiente:**
  - Reglas en lenguaje natural («si me piden una reunión, propón huecos») que el modelo solo
    *elige*; las acciones las ejecuta y autoriza el código.
  - «Reply Zero»: dos estados derivados de la conversación, *requiere respuesta* y *esperando
    respuesta*.
  - Bloqueo de correo en frío y baja masiva de newsletters.
  - Probar una regla contra correos ya recibidos antes de activarla (modo simulación).
- **Riesgo:** mantenimiento alto y producto web (Next.js, Postgres, Redis); nada transferible.

## EmailOps (Rust, Apache-2.0)

Archivos revisados:

- `src-tauri/src/services/classification.rs` (2.268 líneas): clasificación en **dos dimensiones**
  (intención y tema) con listas configurables, reglas por remitente y asunto con comodines
  (`glob_to_regex`), reglas sembradas por cuenta, reclasificación de los correos afectados al
  cambiar una regla (`find_emails_matching_rule`, `reclassify_affected_emails`), normalización de
  etiquetas que el modelo inventa (`normalise_labels`) y extracción de JSON tolerante.
- `src-tauri/src/ai/prompt_guard.rs`: encierra el correo en `<UNTRUSTED_EMAIL>`, neutraliza los
  delimitadores dentro del texto y rompe los tokens de control del modelo (`<|im_end|>`…) con un
  espacio de anchura cero. Lo segundo hace falta al ejecutar el modelo dentro del proceso
  (llama.cpp); con Ollama o DeepSeek lo aplica su propia plantilla.
- `src-tauri/src/services/lenses/`: vistas tabulares extraídas por IA (por ejemplo, un registro
  de facturas) con un planificador puro `scope.rs` sobre SQLite. Es el mismo concepto que las
  «vistas como consulta» del Split Inbox.
- `src-tauri/src/services/junk/` (`signals.rs`, `verdict.rs`, `lookalike.rs`, `auth.rs`):
  veredicto de spam con señales deterministas y comprobación de autenticación (SPF/DKIM/DMARC).
- `src-tauri/src/services/tag_priority.rs`: prioridad aprendida por etiqueta a partir de la
  actividad del usuario.
- `src-tauri/src/ai/model_catalog.rs` y `MODEL_LICENSES.md`: catálogo de modelos GGUF con tamaño,
  sha256 y licencia; embeddings por defecto `nomic-embed-text-v1.5` (84 MB, Apache-2.0).
- Dependencias: `rusqlite` con `refinery` para migraciones y `llama-cpp-2` (llama.cpp embebido,
  opcional).

**Reutilizable directamente (con aviso de copyright y `NOTICE`):** `prompt_guard.rs`, que es puro y
no depende de nada. También la forma de `normalise_labels` y de `glob_to_regex`.

**Requiere adaptación:** el esquema de reglas y la reclasificación, que dependen de su `Database`.
Aquí todavía no hay SQLite (la caché es JSON por cuenta).

**Mejor de forma independiente:** sincronización y proveedores, que esta app ya tiene.

**Riesgo:** proyecto activo pero pequeño (62 estrellas). Copiar piezas sueltas es mejor que
depender de él como crate.

## Velo (TypeScript, Apache-2.0)

- `src/services/categorization/ruleEngine.ts` (152 líneas, puro): categoría por capas. Primero las
  etiquetas `CATEGORY_*` de Gmail, después dominios de redes sociales y de plataformas de
  newsletter, los prefijos del remitente (`noreply`, `billing`, `marketing`…) y, por último, la
  cabecera `List-Unsubscribe`. **Se portará a Rust** en `intelligence/rules.rs` con atribución.
- `src/services/db/smartFolders.ts` y `src/services/search/smartFolderQuery.ts`: carpetas
  inteligentes como consultas guardadas. Sirven de referencia para el Split Inbox.
- `src/services/ai/taskExtraction.ts` y `writingStyleService.ts`: referencia para la detección de
  tareas y el perfil de estilo.
- `src/components/email/CategoryTabs.tsx`: pestañas por categoría con contador. Solo referencia
  visual: la UI aquí es WinUI.

## Signalbox (MIT)

Clasificador con `sentence-transformers` y XGBoost, entrenado con las etiquetas del usuario y
servido por un servicio Python en Docker. La idea es buena para la etapa D (embeddings más
correcciones como ejemplos), pero la infraestructura no cabe en una app de escritorio.
Implementarlo de forma independiente: vecinos más cercanos sobre embeddings locales, sin entrenar.

## Sift (sin licencia)

Go. Según su README, redacta datos personales antes de clasificar, pide respuestas tipadas, solo
añade categorías y marcas (nunca mueve, borra ni responde), y tiene una etiqueta «Review» para lo
que el modelo no decide con seguridad. Además arranca en modo de prueba (*dry-run*) antes de
actuar. Son buenas ideas y ya están en el diseño; sin licencia no se toca su código.

## Transformers.js y la etapa B (clasificación local)

Transformers.js ejecuta modelos ONNX en JavaScript (WASM o WebGPU). Aquí el único JavaScript es el
WebView2 del lector, que solo existe mientras se lee un mensaje. Clasificar en segundo plano
exigiría un WebView oculto permanente (unos 100 MB) o Node. **Decisión: no usar Transformers.js.**

Alternativas en Rust, de menos a más dependencias:

1. **Embeddings por Ollama** (`/v1/embeddings`, ya implementado en `openai_compat.rs`). No añade
   dependencias. El usuario instala el modelo (`ollama pull embeddinggemma` o
   `nomic-embed-text`), lo que cuenta como consentimiento explícito. La clasificación se hace por
   similitud con ejemplos de cada categoría, que pueden ser correcciones del usuario.
   **Elegida para empezar.**
2. **`ort` (ONNX Runtime para Rust)** con los mismos modelos que usaría Transformers.js. Tiene
   binarios para Windows x64 y ARM64 y aceleración DirectML, el equivalente nativo de WebGPU.
   Añade unos 15-30 MB de runtime. Candidatos:
   - `MoritzLaurer/mDeBERTa-v3-base-xnli-multilingual-nli-2mil7`: zero-shot por NLI, unos 280 M
     de parámetros. Hace una pasada por categoría, así que 14 categorías son 14 inferencias por
     correo; probablemente lento en CPU (sin medir).
   - `Horizon-Labs/multilingual-zeroshot-small` y `-base`: **licencia y rendimiento por
     verificar** antes de incluirlos.
3. **`llama-cpp-2` embebido**, como EmailOps: modelo generativo dentro del proceso, sin Ollama.
   Tiene la mayor complejidad de compilación (CMake, y ARM64 en Windows por comprobar).

Ninguna cifra de latencia o memoria de esta sección está medida en este equipo. La fase 2 incluye
medirlas con el conjunto sintético antes de elegir entre 1 y 2.

## Dependencias nuevas previstas

| Fase | Dependencia | Motivo |
| --- | --- | --- |
| 1 (Smart Inbox) | `rusqlite` con `bundled` | Persistir análisis y correcciones, FTS5 para buscar. También resuelve la limitación «la búsqueda solo cubre lo cargado». |
| 2 | ninguna (Ollama) o `ort` | Etapa B, según la medición. |

## Complejidad relativa

| Pieza | Complejidad | Origen |
| --- | --- | --- |
| Reglas por capas con cabeceras | Baja | Velo (portar) y propias |
| Persistencia en SQLite | Media | Propia (EmailOps como guía) |
| Split Inbox con vistas como consulta | Media | Propia (Velo como guía) |
| Etapa B con embeddings | Media | Propia |
| Correcciones y preferencias | Media | Propia |
| Reglas en lenguaje natural con simulación | Alta | Idea de Inbox Zero, implementación propia |
