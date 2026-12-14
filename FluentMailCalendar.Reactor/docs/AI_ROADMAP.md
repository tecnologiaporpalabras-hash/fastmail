# Intelligence y Smart Inbox: roadmap

Estado real, no aspiracional. ✅ significa implementado y con pruebas automáticas; ⬜ significa
pendiente. Lo comprobado solo en pruebas, sin probar contra el servicio real, se dice.

Pila: Rust + WinUI 3 (Windows Reactor), WebView2 para HTML y SQLite para correo e índices locales.
El estado de cada conector está en [ARCHITECTURE.md](../ARCHITECTURE.md).

## Fase 1a — Núcleo de IA (esta entrega)

- ✅ Contrato `AiProvider` con capacidades declaradas por proveedor.
- ✅ Cliente compatible con OpenAI: DeepSeek, Ollama, LM Studio y compatibles.
  Probado contra un servidor HTTP falso. **Sin probar todavía contra DeepSeek ni Ollama reales.**
- ✅ Clave cifrada con DPAPI; URL solo HTTPS o localhost.
- ✅ Enrutado por tarea y cuenta: rápido, avanzado y local; cuentas confidenciales siempre en local.
- ✅ Consumo mensual, coste estimado y presupuesto comprobado antes de cada petición.
- ✅ Configuración: activar, proveedor, clave, modelos, probar conexión (modelos y saldo),
  modelo local, cuentas confidenciales y presupuesto.
- ✅ «Resumir» en el lector: resumen, puntos con cita comprobada, categoría, prioridad, si requiere
  respuesta, fecha límite, importes y acciones, en una tarjeta plegable.
- ✅ Reglas deterministas (etapa A, primera versión: asunto, remitente y vista previa).
- ✅ Aviso de posible prompt injection.

## Fase 1b — Escritura

- ✅ Asistente de escritura: mejora, acorta, cambia el tono y traduce al español o al inglés.
  La sugerencia aparece en el redactor y se inserta tras revisarla.
- ✅ Respuesta sugerida desde el lector con vista previa y apertura explícita como borrador.
- ✅ Aviso de posible adjunto olvidado. En las respuestas hay un recordatorio de las preguntas
  detectadas en el mensaje original para que el usuario revise cuáles ha contestado.
- ⬜ Verificar la escritura con Ollama, LM Studio y DeepSeek reales y probarla con el editor abierto.

## Smart Inbox, fase 1 — Persistencia, reglas y Split Inbox (esta entrega)

- ✅ `SmartInboxEngine` (`intelligence/smart_inbox/`), puro y desacoplado de la interfaz y del
  proveedor. Análisis multidimensional (`SmartEmailAnalysis`): varios temas, estado de la
  conversación, prioridad con puntuación, evidencias, motivo, `source`, `classifier_version`,
  `content_hash` y `manually_overridden`.
- ✅ **SQLite** (`smart-inbox.sqlite`, `rusqlite` con `bundled`): análisis y preferencias por
  cuenta, migraciones con `user_version` y WAL. Compila en x64 y en ARM64 (release).
- ✅ Etapa A: cabeceras `List-Unsubscribe`, `List-Id`, `Auto-Submitted` y `Precedence` en IMAP,
  Gmail y Microsoft Graph; etiquetas `CATEGORY_*` e `IMPORTANT` de Gmail; «Prioritarios/Otros» de Microsoft; dominios
  de redes sociales y de boletines, y prefijos automáticos (adaptado de Velo, con atribución en
  `THIRD_PARTY_NOTICES.md`); asunto; destinatario directo frente a copia; pregunta directa;
  conversación activa. Las cabeceras de Graph se piden explícitamente y quedan por verificar en cuentas reales.
- ✅ Prioridad que separa importancia y urgencia: «Urgente» no sale de las reglas, y las palabras
  «urgente» o «importante» no puntúan (hay prueba).
- ✅ Nada se esconde por no entenderlo: lo dudoso queda en «Por revisar» con confianza baja (idea de Sift).
- ✅ Etapa D: preferencias por remitente o dominio (VIP, nunca requiere respuesta, cliente,
  proveedor), separadas por cuenta, visibles y borrables en Configuración. Al cambiarlas se
  reanaliza lo ya recibido.
- ✅ Correcciones por mensaje (tema y prioridad) que el análisis automático nunca pisa, con «Deshacer corrección».
- ✅ Procesamiento tras cada sincronización en un hilo, una cuenta a la vez, idempotente por huella.
- ✅ Split Inbox: pestañas como consultas (Todos, Prioritarios, Requieren respuesta, Por revisar,
  Clientes, Proveedores, Documentos, Notificaciones y Newsletters) con contador de no leídos;
  renombrables, ordenables y ocultables. Nada se mueve en el servidor.
- ✅ Marca discreta en la fila (prioridad alta o requiere respuesta) con la explicación al pasar el ratón.
- ✅ Revisado en pantalla con tres cuentas reales (dos Microsoft 365 y una IMAP): pestañas, filtrado,
  marca en la fila, línea del lector con sus menús, corregir y deshacer, y Configuración. Se
  corrigieron un bucle al abrir Configuración (casillas que alternaban en vez de fijar su valor),
  la barra de desplazamiento que tapaba las pestañas y el desorden de filas al cambiar de vista.
- ✅ Una respuesta posterior que ya se descargó de Enviados resuelve el aviso en esa conversación.
- ✅ Vistas personalizadas por tema, estado, prioridad mínima y no leídos.
- ⬜ Excluir carpetas, remitentes o cuentas del análisis.
- ⬜ «Esperando respuesta» y «Seguimientos»: necesitan la conversación completa (fase 3).

## Smart Inbox, fase 2 — Local y correcciones

- ⬜ Etapa B: embeddings con Ollama (`embeddinggemma`) y vecinos más cercanos sobre ejemplos por
  categoría. Medir contra `ort` con mDeBERTa NLI antes de añadir dependencias.
- ⬜ Correcciones como preferencias estructuradas (remitente, dominio o categoría), editables y
  borrables; «crear regla desde esta corrección».
- ⬜ Pipeline incremental tras cada sincronización: cola persistente, idempotente, cancelable,
  con concurrencia limitada y prioridad para lo nuevo. Análisis histórico por lotes con estimación
  de coste.

## Smart Inbox, fase 3 — Razonamiento y reglas en lenguaje natural

- ⬜ Etapa C solo cuando las etapas A y B no decidan (umbral calibrado), en una petición por correo.
- ⬜ Reglas en lenguaje natural convertidas a filtros estructurados, validados y editables, con
  simulación sobre el correo existente antes de activarlas (idea de Inbox Zero, implementación
  propia).
- ⬜ Motor de prioridad que separe importancia y urgencia; la palabra «urgente» no basta.
- ⬜ «Requiere respuesta» y «esperando respuesta» por conversación, descartando respuestas
  automáticas y de ausencia.

## Smart Inbox, fase 4 — Evaluación e integración

- ⬜ Conjunto sintético en español e inglés (facturas, presupuestos, ambiguos, ausencias, prompt
  injection) en `tests/`, con precisión, recall, F1, latencia y tokens por etapa.
- ⬜ Sincronización opcional de etiquetas con Gmail y de categorías con Microsoft 365.
- ⬜ Servidor MCP de solo lectura, desactivado por defecto.

## Después

Ask (preguntas sobre el correo con RAG y referencias), Daily Briefing, recordatorios persistentes,
Knowledge, calendario inteligente, automatizaciones, extensiones y MCP cliente, según el documento
de objetivos. Cada una entrará aquí cuando empiece, no antes.
