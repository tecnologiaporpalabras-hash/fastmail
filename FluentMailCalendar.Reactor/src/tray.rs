//! Icono junto al reloj y vida en segundo plano: al cerrar, la ventana principal se esconde y la app
//! sigue sincronizando y avisando. Todo ocurre en el hilo de la interfaz.

use std::cell::{Cell, RefCell};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION,
    NOTIFYICONDATAW, SetWindowSubclass, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::store::{self, AppState};

const SUBCLASS_ID: usize = 77;
const WM_ICON: u32 = WM_APP + 77;
/// Ya ha pasado el arranque escondido: la ventana puede volver a mostrarse.
const WM_STARTED: u32 = WM_APP + 78;
const NIN_KEYSELECT: u32 = NIN_SELECT + 1;

const OPEN: usize = 1;
const NEW_MAIL: usize = 2;
const SYNC: usize = 3;
const QUIT: usize = 4;

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    /// Texto del icono puesto junto al reloj. `None`: no hay icono.
    static SHOWN: RefCell<Option<String>> = const { RefCell::new(None) };
    /// «Salir»: la ventana se cierra de verdad.
    static QUITTING: Cell<bool> = const { Cell::new(false) };
    static STARTING_HIDDEN: Cell<bool> = const { Cell::new(false) };
    /// Mensaje con el que el Explorador dice que ha vuelto a empezar y hay que poner el icono otra vez.
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

/// Se llama en cada dibujo de la ventana principal.
pub fn sync(state: &AppState) {
    if WINDOW.get().is_null() && !attach(state.hidden) {
        return;
    }
    let wanted = state.settings.keep_running.then(|| tooltip(state.inbox_unread()));
    let current = SHOWN.with_borrow(Clone::clone);
    if wanted == current {
        return;
    }
    let done = match &wanted {
        Some(text) if current.is_some() => notify_icon(NIM_MODIFY, text),
        Some(text) => add_icon(text),
        None => notify_icon(NIM_DELETE, ""),
    };
    if done || wanted.is_none() {
        SHOWN.set(wanted);
    }
}

fn tooltip(unread: u32) -> String {
    match unread {
        0 => "Pulse Mail".to_string(),
        1 => "Pulse Mail · 1 correo sin leer".to_string(),
        count => format!("Pulse Mail · {count} correos sin leer"),
    }
}

fn attach(start_hidden: bool) -> bool {
    let Some(window) = crate::notify::own_main_window() else { return false };
    let name: Vec<u16> = "TaskbarCreated".encode_utf16().chain([0]).collect();
    // SAFETY: la ventana es de este hilo y vive mas que el proceso de mensajes; el nombre acaba en nulo.
    unsafe {
        if SetWindowSubclass(window, Some(window_proc), SUBCLASS_ID, 0) == 0 {
            return false;
        }
        TASKBAR_CREATED.set(RegisterWindowMessageW(name.as_ptr()));
        if start_hidden {
            STARTING_HIDDEN.set(true);
            PostMessageW(window, WM_STARTED, 0, 0);
            // Por si ya se habia mostrado.
            ShowWindow(window, SW_HIDE);
        }
    }
    WINDOW.set(window);
    true
}

fn icon_data(text: &str) -> NOTIFYICONDATAW {
    // SAFETY: estructura de datos simples; todo a cero es un valor valido.
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = WINDOW.get();
    data.uID = 1;
    data.uFlags = NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_ICON;
    let limit = data.szTip.len() - 1;
    for (slot, unit) in data.szTip.iter_mut().zip(text.encode_utf16().take(limit)) {
        *slot = unit;
    }
    data
}

fn notify_icon(action: u32, text: &str) -> bool {
    let data = icon_data(text);
    // SAFETY: `data` vive durante la llamada y lleva su tamaño.
    unsafe { Shell_NotifyIconW(action, &data) != 0 }
}

fn add_icon(text: &str) -> bool {
    let mut data = icon_data(text);
    data.uFlags |= NIF_ICON;
    data.hIcon = small_icon();
    // SAFETY: como en `notify_icon`; Windows se queda con su copia del icono.
    unsafe {
        // Por si quedaba uno de antes de reiniciarse el Explorador.
        Shell_NotifyIconW(NIM_DELETE, &data);
        let added = Shell_NotifyIconW(NIM_ADD, &data) != 0;
        if !data.hIcon.is_null() {
            DestroyIcon(data.hIcon);
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION;
        added && Shell_NotifyIconW(NIM_SETVERSION, &data) != 0
    }
}

fn small_icon() -> HICON {
    let path = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("AppIcon.ico"))).unwrap_or_default();
    let path: Vec<u16> = path.display().to_string().encode_utf16().chain([0]).collect();
    // SAFETY: la ruta acaba en nulo; si el archivo falta devuelve nulo.
    unsafe {
        let (width, height) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        LoadImageW(std::ptr::null_mut(), path.as_ptr(), IMAGE_ICON, width, height, LR_LOADFROMFILE) as HICON
    }
}

/// Muestra la ventana principal, escondida o minimizada, y la pone delante.
pub fn show() {
    let window = WINDOW.get();
    if window.is_null() {
        return;
    }
    // SAFETY: la ventana es de este hilo.
    unsafe {
        ShowWindow(window, if IsIconic(window) != 0 { SW_RESTORE } else { SW_SHOW });
        SetForegroundWindow(window);
    }
}

/// Cierra la app del todo, como el aspa cuando no sigue en segundo plano: todo se guarda igual.
pub fn quit() {
    QUITTING.set(true);
    crate::popout::close_all();
    let window = WINDOW.get();
    if !window.is_null() {
        // SAFETY: la ventana es de este hilo y WM_CLOSE no lleva parametros.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
}

fn menu(window: HWND) {
    let entries = [(OPEN, "Abrir Pulse Mail"), (NEW_MAIL, "Correo nuevo"), (SYNC, "Sincronizar"), (0, ""), (QUIT, "Salir")];
    // SAFETY: el menu es propio y se destruye al final; los textos viven durante cada llamada.
    let chosen = unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (id, text) in entries {
            let label: Vec<u16> = text.encode_utf16().chain([0]).collect();
            AppendMenuW(menu, if id == 0 { MF_SEPARATOR } else { MF_STRING }, id, label.as_ptr());
        }
        SetMenuDefaultItem(menu, OPEN as u32, 0);
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        // Sin esto el menu no se cierra al pulsar fuera.
        SetForegroundWindow(window);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, point.x, point.y, 0, window, std::ptr::null());
        DestroyMenu(menu);
        chosen as usize
    };
    match chosen {
        OPEN => show(),
        NEW_MAIL => {
            show();
            store::set_page(crate::model::AppPage::Mail);
            store::start_compose();
        }
        SYNC => store::sync_all(),
        QUIT => quit(),
        _ => {}
    }
}

/// Esconde la ventana en vez de cerrarla. `false`: hay que cerrarla.
fn hide(window: HWND) -> bool {
    // Sin icono no habria forma clara de volver ni de salir.
    if QUITTING.get() || SHOWN.with_borrow(Option::is_none) {
        return false;
    }
    // SAFETY: la ventana es de este hilo.
    unsafe { ShowWindow(window, SW_HIDE) };
    store::explain_background();
    true
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
    match message {
        WM_CLOSE if hide(window) => return 0,
        // No WM_SHOWWINDOW: no llega cuando la enseña `SetWindowPos`.
        WM_WINDOWPOSCHANGED => {
            // SAFETY: en este mensaje, `lparam` es la posicion que se ha aplicado.
            let flags = unsafe { (*(lparam as *const WINDOWPOS)).flags };
            if flags & SWP_SHOWWINDOW != 0 {
                // El boton de la barra de tareas es nuevo: su numero hay que ponerlo otra vez.
                crate::notify::forget_badge();
                store::set_hidden(false);
            } else if flags & SWP_HIDEWINDOW != 0 {
                store::set_hidden(true);
            }
        }
        // Otra copia de la app, abierta por Windows con un enlace o un archivo, se lo pasa a esta.
        WM_COPYDATA => {
            // SAFETY: en este mensaje, `lparam` es una COPYDATASTRUCT valida mientras dura.
            let data = unsafe { &*(lparam as *const COPYDATASTRUCT) };
            if data.dwData == crate::activation::COPY_TAG && !data.lpData.is_null() {
                // SAFETY: Windows ha copiado `cbData` bytes en `lpData`.
                let bytes = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), data.cbData as usize) };
                return LRESULT::from(std::str::from_utf8(bytes).is_ok_and(crate::activation::open));
            }
        }
        // Windows se apaga o la Store actualiza la app: no hay que quedarse.
        WM_ENDSESSION if wparam != 0 => {
            QUITTING.set(true);
            store::flush_mail_changes();
            crate::storage::flush_draft();
        }
        WM_WINDOWPOSCHANGING if STARTING_HIDDEN.get() => {
            // SAFETY: en este mensaje, `lparam` es la posicion que se va a aplicar, modificable.
            let position = unsafe { &mut *(lparam as *mut WINDOWPOS) };
            position.flags = (position.flags & !SWP_SHOWWINDOW) | SWP_NOACTIVATE;
        }
        WM_STARTED => STARTING_HIDDEN.set(false),
        WM_ICON => match lparam as u32 {
            NIN_SELECT | NIN_KEYSELECT => show(),
            WM_CONTEXTMENU => menu(window),
            _ => {}
        },
        WM_NCDESTROY => {
            if SHOWN.take().is_some() {
                notify_icon(NIM_DELETE, "");
            }
            WINDOW.set(std::ptr::null_mut());
        }
        _ if message != 0 && message == TASKBAR_CREATED.get() => {
            if let Some(text) = SHOWN.with_borrow(Clone::clone) {
                add_icon(&text);
            }
        }
        _ => {}
    }
    // SAFETY: se pasan los mismos parametros recibidos.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_counts_unread_mail() {
        assert_eq!(tooltip(0), "Pulse Mail");
        assert_eq!(tooltip(1), "Pulse Mail · 1 correo sin leer");
        assert_eq!(tooltip(12), "Pulse Mail · 12 correos sin leer");
    }

    #[test]
    fn long_tooltips_are_cut_with_a_final_zero() {
        let data = icon_data(&"ñ".repeat(500));
        assert_eq!(data.szTip.last(), Some(&0));
    }
}
