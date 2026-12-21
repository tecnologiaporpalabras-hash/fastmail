//! Motor HTML: un WebView2 por sitio donde se muestra un documento (`Slot`). La ventana principal
//! comparte uno entre lector y redactor (nunca se ven a la vez); la redaccion sacada a su ventana y
//! cada correo abierto aparte llevan el suyo.
//!
//! Solo existe mientras hay algo que mostrar. Cuando la vista deja de incluirlo, el control se
//! desmonta y sus procesos terminan: por eso las demas pantallas no pagan su memoria.

use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use windows_core::{IInspectable, IUnknown, Interface};
use windows_reactor::Element;
use windows_webview::{EventRegistration, MemoryUsageTargetLevel, WebResourceResponse, WebView, webview};

use crate::html;
use crate::model::MessageBody;
use crate::store::{self, AppState, BodyState};

/// Dominio reservado: nunca sale a la red porque cada peticion se responde desde memoria.
const DOC_ROOT: &str = "https://fluentmail.invalid/";

#[derive(Clone, Debug, PartialEq)]
enum Wanted {
    /// Mensaje del lector; sin cuerpo, una pagina en blanco mientras se descarga.
    Read { id: String, body: Option<Arc<MessageBody>>, allow_images: bool },
    Edit { generation: u64 },
    Signature { generation: u64 },
}

/// Donde vive cada motor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    /// Ventana principal: lector o redactor.
    Main,
    /// Ventana propia de la redaccion.
    Compose,
    /// Ventana de un correo, por su clave de cuerpo.
    Message(String),
}

/// Documento editable en pantalla, que determina adonde va lo que envia el editor.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Editor {
    Compose,
    Signature,
}

impl Wanted {
    fn id(&self) -> String {
        match self {
            Self::Read { id, .. } => id.clone(),
            Self::Edit { generation } => format!("edit:{generation}"),
            Self::Signature { generation } => format!("signature:{generation}"),
        }
    }
}

#[derive(Default)]
struct Pane {
    web: Option<WebView>,
    registrations: Vec<EventRegistration>,
    control: Option<IInspectable>,
    /// Contenido en pantalla: si coincide con lo que se quiere, no se vuelve a navegar.
    shown: String,
    editor: Option<(Editor, u64)>,
    focus_on_load: bool,
    serial: u64,
    url: String,
    document: Option<String>,
    csp: String,
}

thread_local! {
    static PANES: RefCell<HashMap<Slot, Pane>> = RefCell::default();
    static WIDGETS: RefCell<HashMap<Slot, windows_reactor::WebView2>> = RefCell::default();
    static LINKS: RefCell<Vec<(Option<IUnknown>, windows_reactor::WebView2)>> = const { RefCell::new(Vec::new()) };
}

fn with_pane<R>(slot: &Slot, change: impl FnOnce(&mut Pane) -> R) -> Option<R> {
    PANES.with(|panes| panes.borrow_mut().get_mut(slot).map(change))
}

/// Variables que lee WebView2 al crear su entorno. Hay que fijarlas antes de la primera ventana.
pub fn configure_process() {
    let folder = crate::storage::data_dir().join("webview2");
    // SAFETY: se llama al principio de `main`, antes de crear ningun otro hilo.
    unsafe {
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", folder);
        let mut arguments = "--renderer-process-limit=1 --disable-extensions --disable-background-networking \
             --disable-component-update --disable-sync --disk-cache-size=1 --no-first-run --disable-gpu \
             --disable-features=msSmartScreenProtection,Translate,AutofillServerCommunication"
            .to_string();
        // Solo al desarrollar: permite mirar por dentro el lector. Una version publicada lo ignora.
        if cfg!(debug_assertions)
            && let Ok(extra) = std::env::var("FLUENT_MAIL_WEBVIEW_ARGS")
        {
            arguments = format!("{arguments} {extra}");
        }
        std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", arguments);
    }
}

/// Motor de la ventana principal.
pub fn element() -> Element {
    element_in(Slot::Main)
}

/// El widget se reutiliza entre renders para que sus callbacks no cambien.
pub fn element_in(slot: Slot) -> Element {
    WIDGETS
        .with(|widgets| widgets.borrow_mut().entry(slot.clone()).or_insert_with(|| build_widget(slot)).clone())
        .into()
}

/// Olvida el widget de una ventana que ya se cerro.
pub fn forget(slot: &Slot) {
    WIDGETS.with(|widgets| widgets.borrow_mut().remove(slot));
}

fn identity(control: &IInspectable) -> Option<IUnknown> {
    control.cast::<IUnknown>().ok()
}

/// Cada control nativo lleva su propio enlace con `windows-webview`. Al sustituir un control por
/// otro, Reactor monta el nuevo antes de desmontar el viejo: un enlace compartido se quedaria con
/// el estado del viejo y el nuevo no llegaria a iniciarse.
fn build_widget(slot: Slot) -> windows_reactor::WebView2 {
    let unmount_slot = slot.clone();
    windows_reactor::web_view2()
        .on_mounted(move |handle| {
            let control = handle.as_inspectable().clone();
            let key = identity(&control);
            let ready_key = key.clone();
            let ready_slot = slot.clone();
            let link = webview(move |web| {
                // El motor de un control ya sustituido no debe ocupar el lugar del actual.
                let current = with_pane(&ready_slot, |pane| pane.control.as_ref().and_then(identity)).flatten();
                if current.is_some() && current == ready_key {
                    on_ready(ready_slot.clone(), web);
                }
            });
            PANES.with(|panes| {
                panes
                    .borrow_mut()
                    .insert(slot.clone(), Pane { control: Some(control.clone()), ..Pane::default() });
            });
            if let Some(mounted) = &link.mounted {
                mounted.invoke(Some(control));
            }
            LINKS.with(|links| links.borrow_mut().push((key, link)));
        })
        .on_unmounted(move |handle| {
            let control = handle.as_inspectable().clone();
            let key = identity(&control);
            // Soltar aqui todas las referencias es lo que permite que el motor se cierre.
            let removed = PANES.with(|panes| {
                let mut panes = panes.borrow_mut();
                let current = panes.get(&unmount_slot).and_then(|pane| pane.control.as_ref().and_then(identity));
                if current == key { panes.remove(&unmount_slot) } else { None }
            });
            drop(removed);
            let link = LINKS.with(|links| {
                let mut links = links.borrow_mut();
                links.iter().position(|(item, _)| *item == key).map(|index| links.remove(index).1)
            });
            if let Some(unmounted) = link.as_ref().and_then(|link| link.unmounted.as_ref()) {
                unmounted.invoke(Some(control));
            }
        })
}

fn on_ready(slot: Slot, web: WebView) {
    if let Ok(settings) = web.settings() {
        let _ = settings.set_web_message_enabled(true);
        let _ = settings.set_default_script_dialogs_enabled(false);
        let _ = settings.set_host_objects_allowed(false);
        let _ = settings.set_dev_tools_enabled(false);
        let _ = settings.set_general_autofill_enabled(false);
        let _ = settings.set_password_autosave_enabled(false);
        let _ = settings.set_browser_accelerator_keys_enabled(false);
        let _ = settings.set_swipe_navigation_enabled(false);
        let _ = settings.set_built_in_error_page_enabled(false);
        // La barra de estado muestra a donde lleva un enlace antes de pulsarlo.
        let _ = settings.set_status_bar_enabled(true);
    }
    let _ = web.set_memory_usage_target_level(MemoryUsageTargetLevel::Low);

    let mut registrations = Vec::new();
    let serve_slot = slot.clone();
    registrations.extend(
        web.on_web_resource_requested(&format!("{DOC_ROOT}*"), move |request| serve(&serve_slot, &request.uri())).ok(),
    );
    let navigation_slot = slot.clone();
    registrations.extend(
        web.on_navigation_starting(move |args| {
            let uri = args.uri();
            if !is_own_navigation(&navigation_slot, &uri) {
                let _ = args.set_cancel(true);
                if args.is_user_initiated() {
                    open_link(&navigation_slot, &uri, "");
                }
            }
        })
        .ok(),
    );
    let window_slot = slot.clone();
    registrations.extend(
        web.on_new_window_requested(move |args| {
            let _ = args.set_handled(true);
            if args.is_user_initiated() {
                open_link(&window_slot, &args.uri(), "");
            }
        })
        .ok(),
    );
    let completed_slot = slot.clone();
    registrations.extend(
        web.on_navigation_completed(move |_| {
            // En una respuesta se escribe directamente en el cuerpo. En un correo nuevo, el foco se
            // queda donde estaba para rellenar primero los destinatarios.
            let write_now = with_pane(&completed_slot, |pane| std::mem::take(&mut pane.focus_on_load)).unwrap_or(false);
            if write_now {
                focus_control(&completed_slot);
            }
        })
        .ok(),
    );
    let message_slot = slot.clone();
    registrations.extend(
        web.on_web_message_received(move |args| on_message(&message_slot, &args.web_message_as_json())).ok(),
    );
    let failed_slot = slot.clone();
    registrations.extend(
        web.on_process_failed(move |_| {
            // Si el proceso del documento cae, el siguiente render lo vuelve a cargar.
            with_pane(&failed_slot, |pane| pane.shown.clear());
            store::refresh_view();
        })
        .ok(),
    );

    with_pane(&slot, |pane| {
        pane.web = Some(web);
        pane.registrations = registrations;
        pane.shown.clear();
    });
    store::refresh_view();
}

fn open_link(slot: &Slot, uri: &str, label: &str) {
    let key = match slot {
        Slot::Message(key) => key.clone(),
        Slot::Main => store::read_state(AppState::selected_body_key).unwrap_or_default(),
        Slot::Compose => String::new(),
    };
    store::open_link_from(&key, uri, label);
}

/// Solo se navega al documento actual y a sus anclas: todo lo demas se abre fuera o se bloquea.
fn is_own_navigation(slot: &Slot, uri: &str) -> bool {
    let current = with_pane(slot, |pane| pane.url.clone()).unwrap_or_default();
    !current.is_empty()
        && (uri == current || uri.strip_prefix(current.as_str()).is_some_and(|rest| rest.starts_with('#')))
}

fn serve(slot: &Slot, uri: &str) -> Option<WebResourceResponse> {
    with_pane(slot, |pane| {
        if uri != pane.url {
            return Some(WebResourceResponse::new(Vec::new()).status(404, "Not Found"));
        }
        // Se entrega una sola vez: asi el documento no queda duplicado en esta memoria.
        let document = pane.document.take()?;
        Some(
            WebResourceResponse::new(document.into_bytes())
                .content_type("text/html; charset=utf-8")
                .header("Content-Security-Policy", &pane.csp)
                .header("Cache-Control", "no-store"),
        )
    })
    .flatten()
}

fn on_message(slot: &Slot, json: &str) {
    let Ok(message) = serde_json::from_str::<serde_json::Value>(json) else {
        return;
    };
    let editor = with_pane(slot, |pane| pane.editor).flatten();
    if editor.is_none() && let Some(link) = message["link"].as_str() {
        open_link(slot, link, message["label"].as_str().unwrap_or_default());
        return;
    }
    if let Some(key) = message["k"].as_str() {
        // Los atajos actuan sobre la lista de la ventana principal: no desde un correo aparte.
        if editor.is_none() && *slot == Slot::Main {
            store::handle_key(key, message["s"].as_bool().unwrap_or(false));
        }
        return;
    }
    // Un mensaje en vuelo de un borrador anterior no puede pisar el actual.
    let Some((kind, _)) = editor.filter(|(_, generation)| message["g"].as_u64() == Some(*generation)) else {
        return;
    };
    if message.get("send").is_some() {
        if kind == Editor::Compose {
            send();
        }
    } else if let Some(word) = message["slash"].as_str() {
        if kind == Editor::Compose {
            store::templates::slash(word);
        }
    } else if let Some(name) = message["dropped"].as_str() {
        if kind == Editor::Compose {
            match message["data"].as_str() {
                Some(data) => store::drop_data(name.to_string(), data.to_string()),
                None => store::drop_rejected(name, message["big"].as_bool().unwrap_or(false)),
            }
        }
    } else if let Some(format) = message.get("fmt") {
        store::set_editor_format(
            format["bold"].as_bool().unwrap_or(false),
            format["italic"].as_bool().unwrap_or(false),
            format["underline"].as_bool().unwrap_or(false),
        );
    } else {
        apply_editor_content(kind, &message);
    }
}

fn apply_editor_content(kind: Editor, value: &serde_json::Value) {
    if let (Some(html), Some(text)) = (value["html"].as_str(), value["text"].as_str()) {
        let (html, text) = (html.to_string(), text.to_string());
        match kind {
            Editor::Compose => store::update_draft(|draft| {
                draft.body_html = html;
                draft.body = text;
            }),
            Editor::Signature => store::set_signature_html(html),
        }
    }
}

fn wanted(state: &AppState, slot: &Slot) -> Option<Wanted> {
    if !state.settings.html_view {
        return None;
    }
    match slot {
        Slot::Compose => return state.compose.open.then_some(Wanted::Edit { generation: state.compose.generation }),
        Slot::Message(key) => return Some(read_wanted(state, key, key)),
        Slot::Main => {}
    }
    if state.page == crate::model::AppPage::Signatures && !state.signature_source {
        return Some(Wanted::Signature { generation: state.signature_generation });
    }
    if state.page != crate::model::AppPage::Mail {
        return None;
    }
    if state.compose.open && !state.compose.popped {
        return Some(Wanted::Edit { generation: state.compose.generation });
    }
    state.selected_message()?;
    let key = state.selected_body_key()?;
    let message_id = state.selected_message_id.clone().unwrap_or_default();
    Some(read_wanted(state, &key, &message_id))
}

/// Documento de lectura de un cuerpo; en blanco mientras se descarga.
fn read_wanted(state: &AppState, key: &str, waiting_id: &str) -> Wanted {
    match state.bodies.get(key) {
        Some(BodyState::Loaded(body)) => {
            let allow_images = state.show_images_for.iter().any(|item| item == key) && !state.scam_blocks(key);
            Wanted::Read {
                id: format!("read:{key}:{allow_images}"),
                body: Some(body.clone()),
                allow_images,
            }
        }
        // Mientras llega, el documento anterior no debe seguir a la vista bajo otro asunto.
        _ => Wanted::Read { id: format!("wait:{waiting_id}"), body: None, allow_images: false },
    }
}

fn reading_content(body: Option<&MessageBody>, nonce: &str) -> String {
    let content = match body {
        None => String::new(),
        Some(MessageBody { html: Some(content), .. }) => return html::reading_document(content, nonce),
        Some(body) if body.text.is_empty() => "<p style=\"color:#666\">(Este mensaje no tiene texto)</p>".to_string(),
        Some(body) => html::text_to_html(&body.text),
    };
    html::reading_document(&content, nonce)
}

/// Idioma de Windows (`es-ES`): indica al corrector como leer lo que se escribe.
fn system_language() -> &'static str {
    static LANGUAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LANGUAGE.get_or_init(|| {
        let mut buffer = [0_u16; 85];
        // SAFETY: el puntero y la longitud describen `buffer`, y la funcion no escribe mas alla.
        let length = unsafe {
            windows_sys::Win32::Globalization::GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32)
        };
        let name = String::from_utf16_lossy(&buffer[..(length.max(1) as usize - 1)]);
        if name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-') && !name.is_empty() {
            name
        } else {
            "es".to_string()
        }
    })
}

fn random_nonce() -> String {
    let hash = |seed: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(seed);
        hasher.finish()
    };
    format!("{:016x}{:016x}", hash(1), hash(2))
}

/// Lleva el motor al contenido del estado. Se llama en cada render, en el hilo de la interfaz.
pub fn sync(state: &AppState) {
    let slots: Vec<Slot> = PANES.with(|panes| panes.borrow().keys().cloned().collect());
    for slot in slots {
        sync_slot(state, &slot);
    }
}

fn sync_slot(state: &AppState, slot: &Slot) {
    let Some(want) = wanted(state, slot) else {
        return;
    };
    let target = with_pane(slot, |pane| {
        let web = pane.web.clone()?;
        let id = want.id();
        if pane.shown == id {
            return Some((web, None));
        }
        let nonce = random_nonce();
        let (document, csp, editor) = match &want {
            Wanted::Read { body, allow_images, .. } => (
                reading_content(body.as_deref(), &nonce),
                html::reader_csp(*allow_images, &nonce),
                None,
            ),
            Wanted::Edit { generation } => {
                let draft = &state.compose.draft;
                let content = if draft.body_html.is_empty() {
                    html::text_to_editable(&draft.body)
                } else {
                    draft.body_html.clone()
                };
                (
                    html::editor_document(&nonce, *generation, &content, state.settings.spellcheck, system_language()),
                    html::editor_csp(&nonce, false),
                    Some((Editor::Compose, *generation)),
                )
            }
            Wanted::Signature { generation } => (
                html::editor_document(&nonce, *generation, &state.signature_html, state.settings.spellcheck, system_language()),
                html::editor_csp(&nonce, true),
                Some((Editor::Signature, *generation)),
            ),
        };
        pane.shown = id;
        pane.serial += 1;
        pane.url = format!("{DOC_ROOT}d/{}", pane.serial);
        pane.document = Some(document);
        pane.csp = csp;
        pane.editor = editor;
        pane.focus_on_load = matches!(want, Wanted::Edit { .. }) && !state.compose.draft.to.trim().is_empty();
        Some((web, Some(pane.url.clone())))
    })
    .flatten();
    let Some((web, navigation)) = target else {
        return;
    };
    if let Some(url) = navigation {
        let _ = web.navigate(&url);
    }
    if !matches!(want, Wanted::Read { .. })
        && let Some(insert) = store::take_pending_insert()
    {
        run_in(slot, &format!("fm.insert({})", js_string(&insert)));
    }
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Motor que tiene abierto el editor: el de la redaccion antes que el de la firma.
fn editor_slot() -> Slot {
    PANES.with(|panes| {
        let panes = panes.borrow();
        let find = |kind: Editor| {
            panes
                .iter()
                .find(|(_, pane)| pane.editor.is_some_and(|(current, _)| current == kind))
                .map(|(slot, _)| slot.clone())
        };
        find(Editor::Compose).or_else(|| find(Editor::Signature)).unwrap_or(Slot::Main)
    })
}

/// Ejecuta una orden del redactor y devuelve el teclado al texto.
fn run(script: &str) {
    run_in(&editor_slot(), script);
}

fn run_in(slot: &Slot, script: &str) {
    let Some(web) = with_pane(slot, |pane| pane.web.clone()).flatten() else {
        return;
    };
    // El aviso de fin llega despues de que se cierre el menu que se acaba de pulsar: antes, el
    // menu volveria a quedarse con el foco.
    let focus_slot = slot.clone();
    let _ = web.execute_script(script, move |_| focus_control(&focus_slot));
}

/// Reactor no publica `UIElement.Focus`. Se llama por su posicion en la interfaz WinRT, que no
/// cambia nunca para un mismo IID (comprobada en los metadatos de WinUI 1.8 y 2.6).
fn focus_control(slot: &Slot) {
    const IUI_ELEMENT: windows_core::GUID =
        windows_core::GUID::from_u128(0xc3c01020_320c_5cf6_9d24_d396bbfa4d8b);
    const FOCUS_SLOT: usize = 6 + 220;
    const FOCUS_STATE_PROGRAMMATIC: i32 = 3;
    type Focus = unsafe extern "system" fn(*mut core::ffi::c_void, i32, *mut bool) -> windows_core::HRESULT;

    let Some(control) = with_pane(slot, |pane| pane.control.clone()).flatten() else {
        return;
    };
    let mut raw = std::ptr::null_mut();
    // SAFETY: `query` devuelve una referencia propia a IUIElement, que `from_raw` libera al salir;
    // la firma y la posicion salen de los metadatos de esa misma interfaz.
    unsafe {
        if control.query(&IUI_ELEMENT, &mut raw).is_err() || raw.is_null() {
            return;
        }
        let element = IUnknown::from_raw(raw);
        let table = *(element.as_raw() as *const *const *const core::ffi::c_void);
        let focus: Focus = std::mem::transmute(*table.add(FOCUS_SLOT));
        let mut done = false;
        let _ = focus(element.as_raw(), FOCUS_STATE_PROGRAMMATIC, &mut done);
    }
}

pub fn exec(command: &str, argument: Option<&str>) {
    let argument = argument.map(js_string).unwrap_or_else(|| "null".to_string());
    run(&format!("fm.exec({},{argument})", js_string(command)));
}

/// Imprime lo que muestra el lector con la vista previa de impresion de Edge.
pub fn print() {
    run_in(&Slot::Main, "window.print()");
}

/// Imprime un correo abierto en su propia ventana.
pub fn print_in(slot: &Slot) {
    run_in(slot, "window.print()");
}

pub fn set_font_size(points: &str) {
    if points.chars().all(|ch| ch.is_ascii_digit()) {
        run(&format!("fm.size({points})"));
    }
}

pub fn insert_html(content: &str) {
    run(&format!("fm.insert({})", js_string(content)));
}

pub fn insert_signature(content: &str) {
    run(&format!("fm.signature({})", js_string(content)));
}

pub fn insert_link(url: &str) {
    run(&format!("fm.link({})", js_string(url)));
}

pub fn set_spellcheck(enabled: bool) {
    run(&format!("fm.spell({enabled})"));
}

/// Lee lo ultimo del editor (puede estar aun en la espera del guardado) y despues continua.
fn with_editor_content(kind: Editor, then: impl FnOnce(Option<String>) + 'static) {
    let generation = store::read_state(|state| match kind {
        Editor::Compose => state.compose.generation,
        Editor::Signature => state.signature_generation,
    });
    let target = PANES.with(|panes| {
        panes
            .borrow()
            .values()
            .find(|pane| pane.editor == Some((kind, generation)))
            .and_then(|pane| pane.web.clone())
    });
    let Some(web) = target else {
        then(None);
        return;
    };
    let pending = std::rc::Rc::new(std::cell::Cell::new(Some(then)));
    let retry = pending.clone();
    let started = web.execute_script("fm.get()", move |result| {
        let current = store::read_state(|state| match kind {
            Editor::Compose => state.compose.open && state.compose.generation == generation,
            Editor::Signature => state.signature_generation == generation,
        });
        if !current {
            return;
        }
        let mut selection = None;
        if let Ok(value) = result
            && let Ok(content) = serde_json::from_str::<serde_json::Value>(&value)
            && content["g"].as_u64() == Some(generation)
        {
            apply_editor_content(kind, &content);
            selection = content["selection"].as_str().map(str::to_string);
        }
        if let Some(then) = pending.take() {
            then(selection);
        }
    });
    if started.is_err()
        && let Some(then) = retry.take()
    {
        then(None);
    }
}

pub fn send() {
    with_editor_content(Editor::Compose, |_| store::send_draft());
}

/// Inserta una plantilla en el redactor; `replace_slash` sustituye el `/palabra` recien escrito.
pub fn insert_template(html: &str, replace_slash: bool) {
    let popped = store::read_state(|state| state.compose.popped);
    let slot = if popped { Slot::Compose } else { Slot::Main };
    let call = if replace_slash { "slash" } else { "insert" };
    run_in(&slot, &format!("fm.{call}({})", js_string(html)));
}

/// Guarda como plantilla lo que hay ahora en el editor.
pub fn save_template() {
    with_editor_content(Editor::Compose, |_| store::templates::save_from_compose());
}

/// Programa el envio con el contenido actual del editor.
pub fn schedule_send(label: String) {
    with_editor_content(Editor::Compose, move |_| store::later::schedule(label));
}

pub fn ai_rewrite(action: crate::intelligence::compose::Rewrite) {
    with_editor_content(Editor::Compose, move |selection| store::ai::rewrite(action, selection));
}

pub fn apply_ai_rewrite() {
    let text = store::read_state(|state| {
        if !state.settings.ai.enabled || state.compose.sending {
            return None;
        }
        let store::ai::WritingState::Ready(text) = store::ai::active_rewrite(state)? else { return None };
        Some((text.clone(), state.settings.html_view, state.compose.popped))
    });
    let Some((text, html, popped)) = text else { return };
    if html {
        let slot = if popped { Slot::Compose } else { Slot::Main };
        run_in(&slot, &format!("fm.insertText({})", js_string(&text)));
    } else {
        store::update_draft(|draft| {
            draft.body = format!("{text}\n\n{}", draft.body);
            draft.body_html.clear();
        });
    }
    store::ai::dismiss_rewrite();
}

pub fn save_signature() {
    with_editor_content(Editor::Signature, |_| store::save_signature());
}

pub fn toggle_signature_source(enabled: bool) {
    with_editor_content(Editor::Signature, move |_| store::set_signature_source(enabled));
}

/// Pega la firma con el HTML original del portapapeles.
pub fn paste_signature() {
    store::paste_signature_html(clipboard_html().unwrap_or_default());
}

/// Copia texto al portapapeles de Windows.
pub fn copy_text(text: &str) -> bool {
    copy(text, false)
}

/// Como `copy_text`, pero sin dejarlo en el historial (Win+V) ni subirlo al portapapeles en la nube.
pub fn copy_secret(text: &str) -> bool {
    // Otra app puede tener el portapapeles abierto un instante; aqui nadie va a ver el fallo.
    (0..10).any(|attempt| {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        copy(text, true)
    })
}

fn copy(text: &str, secret: bool) -> bool {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let size = wide.len() * std::mem::size_of::<u16>();
    // SAFETY: se copia dentro del bloque reservado de `size` bytes; si SetClipboardData lo acepta,
    // el bloque pasa a ser del sistema y no se libera; si no, se libera aqui. El portapapeles se
    // cierra en todos los caminos tras abrirlo.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, size);
        let mut copied = false;
        if !memory.is_null() {
            let target = GlobalLock(memory) as *mut u16;
            if !target.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
                GlobalUnlock(memory);
                copied = !SetClipboardData(CF_UNICODETEXT, memory).is_null();
            }
            if !copied {
                GlobalFree(memory);
            }
        }
        if copied && secret {
            // Windows mira estos formatos: un DWORD a cero dice que no.
            for name in ["ExcludeClipboardContentFromMonitorProcessing", "CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
                let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
                let format = RegisterClipboardFormatW(name.as_ptr());
                let flag = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, std::mem::size_of::<u32>());
                if !flag.is_null() && (format == 0 || SetClipboardData(format, flag).is_null()) {
                    GlobalFree(flag);
                }
            }
        }
        CloseClipboard();
        copied
    }
}

#[cfg(test)]
pub fn clipboard_text() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;
    // SAFETY: solo se lee dentro del tamano del bloque y antes de desbloquearlo.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let mut text = None;
        if !handle.is_null() {
            let data = GlobalLock(handle) as *const u16;
            if !data.is_null() {
                let wide = std::slice::from_raw_parts(data, GlobalSize(handle) / 2);
                let end = wide.iter().position(|unit| *unit == 0).unwrap_or(wide.len());
                text = Some(String::from_utf16_lossy(&wide[..end]));
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        text
    }
}

fn clipboard_html() -> Option<Vec<u8>> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    let name: Vec<u16> = "HTML Format".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: el nombre termina en cero; el puntero bloqueado solo se lee dentro de su tamano y
    // antes de desbloquearlo, y el portapapeles se cierra en todos los caminos tras abrirlo.
    unsafe {
        let format = RegisterClipboardFormatW(name.as_ptr());
        if format == 0 || OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(format);
        let mut bytes = None;
        if !handle.is_null() {
            let data = GlobalLock(handle) as *const u8;
            if !data.is_null() {
                bytes = Some(std::slice::from_raw_parts(data, GlobalSize(handle)).to_vec());
                GlobalUnlock(handle);
            }
        }
        CloseClipboard();
        bytes
    }
}
