use std::sync::OnceLock;
use std::time::Instant;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static FIRST_RENDER_MS: OnceLock<u128> = OnceLock::new();

pub fn mark_process_start() {
    let _ = PROCESS_START.set(Instant::now());
}

/// Tiempo hasta la primera llamada, que se hace al dibujar la primera pantalla.
pub fn first_render_ms() -> u128 {
    *FIRST_RENDER_MS.get_or_init(|| {
        PROCESS_START
            .get()
            .map(|start| start.elapsed().as_millis())
            .unwrap_or_default()
    })
}
