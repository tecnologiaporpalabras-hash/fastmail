# Benchmark de MiniLM-v2 en el Snapdragon X2 Elite

Medición en el equipo de desarrollo el 5 de diciembre de 2026 con
`FastMail.AI.Native`, ORT 1.30.1, QNN 2.2510.57.0 y HTP. El corpus contiene
12 mensajes sintéticos etiquetados y seis descripciones de categorías en español
e inglés. Cada prueba procesa 48 mensajes de medición y seis prototipos.

| Medición | Compilación inicial | Con contexto en caché |
|---|---:|---:|
| Compilación | 5,58 s | 0 s |
| Apertura de sesión | 1,19 s | 1,17 s |
| Latencia de inferencia p50 | 1,56 ms | 1,52 ms |
| Latencia de inferencia p95 | 1,89 ms | 1,62 ms |
| Correos sintéticos por segundo | 540 | 586 |
| Pico de memoria del proceso | 717 MiB | 276 MiB |
| Eventos de ejecución QNN | 54 | 54 |

La latencia mide `Run`. El rendimiento de mensajes por segundo también incluye
tokenización, conversión del vector y la clasificación de la primera pasada.
El pico de memoria incluye .NET, ONNX Runtime y el compilador cuando se usa.
La clasificación acertó 4/6 mensajes en español y 6/6 en inglés en este corpus
pequeño. Son recuentos de una prueba de integración, sin extrapolación a correo real.

El modelo incompatible fue rechazado por requerir CPU con el fallback desactivado.
El uso porcentual de CPU, GPU y NPU, la energía, la precisión de extracción y
los tokens por segundo requieren mediciones específicas. El informe JSON registra
el tiempo de CPU del proceso. No se desconectó el equipo de Internet durante la
prueba y solo se usaron archivos locales con el proveedor ya instalado.
