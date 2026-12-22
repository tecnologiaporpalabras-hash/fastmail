//! Ventanas aparte, como en Outlook: la redaccion sacada de la principal y los correos abiertos
//! con doble clic. Comparten el estado de `store`: cada ventana se apunta para redibujarse.

use std::cell::RefCell;
use std::collections::HashMap;

use super::*;
use crate::webhost::Slot;

thread_local! {
    static COMPOSE_WINDOW: RefCell<Option<WindowHandle>> = const { RefCell::new(None) };
    static MESSAGE_WINDOWS: RefCell<HashMap<String, WindowHandle>> = RefCell::default();
}

/// Clave con la que la ventana recibe los cambios del estado; se desconecta al cerrarse.
type Listener = std::rc::Rc<std::cell::Cell<Option<u64>>>;

/// Estado compartido para una ventana secundaria.
fn use_window_state(cx: &mut RenderCx, listener: &Listener) -> AppState {
    let (version, set_version) = cx.use_async_state(store::version());
    let registered = cx.use_ref(false);
    if !*registered.borrow() {
        registered.set(true);
        listener.set(Some(store::add_listener(set_version)));
    }
    let state = cx.use_memo(version, store::snapshot);
    webhost::sync(&state);
    state
}

/// Ventanas de primer nivel de este hilo.
fn thread_windows() -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GW_OWNER, GetWindow};

    unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> i32 {
        // SAFETY: `found` apunta al vector de `thread_windows`, vivo durante la enumeracion.
        unsafe {
            if GetWindow(window, GW_OWNER).is_null() {
                (*(found as *mut Vec<isize>)).push(window as isize);
            }
        }
        1
    }
    let mut found: Vec<isize> = Vec::new();
    // SAFETY: la funcion de retorno solo anade al vector, que sigue vivo hasta el final.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(collect), &mut found as *mut Vec<isize> as LPARAM) };
    found
}

/// Abre la ventana y avisa cuando Windows la destruye. Reactor no lo cuenta a los componentes:
/// se escucha el ultimo mensaje de la propia ventana (WM_NCDESTROY).
fn open_watched(
    window: ReactorWindow,
    render: impl Fn(&mut RenderCx) -> Element + 'static,
    on_destroy: impl FnOnce(WindowHandle) + 'static,
) -> windows_core::Result<WindowHandle> {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    let before = thread_windows();
    let handle = window.render(render)?;
    let created = thread_windows().into_iter().find(|window| !before.contains(window));
    if let Some(hwnd) = created {
        let callback: Box<Box<dyn FnOnce()>> = Box::new(Box::new(move || on_destroy(handle)));
        let data = Box::into_raw(callback) as usize;
        // SAFETY: la ventana es de este hilo; `data` se recupera y libera una sola vez en WM_NCDESTROY.
        let installed = unsafe { SetWindowSubclass(hwnd as _, Some(watch_proc), 1, data) } != 0;
        if !installed {
            // SAFETY: no se instalo: nadie mas tiene el puntero.
            drop(unsafe { Box::from_raw(data as *mut Box<dyn FnOnce()>) });
        }
    }
    Ok(handle)
}

unsafe extern "system" fn watch_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    id: usize,
    data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;
    // SAFETY: `data` es el puntero creado en `open_watched`; solo se libera aqui, una vez.
    unsafe {
        if message == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(watch_proc), id);
            let callback = Box::from_raw(data as *mut Box<dyn FnOnce()>);
            (*callback)();
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

fn new_window(title: &str, width: f64, height: f64) -> ReactorWindow {
    let window = ReactorWindow::new()
        .title(title)
        .inner_size(width, height)
        .inner_constraints(InnerConstraints { min_width: Some(560.0), min_height: Some(420.0), ..Default::default() })
        .backdrop(Backdrop::Mica);
    match window_icon() {
        Some(icon) => window.icon(icon),
        None => window,
    }
}

/// "Salir": cierra tambien las ventanas aparte. El borrador queda guardado.
pub fn close_all() {
    close_compose_window();
    let windows: Vec<WindowHandle> = MESSAGE_WINDOWS.with(|windows| windows.borrow_mut().drain().map(|(_, handle)| handle).collect());
    for handle in windows {
        handle.close();
    }
}

// ---------- Redaccion ----------

/// Saca la redaccion actual a su propia ventana. La principal vuelve a mostrar el lector.
pub fn open_compose_window() {
    if !store::read_state(|state| state.compose.open) {
        return;
    }
    store::set_compose_popped(true);
    if COMPOSE_WINDOW.with(|window| window.borrow().is_some()) {
        return;
    }
    let listener = Listener::default();
    let render_listener = listener.clone();
    let opened = open_watched(
        new_window("Nuevo correo - Pulse Mail", 980.0, 780.0),
        move |cx| compose_root(cx, &render_listener),
        move |_| {
            if let Some(id) = listener.take() {
                store::remove_listener(id);
            }
            COMPOSE_WINDOW.with(|window| window.borrow_mut().take());
            webhost::forget(&Slot::Compose);
            store::compose_window_closed();
        },
    );
    match opened {
        Ok(handle) => COMPOSE_WINDOW.with(|window| *window.borrow_mut() = Some(handle)),
        Err(error) => {
            storage::log_fault("compose-window", &format!("{error:?}"));
            store::set_compose_popped(false);
        }
    }
}

fn close_compose_window() {
    if let Some(handle) = COMPOSE_WINDOW.with(|window| window.borrow_mut().take()) {
        handle.close();
    }
}

fn compose_root(cx: &mut RenderCx, listener: &Listener) -> Element {
    let state = use_window_state(cx, listener);
    // Enviado o descartado: la ventana sobra. Se cierra fuera del render, cuando ya ha terminado.
    let open = state.compose.open && state.compose.popped;
    let marshaller = cx.use_ui_marshaller();
    cx.use_effect(open, move || {
        if !open {
            marshaller.dispatch(close_compose_window);
        }
    });
    if !open {
        return Element::Empty;
    }

    let view = grid((
        compose_dialogs(&state),
        compose_panel(&state, Slot::Compose),
    ));
    let view = COMPOSE_WINDOW_KEYS.with(|keys| keys.iter().cloned().fold(view, Grid::keyboard_accelerator));
    view.into()
}

thread_local! {
    static COMPOSE_WINDOW_KEYS: Vec<KeyboardAccelerator> =
        vec![KeyboardAccelerator::new(VirtualKey::Enter, VirtualKeyModifiers::Control, webhost::send)];
}

/// El aviso de descartar sale en la ventana donde se esta escribiendo.
fn compose_dialogs(state: &AppState) -> Element {
    group(vec![ContentDialog::new("¿Descartar borrador?")
        .content("Si descartas, se vaciará el borrador guardado.")
        .primary_button_text("Descartar")
        .close_button_text("Seguir editando")
        .is_open(state.compose.pending_replacement.is_none() && state.compose.confirm_discard)
        .on_closed(|result: ContentDialogResult| store::close_discard_dialog(matches!(result, ContentDialogResult::Primary)))
        .into(),
        send_dialog(state, true),
    ])
}

// ---------- Correos aparte ----------

/// Abre un correo en su propia ventana. Si ya estaba abierto, la ventana se sustituye por una nueva
/// al frente.
pub fn open_message_window(account_id: &str, message_id: &str) {
    let key = store::body_key(account_id, message_id);
    let Some(subject) = store::read_state(|state| state.find_message(account_id, message_id).map(|message| message.subject.clone()))
    else {
        return;
    };
    if let Some(previous) = MESSAGE_WINDOWS.with(|windows| windows.borrow_mut().remove(&key)) {
        previous.close();
    }
    store::open_message_window(account_id, message_id);

    let title = if subject.trim().is_empty() { "(Sin asunto)".to_string() } else { subject };
    let (account, message) = (account_id.to_string(), message_id.to_string());
    let window_key = key.clone();
    let closed_key = key.clone();
    let listener = Listener::default();
    let render_listener = listener.clone();
    let opened = open_watched(
        new_window(&format!("{title} - Pulse Mail"), 1000.0, 820.0),
        move |cx| message_root(cx, &account, &message, &window_key, &render_listener),
        move |handle| {
            if let Some(id) = listener.take() {
                store::remove_listener(id);
            }
            // Si el mismo correo ya se reabrio en otra ventana, su motor sigue siendo necesario.
            let mine = MESSAGE_WINDOWS.with(|windows| {
                let mut windows = windows.borrow_mut();
                match windows.get(&closed_key) {
                    Some(current) if *current == handle => {
                        windows.remove(&closed_key);
                        true
                    }
                    Some(_) => false,
                    None => true,
                }
            });
            if mine {
                webhost::forget(&Slot::Message(closed_key));
            }
        },
    );
    match opened {
        Ok(handle) => {
            MESSAGE_WINDOWS.with(|windows| windows.borrow_mut().insert(key, handle));
        }
        Err(error) => storage::log_fault("message-window", &format!("{error:?}")),
    }
}

fn close_message_window(key: &str) {
    if let Some(handle) = MESSAGE_WINDOWS.with(|windows| windows.borrow_mut().remove(key)) {
        handle.close();
    }
}

fn message_root(cx: &mut RenderCx, account_id: &str, message_id: &str, key: &str, listener: &Listener) -> Element {
    let state = use_window_state(cx, listener);

    let Some(message) = state.find_message(account_id, message_id) else {
        return empty_state("Este correo ya no está disponible", "Se ha movido o eliminado desde otra ventana.").into();
    };
    // Si el cuerpo se descarto de memoria, se vuelve a pedir.
    let missing = !state.bodies.contains_key(key);
    let (account_for_load, message_for_load) = (account_id.to_string(), message_id.to_string());
    cx.use_effect(missing, move || {
        if missing {
            store::ensure_body(&account_for_load, &message_for_load);
        }
    });

    let body = state.bodies.get(key);
    let html = state.settings.html_view;
    let images_allowed = state.show_images_for.iter().any(|item| item == key);

    let reply = |action: &'static str| {
        let (account, message) = (account_id.to_string(), message_id.to_string());
        move || {
            store::reply_from_window(&account, &message, action);
            open_compose_window();
        }
    };
    let delete = {
        let (account, message, key) = (account_id.to_string(), message_id.to_string(), key.to_string());
        move || {
            store::select_from_window(&account, &message);
            store::delete_messages(vec![message.clone()]);
            close_message_window(&key);
        }
    };
    let images_key = key.to_string();
    let print_key = key.to_string();
    let mut tools: Vec<Element> = vec![
        fluent::tool(icons::REPLY, "Responder").on_click(reply("reply")).into(),
        fluent::tool(icons::REPLY_ALL, "Responder a todos").on_click(reply("reply_all")).into(),
        fluent::tool(icons::FORWARD, "Reenviar").on_click(reply("forward")).into(),
        group_separator(),
        fluent::tool(icons::DELETE, "Eliminar").on_click(delete).into(),
    ];
    if html {
        tools.push(
            fluent::tool(icons::PRINT, "Imprimir")
                .on_click(move || webhost::print_in(&Slot::Message(print_key.clone())))
                .into(),
        );
        if !images_allowed && !state.scam_blocks(key) {
            tools.push(
                fluent::tool(icons::PICTURES, "Mostrar imágenes")
                    .on_click(move || store::allow_remote_images_for(&images_key))
                    .into(),
            );
        }
    }

    let mut recipients = vec![format!("Para: {}", display_or_dash(&message.to))];
    if !message.cc.trim().is_empty() {
        recipients.push(format!("CC: {}", message.cc));
    }
    let attachments = match body {
        Some(BodyState::Loaded(body)) => attachment_row(account_id, message_id, &body.attachments),
        _ => Element::Empty,
    };
    let header = vstack((
        ribbon_band(tools),
        hstack((
            person_avatar(
                &sender_display_name(&message.sender),
                state.photo_for(crate::model::recipient_address(&message.sender)),
                42.0,
            ),
            vstack((
                text_block(message.subject.clone()).font_size(20.0).semibold().wrap().selectable(),
                text_block(message.sender.clone()).font_size(13.0).wrap().selectable(),
                text_block(recipients.join("  |  "))
                    .font_size(12.0)
                    .foreground(ThemeRef::SecondaryText)
                    .wrap()
                    .selectable(),
                text_block(format_full_date(message.date_epoch)).font_size(12.0).foreground(ThemeRef::TertiaryText),
            ))
            .spacing(3.0),
        ))
        .spacing(12.0),
        attachments,
        divider(),
        crate::scam_bar(&state, account_id, message),
        crate::event_views::invitation_card(&state, account_id, message),
    ))
    .spacing(10.0)
    .padding(Thickness::uniform(16.0));

    let status: Element = match body {
        Some(BodyState::Failed(error)) => InfoBar::new("No se pudo abrir el mensaje")
            .message(format!("{error} Vista previa: {}", message.preview))
            .error()
            .into(),
        Some(BodyState::Loaded(_)) => Element::Empty,
        _ => ProgressRing::indeterminate().width(32.0).height(32.0).into(),
    };
    let content: Element = if html {
        webhost::element_in(Slot::Message(key.to_string()))
    } else {
        let text = match body {
            Some(BodyState::Loaded(body)) if !body.text.is_empty() => body.text.clone(),
            Some(BodyState::Loaded(_)) => "(Este mensaje no tiene texto)".to_string(),
            _ => String::new(),
        };
        scroll_viewer(text_block(text).wrap().selectable().padding(Thickness::uniform(20.0))).into()
    };
    grid((
        header.grid_row(0),
        content.grid_row(1),
        border(status)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Top)
            .margin(Thickness::uniform(24.0))
            .grid_row(1),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0)])
    .background(ThemeRef::LayerFill)
    .into()
}
