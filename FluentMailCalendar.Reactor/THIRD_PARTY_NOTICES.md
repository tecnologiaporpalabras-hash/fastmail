# Avisos de terceros

## Velo

Partes de `src/intelligence/smart_inbox/signals.rs` (listas de dominios de redes sociales y de
plataformas de boletines, y prefijos de remitentes automáticos) están adaptadas de
[Velo](https://github.com/avihaymenahem/velo), `src/services/categorization/ruleEngine.ts`, commit
`ec47a7a`.

Copyright 2025 Velo Mail. Con licencia Apache License, Version 2.0
(<http://www.apache.org/licenses/LICENSE-2.0>). Se distribuye «TAL CUAL», sin garantías ni
condiciones de ningún tipo.

Cambios respecto al original: traducido de TypeScript a Rust; las categorías son las de esta app;
se han quitado prefijos que en correo de empresa suelen ser personas o clientes reales.

## windows-reactor

`vendor/windows-reactor` es una copia de [windows-reactor](https://github.com/microsoft/windows-rs),
revisión `d09233f`, de Microsoft Corporation, con licencia MIT o Apache 2.0 (los textos están en esa
carpeta). Cambios respecto al original: los que explica `vendor/windows-reactor/PULSE-MAIL.md`.

## SQLite y rusqlite

`rusqlite` (MIT) con SQLite incluido (`bundled`). SQLite es de dominio público.

## IBM Granite 97M Multilingual R2

Se usan el [modelo y tokenizador publicados por IBM](https://huggingface.co/ibm-granite/granite-embedding-97m-multilingual-r2/tree/d0638e6c9b1f30388df3fd3187951b547c422883)
con licencia Apache 2.0. Pulse Mail adapta el grafo ONNX a entradas fijas de 128 posiciones,
incorpora la selección del primer token y la normalización L2, y conserva el tokenizador oficial.
La licencia del modelo acompaña al paquete en `npu/granite/LICENSE`. La biblioteca
`tokenizers` de Hugging Face también se distribuye bajo Apache 2.0.
