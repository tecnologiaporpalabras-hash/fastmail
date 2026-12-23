//! Avisos de Windows (correo nuevo, citas y tareas), numero de no leidos sobre el icono de la barra
//! de tareas y una sola ventana abierta a la vez.

use std::collections::HashSet;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

use crate::model::{CalendarEvent, EventResponse, MailMessage, TaskItem};

/// Antelacion con la que se avisa de una cita, como el recordatorio por defecto de Outlook.
pub const EVENT_LEAD_SECS: i64 = 15 * 60;
/// Hora a partir de la cual se recuerdan las tareas del dia (solo tienen fecha, no hora).
pub const TASKS_HOUR: u32 = 9;
/// Grupo del aviso del briefing: pulsarlo abre el panel.
pub const BRIEFING_GROUP: &str = "briefing";
/// Lo que Windows devuelve al pulsar el boton de copiar. El codigo no viaja en el aviso.
const COPY_CODE: &str = "copiar-codigo";
/// Avisos con boton que siguen respondiendo a la vez.
const KEPT_TOASTS: usize = 24;
/// Identidad con la que se muestran los avisos cuando la app no esta instalada como paquete.
const DESKTOP_AUMID: &str = "Luskao.PulseMail.Escritorio";

// ---------- Que hay que avisar (sin Windows: se prueba en los tests) ----------

/// Mensajes de la pagina recien descargada que no estaban antes y merecen aviso: sin leer, de la
/// bandeja prioritaria y no mas antiguos que lo ya visto. Sin nada conocido (primera vez que se
/// sincroniza la cuenta) no se avisa de nada: seria todo el buzon. Los que hablan de un codigo de
/// verificacion entran tambien desde «Otros», que es donde Outlook suele dejarlos.
pub fn new_mail<'a>(known: &HashSet<String>, newest_known: i64, page: &'a [MailMessage]) -> Vec<&'a MailMessage> {
    if known.is_empty() {
        return Vec::new();
    }
    page.iter()
        .filter(|message| message.unread && !known.contains(&message.id))
        .filter(|message| message.category != "other" || crate::codes::mentions_code(message))
        // Unos minutos de margen: los relojes de los servidores no siempre coinciden.
        .filter(|message| message.date_epoch >= newest_known - 300)
        .collect()
}

/// Citas que empiezan dentro del margen de aviso y de las que aun no se ha avisado.
pub fn due_events<'a>(events: &'a [CalendarEvent], now: i64, notified: &HashSet<String>) -> Vec<&'a CalendarEvent> {
    events
        .iter()
        .filter(|event| !event.all_day)
        .filter(|event| event.start_epoch.is_some_and(|start| start > now && start <= now + EVENT_LEAD_SECS))
        .filter(|event| !notified.contains(&event_key(event)))
        .collect()
}

/// Una cita movida a otra hora vuelve a avisar.
pub fn event_key(event: &CalendarEvent) -> String {
    format!("{}@{}", event.id, event.start_epoch.unwrap_or_default())
}

/// Tareas pendientes que vencen hoy o ya han vencido.
pub fn due_tasks(tasks: &[TaskItem], today: chrono::NaiveDate) -> Vec<&TaskItem> {
    tasks.iter().filter(|task| !task.completed && task.due.is_some_and(|due| due <= today)).collect()
}

/// Lo que se hace con un correo desde los botones de su aviso.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailAction {
    Archive,
    Read,
    Answer(EventResponse),
}

impl MailAction {
    pub const ANSWERS: [Self; 3] =
        [Self::Answer(EventResponse::Accept), Self::Answer(EventResponse::Tentative), Self::Answer(EventResponse::Decline)];

    /// Lo que Windows devuelve al pulsarlo.
    fn id(self) -> &'static str {
        match self {
            Self::Archive => "archivar",
            Self::Read => "leido",
            Self::Answer(response) => response.id(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Archive => "Archivar",
            Self::Read => "Marcar como leído",
            Self::Answer(response) => response.button(),
        }
    }
}

/// Botones del aviso de un correo y a cual se refieren.
#[derive(Clone, Debug, PartialEq)]
pub struct MailButtons {
    pub account_id: String,
    pub message_id: String,
    pub actions: Vec<MailAction>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    pub title: String,
    pub lines: Vec<String>,
    /// Un aviso con la misma etiqueta y grupo sustituye al anterior en el centro de actividades.
    pub tag: String,
    pub group: &'static str,
    pub sound: &'static str,
    /// Codigo de verificacion que se copia con un boton del aviso.
    pub code: Option<String>,
    pub mail: Option<MailButtons>,
}

fn sender_label(sender: &str) -> String {
    let name = crate::model::recipient_name(sender);
    if name.is_empty() { crate::model::recipient_address(sender).to_string() } else { name.to_string() }
}

pub fn mail_toast(account: &str, messages: &[&MailMessage]) -> Option<Toast> {
    let first = messages.first()?;
    let toast = if messages.len() == 1 {
        Toast {
            title: sender_label(&first.sender),
            lines: vec![first.subject.clone(), first.preview.clone()],
            tag: first.id.chars().rev().take(60).collect(),
            group: "correo",
            sound: "ms-winsoundevent:Notification.Mail",
            ..Toast::default()
        }
    } else {
        let mut lines: Vec<String> = messages
            .iter()
            .take(3)
            .map(|message| format!("{}: {}", sender_label(&message.sender), message.subject))
            .collect();
        if messages.len() > 3 {
            lines.truncate(2);
            lines.push(format!("y {} más", messages.len() - 2));
        }
        Toast {
            title: format!("{} correos nuevos en {account}", messages.len()),
            lines,
            tag: format!("varios-{}", first.id.chars().rev().take(50).collect::<String>()),
            group: "correo",
            sound: "ms-winsoundevent:Notification.Mail",
            ..Toast::default()
        }
    };
    Some(toast)
}

/// Aviso propio de un correo con codigo: agrupado con otros se perderia el boton.
pub fn code_toast(message: &MailMessage, code: String) -> Toast {
    Toast {
        title: sender_label(&message.sender),
        lines: vec![message.subject.clone(), message.preview.clone()],
        tag: message.id.chars().rev().take(60).collect(),
        group: "correo",
        sound: "ms-winsoundevent:Notification.Mail",
        code: Some(code),
        ..Toast::default()
    }
}

pub fn event_toast(event: &CalendarEvent, now: i64) -> Toast {
    let start = event.start_epoch.unwrap_or(now);
    let minutes = ((start - now).max(0) + 59) / 60;
    let when = chrono::DateTime::from_timestamp(start, 0)
        .map(|time| time.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default();
    let mut lines = vec![format!("A las {when} (dentro de {minutes} min)")];
    if !event.location.trim().is_empty() && event.location != "Sin ubicación" {
        lines.push(event.location.clone());
    }
    Toast {
        title: event.title.clone(),
        lines,
        tag: event_key(event).chars().rev().take(60).collect(),
        group: "calendario",
        sound: "ms-winsoundevent:Notification.Reminder",
        ..Toast::default()
    }
}

pub fn tasks_toast(tasks: &[&TaskItem], today: chrono::NaiveDate) -> Option<Toast> {
    let first = tasks.first()?;
    let overdue = tasks.iter().filter(|task| task.due.is_some_and(|due| due < today)).count();
    let title = match (tasks.len(), overdue) {
        (1, 0) => "Tarea para hoy".to_string(),
        (1, _) => "Tarea vencida".to_string(),
        (count, 0) => format!("{count} tareas para hoy"),
        (count, overdue) => format!("{count} tareas pendientes ({overdue} vencidas)"),
    };
    let mut lines: Vec<String> = tasks.iter().take(3).map(|task| task.title.clone()).collect();
    if tasks.len() > 3 {
        lines.truncate(2);
        lines.push(format!("y {} más", tasks.len() - 2));
    }
    let _ = first;
    Some(Toast { title, lines, tag: format!("tareas-{today}"), group: "tareas", sound: "ms-winsoundevent:Notification.Reminder", ..Toast::default() })
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || *ch == '\n')
        .map(|ch| match ch {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&apos;".to_string(),
            other => other.to_string(),
        })
        .collect()
}

/// Contenido del aviso. Windows muestra como mucho tres textos: titulo y dos lineas.
pub fn toast_xml(toast: &Toast, sound: bool) -> String {
    let mut texts = format!("<text>{}</text>", escape(&toast.title));
    let lines: Vec<&String> = toast.lines.iter().filter(|line| !line.trim().is_empty()).collect();
    match lines.as_slice() {
        [] => {}
        [one] => texts.push_str(&format!("<text>{}</text>", escape(one))),
        [one, rest @ ..] => {
            texts.push_str(&format!("<text>{}</text>", escape(one)));
            let joined: Vec<&str> = rest.iter().map(|line| line.as_str()).collect();
            texts.push_str(&format!("<text>{}</text>", escape(&joined.join("\n"))));
        }
    }
    let button = |label: &str, id: &str| {
        format!("<action content=\"{}\" arguments=\"{id}\" activationType=\"foreground\"/>", escape(label))
    };
    let mut actions = String::new();
    if let Some(code) = &toast.code {
        actions.push_str(&button(&format!("Copiar {code}"), COPY_CODE));
    }
    for action in toast.mail.iter().flat_map(|mail| &mail.actions) {
        actions.push_str(&button(action.label(), action.id()));
    }
    if !actions.is_empty() {
        actions = format!("<actions>{actions}</actions>");
    }
    format!(
        "<toast launch=\"{}\"><visual><binding template=\"ToastGeneric\">{texts}</binding></visual>{actions}{}</toast>",
        escape(toast.group),
        if sound { format!("<audio src=\"{}\"/>", toast.sound) } else { "<audio silent=\"true\"/>".to_string() }
    )
}

/// Texto del globo sobre el icono: con mas de nueve no cabe otro digito legible.
pub fn badge_label(count: u32) -> Option<String> {
    match count {
        0 => None,
        1..=9 => Some(count.to_string()),
        _ => Some("9+".to_string()),
    }
}

// ---------- Avisos de Windows ----------

pub fn is_packaged() -> bool {
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    let mut length = 0u32;
    // SAFETY: con un buffer nulo solo se pide el tamano necesario.
    unsafe { GetCurrentPackageFamilyName(&mut length, std::ptr::null_mut()) };
    length > 0
}

static TOASTS: OnceLock<Option<Sender<Toast>>> = OnceLock::new();

/// Muestra el aviso desde cualquier hilo. Los avisos los entrega un hilo propio con COM iniciado.
pub fn show(toast: Toast) {
    let sender = TOASTS.get_or_init(|| {
        let (sender, receiver) = channel::<Toast>();
        let spawned = std::thread::Builder::new().name("avisos".to_string()).spawn(move || {
            init_com();
            let notifier = notifier();
            for toast in receiver {
                if let Some(notifier) = &notifier
                    && let Err(error) = deliver(notifier, &toast)
                {
                    crate::storage::log_fault("aviso", &format!("{error:?}"));
                }
            }
        });
        spawned.ok().map(|_| sender)
    });
    if let Some(sender) = sender {
        let _ = sender.send(toast);
    }
}

fn init_com() {
    use windows_sys::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    // SAFETY: inicia COM en este hilo, que no lo tenia; se queda iniciado hasta que el hilo acaba.
    unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) };
}

fn notifier() -> Option<windows::UI::Notifications::ToastNotifier> {
    use windows::UI::Notifications::ToastNotificationManager;
    let result = if is_packaged() {
        ToastNotificationManager::CreateToastNotifier()
    } else {
        register_desktop_identity();
        ToastNotificationManager::CreateToastNotifierWithId(&windows_core::HSTRING::from(DESKTOP_AUMID))
    };
    match result {
        Ok(notifier) => Some(notifier),
        Err(error) => {
            crate::storage::log_fault("aviso", &format!("{error:?}"));
            None
        }
    }
}

thread_local! {
    /// Ultimos avisos que esperan una pulsacion (hilo «avisos»). Windows solo avisa de ella mientras
    /// sigan vivos.
    static KEPT: std::cell::RefCell<std::collections::VecDeque<Box<dyn std::any::Any>>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

fn keep(toast: Box<dyn std::any::Any>) {
    KEPT.with_borrow_mut(|kept| {
        kept.push_back(toast);
        if kept.len() > KEPT_TOASTS {
            kept.pop_front();
        }
    });
}

/// Boton pulsado, o el grupo del aviso si se ha pulsado el aviso en si.
fn pressed_argument(args: Option<&windows_core::IInspectable>) -> String {
    use windows_core::Interface;
    args.and_then(|args| args.cast::<windows::UI::Notifications::ToastActivatedEventArgs>().ok())
        .and_then(|args| args.Arguments().ok())
        .map(|arguments| arguments.to_string_lossy())
        .unwrap_or_default()
}

fn deliver(notifier: &windows::UI::Notifications::ToastNotifier, toast: &Toast) -> windows_core::Result<()> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::ToastNotification;
    let document = XmlDocument::new()?;
    let sound = crate::store::read_state(|state| state.settings.notify_sound);
    document.LoadXml(&windows_core::HSTRING::from(toast_xml(toast, sound)))?;
    let notification = ToastNotification::CreateToastNotification(&document)?;
    if !toast.tag.is_empty() {
        notification.SetTag(&windows_core::HSTRING::from(toast.tag.as_str()))?;
    }
    notification.SetGroup(&windows_core::HSTRING::from(toast.group))?;
    if toast.group == BRIEFING_GROUP {
        let opened = notification.Activated(|_, _| {
            crate::store::briefing::open();
            show_main_window();
        })?;
        keep(Box::new((notification.clone(), opened)));
    }
    if let Some(code) = toast.code.clone() {
        let pressed = notification.Activated(move |_, args| {
            if pressed_argument(args.as_ref()) != COPY_CODE {
                show_main_window();
            } else if !crate::webhost::copy_secret(&code) {
                crate::storage::log_fault("aviso", "No se pudo copiar el código al portapapeles.");
            }
        })?;
        keep(Box::new((notification.clone(), pressed)));
    }
    if let Some(mail) = toast.mail.clone() {
        let pressed = notification.Activated(move |_, args| {
            let argument = pressed_argument(args.as_ref());
            match mail.actions.iter().find(|action| action.id() == argument) {
                Some(action) => crate::store::toast_actions::press(&mail.account_id, &mail.message_id, *action),
                None => show_main_window(),
            }
        })?;
        keep(Box::new((notification.clone(), pressed)));
    }
    notifier.Show(&notification)
}

/// Sin paquete, Windows necesita saber con que nombre e icono mostrar los avisos. Es lo mismo que
/// hace Windows App SDK: una clave en el registro del usuario con esa identidad.
fn register_desktop_identity() {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW,
        RegSetValueExW,
    };
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let path = wide(&format!("Software\\Classes\\AppUserModelId\\{DESKTOP_AUMID}"));
    let icon = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("AppIcon.ico")))
        .filter(|icon| icon.is_file())
        .map(|icon| icon.display().to_string());
    let mut values = vec![("DisplayName", "Pulse Mail".to_string())];
    if let Some(icon) = icon {
        values.push(("IconUri", icon));
    }
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: las cadenas acaban en nulo y viven durante la llamada; la clave se cierra al final.
    unsafe {
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        ) != 0
        {
            return;
        }
        for (name, value) in values {
            let (name, value) = (wide(name), wide(&value));
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32);
        }
        RegCloseKey(key);
    }
}

/// Avisos ya entregados por esta app. Sirve para comprobar en una prueba que Windows los acepta.
#[cfg(test)]
fn delivered_count() -> windows_core::Result<u32> {
    use windows::UI::Notifications::ToastNotificationManager;
    let history = ToastNotificationManager::History()?;
    history.GetHistoryWithId(&windows_core::HSTRING::from(DESKTOP_AUMID))?.Size()
}

// ---------- Numero de no leidos en la barra de tareas ----------

thread_local! {
    /// Ultimo numero puesto sobre el icono. `None` hasta que se consigue ponerlo la primera vez.
    static SHOWN_BADGE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Pone (o quita) el globo con los no leidos sobre el icono de la barra de tareas. Se llama en cada
/// render desde el hilo de la interfaz y solo toca Windows cuando cambia el numero.
pub fn set_unread_badge(count: u32) {
    if SHOWN_BADGE.with(|shown| shown.get()) == Some(count) {
        return;
    }
    if apply_overlay(count) {
        SHOWN_BADGE.with(|shown| shown.set(Some(count)));
    }
}

/// El boton de la barra de tareas se ha creado de nuevo, sin numero.
pub fn forget_badge() {
    SHOWN_BADGE.with(|shown| shown.set(None));
}

const MAIN_TITLE: &str = "Pulse Mail";

fn window_title(window: windows_sys::Win32::Foundation::HWND) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut title = [0_u16; 32];
    // SAFETY: el buffer y su longitud van juntos; con una ventana que ya no existe devuelve 0.
    let length = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
    String::from_utf16_lossy(&title[..length.max(0) as usize])
}

fn main_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    // SAFETY: la ventana es de este hilo.
    own_main_window().filter(|window| unsafe { IsWindowVisible(*window) } != 0)
}

/// La ventana principal de este hilo, aunque este escondida.
pub fn own_main_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GW_OWNER, GetWindow};

    unsafe extern "system" fn pick(window: HWND, found: LPARAM) -> i32 {
        // SAFETY: `found` apunta al `HWND` de `main_window`, vivo durante la enumeracion.
        unsafe {
            // Las ventanas aparte (redaccion, correos) llevan otro titulo: solo vale la principal.
            if window_title(window) == MAIN_TITLE && GetWindow(window, GW_OWNER).is_null() {
                *(found as *mut HWND) = window;
                return 0;
            }
        }
        1
    }
    let mut found: HWND = std::ptr::null_mut();
    // SAFETY: la funcion de retorno solo escribe en `found`, que sigue vivo hasta el final.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(pick), &mut found as *mut HWND as LPARAM) };
    (!found.is_null()).then_some(found)
}

fn apply_overlay(count: u32) -> bool {
    use windows_core::{GUID, HRESULT, IUnknown, Interface};
    use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

    const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
    const IID_TASKBAR_LIST3: GUID = GUID::from_u128(0xea1afb91_9e28_4b86_90e9_9e9f8a5eefaf);
    const HR_INIT_SLOT: usize = 3;
    const SET_OVERLAY_ICON_SLOT: usize = 18;
    type HrInit = unsafe extern "system" fn(*mut core::ffi::c_void) -> HRESULT;
    type SetOverlayIcon =
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut core::ffi::c_void, *mut core::ffi::c_void, *const u16) -> HRESULT;

    let Some(window) = main_window() else {
        return false;
    };
    let mut raw = std::ptr::null_mut();
    // SAFETY: COM ya esta iniciado en el hilo de la interfaz (WinUI lo hace al arrancar). Las
    // posiciones del vtable son las de ITaskbarList3, que no cambian para un mismo IID.
    unsafe {
        let clsid: *const windows_sys::core::GUID = (&CLSID_TASKBAR_LIST as *const GUID).cast();
        let iid: *const windows_sys::core::GUID = (&IID_TASKBAR_LIST3 as *const GUID).cast();
        if CoCreateInstance(clsid, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, iid, &mut raw) < 0 || raw.is_null() {
            return false;
        }
        let taskbar = IUnknown::from_raw(raw);
        let table = *(taskbar.as_raw() as *const *const *const core::ffi::c_void);
        let init: HrInit = std::mem::transmute(*table.add(HR_INIT_SLOT));
        if init(taskbar.as_raw()).is_err() {
            return false;
        }
        let set: SetOverlayIcon = std::mem::transmute(*table.add(SET_OVERLAY_ICON_SLOT));
        match badge_label(count) {
            None => set(taskbar.as_raw(), window, std::ptr::null_mut(), std::ptr::null()).is_ok(),
            Some(_) => {
                let Some(icon) = badge_icon(overlay_size(window)) else {
                    return false;
                };
                let description: Vec<u16> =
                    format!("{count} correos sin leer").encode_utf16().chain(Some(0)).collect();
                // La barra de tareas se queda con su propia copia del icono.
                let done = set(taskbar.as_raw(), window, icon, description.as_ptr()).is_ok();
                DestroyIcon(icon);
                done
            }
        }
    }
}

/// Como Outlook: circulo azul con un sobre blanco, dibujado al tamano exacto que usa la barra de
/// tareas con el escalado de esta pantalla y con los bordes suavizados.
fn badge_icon(size: i32) -> Option<windows_sys::Win32::UI::WindowsAndMessaging::HICON> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

    const ACCENT: (f32, f32, f32) = (15.0, 108.0, 189.0); // #0F6CBD
    const ENVELOPE: &str = "\u{E715}";
    let size = size.clamp(16, 64);
    // SAFETY: todos los objetos GDI se crean y se liberan aqui; el puntero de pixeles es el de la
    // seccion DIB creada, de size x size pixeles de 32 bits.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = size;
        info.bmiHeader.biHeight = -size;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if color.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let previous_bitmap = SelectObject(dc, color);

        // Primero solo el sobre, blanco sobre negro: su brillo dice cuanto cubre cada pixel.
        let face: Vec<u16> = "Segoe Fluent Icons".encode_utf16().chain(Some(0)).collect();
        let font = CreateFontW(
            -(size * 56 / 100),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            (DEFAULT_PITCH | FF_DONTCARE) as u32,
            face.as_ptr(),
        );
        let previous_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, 0x00ff_ffff);
        let mut text: Vec<u16> = ENVELOPE.encode_utf16().collect();
        let mut rect = RECT { left: 0, top: 0, right: size, bottom: size };
        DrawTextW(dc, text.as_mut_ptr(), text.len() as i32, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        GdiFlush();

        // Despues el circulo, con 4x4 muestras por pixel para suavizar el borde, y el sobre encima.
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
        let center = size as f32 / 2.0;
        let radius = center - 0.25;
        for y in 0..size {
            for x in 0..size {
                let index = (y * size + x) as usize;
                let mut inside = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let px = x as f32 + (sx as f32 + 0.5) / 4.0 - center;
                        let py = y as f32 + (sy as f32 + 0.5) / 4.0 - center;
                        if px * px + py * py <= radius * radius {
                            inside += 1;
                        }
                    }
                }
                let coverage = inside as f32 / 16.0;
                let pixel = pixels[index];
                let glyph = (pixel & 0xff).max((pixel >> 8) & 0xff).max((pixel >> 16) & 0xff) as f32 / 255.0;
                let mix = |base: f32| (base + (255.0 - base) * glyph).round() as u32;
                let alpha = (coverage * 255.0).round() as u32;
                pixels[index] = (alpha << 24) | (mix(ACCENT.0) << 16) | (mix(ACCENT.1) << 8) | mix(ACCENT.2);
            }
        }

        SelectObject(dc, previous_font);
        SelectObject(dc, previous_bitmap);
        DeleteObject(font);
        DeleteDC(dc);

        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        let icon_info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&icon_info);
        DeleteObject(mask);
        DeleteObject(color);
        (!icon.is_null()).then_some(icon)
    }
}

/// Lado del icono superpuesto en pixeles: 16 al 100 % y proporcional al escalado de la pantalla.
fn overlay_size(window: windows_sys::Win32::Foundation::HWND) -> i32 {
    // SAFETY: la ventana es valida mientras dura la llamada.
    let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(window) };
    let dpi = if dpi == 0 { 96 } else { dpi as i32 };
    (16 * dpi + 48) / 96
}

// ---------- Una sola ventana ----------

/// Si ya hay una ventana de esta misma app abierta, la trae al frente y devuelve `true` para que
/// este proceso termine. Pasa al pulsar un aviso: Windows abre la app otra vez. `request` es el enlace
/// o el archivo que hay que abrir alli.
pub fn hand_off_to_running_instance(request: Option<&str>) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe = exe.display().to_string().to_lowercase();
    // El nombre lleva la ruta resumida: la version instalada y la de desarrollo pueden convivir.
    let hash = exe.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let name: Vec<u16> = format!("Local\\PulseMail-{hash:016x}").encode_utf16().chain(Some(0)).collect();
    // SAFETY: el nombre acaba en nulo. El mutex no se cierra: dura lo que dure el proceso.
    let already_running = unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS
    };
    if already_running {
        let mut window = bring_to_front(&exe, false);
        if let Some(request) = request {
            // Puede estar arrancando todavia: se insiste unos segundos.
            for _ in 0..40 {
                if !window.is_null() && send_request(window, request) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
                window = bring_to_front(&exe, false);
            }
        }
    }
    already_running
}

/// `true` si la otra copia lo ha recogido.
fn send_request(window: windows_sys::Win32::Foundation::HWND, request: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COPYDATA};
    let data = COPYDATASTRUCT { dwData: crate::activation::COPY_TAG, cbData: request.len() as u32, lpData: request.as_ptr() as *mut _ };
    let mut taken = 0;
    // SAFETY: Windows copia el texto antes de volver; `data` y `request` viven hasta entonces.
    let sent = unsafe { SendMessageTimeoutW(window, WM_COPYDATA, 0, &raw const data as isize, SMTO_ABORTIFHUNG, 5000, &mut taken) };
    sent != 0 && taken == 1
}

fn process_path(process_id: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    // SAFETY: el buffer y su longitud van juntos; el proceso abierto se cierra al terminar.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut length) != 0;
        CloseHandle(process);
        ok.then(|| String::from_utf16_lossy(&buffer[..length as usize]).to_lowercase())
    }
}

/// Trae al frente la ventana principal de esta misma app, desde cualquier hilo.
fn show_main_window() {
    if let Ok(exe) = std::env::current_exe() {
        bring_to_front(&exe.display().to_string().to_lowercase(), true);
    }
}

/// `own`: la ventana de este proceso; si no, la de otro proceso con el mismo ejecutable.
fn bring_to_front(exe: &str, own: bool) -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, ShowWindow,
    };

    struct Search<'a> {
        exe: &'a str,
        process: u32,
        own: bool,
        found: HWND,
    }
    unsafe extern "system" fn visit(window: HWND, search: LPARAM) -> i32 {
        // SAFETY: `search` apunta a la `Search` de `bring_to_front`, viva durante la enumeracion.
        unsafe {
            let search = &mut *(search as *mut Search);
            // La principal cuenta aunque este escondida junto al reloj.
            let shown = IsWindowVisible(window) != 0 || window_title(window) == MAIN_TITLE;
            if !shown || !GetWindow(window, GW_OWNER).is_null() {
                return 1;
            }
            let mut process_id = 0;
            GetWindowThreadProcessId(window, &mut process_id);
            if (process_id == search.process) == search.own
                && process_path(process_id).as_deref() == Some(search.exe)
                && (!search.own || window_title(window) == MAIN_TITLE)
            {
                search.found = window;
                return 0;
            }
        }
        1
    }
    let mut search = Search { exe, process: std::process::id(), own, found: std::ptr::null_mut() };
    // SAFETY: la funcion de retorno solo usa `search`, que vive hasta el final de la llamada.
    unsafe {
        EnumWindows(Some(visit), &mut search as *mut Search as LPARAM);
        if !search.found.is_null() {
            if IsIconic(search.found) != 0 {
                ShowWindow(search.found, SW_RESTORE);
            } else if IsWindowVisible(search.found) == 0 {
                ShowWindow(search.found, SW_SHOW);
            }
            SetForegroundWindow(search.found);
        }
    }
    search.found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, date: i64, unread: bool) -> MailMessage {
        MailMessage {
            id: id.to_string(),
            sender: "Ana Ruiz <ana@example.com>".to_string(),
            subject: format!("Asunto {id}"),
            preview: "Hola".to_string(),
            date_epoch: date,
            unread,
            ..MailMessage::default()
        }
    }

    #[test]
    fn only_unseen_unread_and_recent_mail_is_announced() {
        let known: HashSet<String> = ["a".to_string()].into();
        let page = vec![
            message("a", 1_000, true),
            message("b", 2_000, true),
            message("c", 2_000, false),
            // Antiguo: llega al cargar mas, no es correo nuevo.
            message("d", 100, true),
            MailMessage { category: "other".to_string(), ..message("e", 2_000, true) },
        ];
        let mut page = page;
        page.push(MailMessage {
            category: "other".to_string(),
            subject: "Tu código de verificación".to_string(),
            ..message("f", 2_000, true)
        });
        let ids: Vec<&str> = new_mail(&known, 1_000, &page).iter().map(|message| message.id.as_str()).collect();
        assert_eq!(ids, ["b", "f"]);
        // La primera sincronizacion de una cuenta no avisa de todo el buzon.
        assert!(new_mail(&HashSet::new(), 0, &page).is_empty());
    }

    #[test]
    fn mail_toasts_summarize_several_messages() {
        let (a, b) = (message("a", 1, true), message("b", 2, true));
        let single = mail_toast("Trabajo", &[&a]).unwrap();
        assert_eq!(single.title, "Ana Ruiz");
        assert_eq!(single.lines[0], "Asunto a");
        let many: Vec<MailMessage> = (0..5).map(|i| message(&i.to_string(), i, true)).collect();
        let refs: Vec<&MailMessage> = many.iter().collect();
        let summary = mail_toast("Trabajo", &refs).unwrap();
        assert_eq!(summary.title, "5 correos nuevos en Trabajo");
        assert_eq!(summary.lines.last().unwrap(), "y 3 más");
        assert!(mail_toast("Trabajo", &[&b]).is_some());
        assert!(mail_toast("Trabajo", &[]).is_none());
    }

    #[test]
    fn events_are_announced_once_within_the_lead_time() {
        let event = |id: &str, start: i64, all_day: bool| CalendarEvent {
            id: id.to_string(),
            title: id.to_string(),
            start_epoch: Some(start),
            all_day,
            ..CalendarEvent::default()
        };
        let now = 10_000;
        let events = vec![
            event("pronto", now + 600, false),
            event("lejos", now + EVENT_LEAD_SECS + 60, false),
            event("pasada", now - 60, false),
            event("todo-el-dia", now + 600, true),
        ];
        let due: Vec<&str> = due_events(&events, now, &HashSet::new()).iter().map(|e| e.id.as_str()).collect();
        assert_eq!(due, ["pronto"]);
        let notified: HashSet<String> = [event_key(&events[0])].into();
        assert!(due_events(&events, now, &notified).is_empty());
        assert_eq!(event_toast(&events[0], now).lines[0].ends_with("(dentro de 10 min)"), true);
    }

    #[test]
    fn tasks_due_today_or_overdue_are_reminded() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap();
        let task = |title: &str, due: Option<chrono::NaiveDate>, completed: bool| TaskItem {
            title: title.to_string(),
            due,
            completed,
            ..TaskItem::default()
        };
        let tasks = vec![
            task("hoy", Some(today), false),
            task("ayer", today.pred_opt(), false),
            task("mañana", today.succ_opt(), false),
            task("hecha", Some(today), true),
            task("sin fecha", None, false),
        ];
        let due = due_tasks(&tasks, today);
        assert_eq!(due.iter().map(|task| task.title.as_str()).collect::<Vec<_>>(), ["hoy", "ayer"]);
        assert_eq!(tasks_toast(&due, today).unwrap().title, "2 tareas pendientes (1 vencidas)");
    }

    #[test]
    fn toast_text_is_escaped_and_fits_three_lines() {
        let toast = Toast {
            title: "Tom & Jerry <tj@x.com>".to_string(),
            lines: vec!["uno".to_string(), "dos".to_string(), "tres".to_string()],
            tag: "t".to_string(),
            group: "correo",
            sound: "ms-winsoundevent:Notification.Mail",
            ..Toast::default()
        };
        let xml = toast_xml(&toast, true);
        assert!(xml.contains("<text>Tom &amp; Jerry &lt;tj@x.com&gt;</text>"));
        assert_eq!(xml.matches("<text>").count(), 3);
        assert!(xml.contains("<text>dos\ntres</text>"));
        assert!(xml.contains("Notification.Mail"));
        assert!(toast_xml(&toast, false).contains("silent=\"true\""));
    }

    #[test]
    fn a_code_gets_its_own_copy_button() {
        let xml = toast_xml(&code_toast(&message("a", 1, true), "482913".to_string()), true);
        assert!(xml.contains("<action content=\"Copiar 482913\" arguments=\"copiar-codigo\""));
        assert!(roxmltree::Document::parse(&xml).is_ok());
        let plain = mail_toast("Trabajo", &[&message("a", 1, true)]).unwrap();
        assert!(!toast_xml(&plain, true).contains("<action"));
    }

    #[test]
    fn mail_buttons_say_what_they_do_and_have_distinct_ids() {
        let mut toast = mail_toast("Trabajo", &[&message("a", 1, true)]).unwrap();
        let mut actions = vec![MailAction::Archive, MailAction::Read];
        toast.mail = Some(MailButtons { account_id: "c".into(), message_id: "a".into(), actions: actions.clone() });
        let xml = toast_xml(&toast, true);
        assert!(xml.contains("<action content=\"Archivar\" arguments=\"archivar\""));
        assert!(xml.contains("<action content=\"Marcar como leído\" arguments=\"leido\""));
        assert!(roxmltree::Document::parse(&xml).is_ok());
        actions.extend(MailAction::ANSWERS);
        let ids: HashSet<&str> = actions.iter().map(|action| action.id()).collect();
        assert_eq!(ids.len(), actions.len());
        // Pulsar el aviso, y no un boton, devuelve el grupo: no puede confundirse con una accion.
        assert!(!ids.contains(toast.group) && !ids.contains(COPY_CODE));
    }

    /// Muestra un aviso con boton y espera a que se pulse: `cargo test -- --ignored copy_button`.
    #[test]
    #[ignore]
    fn copy_button_reaches_the_clipboard() {
        init_com();
        let notifier = notifier().expect("notificador");
        let mail = MailMessage {
            sender: "Prueba de Pulse Mail <prueba@example.com>".to_string(),
            subject: "Tu código de verificación".to_string(),
            preview: "Pulsa el botón para copiar el código de prueba.".to_string(),
            ..message("prueba-codigo", 1, true)
        };
        deliver(&notifier, &code_toast(&mail, "482913".to_string())).expect("aviso entregado");
        let copied = (0..240).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(250));
            crate::webhost::clipboard_text().as_deref() == Some("482913")
        });
        assert!(copied, "nadie ha pulsado el botón o no se ha copiado");
    }

    #[test]
    fn badge_shows_up_to_nine() {
        assert_eq!(badge_label(0), None);
        assert_eq!(badge_label(7).as_deref(), Some("7"));
        assert_eq!(badge_label(42).as_deref(), Some("9+"));
    }

    #[test]
    fn badge_icon_can_be_drawn() {
        let icon = badge_icon(24).expect("icono");
        // SAFETY: el icono lo acaba de crear `badge_icon`.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(icon) };
    }

    /// Muestra un aviso de verdad en este equipo: `cargo test -- --ignored windows_accepts`.
    #[test]
    #[ignore]
    fn windows_accepts_desktop_toasts() {
        init_com();
        let before = delivered_count().unwrap_or(0);
        let notifier = notifier().expect("notificador");
        let toast = Toast {
            title: "Pulse Mail".to_string(),
            lines: vec!["Prueba de avisos".to_string(), "Se puede borrar".to_string()],
            tag: "prueba".to_string(),
            group: "prueba",
            sound: "ms-winsoundevent:Notification.Default",
            ..Toast::default()
        };
        deliver(&notifier, &toast).expect("aviso entregado");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(delivered_count().expect("historial") >= before.min(1));
    }
}
