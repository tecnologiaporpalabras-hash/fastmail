# Cambios de Pulse Mail

Copia de `crates/libs/reactor` de microsoft/windows-rs, revisión
`d09233f534aa11b696d75a608f1faff9b8fbb7f6`.

1. `src/backend/winui/mod.rs`, `destroy`: ya no quita el control de la lista de hijos de su padre. El
   reconciliador lo desmonta primero y después llama a `remove_child` o `replace_child` con el índice
   original, así que se perdía un segundo hijo y los cambios siguientes caían en otra posición: filas
   repetidas, descolocadas o que faltaban.
2. `src/backend/winui/generated_set_prop.rs`: el texto de `ContentDialog` salta de línea. Antes se cortaba.
3. `Cargo.toml`: las dependencias del workspace apuntan a la misma revisión de git.
4. `PointerEventInfo` dice si Mayús y Ctrl estaban pulsadas (`KeyModifiers` del evento de WinUI,
   en `bindings.rs`, `style.rs` y `backend/winui/mod.rs`), para Mayús+clic y Ctrl+clic en la lista.
   Leer el teclado al procesar el clic no sirve: llega tarde y la tecla ya está suelta.

Al actualizar windows-rs, comprueba si el original ya lo corrige. Si es así, borra esta carpeta y el
`[patch]` de `Cargo.toml`.
