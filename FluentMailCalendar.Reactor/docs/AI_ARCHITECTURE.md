# Intelligence: arquitectura

Intelligence es la IA opcional del cliente. Está desactivada por defecto y, sin ella, la app funciona
exactamente igual. Ningún fallo de IA bloquea la lectura ni el envío: todo se ejecuta en hilos y
los errores solo aparecen en la tarjeta de la IA.

## Decisiones

| Decisión | Motivo |
| --- | --- |
| **DeepSeek como proveedor principal** | Precio: con `deepseek-flash` sin razonamiento, resumir un correo (≈1.000 tokens de entrada y ≈400 de salida) cuesta menos de 0,001 USD a tarifa normal. |
| **Un solo cliente compatible con OpenAI** | DeepSeek, Ollama, LM Studio y casi todos los demás hablan `/chat/completions`. Un cliente cubre a todos; las diferencias van en `chat_body`. |
| **Modelo local pequeño, opcional** | Para lo confidencial (`qwen3:0.6b` en Ollama, unos 500 MB) y para los embeddings, porque **DeepSeek no ofrece endpoint de embeddings**. |
| **Reglas antes que modelos** | Lo evidente (facturas, notificaciones, newsletters) se resuelve gratis, al instante y con explicación. |
| **Autorización en código, no en el modelo** | El modelo no tiene herramientas en esta fase. Qué cuenta va a local, el presupuesto y las acciones los decide el código. |
| **Sin ureq compartido con Graph** | Una respuesta lenta del modelo no debe ocupar el agente HTTP de la sincronización. |

## Módulos

```
src/intelligence/
  mod.rs            AiSettings, enrutado por tarea y cuenta, analyze_message, test_connection
  provider.rs       trait AiProvider, ProviderKind, Capabilities, ChatRequest/Response, Usage
  openai_compat.rs  cliente HTTP; validación de URL (anti-SSRF); errores legibles
  context.rs        quita citas, recorta y encierra el correo como dato no confiable
  rules.rs          clasificación determinista (etapa A)
  summary.rs        prompt, parseo del JSON y verificación de citas e importes
  compose.rs        reescritura y texto de respuesta para revisión
  usage.rs          tarifas, coste, consumo mensual y presupuesto
src/store/ai.rs     estado y acciones (hilos, guardar clave, consumo)
src/ai_views.rs     configuración, resumen, respuestas y asistente de escritura
```

`intelligence/` no conoce la interfaz ni el disco: recibe datos y devuelve resultados, así que se
prueba sin ventana ni red (incluido un servidor HTTP falso en `127.0.0.1`).

## Proveedores

| Proveedor | Texto | JSON | Herramientas | Embeddings | Clave |
| --- | --- | --- | --- | --- | --- |
| DeepSeek (`https://api.deepseek.com`) | sí | sí | sí | **no** | sí |
| Ollama (`http://localhost:11434/v1`) | sí | sí | según modelo | sí | no |
| LM Studio (`http://localhost:1234/v1`) | sí | sí | según modelo | sí | no |
| Otro compatible con OpenAI | sí | no se asume | no se asume | no se asume | sí |

Modelos por defecto (diciembre de 2026, de `GET /models` y de la página de precios de DeepSeek):

- `deepseek-flash` (V4.1 Flash): resumir y clasificar. Se envía `reasoning_effort: "none"`, porque
  razonar encarece y retrasa sin mejorar estas tareas.
- `deepseek-v4-pro`: redactar.
- Local: `qwen3:0.6b` para texto, `embeddinggemma` para embeddings. Se pueden cambiar.

DeepSeek cobra la mitad fuera del horario punta (01:00–04:00 y 06:00–10:00 UTC, de lunes a
viernes). El coste se estima siempre con la tarifa normal para no quedarse corto.

## Flujo de «Resumir»

1. El usuario pulsa **Resumir** en el lector. No se analiza nada por iniciativa propia (nivel 1, «Asistente»).
2. `store::ai::analyze_selected` toma el mensaje y el cuerpo ya descargado, y lanza un hilo.
3. `route()` decide el modelo: local si la cuenta es confidencial o si el modo es «solo local».
4. Si el destino es remoto y se ha superado el presupuesto del mes, se para ahí.
5. `context::message_block`: sin historial citado, como mucho 12.000 caracteres y entre
   `<<<CORREO>>>` y `<<<FIN CORREO>>>`, con esas marcas neutralizadas dentro del texto.
6. Una sola petición devuelve resumen, puntos con cita literal, categoría, prioridad, si requiere
   respuesta, fecha límite, importes y acciones.
7. `summary::parse_insight` comprueba en código:
   - cada cita existe en el correo; si no, el punto se muestra con ⚠;
   - los importes que no aparecen en el texto se descartan;
   - una fecha que no es AAAA-MM-DD se descarta;
   - si una regla decidió la categoría, la regla manda sobre el modelo.
8. Se registra el consumo en `ai-usage.json` y se muestra la tarjeta, plegable.

## Seguridad

- **Clave de API:** cifrada con DPAPI en `secrets/ai-provider.bin`, nunca en `settings.json`. Solo
  se descifra en el hilo que hace la petición.
- **URL:** los proveedores locales solo pueden usar `localhost`, `127.0.0.1` o `[::1]`. Su cliente
  no usa proxy ni sigue redirecciones. Los proveedores remotos usan HTTPS, salvo un servicio
  compatible configurado expresamente en loopback.
- **Prompt injection:** el correo va delimitado y el prompt de sistema dice que es dato. Además, y
  esto es lo que de verdad protege, el modelo no tiene herramientas ni puede actuar. Si el correo
  contiene frases típicas de manipulación, la tarjeta lo avisa.
- **Confidencialidad:** en las cuentas marcadas como confidenciales, `route()` envía al modelo
  local por código. No depende de ninguna respuesta del modelo.
- **Presupuesto:** se comprueba el consumo estimado antes de cada solicitud remota. Los modelos
  sin tarifa conocida registran tokens y aparecen como peticiones sin precio.

## Bandeja inteligente (Smart Inbox)

```
src/intelligence/smart_inbox/
  mod.rs       SmartEmailAnalysis, EngineContext, Preference, analyze(): etapas A y D
  signals.rs   dominios y prefijos (adaptado de Velo, Apache-2.0)
  views.rs     ViewFilter, SmartView, vistas por defecto y ajustes
src/smart_db.rs        SQLite: tablas analysis, preference y meta
src/store/smart.rs     cola de análisis, correcciones y preferencias
src/smart_views.rs     pestañas, marca de la fila, línea del lector y ajustes
```

- **Cuándo se analiza:** después de cada `save_cache_for` (sincronizar, cargar más, cambios de
  estado), solo la bandeja de entrada. Un hilo procesa las cuentas de una en una.
- **Cuándo no se rehace:** si la huella (remitente, destinatarios, asunto, vista previa, cabeceras,
  etiquetas, versión del clasificador y revisión de las preferencias) no ha cambiado, o si hay una
  corrección manual. La base de datos lo garantiza también: un `UPSERT` automático no sustituye
  una fila con `manually_overridden = 1`.
- **Vistas:** `ViewFilter` combina temas, prioridad y estado con el filtro opcional de interés.
  **Todos** incluye toda la bandeja. Los mensajes con poca evidencia aparecen en **Interesantes**
  hasta disponer de una marca del usuario, una clasificación automática clara o una sugerencia
  fundamentada en ejemplos de esa cuenta.
- **Interés:** las etiquetas manuales se guardan en `interest_feedback` y usan identificadores
  estables cuando el proveedor los ofrece. Si el índice NPU está activo, un juicio sugerido exige
  dos ejemplos cercanos de la misma clase y margen frente a la opuesta. Los correos de prioridad
  alta o que requieren respuesta o acción se mantienen en **Interesantes** salvo marca manual.
- **Autoarchivo:** la autorización vincula una dirección exacta con una cuenta y su configuración
  de buzón. El correo debe tener fecha y primera aparición local posteriores a la autorización.
  La cola de movimientos comprueba la regla antes de enviarla al servidor, conserva los mensajes
  protegidos y usa una reserva por identificador estable para evitar repetir el archivo cuando el
  usuario restaura un mensaje.
- **Confianza:** es orientativa. No se presenta como probabilidad hasta calibrar con el conjunto
  de evaluación (fase 4).
- **Separación:** cada fila lleva su `account_id`; quitar una cuenta borra sus análisis y preferencias.

## Ajustes (`settings.json`, claves `ai` y `smart_inbox`)

`enabled`, `provider`, `base_url`, `fast_model`, `smart_model`, `local_mode`
(`off`/`confidential`/`always`), `local_provider`, `local_base_url`, `local_model`,
`local_embed_model`, `confidential_accounts`, `monthly_budget_usd` (5 por defecto; 0 = sin límite).
