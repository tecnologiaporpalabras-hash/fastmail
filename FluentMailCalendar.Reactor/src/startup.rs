//! Inicio con Windows. Instalada desde la Store lo lleva Windows (`StartupTask` del manifiesto, que el
//! usuario tambien ve en el Administrador de tareas); sin paquete, una entrada `Run` del registro.

use windows::ApplicationModel::{StartupTask, StartupTaskState};
use windows_core::HSTRING;

/// Con este argumento la ventana no se muestra al arrancar.
pub const HIDDEN_ARGUMENT: &str = "--segundo-plano";
/// El mismo que en `Package.appxmanifest`.
const TASK_ID: &str = "PulseMailInicio";
const VALUE_NAME: &str = "Pulse Mail";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// La ha abierto Windows al iniciar sesion.
pub fn launched_at_login() -> bool {
    if std::env::args().skip(1).any(|argument| argument == HIDDEN_ARGUMENT) {
        return true;
    }
    use windows::ApplicationModel::Activation::ActivationKind;
    crate::notify::is_packaged()
        && windows::ApplicationModel::AppInstance::GetActivatedEventArgs()
            .and_then(|args| args.Kind())
            .is_ok_and(|kind| kind == ActivationKind::StartupTask)
}

/// Si arranca con Windows ahora mismo. Bloquea: llamar desde un hilo.
pub fn is_enabled() -> bool {
    if crate::notify::is_packaged() {
        task().and_then(|task| task.State()).is_ok_and(|state| matches!(state, StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy))
    } else {
        run_entry().is_some()
    }
}

/// Lo activa o lo quita. El error se puede enseñar.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    if !crate::notify::is_packaged() {
        return set_run_entry(enabled);
    }
    let failed = |error: windows_core::Error| format!("Windows no ha permitido el cambio: {}", error.message());
    let task = task().map_err(failed)?;
    if !enabled {
        return task.Disable().map_err(failed);
    }
    match task.RequestEnableAsync().and_then(|request| request.join()).map_err(failed)? {
        StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy => Ok(()),
        StartupTaskState::DisabledByUser => {
            Err("Está desactivado en Windows. Actívalo en Configuración de Windows > Aplicaciones > Inicio.".to_string())
        }
        _ => Err("La configuración de este equipo no permite iniciar Pulse Mail con Windows.".to_string()),
    }
}

fn task() -> windows_core::Result<StartupTask> {
    StartupTask::GetAsync(&HSTRING::from(TASK_ID))?.join()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn run_entry() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let mut buffer = [0_u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: el buffer y su tamaño van juntos; los nombres acaban en nulo.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            wide(VALUE_NAME).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    (status == 0).then(|| String::from_utf16_lossy(&buffer).trim_end_matches('\0').to_string())
}

fn command(exe: &std::path::Path) -> String {
    format!("\"{}\" {HIDDEN_ARGUMENT}", exe.display())
}

fn set_run_entry(enabled: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
    let status = if enabled {
        let value = wide(&command(&std::env::current_exe().map_err(|error| error.to_string())?));
        // SAFETY: los textos acaban en nulo y el tamaño es el del valor en bytes.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                wide(VALUE_NAME).as_ptr(),
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        }
    } else if run_entry().is_some() {
        // SAFETY: los textos acaban en nulo.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(VALUE_NAME).as_ptr()) }
    } else {
        0
    };
    if status == 0 { Ok(()) } else { Err(format!("Windows no ha permitido el cambio ({status}).")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_entry_quotes_the_path() {
        assert_eq!(command(std::path::Path::new(r"C:\Archivos de programa\p.exe")), r#""C:\Archivos de programa\p.exe" --segundo-plano"#);
    }
}
