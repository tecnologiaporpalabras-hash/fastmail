#![cfg_attr(not(test), windows_subsystem = "windows")]

mod activation;
mod ai_views;
mod backdrop;
mod briefing_view;
mod calendar_drag;
mod calendar_views;
mod event_views;
mod connectors;
mod digest_view;
mod gestures;
mod html;
mod intelligence;
mod layout;
mod mail_menu;
mod context_menu;
mod menu_bindings;
mod model;
mod native;
mod chrome;
mod codes;
mod fluent;
mod notify;
mod perf;
mod panes;
mod photos;
mod pim_views;
mod popout;
mod planner;
mod presets;
mod quick_add;
mod scam;
mod services;
mod smart_views;
mod tag_colors;
mod smart_db;
mod storage;
mod startup;
mod store;
mod tray;
mod webhost;

use chrono::{Datelike, Local};
use fluent::icons;
use gestures::{PULL_COMMIT_DISTANCE, SWIPE_COMMIT_DISTANCE, SwipeDrag, SwipeEnd, allowed_offset, pull_distance};
use model::{
    AccountProvider, AppPage, CalendarEvent, ContactCard, DEFAULT_SELECTION_COLOR, Draft, MailAccount, MailFolder,
    MailMessage, ServiceSource, SwipeAction, TaskItem,
};
use services::{
    date_group, format_full_date, format_list_date, format_size, initials_from_text,
    one_line, parse_hex_color, sender_display_name,
};
use calendar_views::calendar_view;
use pim_views::{contacts_view, tasks_view};
use store::{AppState, BodyState, MailTab, Notice, RibbonTab, Severity};
use windows_reactor::*;

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [option, report] = args.as_slice()
        && option == "--index-local"
    {
        if let Err(error) = store::semantic::headless(std::path::Path::new(report)) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    // Al pulsar un aviso, Windows abre la app otra vez: se trae al frente la que ya estaba.
    let request = activation::requested();
    if notify::hand_off_to_running_instance(request.as_deref()) {
        return Ok(());
    }
    let hidden = startup::launched_at_login();
    perf::mark_process_start();
    recovery::install_panic_hook();
    webhost::configure_process();
    store::start();
    // Al iniciar sesion no se abre la ventana, salvo que no fuera a quedar icono con el que abrirla.
    store::set_hidden(hidden && store::read_state(|state| state.settings.keep_running));
    if let Some(request) = &request {
        activation::open(request);
    }

    let app_builder = App::new();
    // WinUI no toma el icono del exe para la ventana. Si faltara el archivo, se abre sin el en lugar de fallar.
    let app_builder = match window_icon() {
        Some(icon) => app_builder.icon(icon),
        None => app_builder,
    };
    app_builder
        .title("Pulse Mail")
        .inner_size(1360.0, 860.0)
        // Por debajo de esto ya no cabe ni una sola columna (ver `layout`).
        .inner_constraints(InnerConstraints {
            min_width: Some(560.0),
            min_height: Some(500.0),
            ..Default::default()
        })
        .backdrop(Backdrop::Mica)
        .on_exit(|| {
            store::flush_mail_changes();
            storage::flush_draft();
        })
        // Sin consola, un fallo de render solo quedaria visible en este registro.
        .on_fault(|fault: &Fault| recovery::fault(fault.context, &fault.message))
        .render(app)
        .inspect_err(|error| storage::log_fault("startup", &error.to_string()))
}

/// `AppIcon.ico`, que `build.rs` deja junto al ejecutable.
fn window_icon() -> Option<String> {
    let icon = std::env::current_exe().ok()?.parent()?.join("AppIcon.ico");
    icon.is_file().then(|| icon.display().to_string())
}

/// Unico render con estado: cada cambio en `store` incrementa la version y redibuja.
fn app(cx: &mut RenderCx) -> Element {
    native::remember_ui(cx.use_ui_marshaller());
    perf::first_render_ms();
    let (version, set_version) = cx.use_async_state(0_u64);
    store::install_notifier(set_version);
    let state = cx.use_memo(version, store::snapshot);
    webhost::sync(&state);
    tray::sync(&state);
    notify::set_unread_badge(if state.settings.taskbar_badge { state.inbox_unread() } else { 0 });

    let dpi = f64::from(cx.use_dpi());
    layout::set_window(cx.use_inner_size().width, dpi / 96.0);

    // Escondida no se dibuja la pantalla: asi se cierra el visor de correos, que es lo que mas memoria
    // gasta. Con algo a medio escribir se deja como esta.
    let writing = (state.compose.open && !state.compose.popped) || matches!(state.page, AppPage::Signatures | AppPage::Settings);
    let asleep = state.hidden && !writing;
    let content: Element = match state.page {
        _ if asleep => Element::Empty,
        AppPage::Mail => mail_view(&state),
        AppPage::Calendar => calendar_view(&state),
        AppPage::Contacts => contacts_view(&state),
        AppPage::Tasks => tasks_view(&state),
        AppPage::Signatures => signatures_view(&state),
        AppPage::Settings => settings_view(&state),
    };

    // Cada pantalla se monta entera al entrar. Si no, Reactor reutiliza por posicion los controles de la
    // anterior (desplazamientos, modo tactil de las filas, selecciones) y se cuelan en la nueva.
    // Tras un fallo de render, la pantalla se monta de nuevo: si no, los controles quedan
    // desalineados con lo que Reactor cree que hay y los clics no llegan (ver `recovery`).
    let content: Element = grid((border(content).with_key(format!("{}:{asleep}:{}", state.page.tag(), recovery::generation())),)).into();

    let mut navigation = NavigationView::new(
        [
            NavViewItem::new("Correo").tag("mail").icon(Symbol::Mail),
            NavViewItem::new("Calendario").tag("calendar").icon(Symbol::Calendar),
            NavViewItem::new("Contactos").tag("contacts").icon(Symbol::Contact),
            NavViewItem::new("Tareas").tag("tasks").icon(Symbol::Accept),
            NavViewItem::new("Firmas").tag("signatures").icon(Symbol::Edit),
            NavViewItem::new("Configuración").tag("settings").icon(Symbol::Setting),
        ],
        content,
    )
    .selected_tag(state.page.tag())
    .on_selection_changed(|tag: String| store::set_page(AppPage::from_tag(&tag)))
    .pane_display_mode(NavigationViewPaneDisplayMode::LeftCompact)
    .settings_visible(false)
    .back_button_visible(false);
    // Las cuentas viven en la propia barra de navegacion, como en Outlook para Mac.
    if matches!(state.page, AppPage::Mail) && state.settings.accounts.len() > 1 {
        navigation = navigation.pane_footer(account_rail(&state));
    }

    // Barra de titulo propia de WinUI con el buscador en el centro, como Outlook. Reactor la
    // conecta con la ventana al encontrarla en la raiz.
    // El nombre de la app sobra: en su sitio va el logo, alineado con los iconos de la barra lateral.
    let title_bar = TitleBar::new("").content(chrome::search_box(&state)).footer(chrome::title_tools(&state)).tall(true);
    let logo = border(backdrop::logo(26.0))
        .width(layout::RAIL)
        .height(48.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .tooltip("Pulse Mail");
    grid((
        backdrop::layer(&state.settings).grid_row_span(2),
        title_bar,
        logo,
        navigation.grid_row(1),
        chrome::search_layer(&state).grid_row(1),
        briefing_view::layer(&state).grid_row(1),
    ))
        .rows([GridLength::Auto, GridLength::Star(1.0)])
        .into()
}

/// Recuperacion de fallos de render. Si un cambio de la interfaz falla a medias (p. ej. Reactor
/// mueve una fila a una posicion que ya no existe), el arbol nativo deja de coincidir con el suyo
/// y la lista ignora los clics. Se registra donde fallo y se vuelve a montar la pantalla.
mod recovery {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    static GENERATION: AtomicU64 = AtomicU64::new(0);
    static LAST_PANIC: Mutex<Option<String>> = Mutex::new(None);
    static RECENT: Mutex<Vec<Instant>> = Mutex::new(Vec::new());

    pub fn generation() -> u64 {
        GENERATION.load(Ordering::Relaxed)
    }

    /// Guarda donde salto el ultimo panico: el aviso de Reactor solo trae el mensaje.
    pub fn install_panic_hook() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Some(location) = info.location() {
                *LAST_PANIC.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(format!("{}:{}", location.file(), location.line()));
            }
            previous(info);
        }));
    }

    pub fn fault(context: &str, message: &str) {
        let location = LAST_PANIC.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take().unwrap_or_default();
        crate::storage::log_fault(context, &format!("{message} [{location}]"));
        if context != "render" {
            return;
        }
        // Si el fallo se repite en cada intento, se deja de remontar para no entrar en bucle.
        let mut recent = RECENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        recent.retain(|when| when.elapsed().as_secs() < 30);
        if recent.len() >= 3 {
            return;
        }
        recent.push(Instant::now());
        GENERATION.fetch_add(1, Ordering::Relaxed);
        crate::store::request_redraw();
    }
}

fn notice_bar(notice: &Option<Notice>) -> Element {
    let Some(notice) = notice else {
        return Element::Empty;
    };
    let bar = match notice.severity {
        Severity::Info => InfoBar::new("Información").informational(),
        Severity::Success => InfoBar::new("Hecho").success(),
        Severity::Warning => InfoBar::new("Atención").warning(),
        Severity::Error => InfoBar::new("Error").error(),
    };
    bar.message(notice.text.clone()).is_closable(false).into()
}

/// Aviso del correo, que se puede cerrar sin esperar a abrir otro mensaje.
fn closable_notice(notice: &Option<Notice>) -> Element {
    let Some(notice) = notice else {
        return Element::Empty;
    };
    let bar = match notice.severity {
        Severity::Info => InfoBar::new("").informational(),
        Severity::Success => InfoBar::new("").success(),
        Severity::Warning => InfoBar::new("").warning(),
        Severity::Error => InfoBar::new("").error(),
    };
    // Con clave: cerrado uno, el siguiente tiene que volver a abrirse.
    grid((bar
        .message(notice.text.clone())
        .is_closable(true)
        .on_closed(store::dismiss_notice)
        .with_key(format!("aviso:{}", notice.text)),))
    .into()
}

fn empty_state(title_text: &str, detail: &str) -> Border {
    border(
        vstack((
            text_block(title_text).font_size(22.0).semibold(),
            text_block(detail).foreground(ThemeRef::SecondaryText).wrap(),
        ))
        .spacing(8.0),
    )
    .padding(Thickness::uniform(24.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
}

fn divider() -> Border {
    border(Element::Empty).height(1.0).background(ThemeRef::DividerStroke)
}

fn card(content: impl Into<Element>) -> Border {
    border(content)
        .padding(Thickness::uniform(14.0))
        .corner_radius(8.0)
        .background(ThemeRef::CardBackground)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
}

// ---------- Correo ----------

fn mail_view(state: &AppState) -> Element {
    if state.settings.accounts.is_empty() && state.external_mail.is_none() {
        return vstack((
            empty_state(
                "Te damos la bienvenida a Pulse Mail",
                "Añade tu primera cuenta para empezar. Funciona con Gmail, Outlook, Microsoft 365, Yahoo, iCloud y cualquier servidor IMAP/SMTP.",
            ),
            button("Añadir cuenta")
                .icon(Symbol::Add)
                .accent()
                .on_click(store::begin_add_account),
            button("Abrir correo EML").on_click(store::pick_eml),
        ))
        .spacing(16.0)
        .padding(Thickness::uniform(32.0))
        .max_width(620.0)
        .into();
    }

    let right_panel: Element = if state.compose.open && !state.compose.popped {
        compose_panel(state, webhost::Slot::Main)
    } else {
        reading_pane(state)
    };

    let composing = state.compose.open && !state.compose.popped;
    let reading = composing || state.selected_message().is_some() || state.external_mail.is_some();
    let columns = layout::columns(layout::width(), layout::Panes::of(&state.settings), reading);
    let length = |width: Option<f64>| width.map_or(GridLength::Star(1.0), GridLength::Pixel);
    let settings = &state.settings;
    let shown = |visible: bool, build: &dyn Fn() -> Element| if visible { build() } else { Element::Empty };
    // Cada zona es una tarjeta. Las que no caben siguen en su columna, vacias: si aparecieran y
    // desaparecieran, las demas cambiarian de sitio y se volverian a montar (el lector incluido).
    let panes = grid((
        Element::Empty,
        border(shown(columns.folders > 0.0, &|| backdrop::pane(accounts_sidebar(state), settings).into())).grid_column(1),
        backdrop::pane(mail_list_pane(state), settings).grid_column(2),
        backdrop::pane(right_panel, settings).grid_column(3),
        border(shown(columns.my_day > 0.0, &|| backdrop::pane(my_day_panel(state), settings).into())).grid_column(4),
        panes::splitter(layout::Pane::Folders, columns),
        panes::splitter(layout::Pane::List, columns),
    ))
    .columns([
        GridLength::Pixel(0.0),
        GridLength::Pixel(columns.folders),
        length(columns.list),
        length(columns.reader),
        GridLength::Pixel(columns.my_day),
    ])
    .padding(Thickness { left: 5.0, top: 0.0, right: 5.0, bottom: 5.0 });
    // Con una sola columna, la forma de volver del correo a la lista.
    let back: Element = if layout::size() == layout::Size::Narrow && reading && !composing {
        fluent::tool("\u{E72B}", "Volver a la lista").on_click(store::show_inbox_digest).build()
    } else {
        Element::Empty
    };
    let view = grid((
        chrome::mail_ribbon(state),
        border(back).margin(Thickness::xy(8.0, 0.0)).horizontal_alignment(HorizontalAlignment::Left).grid_row(1),
        panes.grid_row(2),
        folders_overlay(state).grid_row(2),
        chrome::backstage_layer(state).grid_row(1).grid_row_span(2),
    ))
    .rows([GridLength::Auto, GridLength::Auto, GridLength::Star(1.0)]);
    let keys = if state.compose.open && !state.compose.popped { &COMPOSE_KEYS } else { &MAIL_KEYS };
    let view = keys.with(|keys| keys.iter().cloned().fold(view, Grid::keyboard_accelerator));
    // Los dialogos no ocupan sitio visible y Reactor calcula mal las posiciones cuando comparten
    // rejilla con un panel que cambia de tipo (el lector y el aviso sin seleccion se apilaban).
    // Van en una rejilla propia que no cambia nunca, como en Cuentas.
    border(grid((mail_dialogs(state), view))).into()
}

/// Carpetas por encima de la lista, cuando la ventana es demasiado estrecha para su columna.
fn folders_overlay(state: &AppState) -> Element {
    if !state.folders_open || layout::size() == layout::Size::Wide {
        return border(Element::Empty).into();
    }
    let dismiss = border(Element::Empty).background(Color::transparent()).on_tapped(store::toggle_folders_overlay);
    let card = border(accounts_sidebar(state))
        .width(layout::FOLDERS_OVERLAY)
        .horizontal_alignment(HorizontalAlignment::Left)
        .margin(Thickness { left: 8.0, top: 3.0, right: 0.0, bottom: 8.0 })
        .corner_radius(8.0)
        .background(ThemeRef::SolidBackground)
        .border_brush(ThemeRef::SurfaceStroke)
        .border_thickness(Thickness::uniform(1.0));
    border(grid((dismiss, card))).into()
}

thread_local! {
    // Reactor compara los atajos por identidad: creados en cada render, se reinstalarian siempre.
    static MAIL_KEYS: Vec<KeyboardAccelerator> = mail_shortcuts();
    static COMPOSE_KEYS: Vec<KeyboardAccelerator> =
        vec![KeyboardAccelerator::new(VirtualKey::Enter, VirtualKeyModifiers::Control, || {
            // Con el briefing delante no se envia un correo que no se ve.
            if !store::read_state(|state| state.briefing.open) {
                webhost::send();
            }
        })];
}

thread_local! {
    /// Las flechas van ademas en las propias filas: tras pulsar un correo el foco esta dentro de la
    /// lista, y su `ScrollViewer` se quedaba la tecla para desplazarse antes de que llegara a la vista.
    static LIST_KEYS: Vec<KeyboardAccelerator> = vec![
        KeyboardAccelerator::new(VirtualKey::Down, VirtualKeyModifiers::None, || store::handle_key("next", false)),
        KeyboardAccelerator::new(VirtualKey::Up, VirtualKeyModifiers::None, || store::handle_key("previous", false)),
    ];
}

/// Mismos atajos que Outlook. Con el redactor cerrado no hay riesgo de borrar mientras se escribe:
/// el buscador se comprueba en `store::handle_key`.
fn mail_shortcuts() -> Vec<KeyboardAccelerator> {
    let none = VirtualKeyModifiers::None;
    let control = VirtualKeyModifiers::Control;
    let control_shift = VirtualKeyModifiers(control.0 | VirtualKeyModifiers::Shift.0);
    let keys: [(VirtualKey, VirtualKeyModifiers, &'static str, bool); 13] = [
        (VirtualKey::Down, none, "next", false),
        (VirtualKey::Up, none, "previous", false),
        // Ctrl+. y Ctrl+, (teclas OEM): como las flechas, pero tambien desde dentro de un correo.
        (VirtualKey(190), control, "next", false),
        (VirtualKey(188), control, "previous", false),
        // Insertar: marcar para seguimiento, como en Outlook.
        (VirtualKey::Insert, none, "insert", false),
        (VirtualKey::Delete, none, "delete", false),
        (VirtualKey::N, control, "n", false),
        (VirtualKey::R, control, "r", false),
        (VirtualKey::R, control_shift, "r", true),
        (VirtualKey::F, control, "f", false),
        (VirtualKey::Q, control, "q", false),
        (VirtualKey::U, control, "u", false),
        (VirtualKey::F5, none, "f5", false),
    ];
    keys.into_iter()
        .map(|(key, modifiers, name, shift)| {
            KeyboardAccelerator::new(key, modifiers, move || store::handle_key(name, shift))
        })
        .collect()
}

/// Los dialogos se quedan siempre montados y solo se abren o cierran. Si se quitan del arbol,
/// Reactor destruye el dialogo antes de sacarlo de la rejilla, intenta retirar un hueco visual
/// que no existe y el render falla (el panel derecho se quedaba en blanco tras descartar).
fn mail_dialogs(state: &AppState) -> Element {
    group(vec![
        ContentDialog::new("¿Eliminar definitivamente?")
            .content(format!(
                "{} mensaje(s) se borrarán del servidor. No se puede deshacer.",
                state.confirm_permanent_delete.len().max(1)
            ))
            .primary_button_text("Eliminar")
            .close_button_text("Cancelar")
            .is_open(!state.confirm_permanent_delete.is_empty())
            .on_closed(|result: ContentDialogResult| {
                store::close_permanent_delete(matches!(result, ContentDialogResult::Primary))
            })
            .into(),
        ContentDialog::new("¿Reemplazar el borrador actual?")
            .content("Ya tienes un borrador sin enviar. Si continúas, se perderá.")
            .primary_button_text("Reemplazar")
            .close_button_text("Conservar borrador")
            .is_open(state.confirm_permanent_delete.is_empty() && state.compose.pending_replacement.is_some())
            .on_closed(|result: ContentDialogResult| {
                store::close_replacement_dialog(matches!(result, ContentDialogResult::Primary))
            })
            .into(),
        ContentDialog::new("¿Descartar borrador?")
            .content("Si descartas, se vaciará el borrador guardado.")
            .primary_button_text("Descartar")
            .close_button_text("Seguir editando")
            .is_open(
                state.confirm_permanent_delete.is_empty()
                    && state.compose.pending_replacement.is_none()
                    && state.compose.confirm_discard
                    && !state.compose.popped,
            )
            .on_closed(|result: ContentDialogResult| {
                store::close_discard_dialog(matches!(result, ContentDialogResult::Primary))
            })
            .into(),
        send_dialog(state, false),
        chrome::help_dialog(state),
        chrome::pending_move_dialog(state),
        digest_view::clear_dialog(state),
        smart_views::archive_rule_dialog(state),
    ])
}

/// Lo que falta para enviar, en la ventana donde se esta escribiendo.
fn send_dialog(state: &AppState, popped: bool) -> Element {
    let compose = &state.compose;
    let problem = compose.send_problem.as_ref();
    let force = problem.is_some_and(model::SendProblem::can_force);
    ContentDialog::new(problem.map_or("", model::SendProblem::title))
        .content(problem.map(model::SendProblem::text).unwrap_or_default())
        .primary_button_text(if force { "Enviar de todos modos" } else { "" })
        .close_button_text(if force { "No enviar" } else { "Aceptar" })
        .is_open(
            compose.send_dialog
                && compose.popped == popped
                && compose.pending_replacement.is_none()
                && !compose.confirm_discard
                && state.confirm_permanent_delete.is_empty(),
        )
        .on_closed(|result: ContentDialogResult| {
            store::close_send_dialog(matches!(result, ContentDialogResult::Primary))
        })
        .into()
}

/// Fondo de lo seleccionado en listas y arbol: gris neutro, como en Outlook, para que el texto se
/// lea igual en tema claro y oscuro. El azul queda para lo que pide atencion (no leidos, acciones).
/// Color elegido para lo seleccionado.
fn selection_color(state: &AppState) -> Color {
    let parsed = parse_hex_color(&state.settings.selection_color).or_else(|| parse_hex_color(DEFAULT_SELECTION_COLOR));
    parsed.map_or(Color::rgb(0x0F, 0x6C, 0xBD), |(r, g, b)| Color::rgb(r, g, b))
}

/// Fondo suave del mismo color, para que el texto se siga leyendo en tema claro y oscuro.
fn selection_tint(color: Color) -> Color {
    Color { a: 48, ..color }
}

/// `TextBlock` no publica el recorte con puntos suspensivos: se corta el texto antes con `one_line`.
fn line(text: impl Into<String>) -> TextBlock {
    let mut block = text_block(text);
    block.text_wrapping = TextWrapping::NoWrap;
    block
}

/// Cuenta elegida en la barra de cuentas, si sigue existiendo.
fn focused_account(state: &AppState) -> Option<&MailAccount> {
    let focus = &state.settings.focused_account;
    state.settings.accounts.iter().find(|account| !focus.is_empty() && account.id == *focus)
}

/// Selector de cuentas en el pie de la barra de navegacion, como en Outlook para Mac.
fn account_rail(state: &AppState) -> Element {
    if state.settings.accounts.len() < 2 {
        return Element::Empty;
    }
    let focus = focused_account(state).map(|account| account.id.clone()).unwrap_or_default();
    let item = |content: Element, tip: String, selected: bool, id: String, account: Option<&MailAccount>| -> Element {
        let target = border(content)
            .width(40.0)
            .height(40.0)
            .padding(Thickness::uniform(2.0))
            .corner_radius(20.0)
            .border_thickness(Thickness::uniform(2.0))
            .border_brush(if selected { selection_color(state) } else { Color::transparent() })
            .background(Color::transparent())
            .horizontal_alignment(HorizontalAlignment::Center)
            .tooltip(tip)
            // Clave fija por cuenta: si llevara la seleccion, al cambiar de cuenta cambiarian dos claves
            // a la vez y Reactor recolocaria los iconos desordenados (y con ellos las fotos).
            .with_key(format!("rail:{id}"));
        let target = if let Some(account) = account {
            let mut items = vec![context_menu::Entry::item(CHANGE_ACCOUNT_IMAGE, icons::PICTURES)];
            if !account.logo.is_empty() {
                items.push(context_menu::Entry::item(CLEAR_ACCOUNT_IMAGE, icons::DELETE));
            }
            let id = id.clone();
            target.on_right_tapped(move || {
                let id = id.clone();
                context_menu::show(items.clone(), None, move |action| account_image_action(&id, &action));
            })
        } else {
            target
        };
        target.on_tapped(move || store::focus_account(&id)).into()
    };
    let mut items = vec![item(
        border(glyph("\u{E774}", 16.0).horizontal_alignment(HorizontalAlignment::Center).vertical_alignment(VerticalAlignment::Center))
            .width(32.0)
            .height(32.0)
            .corner_radius(16.0)
            .background(ThemeRef::ControlFillSecondary)
            .into(),
        "Bandeja de entrada unificada".to_string(),
        state.unified_inbox,
        String::new(),
        None,
    )];
    for account in &state.settings.accounts {
        items.push(item(
            account_badge(account, 32.0),
            format!("{} · {}\nClic derecho para cambiar la imagen", account.label(), account.from_address()),
            focus == account.id,
            account.id.clone(),
            Some(account),
        ));
    }
    let separator: Element = border(Element::Empty)
        .height(1.0)
        .margin(Thickness::xy(8.0, 0.0))
        .background(ThemeRef::DividerStroke)
        .into();
    items.insert(0, separator);
    vstack(items)
        .spacing(6.0)
        .padding(Thickness { left: 0.0, top: 4.0, right: 0.0, bottom: 8.0 })
        .horizontal_alignment(HorizontalAlignment::Left)
        .width(48.0)
        .into()
}

fn accounts_sidebar(state: &AppState) -> Element {
    let focus = focused_account(state).map(|account| account.id.clone());
    let sections: Vec<Element> = state
        .settings
        .accounts
        .iter()
        .filter(|account| focus.as_ref().is_none_or(|id| *id == account.id))
        .map(|account| account_section(state, account))
        .collect();

    grid((
        vstack((
            // En Inicio, "Nuevo correo" ya esta en la cinta: aqui solo cuando la cinta no lo enseña.
            border(if state.mail_tab != MailTab::Home || state.settings.ribbon_tabs_only {
                button("Nuevo correo")
                    .icon(Symbol::Edit)
                    .accent()
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .on_click(store::start_compose)
                    .into()
            } else {
                Element::Empty
            }),
            grid((if state.settings.accounts.len() > 1 {
                fluent::tool("\u{E774}", "Bandeja unificada")
                    .wide()
                    .checked(state.unified_inbox)
                    .on_click(|| store::focus_account(""))
                    .build()
                    .with_key(format!("unificada:{}", state.unified_inbox))
            } else {
                Element::Empty
            },)),
        )).spacing(4.0).margin(Thickness { left: 8.0, top: 6.0, right: 8.0, bottom: 6.0 }),
        scroll_viewer(vstack(sections).spacing(10.0).padding(Thickness::xy(8.0, 0.0))).grid_row(1),
        border(fluent::tool(icons::ADD, "Añadir cuenta").wide().on_click(store::begin_add_account).build())
            .margin(Thickness::uniform(8.0))
            .grid_row(2),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
    .into()
}

fn account_section(state: &AppState, account: &MailAccount) -> Element {
    let is_collapsed = state.collapsed_account_ids.contains(&account.id);
    let mail = state.mail.get(&account.id);
    let select_id = account.id.clone();
    let toggle_id = account.id.clone();
    let photo_id = account.id.clone();
    let renaming = state.rename.as_ref().is_some_and(|rename| rename.account_id == account.id);

    // La flecha y el nombre son hermanos: si la flecha estuviera dentro de la fila, un toque en
    // ella tambien seleccionaria la cuenta.
    let header = grid((
        border(
            text_block(if is_collapsed { "▸" } else { "▾" })
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
        )
        .width(24.0)
        .height(30.0)
        .background(Color::transparent())
        .tooltip("Mostrar u ocultar carpetas")
        .on_tapped(move || store::toggle_account_collapsed(&toggle_id)),
        grid((
            border(account_badge(account, 20.0))
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center),
            button("").subtle()
                .automation_name(format!("Cambiar imagen de {}", account.label()))
                .tooltip("Cambiar imagen de la cuenta")
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_alignment(VerticalAlignment::Stretch)
                .on_click(move || store::pick_account_logo(&photo_id)),
        )).width(28.0).height(32.0).grid_column(1),
        border(
            line(one_line(&account.label(), 26))
                .font_size(13.0)
                .semibold()
                .vertical_alignment(VerticalAlignment::Center),
        )
        .height(30.0)
        .padding(Thickness::xy(4.0, 0.0))
        .background(Color::transparent())
        .tooltip(account.from_address().to_string())
        .on_tapped(move || store::select_account(&select_id))
        .grid_column(2),
        account_menu(state, account).grid_column(3),
    ))
    .columns([GridLength::Auto, GridLength::Auto, GridLength::Star(1.0), GridLength::Auto]);
    let editor: Element = if renaming { rename_editor(state) } else { Element::Empty };

    let folders: Element = match mail {
        Some(mail) if !is_collapsed => folder_tree(state, account, &mail.folders),
        _ => Element::Empty,
    };
    vstack((header, editor, folders)).into()
}

const CHANGE_ACCOUNT_IMAGE: &str = "Cambiar imagen…";
const CLEAR_ACCOUNT_IMAGE: &str = "Quitar imagen";

fn account_image_items(account: &MailAccount) -> Vec<MenuItemDef> {
    let mut items = vec![menu_item(CHANGE_ACCOUNT_IMAGE)];
    if !account.logo.is_empty() {
        items.push(menu_item(CLEAR_ACCOUNT_IMAGE));
    }
    items
}

fn account_image_action(id: &str, action: &str) {
    match action {
        CHANGE_ACCOUNT_IMAGE => store::pick_account_logo(id),
        CLEAR_ACCOUNT_IMAGE => store::clear_account_logo(id),
        _ => {}
    }
}

fn account_menu(state: &AppState, account: &MailAccount) -> Element {
    let position = state.settings.accounts.iter().position(|item| item.id == account.id).unwrap_or(0);
    let mut items = vec![menu_item("Cambiar nombre")];
    items.extend(account_image_items(account));
    items.push(menu_separator());
    if position > 0 {
        items.push(menu_item("Subir"));
    }
    if position + 1 < state.settings.accounts.len() {
        items.push(menu_item("Bajar"));
    }
    let mut colors: Vec<_> = model::ACCOUNT_COLORS.iter().map(|(name, _)| menu_item(*name)).collect();
    colors.push(menu_item("Color del proveedor"));
    items.push(menu_sub_item("Color de la cuenta", colors));
    let id = account.id.clone();
    button("")
        .subtle()
        .icon(Icon::font_family(icons::MORE, "Segoe Fluent Icons"))
        .automation_name(format!("Opciones de {}", account.label()))
        .tooltip("Opciones de la cuenta")
        .menu_flyout(items)
        .on_item_clicked(move |item: String| match item.as_str() {
            "Cambiar nombre" => store::begin_rename(&id),
            "Subir" => store::move_account(&id, -1),
            "Bajar" => store::move_account(&id, 1),
            "Color del proveedor" => store::set_account_color(&id, ""),
            CHANGE_ACCOUNT_IMAGE | CLEAR_ACCOUNT_IMAGE => account_image_action(&id, &item),
            other => {
                if let Some((_, hex)) = model::ACCOUNT_COLORS.iter().find(|(name, _)| *name == other) {
                    store::set_account_color(&id, hex);
                }
            }
        }).into()
}

fn rename_editor(state: &AppState) -> Element {
    let text = state.rename.as_ref().map_or(String::new(), |rename| rename.text.clone());
    vstack((
        text_box(text)
            .header("Nombre en el panel")
            .placeholder_text("Por ejemplo: Trabajo")
            .on_text_changed(store::set_rename_text),
        hstack((
            button("Guardar").accent().on_click(store::commit_rename),
            button("Cancelar").on_click(store::cancel_rename),
        ))
        .spacing(6.0),
        text_block("Solo cambia aquí: quien reciba tus correos seguirá viendo tu nombre.")
            .font_size(12.0)
            .foreground(ThemeRef::SecondaryText)
            .wrap(),
    ))
    .spacing(6.0)
    .padding(Thickness::xy(8.0, 6.0))
    .into()
}

fn folder_tree(state: &AppState, account: &MailAccount, folders: &[MailFolder]) -> Element {
    vstack(
        folders
            .iter()
            .map(|folder| {
                let is_selected = !state.unified_inbox && account.id == state.selected_account_id
                    && folder.id == state.selected_folder_id;
                let account_id = account.id.clone();
                let folder_id = folder.id.clone();
                let unread = state.mail.get(&account.id).map_or(folder.unread, |mail| mail.displayed_unread(folder));
                let count: Element = if unread > 0 {
                    text_block(unread.to_string())
                        .font_size(12.0)
                        .semibold()
                        .foreground(ThemeRef::AccentText)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(2)
                        .into()
                } else {
                    Element::Empty
                };
                // Con el panel estrecho, el nombre se recorta en vez de saltar de linea.
                let room = layout::folders_width(layout::Panes::of(&state.settings)) - 82.0 - if unread > 0 { 28.0 } else { 0.0 };
                let name = line(layout::clip(&folder.name, room, 13.0))
                    .font_size(13.0)
                    .vertical_alignment(VerticalAlignment::Center);
                border(
                    grid((
                        glyph(folder_glyph(folder.role), 14.0).foreground(ThemeRef::SecondaryText),
                        if is_selected || unread > 0 { name.semibold() } else { name }.grid_column(1),
                        count,
                    ))
                    .columns([GridLength::Pixel(24.0), GridLength::Star(1.0), GridLength::Auto]),
                )
                .height(30.0)
                .padding(Thickness { left: 24.0, top: 0.0, right: 10.0, bottom: 0.0 })
                .corner_radius(4.0)
                .background(if is_selected {
                    BrushBinding::from(selection_tint(selection_color(state)))
                } else {
                    BrushBinding::from(Color::transparent())
                })
                .tooltip(folder.name.clone())
                .on_tapped(move || store::select_folder(&account_id, &folder_id))
                .into()
            })
            .collect::<Vec<Element>>(),
    )
    .into()
}

fn mail_list_pane(state: &AppState) -> Element {
    let everywhere = state.search_everywhere && !state.query.trim().is_empty();
    let page = if state.unified_inbox || everywhere { services::MailPage::default() } else { state.current_page() };
    let (rows, total) = if everywhere {
        let rows = store::mail_search::everywhere_results(state);
        let total = rows.len();
        (rows, total)
    } else if state.unified_inbox {
        state.unified_page()
    } else {
        (page.messages.iter().map(|message| (state.selected_account_id.as_str(), message)).collect(), page.total_matches)
    };
    let mail = state.selected_mail();
    let syncing = if state.unified_inbox {
        state.mail.values().any(|mail| mail.syncing || mail.loading_more)
    } else {
        mail.is_some_and(|mail| mail.syncing || mail.loading_more)
    };
    let error = if state.unified_inbox {
        state.settings.accounts.iter().find_map(|account| {
            let error = state.mail.get(&account.id)?.error.as_deref()?;
            Some(format!("{} · {error}", account.label()))
        })
    } else {
        mail.and_then(|mail| mail.error.clone())
    };
    let folder_name = if everywhere {
        format!("Resultados de \u{201C}{}\u{201D}", one_line(state.query.trim(), 40))
    } else if state.unified_inbox { "Bandeja unificada".into() } else { state
        .selected_folder()
        .map(|folder| folder.name.clone())
        .unwrap_or_else(|| "Correo".to_string())
    };
    let count_label = if everywhere {
        match total {
            0 => "En todas las carpetas y cuentas".to_string(),
            1 => "1 correo · todas las carpetas y cuentas".to_string(),
            _ => format!("{total} correos · todas las carpetas y cuentas"),
        }
    } else if total == 0 {
        "Sin mensajes".to_string()
    } else {
        format!("{} de {total}", rows.len())
    };
    // El aviso que solo repite ese mismo error sobra.
    let repeated = error.as_deref().zip(state.notice.as_ref()).is_some_and(|(error, notice)| {
        notice.text.contains(error.rsplit(" · ").next().unwrap_or(error))
    });
    let error_bar: Element = match error {
        Some(error) => InfoBar::new("Sin sincronizar")
            .message(format!("{error} Se muestra el último correo guardado."))
            .warning()
            .is_closable(false)
            .into(),
        None => Element::Empty,
    };
    let can_load_more = !everywhere && (rows.len() < total || (!state.offline && state.server_has_more()));
    // Con el redactor abierto el aviso se ve alli, junto a lo que se esta enviando.
    let list_notice = if state.compose.open || repeated { &None } else { &state.notice };

    grid((
        vstack((
            grid((
                component(ListTitle, ListTitleProps { folder_name, count_label, syncing }),
                border(if state.selected_message().is_some() && !state.compose.open {
                    fluent::icon_tool(icons::MAIL, "Ver resumen de correo").on_click(store::show_inbox_digest).build()
                } else { Element::Empty })
                    .vertical_alignment(VerticalAlignment::Top)
                    .grid_column(1),
                border(fluent::icon_tool(icons::SYNC, "Actualizar (F5)").on_click(store::refresh_selected).build())
                    .vertical_alignment(VerticalAlignment::Top)
                    .grid_column(2),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto]),
            list_commands(state),
            if state.query.trim().is_empty() {
                smart_views::view_tabs(state).unwrap_or_else(|| {
                    if state.unified_inbox { Element::Empty } else { category_filter(state) }
                })
            } else {
                search_scope(state, everywhere)
            },
            auto_reply_banner(state),
        ))
        .spacing(8.0)
        .padding(Thickness::uniform(12.0)),
        mail_list(state, &rows, syncing).grid_row(1),
        // Los avisos salen debajo de la lista: encima la empujaban al abrir un correo, y el clic
        // siguiente caia en otra fila.
        vstack((border(error_bar), border(closable_notice(list_notice))))
            .spacing(4.0)
            .margin(Thickness::xy(12.0, 0.0))
            .grid_row(2),
        if everywhere { Element::Empty } else { button(if can_load_more {
            "Cargar correos anteriores".to_string()
        } else {
            "No hay más mensajes".to_string()
        })
        .enabled(can_load_more)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .margin(Thickness::uniform(12.0))
        .on_click(store::load_more)
        .grid_row(3).into() },
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
    .into()
}

/// Con texto en el buscador: elegir entre todo el correo (tambien el servidor) y la carpeta abierta,
/// y como va la busqueda en los servidores.
fn search_scope(state: &AppState, everywhere: bool) -> Element {
    let here = if state.unified_inbox {
        "Bandeja unificada".to_string()
    } else {
        state.selected_folder().map_or_else(|| "Esta carpeta".to_string(), |folder| one_line(&folder.name, 24))
    };
    let pill = |label: String, selected: bool, value: bool| -> Element {
        let item = border(text_block(label).font_size(13.0))
            .padding(Thickness::xy(12.0, 4.0))
            .corner_radius(14.0)
            .on_tapped(move || store::set_search_everywhere(value));
        if selected { item.background(ThemeRef::SubtleFill).into() } else { item.background(Color::transparent()).into() }
    };
    let status: Element = match everywhere.then(|| store::mail_search::server_status(state)).flatten() {
        Some(text) => text_block(text).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap().into(),
        None => Element::Empty,
    };
    vstack((
        border(
            hstack((pill("Todo el correo".into(), everywhere, true), pill(here, !everywhere, false))).spacing(2.0),
        )
        .padding(Thickness::uniform(2.0))
        .corner_radius(16.0)
        .border_thickness(Thickness::uniform(1.0))
        .border_brush(ThemeRef::CardStroke)
        .horizontal_alignment(HorizontalAlignment::Left),
        status,
    ))
    .spacing(6.0)
    // Al cambiar de ambito se monta de nuevo entero: Reactor no repinta bien los fondos del tema ni
    // un hijo que aparece o desaparece en este bloque.
    .with_key(format!("ambito:{everywhere}"))
    .into()
}

/// Titulo de la lista. Tambien es la zona de arrastrar hacia abajo para actualizar: dentro de la lista
/// el sistema se queda con el gesto vertical para desplazarla, y Reactor no publica `RefreshContainer`.
#[derive(Clone, PartialEq)]
struct ListTitleProps {
    folder_name: String,
    count_label: String,
    syncing: bool,
}

struct ListTitle;

impl Component<ListTitleProps> for ListTitle {
    fn render(&self, props: &ListTitleProps, cx: &mut RenderCx) -> Element {
        let (pull, set_pull) = cx.use_state(0.0_f64);
        let start = cx.use_ref(None::<f64>);

        let on_press = {
            let start = start.clone();
            move |info: PointerEventInfo| {
                if info.is_left_button_pressed {
                    start.set(Some(info.window_y));
                }
            }
        };
        let on_move = {
            let start = start.clone();
            let set_pull = set_pull.clone();
            move |info: PointerEventInfo| {
                let origin = *start.borrow();
                if let Some(origin) = origin {
                    set_pull.call(if info.is_left_button_pressed { pull_distance(origin, info.window_y) } else { 0.0 });
                }
            }
        };
        let on_release = {
            let start = start.clone();
            let set_pull = set_pull.clone();
            move |info: PointerEventInfo| {
                let origin = start.replace(None);
                set_pull.call(0.0);
                if origin.is_some_and(|origin| pull_distance(origin, info.window_y) >= PULL_COMMIT_DISTANCE) {
                    store::refresh_selected();
                }
            }
        };
        let on_cancel = move || {
            start.set(None);
            set_pull.call(0.0);
        };

        let hint: Element = if pull > 0.0 {
            text_block(if pull >= PULL_COMMIT_DISTANCE { "Suelta para actualizar" } else { "Sigue arrastrando para actualizar" })
                .font_size(12.0)
                .foreground(ThemeRef::AccentText)
                .margin(Thickness { left: 0.0, top: pull / 2.0, right: 0.0, bottom: 4.0 })
                .into()
        } else {
            Element::Empty
        };
        let progress: Element = if props.syncing {
            ProgressRing::indeterminate()
                .width(18.0)
                .height(18.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .into()
        } else {
            Element::Empty
        };
        border(
            vstack((
                hint,
                grid((
                    line(one_line(&props.folder_name, 24)).font_size(20.0).semibold(),
                    progress,
                ))
                .columns([GridLength::Star(1.0), GridLength::Auto]),
                text_block(props.count_label.clone()).font_size(12.0).foreground(ThemeRef::TertiaryText),
            ))
            .spacing(2.0),
        )
        .background(Color::transparent())
        .tooltip("Arrastra hacia abajo para actualizar")
        .capture_pointer_on_press()
        .on_pointer_pressed(on_press)
        .on_pointer_moved(on_move)
        .on_pointer_released(on_release)
        .on_pointer_canceled(on_cancel)
        .into()
    }
}

fn list_commands(state: &AppState) -> Element {
    if !state.selection_mode {
        return Element::Empty;
    }

    let count = state.checked.len();
    let has_selection = count > 0;
    let label = match count {
        0 => "Pulsa correos o el título de un día".to_string(),
        1 => "1 marcado".to_string(),
        count => format!("{count} marcados"),
    };
    // Solo iconos, con su nombre en la ayuda: con texto no cabian en una lista estrecha.
    let action = |glyph: &str, name: &str| fluent::icon_tool(glyph, name).enabled(has_selection);
    grid((
        text_block(label)
            .font_size(12.0)
            .foreground(ThemeRef::SecondaryText)
            .vertical_alignment(VerticalAlignment::Center)
            .tooltip("Pulsa correos, o el título de un día, para marcarlos. Mayús+clic marca un tramo y Ctrl+clic, uno suelto."),
        hstack((
            action("\u{E7B8}", "Archivar").on_click(store::archive_checked).build(),
            action("\u{E74D}", "Eliminar").on_click(store::delete_checked).build(),
            action("\u{E8C3}", "Leído/no leído").on_click(|| store::read_checked(None)).build(),
            action("\u{E8F8}", "Es correo no deseado").on_click(store::junk_checked).build(),
            fluent::icon_tool("\u{E711}", "Dejar de seleccionar").on_click(store::toggle_selection_mode).build(),
        ))
        .spacing(2.0)
        .with_key(format!("acciones:{has_selection}"))
        .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .column_spacing(8.0)
    .into()
}

/// Mitad del interruptor Prioritarios / Otros, como en Outlook para Mac.
fn category_tab(label: &str, value: &'static str, active: bool) -> Element {
    let text = text_block(label).font_size(13.0).horizontal_alignment(HorizontalAlignment::Center);
    border(if active { text.semibold().foreground(Color::rgb(0xFF, 0xFF, 0xFF)) } else { text.foreground(ThemeRef::PrimaryText) })
        .padding(Thickness::xy(14.0, 5.0))
        .corner_radius(14.0)
        .background(if active { BrushBinding::from(ThemeRef::Accent) } else { BrushBinding::from(Color::transparent()) })
        .on_tapped(move || store::set_category_filter(value))
        .into()
}

fn category_filter(state: &AppState) -> Element {
    if !state.category_filter_active() {
        return Element::Empty;
    }
    let other = state.category_filter == "other";
    border(grid((hstack((
        category_tab("Prioritarios", "focused", !other),
        category_tab("Otros", "other", other),
    ))
    .spacing(2.0)
    // El fondo de tema no se repinta al cambiar: cada estado es otro control. La clave va en el
    // conjunto, porque dos claves que cambian a la vez descolocan las pestanas.
    .with_key(format!("categorias:{other}")),)))
    .padding(Thickness::uniform(2.0))
    .corner_radius(16.0)
    .border_thickness(Thickness::uniform(1.0))
    .border_brush(ThemeRef::CardStroke)
    .horizontal_alignment(HorizontalAlignment::Left)
    .into()
}

fn mail_list(state: &AppState, messages: &[(&str, &MailMessage)], syncing: bool) -> Element {
    if messages.is_empty() {
        let (title_text, detail) = if syncing {
            ("Cargando correo...", "Conectando con el servidor.")
        } else if !state.query.trim().is_empty() && state.search_everywhere {
            if state.server_search.as_ref().is_some_and(|search| search.pending) {
                ("Buscando…", "Mirando el correo descargado y el de tus servidores.")
            } else {
                ("Sin resultados", "Nada coincide, ni en el correo descargado ni en tus servidores. Prueba con otras palabras.")
            }
        } else if !state.query.trim().is_empty() {
            ("Sin resultados en esta carpeta", "Pulsa \u{201C}Todo el correo\u{201D} para buscar en todas las carpetas, cuentas y en el servidor.")
        } else {
            ("Sin correos", "No hay mensajes en esta carpeta.")
        };
        return empty_state(title_text, detail)
            .margin(Thickness::uniform(12.0))
            .into();
    }

    let now = Local::now();
    let width = layout::list_width(layout::Panes::of(&state.settings));
    let color = selection_color(state);
    let mut rows: Vec<Element> = Vec::with_capacity(messages.len() + 8);
    let mut current_group = String::new();
    let by_date = state.list_options().sort == services::SortBy::Date;
    let mut activity = std::collections::HashMap::new();
    // Reactor no admite dos hijos con la misma clave: el cambio falla a medias y la lista deja de
    // responder a los clics. Un correo repetido se muestra una vez y cada cabecera lleva su numero.
    let mut seen = std::collections::HashSet::new();
    let mut headers = 0_usize;
    // Correos de cada dia, para marcarlos todos al pulsar su titulo.
    let mut day_rows: std::collections::HashMap<String, Vec<(String, String)>> = std::collections::HashMap::new();
    if by_date {
        for &(account_id, message) in messages {
            day_rows.entry(date_group(message.date_epoch, now)).or_default().push((account_id.to_string(), message.id.clone()));
        }
    }
    for &(account_id, message) in messages {
        if !seen.insert(store::body_key(account_id, &message.id)) {
            continue;
        }
        let account = state.settings.accounts.iter().find(|account| account.id == account_id);
        let activity = activity.entry(account_id).or_insert_with(|| store::activity::ActivityIndex::new(state, account_id));
        let group = date_group(message.date_epoch, now);
        // Los grupos por dia solo tienen sentido si la lista va por fecha.
        if by_date && group != current_group {
            let members = day_rows.get(&group).cloned().unwrap_or_default();
            let all = !members.is_empty() && members.iter().all(|row| state.checked.contains(row));
            let mark: Element = if state.selection_mode {
                glyph(if all { "\u{E73A}" } else { "\u{E739}" }, 14.0)
                    .foreground(if all { BrushBinding::from(ThemeRef::Accent) } else { BrushBinding::from(ThemeRef::SecondaryText) })
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .into()
            } else {
                Element::Empty
            };
            rows.push(
                border(
                    grid((text_block(group.clone()).font_size(12.0).semibold(), mark))
                        .columns([GridLength::Star(1.0), GridLength::Auto]),
                )
                    .padding(Thickness::xy(12.0, 4.0))
                    .background(ThemeRef::ControlFillSecondary)
                    .tooltip(format!("Pulsa para marcar los correos de «{group}»"))
                    .on_tapped(move || store::check_group(members.clone()))
                    .with_key(format!("grupo:{headers}:{group}:{}:{all}", state.selection_mode))
                    .into(),
            );
            current_group = group;
            headers += 1;
        }
        let props = MailRowProps {
            message: message.clone(),
            date: format_list_date(message.date_epoch, now),
            is_selected: state.selected_account_id == account_id && state.selected_message_id.as_ref() == Some(&message.id),
            is_checked: state.checked.iter().any(|(account, id)| account == account_id && *id == message.id),
            selection_mode: state.selection_mode,
            color,
            swipe_left: state.settings.swipe_left,
            swipe_right: state.settings.swipe_right,
            compact: state.settings.compact_list,
            width,
            photo: state.photo_for(model::recipient_address(&message.sender)),
            mentioned: account.is_some_and(|account| services::mentions_me(message, &account.display_name, account.from_address())),
            account_id: account_id.to_string(),
            activity: activity.for_message(message),
            account_indicator: account
                .filter(|_| state.unified_inbox || (state.search_everywhere && !state.query.trim().is_empty()))
                .map(|account| (account.label(), account_color(account))),
            // En los resultados de todo el correo, cada fila dice su cuenta y su carpeta.
            place: account.filter(|_| state.search_everywhere && !state.query.trim().is_empty()).map(|account| {
                let folder = state.mail.get(account_id).and_then(|mail| {
                    mail.folders.iter().find(|folder| folder.id == message.display_folder())
                }).map_or("Carpeta del servidor", |folder| folder.name.as_str());
                format!("{} · {}", account.label(), one_line(folder, 24))
            }),
            smart_mark: if state.settings.smart_inbox.enabled {
                account.and_then(|account| state.manual_interest(account, message)).map(|interest| {
                    let glyph = match interest {
                        intelligence::smart_inbox::interest::Interest::Interesting => "\u{E735}",
                        intelligence::smart_inbox::interest::Interest::Other => "\u{E711}",
                    };
                    (glyph.to_string(), interest.label().to_string())
                }).or_else(|| smart_views::row_mark(state.analysis_for(account_id, &message.id)))
            } else {
                None
            },
            menu: mail_menu::RowMenu::new(state, account_id, message),
            topic: state.settings.smart_inbox.enabled
                .then(|| state.analysis_for(account_id, &message.id))
                .flatten()
                .and_then(|analysis| analysis.categories.iter().find(|category| **category != intelligence::rules::Category::Otros))
                .map(|category| (category.label().to_string(), tag_colors::color_for(&state.settings.smart_inbox.tag_colors, *category))),
        };
        // Con clave, al eliminar un correo las demas filas conservan su estado.
        rows.push(border(memo(MailRow, props)).with_key(store::body_key(account_id, &message.id)).into());
    }
    // La barra de desplazamiento de WinUI se superpone al contenido: el margen derecho le deja su
    // propio carril para que no tape el marco ni la hora de las filas.
    // Al cambiar de vista o de filtro, la lista se monta de nuevo: el reordenado con claves de
    // windows-reactor mezcla filas viejas y nuevas cuando muchas cambian de sitio a la vez.
    let view = if state.smart_view_active() { state.current_view_id() } else { "" };
    let scope = if state.search_everywhere && !state.query.trim().is_empty() { "resultados".to_string() } else if state.unified_inbox { "unificada".to_string() } else {
        store::body_key(&state.selected_account_id, &state.selected_folder_id)
    };
    if let Some(marshaller) = native::ui_marshaller() {
        rows.push(border(Element::Custom(CustomElementHandle::new(PagingSurface(marshaller))))
            .height(0.0).with_key("cargar-al-desplazar").into());
    }
    let mut rows = grid((vstack(rows).padding(Thickness { left: 0.0, top: 0.0, right: 14.0, bottom: 0.0 }),));
    if !state.compose.open || state.compose.popped {
        rows = LIST_KEYS.with(|keys| keys.iter().cloned().fold(rows, Grid::keyboard_accelerator));
    }
    scroll_viewer(rows)
        .with_key(format!("lista:{scope}:{view}:{}", state.category_filter))
        .into()
}

#[derive(Clone)]
struct PagingSurface(UiMarshaller);

impl CustomElement for PagingSurface {
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn kind_name(&self) -> &'static str { "MailPagingSurface" }
    fn eq_dyn(&self, other: &dyn CustomElement) -> bool { other.as_any().is::<Self>() }
    fn clone_dyn(&self) -> Box<dyn CustomElement> { Box::new(self.clone()) }

    fn mount(&self, backend: &mut dyn Backend) -> ControlId {
        let id = backend.create(ControlKind::Grid);
        if let Some(element) = backend.get_native_element(id) {
            native::defer_on_parent(element, native::OnParent::PageAtEnd);
            apply_swipe_modes_later(self.0.clone());
        }
        id
    }

    fn update(&self, _: &dyn CustomElement, _: ControlId, _: &mut dyn Backend) {}
}

fn swipe_appearance(action: SwipeAction) -> (&'static str, Color) {
    match action {
        SwipeAction::Delete => ("\u{E74D}", Color::rgb(0xC4, 0x2B, 0x1C)),
        SwipeAction::Archive => ("\u{E7B8}", Color::rgb(0x10, 0x7C, 0x10)),
        SwipeAction::Flag => ("\u{E7C1}", Color::rgb(0xCA, 0x50, 0x10)),
        SwipeAction::ToggleRead | SwipeAction::None => ("\u{E715}", Color::rgb(0x0F, 0x6C, 0xBD)),
    }
}

/// Lo que aparece en el hueco que deja la fila al deslizarla. Solo ocupa ese hueco porque la fila
/// tiene fondo translucido: debajo de ella se veria.
fn swipe_layer(offset: f64, action: SwipeAction) -> Element {
    let (icon, color) = swipe_appearance(action);
    let white = Color::rgb(0xFF, 0xFF, 0xFF);
    let width = offset.abs();
    let reveal = border(
        hstack((
            glyph(icon, 16.0).foreground(white).vertical_alignment(VerticalAlignment::Center),
            line(if width >= SWIPE_COMMIT_DISTANCE { action.label() } else { "" })
                .font_size(13.0)
                .semibold()
                .foreground(white)
                .vertical_alignment(VerticalAlignment::Center),
        ))
        .spacing(6.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center),
    )
    .background(color);
    if offset > 0.0 {
        grid((reveal,)).columns([GridLength::Pixel(width), GridLength::Star(1.0)]).into()
    } else {
        grid((reveal.grid_column(1),)).columns([GridLength::Star(1.0), GridLength::Pixel(width)]).into()
    }
}

#[derive(Clone, PartialEq)]
struct MailRowProps {
    message: MailMessage,
    date: String,
    is_selected: bool,
    is_checked: bool,
    selection_mode: bool,
    color: Color,
    swipe_left: SwipeAction,
    swipe_right: SwipeAction,
    compact: bool,
    /// Ancho de la lista, para cortar los textos a lo que cabe.
    width: f64,
    photo: Option<String>,
    /// Te mencionan con @ en el texto.
    mentioned: bool,
    account_id: String,
    activity: store::activity::MessageActivity,
    account_indicator: Option<(String, Color)>,
    /// En los resultados de todo el correo: cuenta y carpeta, escritas bajo el asunto.
    place: Option<String>,
    /// Icono y explicacion de la bandeja inteligente (prioridad alta o requiere respuesta).
    smart_mark: Option<(String, String)>,
    menu: Option<mail_menu::RowMenu>,
    /// Tema de la bandeja inteligente (Pedido, Newsletter…) y su color, como etiqueta junto al remitente.
    topic: Option<(String, Option<(u8, u8, u8)>)>,
}

/// Fila de la lista. Es un componente para que mover el dedo solo vuelva a dibujar esta fila.
struct MailRow;

impl Component<MailRowProps> for MailRow {
    fn render(&self, props: &MailRowProps, cx: &mut RenderCx) -> Element {
        let (offset, set_offset) = cx.use_state(0.0_f64);
        let (hovered, set_hovered) = cx.use_state(false);
        let drag = cx.use_ref(None::<SwipeDrag>);
        let marshaller = cx.use_ui_marshaller();
        let (left, right, selection_mode) = (props.swipe_left, props.swipe_right, props.selection_mode);
        let message = &props.message;

        // Los manejadores se memorizan: si cambiaran en cada render, Reactor volveria a registrar los eventos
        // de puntero de la fila a cada pixel del gesto y el deslizamiento iria a saltos.
        let deps = (left, right, selection_mode, props.account_id.clone(), message.id.clone());
        // Ultimo desplazamiento pedido, para no redibujar si no cambia.
        let shown = cx.use_ref(0.0_f64);
        let on_press = {
            let drag = drag.clone();
            cx.use_callback(deps.clone(), move |info: PointerEventInfo| {
                // Con el dedo, el menu se abre donde se dejo pulsado (el cursor no se mueve).
                context_menu::remember_press(info.window_x, info.window_y);
                if info.is_left_button_pressed {
                    drag.set(Some(SwipeDrag::new(info.window_x, info.window_y)));
                }
            })
        };
        let on_move = {
            let drag = drag.clone();
            let set_offset = set_offset.clone();
            let shown = shown.clone();
            cx.use_callback(deps.clone(), move |info: PointerEventInfo| {
                if !info.is_left_button_pressed {
                    if drag.replace(None).is_some() {
                        shown.set(0.0);
                        set_offset.call(0.0);
                    }
                    return;
                }
                let moved = drag.borrow_mut().as_mut().map(|drag| drag.offset(info.window_x, info.window_y));
                if let Some(moved) = moved {
                    let next = if selection_mode { 0.0 } else { allowed_offset(moved, left, right) };
                    // Pasos de 3 px: a simple vista es continuo y redibuja la fila la mitad de veces.
                    let next = (next / 3.0).round() * 3.0;
                    if next != *shown.borrow() {
                        shown.set(next);
                        set_offset.call(next);
                    }
                }
            })
        };
        let on_release = {
            let drag = drag.clone();
            let set_offset = set_offset.clone();
            let id = message.id.clone();
            let account_id = props.account_id.clone();
            let shown = shown.clone();
            cx.use_callback(deps.clone(), move |info: PointerEventInfo| {
                let end = drag.replace(None).map(|mut drag| drag.finish(info.window_x, info.window_y));
                shown.set(0.0);
                set_offset.call(0.0);
                match end {
                    Some(SwipeEnd::Tap) => {
                        if let Some((account_id, message_id)) = store::activate_message(&account_id, &id, info.is_shift_pressed, info.is_control_pressed) {
                            popout::open_message_window(&account_id, &message_id);
                        }
                    }
                    Some(SwipeEnd::Left) if !selection_mode => store::swipe_message(&account_id, &id, left),
                    Some(SwipeEnd::Right) if !selection_mode => store::swipe_message(&account_id, &id, right),
                    _ => {}
                }
            })
        };
        let on_cancel = {
            let set_offset = set_offset.clone();
            cx.use_callback(deps.clone(), move |()| {
                drag.set(None);
                shown.set(0.0);
                set_offset.call(0.0);
            })
        };
        let on_enter = {
            let set_hovered = set_hovered.clone();
            cx.use_callback((), move |_: PointerEventInfo| set_hovered.call(true))
        };
        let on_exit = cx.use_callback((), move |()| set_hovered.call(false));

        let highlighted = props.is_selected || props.is_checked;
        let background = if highlighted {
            BrushBinding::from(selection_tint(props.color))
        } else if hovered {
            BrushBinding::from(ThemeRef::ControlFillSecondary)
        } else {
            BrushBinding::from(Color::transparent())
        };
        let avatar_size = if props.compact { 26.0 } else { 34.0 };
        // Margenes de la tarjeta y de la lista, raya de no leido, relleno de la fila y avatar.
        let room = props.width - 60.0 - avatar_size;
        let date_room = layout::text_width(&props.date, 12.5) + 10.0;
        let subject = line(layout::clip(&message.subject, room - date_room, if message.unread { 13.5 } else { 12.8 })).font_size(12.5);
        let date = line(props.date.clone()).font_size(11.5);
        let (subject, date) = if message.unread {
            (subject.semibold().foreground(ThemeRef::AccentText), date.semibold().foreground(ThemeRef::AccentText))
        } else {
            (subject, date.foreground(ThemeRef::SecondaryText))
        };
        let mut marks: Vec<Element> = Vec::new();
        if message.pending_folder_id.is_some() {
            marks.push(glyph("\u{E823}", 13.0).foreground(ThemeRef::SecondaryText)
                .tooltip("Movimiento pendiente. Revísalo en Enviar y recibir.").into());
        }
        if let Some((name, color)) = &props.account_indicator {
            marks.push(text_block("●").font_size(12.0).foreground(*color)
                .vertical_alignment(VerticalAlignment::Center).tooltip(name.clone()).into());
        }
        marks.extend(message_activity_icons(props.activity));
        if props.mentioned {
            marks.push(
                text_block("@")
                    .font_size(14.0)
                    .semibold()
                    .foreground(ThemeRef::AccentText)
                    .vertical_alignment(VerticalAlignment::Center)
                    .tooltip("Te mencionan en este correo")
                    .into(),
            );
        }
        if let Some((icon, explanation)) = &props.smart_mark {
            marks.push(
                glyph(icon, 13.0)
                    .foreground(ThemeRef::AccentText)
                    .vertical_alignment(VerticalAlignment::Center)
                    .tooltip(explanation.clone())
                    .into(),
            );
        }
        if message.flagged {
            marks.push(
                glyph("\u{E7C1}", 13.0)
                    .foreground(Color::rgb(0xCA, 0x50, 0x10))
                    .vertical_alignment(VerticalAlignment::Center)
                    .automation_name("Marcado para seguimiento")
                    .tooltip("Marcado para seguimiento")
                    .into(),
            );
        }
        if message.has_attachments {
            marks.push(glyph("\u{E723}", 13.0).foreground(ThemeRef::SecondaryText).vertical_alignment(VerticalAlignment::Center).into());
        }
        let sender_name = sender_display_name(&message.sender);
        let sender_room = room - 28.0 - 19.0 * marks.len() as f64;
        let sender_factor = if message.unread { 15.0 } else { 14.3 };
        let sender_text = layout::clip(&sender_name, sender_room, sender_factor);
        let spare = sender_room - layout::text_width(&sender_text, sender_factor);
        let sender = line(sender_text).font_size(14.0);
        let sender = if message.unread { sender.semibold() } else { sender };
        // La etiqueta solo sale si cabe entera junto al nombre: nunca recorta el remitente.
        let topic: Element = match &props.topic {
            Some((topic, color)) if spare >= layout::text_width(topic, 11.0) + 22.0 => {
                tag_colors::pill(topic.clone(), *color, 10.5, Thickness::xy(6.0, 0.0), 8.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into()
            }
            _ => Element::Empty,
        };
        let sender = hstack((sender, topic)).spacing(6.0);
        // Al seleccionar varios, la casilla ocupa el sitio del avatar, como en el nuevo Outlook.
        let portrait: Element = if selection_mode {
            let (icon, brush) = if props.is_checked {
                ("\u{E73A}", BrushBinding::from(ThemeRef::Accent))
            } else {
                ("\u{E739}", BrushBinding::from(ThemeRef::SecondaryText))
            };
            border(glyph(icon, 18.0).foreground(brush).horizontal_alignment(HorizontalAlignment::Center))
                .width(avatar_size)
                .height(avatar_size)
                .with_key(format!("casilla:{}", props.is_checked))
                .into()
        } else {
            sender_avatar(&sender_name, props.photo.clone(), avatar_size).with_key("avatar")
        };
        let attachment: Element = hstack(marks).spacing(6.0).grid_column(1).into();
        let delete_id = message.id.clone();
        let delete_account = props.account_id.clone();
        // El hueco se reserva siempre para que la fila no cambie de tamano al pasar el raton.
        let quick_delete: Element = if hovered && !selection_mode {
            button("")
                .icon(Symbol::Delete)
                .subtle()
                .height(24.0)
                .padding(Thickness::uniform(0.0))
                .tooltip("Eliminar")
                .on_click(move || store::swipe_message(&delete_account, &delete_id, SwipeAction::Delete))
                .grid_column(2)
                .into()
        } else {
            Element::Empty
        };
        let preview: Element = if props.compact || message.preview.trim().is_empty() {
            Element::Empty
        } else {
            line(layout::clip(&message.preview, room, 12.3)).font_size(12.0).foreground(ThemeRef::SecondaryText).into()
        };
        let place: Element = match &props.place {
            Some(place) => hstack((glyph("\u{E8B7}", 11.0).foreground(ThemeRef::SecondaryText), line(place.clone()).font_size(11.5).foreground(ThemeRef::SecondaryText)))
                .spacing(5.0)
                .into(),
            None => Element::Empty,
        };
        // Con clave: los fondos del tema no se repintan al pasar de no leido a leido.
        let bar = border(Element::Empty).corner_radius(2.0).margin(Thickness::xy(0.0, 4.0)).background(if message.unread {
            BrushBinding::from(ThemeRef::Accent)
        } else {
            BrushBinding::from(Color::transparent())
        });
        let row = border(
            grid((
                grid((bar.with_key(format!("raya:{}", message.unread)),)),
                vstack((
                    grid((sender, attachment, quick_delete))
                        .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Pixel(28.0)])
                        .height(24.0),
                    grid((subject, date.margin(Thickness { left: 8.0, top: 0.0, right: 0.0, bottom: 0.0 }).grid_column(1)))
                        .columns([GridLength::Star(1.0), GridLength::Auto]),
                    preview,
                    place,
                ))
                .spacing(1.0)
                .padding(if props.compact {
                    Thickness { left: 10.0, top: 2.0, right: 10.0, bottom: 3.0 }
                } else {
                    Thickness { left: 10.0, top: 5.0, right: 10.0, bottom: 7.0 }
                })
                .grid_column(2),
                grid((portrait,))
                    .vertical_alignment(VerticalAlignment::Top)
                    .margin(Thickness { left: 8.0, top: if props.compact { 8.0 } else { 9.0 }, right: 0.0, bottom: 0.0 })
                    .grid_column(1),
            ))
            .columns([GridLength::Pixel(4.0), GridLength::Auto, GridLength::Star(1.0)]),
        )
        .corner_radius(6.0)
        .background(background)
        .border_thickness(Thickness::uniform(2.0))
        .border_brush(if highlighted { props.color } else { Color::transparent() })
        .margin(Thickness { left: offset, top: 0.0, right: -offset, bottom: 0.0 });
        let layer: Element = if offset == 0.0 {
            Element::Empty
        } else {
            swipe_layer(offset, if offset > 0.0 { right } else { left })
        };
        let menu = cx.use_callback(props.menu.clone(), {
            let menu = props.menu.clone();
            move |()| {
                if let Some(menu) = &menu {
                    menu.open();
                }
            }
        });

        vstack((
            grid((
                Element::Custom(CustomElementHandle::new(SwipeSurface(marshaller))),
                Element::Custom(CustomElementHandle::new(DragSource(native::DragPayload::Message {
                    account_id: props.account_id.clone(),
                    message_id: message.id.clone(),
                    subject: message.subject.clone(),
                }))),
                row,
                layer,
                // La linea entre filas va dentro de la fila: fuera de ella no recibia el clic y pulsar
                // justo en el borde entre dos correos no hacia nada.
                // En la fila seleccionada no tapa el borde de color.
                if highlighted { Element::Empty } else { divider().vertical_alignment(VerticalAlignment::Bottom).into() },
            ))
                .background(Color::transparent())
                .capture_pointer_on_press()
                .on_pointer_pressed(on_press)
                .on_pointer_moved(on_move)
                .on_pointer_released(on_release)
                .on_pointer_canceled(on_cancel)
                .on_pointer_entered(on_enter)
                .on_pointer_exited(on_exit)
                .on_right_tapped(menu),
        ))
        .into()
    }
}

fn message_activity_icons(activity: store::activity::MessageActivity) -> impl Iterator<Item = Element> {
    [
        (activity.answered, icons::REPLY, "Respondido"),
        (activity.forwarded, icons::FORWARD, "Reenviado"),
        (activity.draft, icons::EDIT, "Borrador"),
        (activity.has_draft, icons::EDIT, "Hay un borrador de respuesta o reenvío"),
    ]
    .into_iter()
    .filter(|(visible, _, _)| *visible)
    .map(|(_, icon, label)| {
        glyph(icon, 14.0)
            .foreground(ThemeRef::AccentText)
            .vertical_alignment(VerticalAlignment::Center)
            .automation_name(label)
            .tooltip(label)
            .into()
    })
}

/// Hijo vacio de la fila que, al montarse, le pone `ManipulationMode` a su padre (ver `native.rs`).
#[derive(Clone)]
struct SwipeSurface(UiMarshaller);

impl CustomElement for SwipeSurface {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn kind_name(&self) -> &'static str {
        "SwipeSurface"
    }

    fn eq_dyn(&self, other: &dyn CustomElement) -> bool {
        other.as_any().is::<SwipeSurface>()
    }

    fn clone_dyn(&self) -> Box<dyn CustomElement> {
        Box::new(self.clone())
    }

    fn mount(&self, backend: &mut dyn Backend) -> ControlId {
        let id = backend.create(ControlKind::Grid);
        if let Some(element) = backend.get_native_element(id) {
            native::defer_on_parent(element, native::OnParent::Swipe);
            apply_swipe_modes_later(self.0.clone());
        }
        id
    }

    fn update(&self, _previous: &dyn CustomElement, _id: ControlId, _backend: &mut dyn Backend) {}
}

/// Reactor cuelga las filas de la lista en una tarea de menor prioridad, asi que no se reintenta
/// en la cola (la acapararia) sino tras una pausa corta.
fn apply_swipe_modes_later(marshaller: UiMarshaller) {
    thread_local! {
        static SCHEDULED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn dispatch(marshaller: UiMarshaller) {
        let next = marshaller.clone();
        marshaller.dispatch(move || {
            if native::apply_swipe_modes() {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    dispatch(next);
                });
            } else {
                SCHEDULED.set(false);
            }
        });
    }

    if !SCHEDULED.replace(true) {
        dispatch(marshaller);
    }
}

fn reading_pane(state: &AppState) -> Element {
    if let Some(mail) = &state.external_mail {
        return external_mail_reader(&mail.0, &mail.1);
    }
    let Some(message) = state.selected_message() else {
        return digest_view::pane(state);
    };

    let message_id = message.id.clone();
    let commands = command_bar(vec![
        app_bar_button_icon("Responder", Symbol::MailReply),
        app_bar_button_icon("Responder a todos", Symbol::MailReplyAll),
        app_bar_button_icon("Reenviar", Symbol::MailForward),
        app_bar_separator(),
        app_bar_button_icon("Archivar", Icon::font_family("\u{E7B8}", "Segoe Fluent Icons")),
        app_bar_button_icon("Eliminar", Symbol::Delete),
        app_bar_button_icon("Leído/no leído", Symbol::Read),
        app_bar_separator(),
        app_bar_button_icon("Agendar para hoy", Icon::font_family(icons::CALENDAR, "Segoe Fluent Icons")),
        app_bar_button_icon("Agendar para mañana", Icon::font_family(icons::CALENDAR, "Segoe Fluent Icons")),
        app_bar_separator(),
        app_bar_button_icon("Abrir en ventana nueva", Icon::font_family(icons::POP_OUT, "Segoe Fluent Icons")),
    ])
    .default_label_position(CommandBarDefaultLabelPosition::Right)
    .on_click(move |label: String| {
        let ids = vec![message_id.clone()];
        match label.as_str() {
            "Responder" => store::start_reply(false),
            "Responder a todos" => store::start_reply(true),
            "Reenviar" => store::start_forward(),
            "Archivar" => store::archive_messages(ids),
            "Eliminar" => store::delete_messages(ids),
            "Leído/no leído" => store::toggle_read(ids),
            "Agendar para hoy" | "Agendar para mañana" => {
                let account_id = store::read_state(|state| state.selected_account_id.clone());
                let today = Local::now().date_naive();
                let day = if label.ends_with("hoy") { today } else { today + chrono::Duration::days(1) };
                store::schedule_message(&account_id, &ids[0], day);
            }
            "Abrir en ventana nueva" => {
                let account_id = store::read_state(|state| state.selected_account_id.clone());
                popout::open_message_window(&account_id, &ids[0]);
            }
            _ => {}
        }
    });

    let mut recipients = vec![format!("Para: {}", display_or_dash(&message.to))];
    if !message.cc.trim().is_empty() {
        recipients.push(format!("CC: {}", message.cc));
    }

    let (body_area, body_top, waiting, footer): (Element, Element, Element, Element) = if state.settings.html_view {
        let (top, waiting, footer) = html_body_parts(state, message);
        (webhost::element(), top, waiting, footer)
    } else {
        (
            scroll_viewer(
                vstack(body_content(state, message))
                    .spacing(16.0)
                    .padding(Thickness::uniform(20.0)),
            )
            .into(),
            Element::Empty,
            Element::Empty,
            Element::Empty,
        )
    };

    let reactions: Element = match state.selected_account() {
        Some(account) if services::reaction_problem(account.provider, account.from_address(), message).is_none() => {
            fluent::tool("\u{E76E}", "Reaccionar")
                .tooltip("Responder con un emoji (se ve como reacción en Gmail)")
                .text_menu(
                    REACTIONS.iter().map(|(emoji, name)| menu_item(format!("{emoji}  {name}"))).collect(),
                    |item: String| {
                        if let Some((emoji, _)) = REACTIONS.iter().find(|(emoji, _)| item.starts_with(emoji)) {
                            store::send_reaction(emoji);
                        }
                    },
                )
                .build()
        }
        _ => Element::Empty,
    };
    // La clasificacion va a la derecha de «Para» si cabe; si no, debajo.
    let recipients_text = text_block(recipients.join("  |  "))
        .font_size(12.0)
        .foreground(ThemeRef::SecondaryText)
        .wrap()
        .selectable()
        .vertical_alignment(VerticalAlignment::Center);
    let chips = smart_views::reader_chips(state, Element::Empty);
    let wide = layout::reader_width(layout::Panes::of(&state.settings)) >= 760.0;
    let (recipients_row, chips_row): (Element, Element) = if wide {
        (
            grid((recipients_text, border(chips).horizontal_alignment(HorizontalAlignment::Right).grid_column(1)))
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .into(),
            Element::Empty,
        )
    } else {
        (recipients_text.into(), chips)
    };
    content_layout(
        body_area,
        vstack((
            grid((commands, hstack((ai_views::analyze_tool(state), ai_views::reply_tool(state), reactions)).spacing(4.0).grid_column(1)))
                .columns([GridLength::Star(1.0), GridLength::Auto]),
            // En rejilla: una fila horizontal no limita el ancho y el asunto largo se cortaba.
            grid((
                person_hover_target(
                    &message.sender,
                    sender_avatar(
                        &sender_display_name(&message.sender),
                        state.photo_for(crate::model::recipient_address(&message.sender)),
                        36.0,
                    ),
                ),
                // Remitente y fecha en una linea, como en Outlook: la cabecera deja sitio al correo.
                vstack((
                    grid((
                        text_block(message.subject.clone())
                            .font_size(18.0)
                            .semibold()
                            .wrap()
                            .selectable(),
                        hstack((thread_button(state), smart_views::reader_menu(state)))
                            .spacing(2.0)
                            .vertical_alignment(VerticalAlignment::Top)
                            .grid_column(1),
                    ))
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(8.0),
                    grid((
                        person_hover_target(
                            &message.sender,
                            text_block(message.sender.clone()).font_size(13.0).wrap().into(),
                        ),
                        text_block(format_full_date(message.date_epoch))
                            .font_size(12.0)
                            .foreground(ThemeRef::TertiaryText)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(1),
                    ))
                    .columns([GridLength::Star(1.0), GridLength::Auto])
                    .column_spacing(12.0),
                    recipients_row,
                    chips_row,
                ))
                .spacing(2.0)
                .grid_column(1),
            ))
            .columns([GridLength::Auto, GridLength::Star(1.0)])
            .column_spacing(10.0),
            scam_bar(state, &state.selected_account_id, message),
            junk_bar(state, &state.selected_account_id, message),
            event_views::invitation_card(state, &state.selected_account_id, message),
            thread_details(state),
            ai_views::insight_card(state),
            ai_views::reply_card(state),
            body_top,
        ))
        .spacing(6.0)
        .padding(Thickness { left: 16.0, top: 8.0, right: 16.0, bottom: 8.0 })
        // Clave propia: al cerrar el redactor la cabecera se sustituye entera en lugar de
        // reaprovechar la suya, que dejaba a la vista los campos De, Para y Asunto.
        .with_key("reader-header")
        .into(),
        grid((waiting, person_card_panel(state))).with_key("reader-overlay").into(),
        footer,
    )
}

fn external_mail_reader(message: &MailMessage, body: &model::MessageBody) -> Element {
    let mut rows: Vec<Element> = vec![
        button("Cerrar archivo").on_click(store::close_eml).into(),
        text_block(message.subject.clone()).font_size(20.0).semibold().wrap().selectable().into(),
        text_block(message.sender.clone()).wrap().selectable().into(),
        text_block(format_full_date(message.date_epoch)).foreground(ThemeRef::SecondaryText).into(),
        divider().into(),
        text_block(body.text.clone()).wrap().selectable().into(),
    ];
    if !body.attachments.is_empty() {
        rows.push(divider().into());
        rows.push(text_block("Adjuntos").semibold().into());
        rows.extend(body.attachments.iter().map(|file| text_block(format!("{} · {}", file.name, format_size(file.size))).wrap().into()));
    }
    scroll_viewer(vstack(rows).spacing(10.0).padding(Thickness::uniform(16.0))).into()
}

fn can_load_thread(state: &AppState) -> bool {
    !state.offline
        && state.selected_account().zip(state.selected_message())
            .is_some_and(|(account, message)| store::threads::can_load(account.provider, message))
}

/// Boton que abre la lista de la conversacion. Vacio si no hay conversacion que mostrar.
fn thread_button(state: &AppState) -> Element {
    let count = state.selected_thread().len();
    if count < 2 && !can_load_thread(state) {
        return Element::Empty;
    }
    // Icono de conversacion junto al de la clasificacion; el numero dice cuantos mensajes tiene.
    let tooltip = if count < 2 { "Conversación".to_string() } else { format!("Conversación · {count} mensajes") };
    let tool = if count < 2 { fluent::icon_tool("\u{E8F2}", &tooltip) } else { fluent::tool("\u{E8F2}", count.to_string()).tooltip(tooltip) };
    tool.checked(state.thread_open).on_click(store::toggle_thread).build().with_key(format!("conversacion:{}", state.thread_open))
}

/// Mensajes de la conversacion y busqueda en el servidor, con la conversacion abierta.
fn thread_details(state: &AppState) -> Element {
    use store::threads::{self, ThreadStatus};

    let thread = state.selected_thread();
    let can_load = can_load_thread(state);
    if !state.thread_open || (thread.len() < 2 && !can_load) {
        return Element::Empty;
    }
    let now = Local::now();
    let folders = state.selected_mail().map(|mail| mail.folders.as_slice()).unwrap_or_default();
    let rows: Vec<Element> = thread.iter().map(|message| {
            let id = message.id.clone();
            let account_id = state.selected_account_id.clone();
            let folder = folders.iter().find(|folder| folder.id == message.display_folder())
                .map(|folder| format!(" · {}", one_line(&folder.name, 18)))
                .unwrap_or_default();
            let title = format!(
                "{} · {} · {}{folder}",
                one_line(&sender_display_name(&message.sender), 24),
                one_line(&message.subject, 34),
                format_list_date(message.date_epoch, now),
            );
            button(title)
                .subtle()
                .enabled(state.selected_message_id.as_deref() != Some(&id))
                .on_click(move || store::open_thread_message(&account_id, &id))
                .into()
        }).collect();
    let history: Element = if rows.len() > 1 {
        scroll_viewer(vstack(rows)).max_height(138.0).into()
    } else { Element::Empty };
    let status = state.thread_lookup.as_ref()
        .filter(|lookup| lookup.applies_to(state))
        .map(|lookup| &lookup.status);
    let (text, action) = match status {
        Some(ThreadStatus::Loading) => ("Buscando mensajes de la conversación…".to_string(), None),
        Some(ThreadStatus::Loaded { partial: true }) => ("El servidor ha devuelto una parte de la conversación.".to_string(), Some("Actualizar conversación")),
        Some(ThreadStatus::Loaded { partial: false }) if thread.len() < 2 =>
            ("No se encontraron más mensajes en esta conversación.".to_string(), Some("Actualizar conversación")),
        Some(ThreadStatus::Loaded { partial: false }) => (String::new(), Some("Actualizar conversación")),
        Some(ThreadStatus::Failed(error)) => (error.clone(), Some("Volver a buscar")),
        None => (String::new(), Some("Buscar mensajes en el servidor")),
    };
    let feedback: Element = if can_load && !text.is_empty() {
        text_block(text).foreground(ThemeRef::SecondaryText).font_size(12.0).wrap().into()
    } else { Element::Empty };
    let refresh: Element = if let Some(action) = action.filter(|_| can_load) {
        button(action).subtle().on_click(|| threads::load(true)).into()
    } else { Element::Empty };
    vstack((history, feedback, refresh)).into()
}

const REACTIONS: [(&str, &str); 6] = [
    ("👍", "Me gusta"),
    ("❤️", "Me encanta"),
    ("😂", "Me divierte"),
    ("😮", "Me sorprende"),
    ("😢", "Me entristece"),
    ("🎉", "Celebrar"),
];

/// Panel Mi dia: el mes y lo que hay en el dia elegido. Un correo soltado en un dia se convierte
/// en una tarea con esa fecha.
fn my_day_panel(state: &AppState) -> Element {
    if !state.settings.show_my_day {
        return Element::Empty;
    }
    let selected = state.calendar_day();
    let today = Local::now().date_naive();
    let events = state.visible_events();
    let tasks: Vec<model::TaskItem> =
        state.pim.values().flat_map(|pim| pim.tasks.iter().filter(|task| task.due.is_some() && !task.completed).cloned()).collect();
    let start = planner::month_grid_start(selected);
    let mut cells: Vec<Element> = planner::WEEKDAY_INITIALS
        .iter()
        .enumerate()
        .map(|(column, name)| {
            line(*name).font_size(11.0).foreground(ThemeRef::TertiaryText).horizontal_alignment(HorizontalAlignment::Center).grid_column(column as i32).into()
        })
        .collect();
    for index in 0..42 {
        let day = start + chrono::Duration::days(index);
        let busy = events.iter().any(|event| planner::occurs_on(event, day)) || tasks.iter().any(|task| task.due == Some(day));
        let number = text_block(day.day().to_string())
            .font_size(12.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center);
        let number = if day == today {
            number.semibold().foreground(Color::rgb(0xFF, 0xFF, 0xFF))
        } else if day.month() != selected.month() {
            number.foreground(ThemeRef::TertiaryText)
        } else {
            number
        };
        let circle = border(number).width(24.0).height(24.0).corner_radius(12.0).horizontal_alignment(HorizontalAlignment::Center);
        let circle = if day == today { circle.background(ThemeRef::Accent) } else { circle };
        let dot: Element = if busy {
            border(Element::Empty).width(4.0).height(4.0).corner_radius(2.0).background(ThemeRef::AccentText)
                .horizontal_alignment(HorizontalAlignment::Center).vertical_alignment(VerticalAlignment::Bottom).into()
        } else {
            Element::Empty
        };
        cells.push(
            drop_day(border(grid((circle, dot))).height(30.0).corner_radius(6.0), day)
                .background(if day == selected && day != today { BrushBinding::from(ThemeRef::ControlFillSecondary) } else { BrushBinding::from(Color::transparent()) })
                .tooltip(format!("{}: suelta aquí un correo para agendarlo", planner::short_date(day)))
                .on_tapped(move || store::select_calendar_day(day))
                .with_key(format!("midia:{day}:{}", day == selected))
                .grid_row(1 + (index / 7) as i32)
                .grid_column((index % 7) as i32)
                .into(),
        );
    }

    let mut agenda: Vec<Element> = Vec::new();
    for event in planner::events_on(&events, selected) {
        agenda.push(
            grid((
                border(Element::Empty).width(3.0).corner_radius(1.5).background(ThemeRef::Accent),
                vstack((
                    line(one_line(&event.title, 34)).font_size(13.0).semibold(),
                    line(planner::time_span(&event)).font_size(11.5).foreground(ThemeRef::SecondaryText),
                ))
                .spacing(1.0)
                .grid_column(1),
            ))
            .columns([GridLength::Pixel(3.0), GridLength::Star(1.0)])
            .column_spacing(8.0)
            .into(),
        );
    }
    for task in tasks.iter().filter(|task| task.due == Some(selected)) {
        agenda.push(
            hstack((
                glyph(icons::TASKS, 13.0).foreground(ThemeRef::AccentText).vertical_alignment(VerticalAlignment::Center),
                line(one_line(&task.title, 34)).font_size(13.0),
            ))
            .spacing(8.0)
            .into(),
        );
    }
    if agenda.is_empty() {
        agenda.push(text_block("Nada previsto.").font_size(12.0).foreground(ThemeRef::SecondaryText).into());
    }
    let title = if selected == today { "Hoy".to_string() } else { planner::capitalize(&planner::short_date(selected)) };
    let hint = drop_day(
        border(
            text_block("Arrastra un correo aquí o a un día del mes para agendarlo como tarea.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
        )
        .padding(Thickness::uniform(10.0))
        .corner_radius(8.0)
        .border_thickness(Thickness::uniform(1.0))
        .border_brush(ThemeRef::CardStroke),
        selected,
    )
    .background(Color::transparent());

    scroll_viewer(
        vstack((
            grid((
                line("Mi día").font_size(18.0).semibold().vertical_alignment(VerticalAlignment::Center),
                hstack((
                    fluent::icon_tool(icons::PREVIOUS, "Mes anterior").on_click(move || store::select_calendar_day(selected - chrono::Duration::days(30))).build(),
                    fluent::icon_tool(icons::TODAY, "Hoy").on_click(store::calendar_today).build(),
                    fluent::icon_tool(icons::NEXT, "Mes siguiente").on_click(move || store::select_calendar_day(selected + chrono::Duration::days(30))).build(),
                ))
                .grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto]),
            line(planner::capitalize(&format!("{} {}", planner::month_name(selected.month()), selected.year()))).font_size(13.0).semibold(),
            grid(cells).columns([GridLength::Star(1.0); 7]).rows([GridLength::Auto; 7]).row_spacing(1.0),
            divider(),
            line(title).font_size(14.0).semibold(),
            vstack(agenda).spacing(10.0),
            hint,
        ))
        .spacing(10.0)
        .padding(Thickness::uniform(14.0)),
    )
    .background(ThemeRef::LayerFill)
    .into()
}

/// Un dia que acepta el correo arrastrado desde la lista.
fn drop_day(target: Border, day: chrono::NaiveDate) -> Border {
    target
        .drag_over(|drag| {
            if !(drag.has_text && store::is_dragging_message()) {
                return DragOperation::None;
            }
            drag.caption = Some("Agendar".to_string());
            DragOperation::Copy
        })
        .drag_drop(move |drag| {
            if !drag.has_text {
                return DragOperation::None;
            }
            store::drop_message_on(day, drag.text());
            DragOperation::Copy
        })
}

/// Nombre o foto que abre la tarjeta de la persona al dejar el puntero encima o al tocarlo.
fn person_hover_target(person: &str, content: Element) -> Element {
    let (enter, tap) = (person.to_string(), person.to_string());
    border(content)
        .background(Color::transparent())
        .on_pointer_entered(move |_| store::hover_person(enter.clone()))
        .on_pointer_exited(store::leave_person)
        .on_tapped(move || store::open_person_card(&tap))
        .into()
}

/// Foto de la persona sobre sus iniciales: si la imagen no carga, se ven las iniciales.
/// Colores de los avatares con iniciales: medios, para que las letras blancas se lean en los dos temas.
const AVATAR_COLORS: [(u8, u8, u8); 10] = [
    (0x0F, 0x6C, 0xBD),
    (0x2E, 0x7D, 0x4F),
    (0x03, 0x83, 0x87),
    (0x76, 0x54, 0xB0),
    (0xB0, 0x36, 0x8E),
    (0xB8, 0x3A, 0x3A),
    (0xB8, 0x55, 0x1C),
    (0x8A, 0x6A, 0x12),
    (0x7A, 0x52, 0x38),
    (0x4F, 0x63, 0x77),
];

/// El mismo remitente sale siempre del mismo color.
fn avatar_color(name: &str) -> Color {
    let hash = name.trim().to_lowercase().bytes().fold(5381_u32, |hash, byte| hash.wrapping_mul(33) ^ u32::from(byte));
    let (r, g, b) = AVATAR_COLORS[hash as usize % AVATAR_COLORS.len()];
    Color::rgb(r, g, b)
}

/// Foto del remitente o, si no hay, sus iniciales sobre su color.
fn sender_avatar(name: &str, photo: Option<String>, size: f64) -> Element {
    if photo.is_some() {
        return person_avatar(name, photo, size);
    }
    border(
        text_block(initials_from_text(name))
            .font_size(size * 0.38)
            .semibold()
            .foreground(Color::rgb(0xFF, 0xFF, 0xFF))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center),
    )
    .width(size)
    .height(size)
    .corner_radius(size / 2.0)
    .background(avatar_color(name))
    .into()
}

fn person_avatar(name: &str, photo: Option<String>, size: f64) -> Element {
    let initials: Element = PersonPicture::new()
        .initials(initials_from_text(name))
        .width(size)
        .height(size)
        .into();
    let Some(uri) = photo else {
        return initials;
    };
    // Con clave por foto, dentro de un panel: una fila reutilizada no ensena la foto de otra persona
    // mientras carga la suya.
    let key = format!("foto:{uri}");
    grid((grid((
        initials,
        border(Image::new_with_uri(uri).stretch(Stretch::UniformToFill).width(size).height(size))
            .corner_radius(size / 2.0)
            .width(size)
            .height(size),
    ))
    .with_key(key),))
    .into()
}

/// Tarjeta de contacto, como la de Outlook: foto, nombre, acciones rapidas y datos de contacto.
fn person_card_panel(state: &AppState) -> Element {
    let Some(card) = &state.person_card else {
        return Element::Empty;
    };
    let (mail_to, search, copy) = (card.email.clone(), card.email.clone(), card.email.clone());
    let subtitle: Element = if card.company.is_empty() {
        Element::Empty
    } else {
        text_block(card.company.clone()).font_size(13.0).foreground(ThemeRef::SecondaryText).wrap().into()
    };
    let mut details: Vec<Element> = vec![contact_line("\u{E715}", &card.email)];
    details.extend(card.phones.iter().map(|phone| contact_line("\u{E717}", phone)));
    let copied: Element = if card.copied {
        text_block("Dirección copiada").font_size(12.0).foreground(ThemeRef::SecondaryText).into()
    } else {
        Element::Empty
    };

    border(
        vstack((
            grid((
                person_avatar(&card.name, state.photo_for(&card.email), 72.0),
                vstack((
                    text_block(card.name.clone()).font_size(18.0).semibold().wrap().selectable(),
                    subtitle,
                ))
                .spacing(2.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
                hstack((
                        fluent::icon_tool(if card.pinned { "\u{E77A}" } else { "\u{E718}" }, if card.pinned { "Desanclar" } else { "Anclar la tarjeta" })
                        .checked(card.pinned)
                        .on_click(store::toggle_person_card_pin)
                        .build(),
                    fluent::icon_tool(icons::CLOSE, "Cerrar").on_click(store::close_person_card).build(),
                ))
                .vertical_alignment(VerticalAlignment::Top)
                .grid_column(2),
            ))
            .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(14.0),
            hstack((
                button("Enviar correo")
                    .icon(Symbol::Mail)
                    .accent()
                    .on_click(move || store::email_person(mail_to.clone())),
                button("")
                    .icon(Symbol::Find)
                    .tooltip("Buscar sus correos")
                    .on_click(move || store::search_person(search.clone())),
                button("")
                    .icon(Symbol::Copy)
                    .tooltip("Copiar la dirección")
                    .on_click(move || store::copy_person_address(copy.clone())),
            ))
            .spacing(8.0),
            divider(),
            text_block("Contacto").font_size(15.0).semibold(),
            vstack(details).spacing(8.0),
            copied,
        ))
        .spacing(12.0),
    )
    .width(360.0)
    .padding(Thickness::uniform(18.0))
    .corner_radius(8.0)
    .background(ThemeRef::SolidBackground)
    .border_brush(ThemeRef::SurfaceStroke)
    .border_thickness(Thickness::uniform(1.0))
    .horizontal_alignment(HorizontalAlignment::Left)
    .vertical_alignment(VerticalAlignment::Top)
    .margin(Thickness { left: 16.0, top: 4.0, right: 16.0, bottom: 16.0 })
    .on_pointer_entered(|_| store::keep_person_card())
    .on_pointer_exited(store::leave_person)
    .into()
}

fn contact_line(glyph_code: &str, value: &str) -> Element {
    grid((
        glyph(glyph_code, 14.0).foreground(ThemeRef::SecondaryText).vertical_alignment(VerticalAlignment::Center),
        text_block(value.to_string()).font_size(13.0).selectable().wrap().grid_column(1),
    ))
    .columns([GridLength::Pixel(28.0), GridLength::Star(1.0)])
    .into()
}

/// Estructura comun de lector y redactor. El motor va siempre primero y en la misma rama del arbol:
/// asi los demas elementos pueden aparecer o desaparecer, y Responder reutiliza el motor ya abierto
/// en lugar de crear otro.
fn content_layout(body: Element, header: Element, overlay: Element, footer: Element) -> Element {
    content_grid(body, header, overlay, footer).into()
}

fn content_grid(body: Element, header: Element, overlay: Element, footer: Element) -> Grid {
    grid((
        body.grid_row(1),
        header,
        overlay.grid_row(1),
        footer.grid_row(2),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
    .background(ThemeRef::LayerFill)
}

/// En Correo no deseado: por que esta ahi y como sacarlo, que tambien ensena al filtro.
fn junk_bar(state: &AppState, account_id: &str, message: &MailMessage) -> Element {
    let in_junk = state.mail.get(account_id)
        .and_then(|mail| services::folder_with_role(&mail.folders, model::FolderRole::Junk))
        .is_some_and(|junk| junk.id == message.display_folder());
    if !in_junk {
        return Element::Empty;
    }
    let text = if store::spam::was_filtered(account_id, &message.id) {
        "El filtro lo trajo aquí porque se parece a lo que has llevado a No deseado."
    } else {
        "Está en Correo no deseado."
    };
    let (account, id) = (account_id.to_string(), message.id.clone());
    border(
        grid((
            text_block(text).font_size(12.0).wrap().vertical_alignment(VerticalAlignment::Center),
            border(fluent::tool("\u{E8FB}", "No es correo no deseado").on_click(move || store::spam::not_spam(&account, &id)).build())
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(8.0),
    )
    .padding(Thickness::xy(12.0, 4.0))
    .background(ThemeRef::ControlFillSecondary)
    .into()
}

/// Aviso de estafa sobre el correo, con sus motivos y lo que se puede hacer.
fn scam_bar(state: &AppState, account_id: &str, message: &MailMessage) -> Element {
    let Some(report) = state.scam_report(&store::body_key(account_id, &message.id)) else {
        return Element::Empty;
    };
    let danger = report.level == scam::Level::Danger;
    let mut lines: Vec<String> = report.reasons.iter().map(|reason| format!("• {reason}")).collect();
    lines.push(if danger {
        "Los enlaces y las imágenes están desactivados. No pagues ni des datos sin confirmarlo por teléfono, con un número que ya tuvieras.".to_string()
    } else {
        "Antes de pagar o dar datos, confírmalo por otra vía.".to_string()
    });
    let bar = InfoBar::new(if danger { "Este correo parece una estafa" } else { "Ten cuidado con este correo" })
        .message(lines.join("\n"))
        .is_closable(false);
    let bar = if danger { bar.error() } else { bar.warning() };
    let action = |run: fn(&str, &str)| {
        let (account, id) = (account_id.to_string(), message.id.clone());
        move || run(&account, &id)
    };
    let mut actions: Vec<Element> = Vec::new();
    if store::scam::junk_folder(state, account_id, message).is_some() {
        actions.push(button("Mover a No deseado").on_click(action(store::scam::move_to_junk)).into());
    }
    actions.push(button("Es de confianza").subtle().on_click(action(store::scam::clear)).into());
    vstack((bar, hstack(actions).spacing(8.0))).spacing(6.0).into()
}

/// Lo que acompana al documento: aviso de imagenes, indicador mientras llega y adjuntos.
fn html_body_parts(state: &AppState, message: &MailMessage) -> (Element, Element, Element) {
    let body = state.selected_body();
    let loaded = match body {
        Some(BodyState::Loaded(body)) => Some(body),
        _ => None,
    };
    let images_allowed = state
        .selected_body_key()
        .is_some_and(|key| state.show_images_for.contains(&key));
    let images_blocked = state.selected_body_key().is_some_and(|key| state.scam_blocks(&key));
    let top: Element = match body {
        Some(BodyState::Failed(error)) => InfoBar::new("No se pudo abrir el mensaje")
            .message(format!("{error} Vista previa: {}", message.preview))
            .error()
            .is_closable(false)
            .into(),
        Some(BodyState::Loaded(body)) if body.has_remote_images && !images_allowed && !images_blocked => border(
            grid((
                text_block("Para proteger tu privacidad, las imágenes remotas de este mensaje están bloqueadas.")
                    .font_size(12.0)
                    .wrap()
                    .vertical_alignment(VerticalAlignment::Center),
                border(fluent::tool(icons::PICTURES, "Mostrar imágenes").on_click(store::allow_remote_images).build())
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(8.0),
        )
        .padding(Thickness::xy(12.0, 4.0))
        .background(ThemeRef::ControlFillSecondary)
        .into(),
        _ => Element::Empty,
    };
    let waiting: Element = if matches!(body, None | Some(BodyState::Loading)) {
        ProgressRing::indeterminate()
            .width(28.0)
            .height(28.0)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    } else {
        Element::Empty
    };
    // Los adjuntos van arriba, bajo la cabecera, como en Outlook.
    let attachments = loaded.map_or(Element::Empty, |body| {
        attachment_row(&state.selected_account_id, &message.id, &body.attachments)
    });
    (vstack((top, attachments)).spacing(8.0).into(), waiting, Element::Empty)
}

/// Nombre acortado por el centro, para que se siga viendo la extension.
fn short_file_name(name: &str) -> String {
    const MAX: usize = 30;
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= MAX {
        return name.to_string();
    }
    let tail = 10.min(chars.len());
    let head: String = chars[..MAX - tail - 1].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{head}…{end}")
}

fn attachment_glyph(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "heic" | "tif" | "tiff" => "\u{EB9F}",
        "zip" | "rar" | "7z" => "\u{F012}",
        "xls" | "xlsx" | "csv" | "ods" => "\u{E9F9}",
        _ => "\u{E8A5}",
    }
}

/// Hijo vacio de la tarjeta que, al montarse, hace arrastrable a su padre (ver `native.rs`).
#[derive(Clone, PartialEq)]
struct WheelScroll;

impl CustomElement for WheelScroll {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn kind_name(&self) -> &'static str {
        "WheelScroll"
    }

    fn eq_dyn(&self, other: &dyn CustomElement) -> bool {
        other.as_any().is::<WheelScroll>()
    }

    fn clone_dyn(&self) -> Box<dyn CustomElement> {
        Box::new(self.clone())
    }

    fn mount(&self, backend: &mut dyn Backend) -> ControlId {
        let id = backend.create(ControlKind::Grid);
        if let Some(element) = backend.get_native_element(id) {
            native::defer_on_parent(element, native::OnParent::WheelScroll);
            if let Some(marshaller) = native::ui_marshaller() {
                apply_swipe_modes_later(marshaller);
            }
        }
        id
    }

    fn update(&self, _previous: &dyn CustomElement, _id: ControlId, _backend: &mut dyn Backend) {}
}

#[derive(Clone)]
struct DragSource(native::DragPayload);

impl CustomElement for DragSource {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn kind_name(&self) -> &'static str {
        "DragSource"
    }

    fn eq_dyn(&self, other: &dyn CustomElement) -> bool {
        other.as_any().downcast_ref::<DragSource>().is_some_and(|other| other.0 == self.0)
    }

    fn clone_dyn(&self) -> Box<dyn CustomElement> {
        Box::new(self.clone())
    }

    fn mount(&self, backend: &mut dyn Backend) -> ControlId {
        let id = backend.create(ControlKind::Grid);
        native::set_drag_source(id.0.get(), self.0.clone());
        if let Some(element) = backend.get_native_element(id) {
            native::set_menu_anchor(id.0.get(), element.clone());
            native::defer_on_parent(element, native::OnParent::Drag(id.0.get()));
            if let Some(marshaller) = native::ui_marshaller() {
                apply_swipe_modes_later(marshaller);
            }
        }
        id
    }

    fn update(&self, _previous: &dyn CustomElement, id: ControlId, _backend: &mut dyn Backend) {
        native::set_drag_source(id.0.get(), self.0.clone());
    }

    fn before_destroy(&self, id: ControlId, _backend: &mut dyn Backend) {
        native::clear_drag_source(id.0.get());
    }
}

const ATTACH_TO_DRAFT: &str = "Adjuntar a mi correo";

/// Tarjeta de adjunto: al pulsarla se abre para verlo, se puede arrastrar a otro correo o al
/// Explorador, y el menu permite guardarlo o adjuntarlo.
fn attachment_card(account_id: &str, message_id: &str, attachment: &model::AttachmentInfo) -> Element {
    let source = store::AttachmentRef {
        account_id: account_id.to_string(),
        message_id: message_id.to_string(),
        id: attachment.id.clone(),
        name: attachment.name.clone(),
    };
    let (open_source, menu_source) = (source.clone(), source.clone());
    let risky = storage::is_risky_attachment(&attachment.name);
    let mut items = Vec::new();
    if !risky {
        items.push(app_bar_button_icon("Vista previa", Symbol::View));
    }
    items.push(app_bar_button_icon("Guardar en Descargas", Symbol::Download));
    items.push(app_bar_button_icon(ATTACH_TO_DRAFT, Symbol::Attach));
    // Solo el icono y el nombre abren el adjunto: el boton del menu queda fuera de esa zona.
    let open_area = border(
        grid((
            Element::Custom(CustomElementHandle::new(DragSource(native::DragPayload::Attachment(source)))),
            glyph(attachment_glyph(&attachment.name), 20.0)
                .foreground(if risky { ThemeRef::SystemCaution } else { ThemeRef::AccentText })
                .vertical_alignment(VerticalAlignment::Center),
            vstack((
                text_block(short_file_name(&attachment.name)).font_size(13.0),
                text_block(format_size(attachment.size)).font_size(11.0).foreground(ThemeRef::SecondaryText),
            ))
            .spacing(1.0)
            .grid_column(1),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .column_spacing(10.0)
        .padding(Thickness { left: 12.0, top: 6.0, right: 4.0, bottom: 6.0 })
        .background(Color::transparent()),
    )
    .background(Color::transparent())
    .tooltip(if risky {
        format!("{}: por seguridad solo se puede guardar", attachment.name)
    } else {
        format!("{}: pulsa para abrirlo o arrástralo a otro correo", attachment.name)
    })
    .on_tapped(move || {
        if risky {
            store::save_attachment(open_source.clone());
        } else {
            store::open_attachment(open_source.clone());
        }
    });
    border(
        grid((
            open_area,
            border(fluent::icon_tool(icons::MORE, "Más opciones").menu(items, move |item: String| {
                let source = menu_source.clone();
                match item.as_str() {
                    "Vista previa" => store::open_attachment(source),
                    ATTACH_TO_DRAFT => store::attach_to_draft(source),
                    _ => store::save_attachment(source),
                }
            }).build())
            .vertical_alignment(VerticalAlignment::Center)
            .margin(Thickness { left: 0.0, top: 0.0, right: 4.0, bottom: 0.0 })
            .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto]),
    )
    .corner_radius(6.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn attachment_row(account_id: &str, message_id: &str, attachments: &[model::AttachmentInfo]) -> Element {
    if attachments.is_empty() {
        return Element::Empty;
    }
    let cards: Vec<Element> =
        attachments.iter().map(|attachment| attachment_card(account_id, message_id, attachment)).collect();
    scroll_viewer(hstack(cards).spacing(8.0))
        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
        .into()
}

fn display_or_dash(value: &str) -> &str {
    if value.trim().is_empty() { "-" } else { value }
}

fn body_content(state: &AppState, message: &MailMessage) -> Vec<Element> {
    match state.selected_body() {
        Some(BodyState::Loaded(body)) => vec![
            attachment_row(&state.selected_account_id, &message.id, &body.attachments),
            text_block(if body.text.is_empty() {
                "(Este mensaje no tiene texto)".to_string()
            } else {
                body.text.clone()
            })
            .font_size(14.0)
            .wrap()
            .selectable()
            .into(),
        ],
        Some(BodyState::Failed(error)) => vec![
            InfoBar::new("No se pudo abrir el mensaje")
                .message(error.clone())
                .error()
                .is_closable(false)
                .into(),
            text_block(message.preview.clone()).font_size(14.0).wrap().into(),
        ],
        _ => vec![
            ProgressRing::indeterminate()
                .width(28.0)
                .height(28.0)
                .horizontal_alignment(HorizontalAlignment::Left)
                .into(),
            text_block(message.preview.clone())
                .font_size(14.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap()
                .into(),
        ],
    }
}

fn compose_panel(state: &AppState, slot: webhost::Slot) -> Element {
    let draft = &state.compose.draft;
    let attachments: Vec<Element> = draft
        .attachments
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or(path)
                .to_string();
            fluent::tool(icons::ATTACH, name)
                .tooltip("Quitar este adjunto")
                .on_click(move || {
                    store::update_draft(|draft| {
                        if index < draft.attachments.len() {
                            draft.attachments.remove(index);
                        }
                    })
                })
                .into()
        })
        .collect();
    let progress: Element = if state.compose.sending {
        ProgressBar::indeterminate().into()
    } else {
        Element::Empty
    };
    let editor: Element = if state.settings.html_view {
        webhost::element_in(slot)
    } else {
        rich_edit_box(draft.body.clone())
            .placeholder_text("Escribe aquí...")
            // Se guarda tal cual lo devuelve el control (usa \r): si difiere, Reactor
            // reescribe el texto en cada pulsacion y el cursor salta al inicio.
            .on_text_changed(|value: String| store::update_draft(|draft| draft.body = value))
            .into()
    };

    // Se puede soltar en cualquier parte del redactor; sobre el texto lo recoge el propio editor.
    content_grid(
        editor,
        vstack((ribbon(state), progress, notice_bar(&state.notice), compose_header(state), ai_views::compose_tools(state)))
            .with_key("compose-header")
            .into(),
        Element::Empty,
        scroll_viewer(hstack(attachments).spacing(4.0).padding(Thickness::xy(8.0, 4.0)))
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .with_key("compose-attachments")
            .into(),
    )
    .drag_over(|drag| {
        if !drag.has_storage_items {
            return DragOperation::None;
        }
        drag.caption = Some("Adjuntar al correo".to_string());
        DragOperation::Copy
    })
    .drag_drop(|drag| {
        if !drag.has_storage_items {
            return DragOperation::None;
        }
        store::drop_files(drag.storage_items().into_iter().map(|item| item.path).collect());
        DragOperation::Copy
    })
    .into()
}

fn compose_field(label: &str, field: impl Into<Element>) -> Element {
    grid((
        text_block(label)
            .font_size(13.0)
            .vertical_alignment(VerticalAlignment::Center),
        field.into().grid_column(1),
    ))
    .columns([GridLength::Pixel(58.0), GridLength::Star(1.0)])
    .into()
}

/// Enviar a la izquierda y los campos en filas, como en Outlook.
fn compose_header(state: &AppState) -> Element {
    let draft = &state.compose.draft;
    let from = state
        .sending_account()
        .map(|account| account.from_address().to_string())
        .unwrap_or_default();
    let from_field: Element = if state.settings.accounts.len() > 1
        || (from.is_empty() && !state.settings.accounts.is_empty())
    {
        let accounts = &state.settings.accounts;
        let labels: Vec<_> = accounts.iter().map(|account| {
            let provider = match account.provider {
                AccountProvider::Microsoft365 => "Microsoft 365",
                AccountProvider::Gmail => "Gmail",
                AccountProvider::ImapSmtp => "IMAP/SMTP",
            };
            let address = account.from_address();
            let alias = account.label();
            if alias == address { format!("{address} · {provider}") } else { format!("{alias} · {address} · {provider}") }
        }).collect();
        let choices: Vec<_> = accounts.iter().enumerate().map(|(index, account)| {
            let label = &labels[index];
            let label = if labels.iter().filter(|other| *other == label).count() > 1 {
                format!("{label} ({})", index + 1)
            } else {
                label.clone()
            };
            (label, account.id.clone())
        }).collect();
        drop_down_button(if from.is_empty() { "Elegir cuenta".into() } else { from })
            .menu_flyout(choices.iter().map(|(label, _)| menu_item(label)).collect())
            .on_item_clicked(move |item| {
                if let Some((_, id)) = choices.iter().find(|(label, _)| label == &item) {
                    store::set_from_account(id);
                }
            })
            .into()
    } else {
        text_block(from)
            .font_size(13.0)
            .foreground(ThemeRef::SecondaryText)
            .vertical_alignment(VerticalAlignment::Center)
            .into()
    };
    let bcc: Element = if state.compose.show_bcc || !draft.bcc.trim().is_empty() {
        compose_field(
            "CCO",
            recipient_box(state, "bcc", &draft.bcc, ""),
        )
    } else {
        Element::Empty
    };

    grid((vstack((
            compose_field("De", from_field),
            compose_field(
                "Para",
                recipient_box(state, "to", &draft.to, "Escribe un nombre o una dirección; separa varias con ;"),
            ),
            // Debajo de Para: si apareciera encima, moveria el campo en el que se esta escribiendo.
            compose_validation(draft),
            compose_field(
                "CC",
                recipient_box(state, "cc", &draft.cc, ""),
            ),
            bcc,
            compose_field(
                "Asunto",
                text_box(draft.subject.clone())
                    .on_text_changed(|value: String| store::update_draft(|draft| draft.subject = value)),
            ),
        ))
        .spacing(4.0),))
    .padding(Thickness::uniform(10.0))
    .into()
}

// ---------- Ribbon ----------

const RIBBON_FONTS: [&str; 7] = [
    "Calibri",
    "Arial",
    "Segoe UI",
    "Times New Roman",
    "Georgia",
    "Verdana",
    "Courier New",
];
const RIBBON_SIZES: [&str; 10] = ["8", "9", "10", "11", "12", "14", "16", "18", "24", "36"];
const HIGHLIGHTS: [(&str, &str); 5] = [
    ("Amarillo", "#fff200"),
    ("Verde", "#a8e6a1"),
    ("Azul", "#9fd8ff"),
    ("Rosa", "#ffb3d9"),
    ("Sin resaltado", "transparent"),
];
const TEXT_COLORS: [(&str, &str); 6] = [
    ("Automático", "#000000"),
    ("Rojo", "#c00000"),
    ("Naranja", "#c55a11"),
    ("Verde", "#2e7d32"),
    ("Azul", "#0f5cc0"),
    ("Gris", "#666666"),
];

fn ribbon_tab(label: &str, tab: RibbonTab, current: RibbonTab) -> Element {
    tab_header(label, tab == current, move || store::update_compose(|compose| compose.ribbon_tab = tab))
}

/// Pestana Fluent: la activa en seminegrita con una pastilla de acento debajo, como NavigationView arriba.
fn tab_header(label: &str, active: bool, on_tap: impl Fn() + 'static) -> Element {
    let text = text_block(label).font_size(13.0).horizontal_alignment(HorizontalAlignment::Center);
    border(
        vstack((
            if active { text.semibold() } else { text.foreground(ThemeRef::SecondaryText) },
            // Con clave segun el estado: WinUI no siempre repinta el fondo al pasar del color de
            // acento a transparente y la barrita se quedaba en la pestana anterior.
            border(Element::Empty)
                .width(18.0)
                .height(3.0)
                .corner_radius(1.5)
                .horizontal_alignment(HorizontalAlignment::Center)
                .background(if active { BrushBinding::from(ThemeRef::Accent) } else { BrushBinding::from(Color::transparent()) })
                .with_key(if active { "tab-on" } else { "tab-off" }),
        ))
        .spacing(3.0),
    )
    .padding(Thickness { left: 10.0, top: 6.0, right: 10.0, bottom: 2.0 })
    .corner_radius(4.0)
    .background(Color::transparent())
    .on_tapped(on_tap)
    .into()
}

/// Banda de herramientas de una cinta: tarjeta redondeada que se desplaza si la ventana es estrecha.
fn ribbon_band(tools: Vec<Element>) -> Border {
    border(ribbon_scroller(tools))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
}

/// Fila de herramientas sin marco. Si no cabe, se desplaza con la rueda o el dedo.
fn ribbon_scroller(mut tools: Vec<Element>) -> ScrollViewer {
    // Marca invisible: engancha la rueda del raton a la banda (ver `native::wheel_to_horizontal`).
    // Va la primera para que no cambie de sitio cuando cambia el numero de botones.
    tools.insert(0, Element::Custom(CustomElementHandle::new(WheelScroll)));
    scroll_viewer(hstack(tools).spacing(2.0).padding(Thickness::xy(4.0, 4.0)))
        .horizontal_scroll_bar_visibility(ScrollBarVisibility::Hidden)
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled)
}

/// Boton pequeno del ribbon. Su icono basta si lleva descripcion emergente.
fn tool(glyph: &str, tooltip: &str, on_click: impl Fn() + 'static) -> Element {
    fluent::icon_tool(glyph, tooltip).on_click(on_click).into()
}

fn labeled_tool(label: &str, glyph: &str, on_click: impl Fn() + 'static) -> Element {
    fluent::tool(glyph, label).on_click(on_click).into()
}

/// Boton de formato: marcado si el texto bajo el cursor ya lo tiene.
fn format_tool(glyph: &str, tooltip: &str, active: bool, command: &'static str) -> Element {
    fluent::icon_tool(glyph, tooltip).checked(active).on_click(move || webhost::exec(command, None)).into()
}

/// Desplegable de texto (fuente, tamano): muestra el valor actual con su flecha.
fn ribbon_menu(label: impl Into<String>, items: Vec<MenuItemDef>, on_item: impl Fn(String) + 'static) -> Element {
    fluent::tool("", label).text_menu(items, on_item).into()
}

fn icon_menu(glyph: &str, tooltip: &str, items: Vec<MenuItemDef>, on_item: impl Fn(String) + 'static) -> Element {
    fluent::icon_tool(glyph, tooltip).text_menu(items, on_item).into()
}

fn group_separator() -> Element {
    border(Element::Empty)
        .width(1.0)
        .height(24.0)
        .margin(Thickness::xy(4.0, 0.0))
        .background(ThemeRef::DividerStroke)
        .into()
}

fn font_group(state: &AppState) -> Vec<Element> {
    let compose = &state.compose;
    let font = if compose.font.is_empty() { "Calibri" } else { compose.font.as_str() };
    let size = if compose.font_size.is_empty() { "11" } else { compose.font_size.as_str() };
    vec![
        ribbon_menu(font, RIBBON_FONTS.iter().map(|name| menu_item(*name)).collect(), |name: String| {
            webhost::exec("fontName", Some(&name));
            store::update_compose(|compose| compose.font = name);
        }),
        ribbon_menu(size, RIBBON_SIZES.iter().map(|name| menu_item(*name)).collect(), |points: String| {
            webhost::set_font_size(&points);
            store::update_compose(|compose| compose.font_size = points);
        }),
        format_tool(icons::BOLD, "Negrita (Ctrl+B)", compose.format.bold, "bold"),
        format_tool(icons::ITALIC, "Cursiva (Ctrl+I)", compose.format.italic, "italic"),
        format_tool(icons::UNDERLINE, "Subrayado (Ctrl+U)", compose.format.underline, "underline"),
        icon_menu(
            icons::HIGHLIGHT,
            "Color de resaltado",
            HIGHLIGHTS.iter().map(|(name, _)| menu_item(*name)).collect(),
            |name: String| {
                if let Some((_, color)) = HIGHLIGHTS.iter().find(|(label, _)| *label == name) {
                    webhost::exec("hiliteColor", Some(color));
                }
            },
        ),
        icon_menu(
            icons::FONT_COLOR,
            "Color de fuente",
            TEXT_COLORS.iter().map(|(name, _)| menu_item(*name)).collect(),
            |name: String| {
                if let Some((_, color)) = TEXT_COLORS.iter().find(|(label, _)| *label == name) {
                    webhost::exec("foreColor", Some(color));
                }
            },
        ),
    ]
}

fn signature_menu(state: &AppState) -> Element {
    let mut items: Vec<CommandBarCommandDef> = state
        .settings
        .signatures
        .iter()
        .map(|item| app_bar_button_icon(item.name.clone(), Icon::font_family("\u{EE56}", "Segoe Fluent Icons")))
        .collect();
    if !items.is_empty() {
        items.push(app_bar_separator());
    }
    items.push(app_bar_button_icon("Administrar firmas...", Symbol::Setting));
    let signatures = state.settings.signatures.clone();
    fluent::tool(icons::SIGNATURE, "Firma").menu(items, move |name: String| {
        match signatures.iter().find(|item| item.name == name) {
            Some(signature) => webhost::insert_signature(&html::signature_block(signature)),
            None => store::set_page(AppPage::Signatures),
        }
    })
    .into()
}

fn priority_tools(state: &AppState) -> Vec<Element> {
    let priority = state.compose.draft.priority.as_str();
    let toggle = |glyph: &str, tooltip: &str, value: &'static str| -> Element {
        fluent::icon_tool(glyph, tooltip)
            .checked(priority == value)
            .on_click(move || {
                store::update_draft(|draft| {
                    draft.priority = if draft.priority == value { String::new() } else { value.to_string() };
                })
            })
            .into()
    };
    vec![toggle(icons::IMPORTANT, "Importancia alta", "high"), toggle(icons::LOW, "Importancia baja", "low")]
}

fn open_link_prompt() {
    store::update_compose(|compose| compose.link_prompt = Some("https://".to_string()));
}

fn message_tab(state: &AppState) -> Vec<Element> {
    let mut items = font_group(state);
    items.extend([
        group_separator(),
        tool(icons::ATTACH, "Adjuntar archivo", store::pick_attachments),
        tool(icons::LINK, "Insertar vínculo", open_link_prompt),
        signature_menu(state),
        group_separator(),
    ]);
    items.extend(priority_tools(state));
    items.extend([group_separator(), tool(icons::DELETE, "Descartar borrador", store::request_discard)]);
    items
}

fn insert_tab(state: &AppState) -> Vec<Element> {
    vec![
        labeled_tool("Adjuntar", icons::ATTACH, store::pick_attachments),
        labeled_tool("Imagen", icons::PICTURE, store::pick_inline_image),
        labeled_tool("Vínculo", icons::LINK, open_link_prompt),
        fluent::tool(icons::TABLE, "Tabla").menu(
            ["2 x 2", "3 x 3", "4 x 4"].iter().map(|name| app_bar_button(*name)).collect(),
            |name: String| {
                let cells: usize = name[..1].parse().unwrap_or(2);
                webhost::insert_html(&table_html(cells));
            },
        )
        .into(),
        labeled_tool("Línea", icons::LINE, || webhost::exec("insertHorizontalRule", None)),
        labeled_tool("Fecha y hora", icons::CALENDAR, || {
            let now = Local::now().format("%d/%m/%Y %H:%M").to_string();
            webhost::insert_html(&html::escape(&now));
        }),
        signature_menu(state),
    ]
}

fn table_html(cells: usize) -> String {
    let row = format!("<tr>{}</tr>", "<td style=\"border:1px solid #999;padding:4px;min-width:60px\"><br></td>".repeat(cells));
    format!("<table style=\"border-collapse:collapse\">{}</table><div><br></div>", row.repeat(cells))
}

/// Opcion con casilla, marcada o sin marcar.
fn option_tool(label: &str, checked: bool) -> fluent::Tool {
    fluent::tool(if checked { icons::CHECKBOX_ON } else { icons::CHECKBOX_OFF }, label).checked(checked)
}

fn options_tab(state: &AppState) -> Vec<Element> {
    let compose = &state.compose;
    let mut items = vec![
        fluent::tool(icons::BCC, "Mostrar CCO")
            .checked(compose.show_bcc)
            .on_click(|| store::update_compose(|compose| compose.show_bcc = !compose.show_bcc))
            .into(),
        group_separator(),
        option_tool("Confirmación de entrega", compose.draft.delivery_receipt)
            .tooltip("Solicitar un aviso cuando el mensaje llegue al buzón del destinatario")
            .on_click(|| store::update_draft(|draft| draft.delivery_receipt = !draft.delivery_receipt))
            .into(),
        option_tool("Confirmación de lectura", compose.draft.read_receipt)
            .tooltip("Solicitar un aviso cuando el destinatario abra el mensaje")
            .on_click(|| store::update_draft(|draft| draft.read_receipt = !draft.read_receipt))
            .into(),
        group_separator(),
        {
            let spellcheck = state.settings.spellcheck;
            fluent::tool(icons::SPELL, "Corrector ortográfico")
                .checked(spellcheck)
                .on_click(move || {
                    webhost::set_spellcheck(!spellcheck);
                    store::set_spellcheck(!spellcheck);
                })
                .into()
        },
        group_separator(),
    ];
    items.extend(priority_tools(state));
    items
}

fn text_format_tab() -> Vec<Element> {
    let block = |tag: &'static str| move || webhost::exec("formatBlock", Some(tag));
    vec![
        tool(icons::BULLETS, "Viñetas", || webhost::exec("insertUnorderedList", None)),
        tool(icons::NUMBERING, "Numeración", || webhost::exec("insertOrderedList", None)),
        tool(icons::OUTDENT, "Reducir sangría", || webhost::exec("outdent", None)),
        tool(icons::INDENT, "Aumentar sangría", || webhost::exec("indent", None)),
        group_separator(),
        tool(icons::ALIGN_LEFT, "Alinear a la izquierda", || webhost::exec("justifyLeft", None)),
        tool(icons::ALIGN_CENTER, "Centrar", || webhost::exec("justifyCenter", None)),
        tool(icons::ALIGN_RIGHT, "Alinear a la derecha", || webhost::exec("justifyRight", None)),
        group_separator(),
        fluent::tool(icons::STYLE, "Estilo").menu(
            vec![
                app_bar_button_icon("Normal", Symbol::Font),
                app_bar_button_icon("Título 1", Symbol::FontIncrease),
                app_bar_button_icon("Título 2", Symbol::FontSize),
                app_bar_button_icon("Cita", Symbol::Comment),
            ],
            move |name: String| match name.as_str() {
                "Título 1" => block("H1")(),
                "Título 2" => block("H2")(),
                "Cita" => block("BLOCKQUOTE")(),
                _ => block("DIV")(),
            },
        )
        .into(),
        labeled_tool("Borrar formato", icons::CLEAR_FORMAT, || webhost::exec("removeFormat", None)),
        group_separator(),
        tool(icons::UNDO, "Deshacer (Ctrl+Z)", || webhost::exec("undo", None)),
        tool(icons::REDO, "Rehacer (Ctrl+Y)", || webhost::exec("redo", None)),
    ]
}

/// Fila para escribir la direccion de un vinculo. WinUI no tiene cuadros de dialogo con campos.
fn link_row(state: &AppState) -> Element {
    let Some(url) = &state.compose.link_prompt else {
        return Element::Empty;
    };
    let target = url.clone();
    grid((
        text_box(url.clone())
            .header("Dirección del vínculo")
            .on_text_changed(|value: String| store::update_compose(|compose| compose.link_prompt = Some(value))),
        button("Insertar")
            .accent()
            .vertical_alignment(VerticalAlignment::Bottom)
            .on_click(move || {
                let url = target.trim();
                if html::is_safe_link(url) {
                    webhost::insert_link(url);
                }
                store::update_compose(|compose| compose.link_prompt = None);
            })
            .grid_column(1),
        button("Cancelar")
            .vertical_alignment(VerticalAlignment::Bottom)
            .on_click(|| store::update_compose(|compose| compose.link_prompt = None))
            .grid_column(2),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
    .column_spacing(6.0)
    .padding(Thickness::xy(8.0, 4.0))
    .into()
}

/// WinUI no incluye ribbon: se compone con pestanas y controles nativos. Las herramientas se
/// desplazan en horizontal si la ventana es estrecha.
fn ribbon(state: &AppState) -> Element {
    let current = state.compose.ribbon_tab;
    // Sin motor HTML no hay formato que aplicar: quedan las acciones sobre el mensaje.
    if !state.settings.html_view {
        return hstack((
            send_button(state),
            send_later_tool(state),
            remind_tool(state),
            templates_tool(state),
            labeled_tool("Adjuntar", icons::ATTACH, store::pick_attachments),
            labeled_tool("Descartar", icons::DELETE, store::request_discard),
            pop_out_tool(state),
        ))
            .spacing(2.0)
            .padding(Thickness::xy(8.0, 6.0))
            .into();
    }
    let tools = match current {
        RibbonTab::Message => message_tab(state),
        RibbonTab::Insert => insert_tab(state),
        RibbonTab::Options => options_tab(state),
        RibbonTab::TextFormat => text_format_tab(),
    };
    // Con clave, un boton de otra pestana no reutiliza el control de este, con su icono y su menu.
    let mut tools: Vec<Element> = tools
        .into_iter()
        .enumerate()
        .map(|(index, tool)| tool.with_key(format!("{current:?}-{index}")))
        .collect();
    // Enviar, siempre a mano al principio de la cinta, como en Outlook.
    tools.insert(0, group_separator().with_key("send-separator"));
    tools.insert(0, templates_tool(state).with_key(format!("templates-{}", state.settings.templates.len())));
    tools.insert(0, remind_tool(state).with_key("remind"));
    tools.insert(0, send_later_tool(state).with_key("send-later"));
    // El acento no se repinta al cambiar el boton: Enviar y Deshacer son controles distintos.
    tools.insert(0, send_button(state).with_key(if state.compose.undo_deadline.is_some() { "send-undo" } else { "send" }));
    vstack((
        grid((
            hstack((
                ribbon_tab("Mensaje", RibbonTab::Message, current),
                ribbon_tab("Insertar", RibbonTab::Insert, current),
                ribbon_tab("Opciones", RibbonTab::Options, current),
                ribbon_tab("Formato de texto", RibbonTab::TextFormat, current),
            ))
            .spacing(2.0),
            pop_out_tool(state).grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .padding(Thickness::xy(8.0, 2.0)),
        ribbon_band(tools).margin(Thickness::xy(8.0, 0.0)),
        link_row(state),
    ))
    .into()
}

/// Campo de destinatarios que sugiere contactos y direcciones de los correos ya descargados.
fn recipient_box(state: &AppState, field: &'static str, value: &str, placeholder: &str) -> Element {
    auto_suggest_box(value.to_string())
        .placeholder_text(placeholder)
        .items(address_suggestions(state, value))
        .on_text_changed(move |value: String| store::type_recipients(field, value))
        .on_suggestion_chosen(move |item: String| store::choose_recipient(field, item))
        .into()
}

/// Hasta 8 direcciones que encajan con lo que se esta escribiendo tras el ultimo ";".
fn address_suggestions(state: &AppState, value: &str) -> Vec<String> {
    const LIMIT: usize = 8;
    let typed = value.rsplit([';', ',']).next().unwrap_or("").trim().to_lowercase();
    if typed.is_empty() {
        return Vec::new();
    }
    let present: std::collections::HashSet<String> = crate::model::parse_recipients(value)
        .iter()
        .map(|item| crate::model::recipient_address(item).to_lowercase())
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut found = Vec::new();
    // Devuelve true cuando ya hay bastantes.
    let mut offer = |name: &str, address: &str| -> bool {
        let address = address.trim();
        let key = address.to_lowercase();
        if !address.contains('@') || present.contains(&key) || seen.contains(&key) {
            return found.len() >= LIMIT;
        }
        if !(key.contains(&typed) || name.to_lowercase().contains(&typed)) {
            return found.len() >= LIMIT;
        }
        seen.insert(key);
        let name = name.trim().trim_matches('"');
        found.push(if name.is_empty() || name.eq_ignore_ascii_case(address) {
            address.to_string()
        } else if name.contains([',', ';', '<', '>']) {
            format!("\"{name}\" <{address}>")
        } else {
            format!("{name} <{address}>")
        });
        found.len() >= LIMIT
    };
    for contact in state.pim.values().flat_map(|pim| pim.contacts.iter()) {
        for email in &contact.emails {
            if offer(&contact.name, email) {
                return found;
            }
        }
    }
    for mail in state.mail.values() {
        for message in &mail.messages {
            for recipient in std::iter::once(message.sender.as_str())
                .chain(std::iter::once(message.to.as_str()))
                .chain(std::iter::once(message.cc.as_str()))
                .flat_map(|field| crate::model::parse_recipients(field))
                .collect::<Vec<_>>()
            {
                if offer(crate::model::recipient_name(&recipient), crate::model::recipient_address(&recipient)) {
                    return found;
                }
            }
        }
    }
    found
}

fn send_button(state: &AppState) -> Element {
    if state.compose.undo_deadline.is_some() {
        return button("Deshacer")
            .icon(Symbol::Undo)
            .tooltip("No enviar todavía: vuelve al borrador")
            .vertical_alignment(VerticalAlignment::Stretch)
            .padding(Thickness::xy(16.0, 0.0))
            .margin(Thickness { left: -2.0, top: -2.0, right: 4.0, bottom: -2.0 })
            .on_click(store::undo_send)
            .into();
    }
    button("Enviar")
        .icon(Symbol::Send)
        .accent()
        .enabled(!state.compose.sending)
        .tooltip("Enviar (Ctrl+Intro)")
        // Ocupa todo el alto de la cinta, de borde a borde de su relleno.
        .vertical_alignment(VerticalAlignment::Stretch)
        .padding(Thickness::xy(16.0, 0.0))
        .margin(Thickness { left: -2.0, top: -2.0, right: 4.0, bottom: -2.0 })
        .on_click(webhost::send)
        .into()
}

/// Enviar mas tarde: el correo sale solo a la hora elegida (con la app abierta).
fn send_later_tool(state: &AppState) -> Element {
    let options = store::later::send_options(store::later::local_now());
    fluent::tool(icons::SEND_LATER, "Más tarde")
        .tooltip("Programar el envío. Sale a esa hora si Pulse Mail está abierto; si no, al abrirlo.")
        .enabled(!state.compose.sending && state.compose.undo_deadline.is_none())
        .text_menu(options.into_iter().map(|(label, _)| menu_item(label)).collect(), webhost::schedule_send)
        .build()
}

/// Plantillas: guardar lo escrito o insertar una guardada (tambien con /nombre y Tab).
fn templates_tool(state: &AppState) -> Element {
    let mut items = vec![menu_item(store::templates::SAVE_LABEL)];
    if !state.settings.templates.is_empty() {
        items.push(menu_separator());
        items.extend(state.settings.templates.iter().map(|template| menu_item(template.name.clone())));
    }
    fluent::tool(icons::TEMPLATE, "Plantillas")
        .tooltip("Insertar una plantilla o guardar este correo como plantilla. Escribe /nombre y Tab en el texto para insertarla.")
        .enabled(!state.compose.sending)
        .text_menu(items, |label: String| {
            if label == store::templates::SAVE_LABEL {
                webhost::save_template();
            } else {
                store::templates::insert(&label);
            }
        })
        .build()
}

/// Avisar si nadie responde en unos dias.
fn remind_tool(state: &AppState) -> Element {
    let days = state.compose.draft.remind_days;
    let label = if days == 0 { "Recordar".to_string() } else { format!("Recordar: {days} d") };
    fluent::tool(icons::WAITING, label)
        .tooltip("Avisarme si nadie responde a este correo")
        .checked(days > 0)
        .text_menu(
            store::later::REMIND_DAYS
                .iter()
                .map(|(value, name)| menu_item(if *value == days { format!("✓ {name}") } else { (*name).to_string() }))
                .collect(),
            |label: String| {
                let label = label.trim_start_matches("✓ ");
                if let Some((value, _)) = store::later::REMIND_DAYS.iter().find(|(_, name)| *name == label) {
                    store::later::set_remind_days(*value);
                }
            },
        )
        .build()
}

/// Saca la redaccion a su propia ventana, como en Outlook. Dentro de esa ventana no aparece.
fn pop_out_tool(state: &AppState) -> Element {
    if state.compose.popped {
        return Element::Empty;
    }
    fluent::icon_tool(icons::POP_OUT, "Abrir en ventana nueva").on_click(popout::open_compose_window).into()
}

fn compose_validation(draft: &Draft) -> Element {
    // Solo avisa de lo que ya esta mal escrito. Lo que aun falta se dice al pulsar Enviar.
    if draft.to.trim().is_empty() || draft.recipient_valid() {
        return Element::Empty;
    }
    InfoBar::new("Revisa los destinatarios")
        .message("Alguna dirección no es válida.")
        .warning()
        .is_closable(false)
        .into()
}

// ---------- Calendario ----------

// ---------- Cuentas ----------

/// Seccion Cuentas de Configuración.
fn accounts_settings(state: &AppState) -> Element {
    let form = &state.form;
    let body: Element = if state.web_login.is_some() {
        web_login_panel(state)
    } else if form.picking {
        add_account_panel(state)
    } else {
        vstack((
            saved_accounts_panel(state),
            account_form_panel(state),
            services_panel(state),
            hstack((
                // Un buzon compartido nuevo se anade al iniciar sesion, cuando se sabe que se puede abrir.
                button(if form.is_new { "Añadir cuenta" } else { "Guardar cambios" })
                    .icon(Symbol::Save)
                    .accent()
                    .enabled(!(form.is_new && form.account.shared_mailbox))
                    .on_click(store::save_form),
                button("Eliminar cuenta")
                    .icon(Symbol::Delete)
                    .enabled(!form.is_new)
                    .on_click(store::request_delete_account),
            ))
            .spacing(8.0),
        ))
        .spacing(14.0)
        .into()
    };
    vstack((body, notice_bar(&form.status))).spacing(14.0).into()
}

fn delete_account_dialog(state: &AppState) -> ContentDialog {
    let local_tasks = if state.form.confirm_delete { connectors::local_tasks::count(&state.form.account.id) } else { 0 };
    let warning = match local_tasks {
        0 => "Se borrarán de este equipo sus credenciales y su caché. El correo del servidor no se toca.".to_string(),
        count => format!(
            "Se borrarán de este equipo sus credenciales, su caché y {}, que no están en ningún otro sitio. El correo del servidor no se toca.",
            if count == 1 { "una tarea".to_string() } else { format!("{count} tareas") }
        ),
    };
    ContentDialog::new("¿Eliminar esta cuenta?")
        .content(warning)
        .primary_button_text("Eliminar")
        .close_button_text("Cancelar")
        .is_open(state.form.confirm_delete)
        .on_closed(|result: ContentDialogResult| {
            store::close_delete_account_dialog(matches!(result, ContentDialogResult::Primary))
        })
}

/// Icono de la fuente del sistema, a cualquier tamano y dentro de cualquier fila.
fn glyph(code: &str, size: f64) -> TextBlock {
    text_block(code)
        .font_family("Segoe Fluent Icons")
        .font_size(size)
        .vertical_alignment(VerticalAlignment::Center)
}

fn folder_glyph(role: model::FolderRole) -> &'static str {
    match role {
        model::FolderRole::Inbox => "\u{E715}",
        model::FolderRole::Sent => "\u{E724}",
        model::FolderRole::Drafts => "\u{E70F}",
        model::FolderRole::Archive => "\u{E7B8}",
        model::FolderRole::Trash => "\u{E74D}",
        model::FolderRole::Junk => "\u{E733}",
        model::FolderRole::Other => "\u{E8B7}",
    }
}

/// Distintivo de proveedor: identifica el tipo de cuenta sin reproducir logotipos de terceros.
fn provider_badge(mark: &str, color: Color, size: f64) -> Element {
    border(
        text_block(mark)
            .font_size(size * 0.5)
            .semibold()
            .foreground(Color::rgb(0xFF, 0xFF, 0xFF))
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center),
    )
    .width(size)
    .height(size)
    .corner_radius(size / 2.0)
    .background(color)
    .into()
}

fn account_badge(account: &MailAccount, size: f64) -> Element {
    let initials = initials_from_text(&account.label());
    let badge = provider_badge(&initials, account_color(account), size);
    // La foto se carga al montar el elemento. Si Reactor reutilizara el de otra cuenta (al
    // reordenar o redibujar una lista), se quedaria la foto anterior: por eso la clave lleva la
    // cuenta y su logo, y va dentro de un panel, porque como contenido unico de un borde
    // (asi se usa en el resumen y en el menu de cuentas) Reactor ignora la clave.
    let key = format!("cuenta:{}:{}", account.id, account.logo);
    let inner: Element = match store::account_logo_path(account) {
        Some(path) => grid((
            badge,
            border(native::local_account_image(path).stretch(Stretch::UniformToFill).width(size).height(size))
                .corner_radius(size / 2.0)
                .width(size)
                .height(size),
        ))
        .width(size)
        .height(size)
        .with_key(key)
        .into(),
        None => grid((badge,)).width(size).height(size).with_key(key).into(),
    };
    grid((inner,)).width(size).height(size).into()
}

/// Color elegido para la cuenta o, si no hay, el de su proveedor.
fn account_color(account: &MailAccount) -> Color {
    if let Some((r, g, b)) = services::parse_hex_color(&account.color) {
        return Color::rgb(r, g, b);
    }
    match account.provider {
        AccountProvider::Gmail => GOOGLE_RED,
        AccountProvider::Microsoft365 => MICROSOFT_BLUE,
        AccountProvider::ImapSmtp => NEUTRAL_GREY,
    }
}

const GOOGLE_RED: Color = Color::rgb(0xC5, 0x39, 0x29);
const MICROSOFT_BLUE: Color = Color::rgb(0x0F, 0x6C, 0xBD);
const OFFICE_ORANGE: Color = Color::rgb(0xC2, 0x3E, 0x0B);
const NEUTRAL_GREY: Color = Color::rgb(0x5C, 0x5C, 0x5C);
const ICLOUD_BLUE: Color = Color::rgb(0x1E, 0x88, 0xE5);

fn provider_card(mark: &str, color: Color, name: &str, description: &str, kind: store::AddAccountKind) -> Element {
    border(
        grid((
            provider_badge(mark, color, 40.0),
            vstack((
                text_block(name).semibold(),
                text_block(description)
                    .font_size(12.0)
                    .foreground(ThemeRef::SecondaryText)
                    .wrap(),
            ))
            .spacing(2.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1),
            glyph("\u{E76C}", 12.0).foreground(ThemeRef::SecondaryText).grid_column(2),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(14.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .tooltip(format!("Añadir una cuenta de {name}"))
    .on_tapped(move || store::add_account(kind))
    .into()
}

fn add_account_panel(state: &AppState) -> Element {
    use store::AddAccountKind as Kind;
    let cancel: Element = if state.settings.accounts.is_empty() {
        Element::Empty
    } else {
        button("Volver").icon(Symbol::Back).on_click(store::cancel_add_account).into()
    };
    vstack((
        subtitle("Añadir una cuenta de correo"),
        text_block("Elige tu proveedor. Las cuentas de Microsoft se identifican en su página oficial; Gmail e iCloud entran con una contraseña de aplicación que creas en tu cuenta y que puedes revocar cuando quieras.")
            .foreground(ThemeRef::SecondaryText)
            .wrap(),
        provider_card("O", MICROSOFT_BLUE, "Outlook / Hotmail", "Cuenta personal de Microsoft", Kind::Outlook),
        provider_card("M", OFFICE_ORANGE, "Microsoft 365", "Cuenta profesional o educativa", Kind::Microsoft365),
        provider_card(
            "C",
            OFFICE_ORANGE,
            "Buzón compartido de Microsoft 365",
            "Cuenta común de tu empresa, como info@ o ventas@, con tu propio usuario",
            Kind::SharedMailbox,
        ),
        provider_card(
            "G",
            GOOGLE_RED,
            "Gmail",
            if store::google_sign_in_enabled() {
                "Cuenta de Google o Google Workspace"
            } else {
                "Cuenta de Google o Google Workspace, con contraseña de aplicación"
            },
            Kind::Gmail,
        ),
        provider_card("i", ICLOUD_BLUE, "iCloud", "Correo de iCloud, me.com o mac.com, con contraseña específica de app", Kind::Icloud),
        provider_card("@", NEUTRAL_GREY, "Otra cuenta", "Yahoo, Fastmail, GMX, Zoho o tu propio servidor, por IMAP y SMTP", Kind::Other),
        cancel,
    ))
    .spacing(10.0)
    .into()
}

fn saved_accounts_panel(state: &AppState) -> Element {
    let total = state.settings.accounts.len();
    let rows: Vec<Element> = state
        .settings
        .accounts
        .iter()
        .enumerate()
        .map(|(index, account)| {
            let is_selected = account.id == state.form.account.id;
            let saved = account.clone();
            let (up_id, down_id, rename_id) = (account.id.clone(), account.id.clone(), account.id.clone());
            border(
                grid((
                    hstack((
                        account_badge(account, 32.0),
                        vstack((
                            text_block(account.label()).font_size(13.0).semibold(),
                            text_block(format!(
                                "{} - {}",
                                if account.shared_mailbox { "Buzón compartido" } else { provider_label(account.provider) },
                                display_or_dash(&account.email)
                            ))
                            .font_size(12.0)
                            .foreground(ThemeRef::SecondaryText),
                        ))
                        .spacing(2.0),
                    ))
                    .spacing(10.0),
                    hstack((
                        fluent::icon_tool("\u{E74A}", "Subir")
                            .enabled(index > 0)
                            .on_click(move || store::move_account(&up_id, -1))
                            .build(),
                        fluent::icon_tool("\u{E74B}", "Bajar")
                            .enabled(index + 1 < total)
                            .on_click(move || store::move_account(&down_id, 1))
                            .build(),
                        fluent::icon_tool(icons::RENAME, "Cambiar nombre")
                            .on_click(move || store::begin_rename(&rename_id))
                            .build(),
                        fluent::tool(icons::EDIT, "Editar").on_click(move || store::form_edit(saved.clone())).build(),
                    ))
                    .grid_column(1),
                ))
                .columns([GridLength::Star(1.0), GridLength::Auto]),
            )
            .padding(Thickness::uniform(10.0))
            .corner_radius(8.0)
            .background(if is_selected {
                ThemeRef::ControlFillSecondary
            } else {
                ThemeRef::CardBackground
            })
            .border_brush(ThemeRef::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .into()
        })
        .collect();

    border(
        vstack((
            subtitle("Cuentas guardadas"),
            button("Añadir cuenta")
                .icon(Symbol::Add)
                .on_click(store::begin_add_account),
            vstack(rows).spacing(8.0),
            if state.rename.is_some() { rename_editor(state) } else { Element::Empty },
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::LayerFill)
    .into()
}

fn account_form_panel(state: &AppState) -> Element {
    let form = &state.form;
    let account = &form.account;
    let guide = presets::app_password_guide(account);
    let preset_note: Element = presets::detect(&account.email)
        .filter(|preset| !preset.note.is_empty() && guide.is_none())
        .map(|preset| -> Element {
            InfoBar::new(preset.label)
                .message(preset.note)
                .informational()
                .is_closable(false)
                .into()
        })
        .unwrap_or(Element::Empty);
    let provider_fields: Element = if account.provider == AccountProvider::ImapSmtp {
        imap_fields(form)
    } else {
        web_login_fields(state)
    };

    card(
        vstack((
            subtitle(match (account.shared_mailbox, form.is_new) {
                (true, true) => "Nuevo buzón compartido",
                (false, true) => "Nueva cuenta",
                _ => "Editar cuenta",
            }),
            text_box(account.email.clone())
                .header(if account.shared_mailbox { "Dirección del buzón compartido" } else { "Correo electrónico" })
                .placeholder_text(if account.shared_mailbox { "info@empresa.com" } else { "nombre@dominio.com" })
                .on_text_changed(store::form_set_email),
            preset_note,
            guide.map_or(Element::Empty, app_password_guide_panel),
            text_box(account.display_name.clone())
                .header("Nombre visible")
                .placeholder_text("Ej. José María")
                .on_text_changed(|value: String| store::update_form(|form| form.account.display_name = value)),
            check_box(account.remember_credentials)
                .content("Recordar las credenciales, cifradas con mi usuario de Windows")
                .on_checked(|value: bool| store::update_form(|form| form.account.remember_credentials = value)),
            provider_fields,
        ))
        .spacing(10.0),
    )
    .into()
}

/// Opciones de donde guardar las tareas o de donde traer el calendario, con la que esta en uso.
fn service_options(account: &MailAccount, tasks: bool) -> (Vec<(ServiceSource, &'static str)>, usize) {
    let mut options = Vec::new();
    let known = presets::caldav_server(account);
    match (account.provider, tasks) {
        (AccountProvider::Microsoft365, true) => options.push((ServiceSource::Provider, "Microsoft To Do")),
        (AccountProvider::Microsoft365, false) => options.push((ServiceSource::Provider, "Calendario de Outlook")),
        (AccountProvider::Gmail, true) => options.push((ServiceSource::Provider, "Google Tasks")),
        (AccountProvider::Gmail, false) => options.push((ServiceSource::Provider, "Google Calendar")),
        (AccountProvider::ImapSmtp, true) if known.as_ref().is_some_and(|server| server.tasks) => {
            options.push((ServiceSource::Provider, "Las de tu proveedor de correo"));
        }
        (AccountProvider::ImapSmtp, false) if known.is_some() => {
            options.push((ServiceSource::Provider, "El de tu proveedor de correo"));
        }
        _ => {}
    }
    options.push((ServiceSource::CalDav, "Un servidor CalDAV"));
    if tasks {
        options.push((ServiceSource::ThisPc, "En este equipo"));
    }
    options.push((ServiceSource::None, if tasks { "Sin tareas" } else { "Sin calendario" }));
    let source = if tasks { account.tasks_source } else { account.calendar_source };
    let index = options.iter().position(|(option, _)| *option == source).unwrap_or(options.len() - 1);
    (options, index)
}

fn service_picker(account: &MailAccount, tasks: bool) -> Element {
    let (options, index) = service_options(account, tasks);
    let sources: Vec<ServiceSource> = options.iter().map(|(source, _)| *source).collect();
    ComboBox::new(options.iter().map(|(_, label)| *label))
        .header(if tasks { "Tareas" } else { "Calendario" })
        .selected_index(index as i32)
        .horizontal_alignment(HorizontalAlignment::Stretch)
        // Tambien salta al fijar la seleccion desde el codigo: solo cuenta un cambio real.
        .on_selection_changed(move |selected: i32| {
            if let Some(source) = usize::try_from(selected).ok().filter(|selected| *selected != index).and_then(|selected| sources.get(selected)).copied() {
                store::update_form(|form| {
                    if tasks {
                        form.account.tasks_source = source;
                    } else {
                        form.account.calendar_source = source;
                    }
                });
            }
        })
        .with_key(format!("servicio:{}:{tasks}:{}:{index}", account.id, options.len()))
        .into()
}

/// Quien guarda el calendario y las tareas de la cuenta: no tiene por que ser quien da el correo.
fn services_panel(state: &AppState) -> Element {
    let form = &state.form;
    let account = &form.account;
    if account.shared_mailbox {
        return Element::Empty;
    }
    let note = |text: String| -> Element {
        text_block(text).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap().into()
    };
    let is_password_account = account.provider == AccountProvider::ImapSmtp;
    let server: Element = if account.uses_caldav() {
        let known = presets::caldav_server(account).map(|server| server.url);
        let domain = account.email.trim().rsplit_once('@').map(|(_, domain)| domain).filter(|domain| !domain.is_empty());
        let (server_hint, server_help) = match (&known, domain) {
            (Some(url), _) => (url.clone(), "Si lo dejas vacío, se usa el de tu proveedor de correo.".to_string()),
            (None, Some(domain)) if is_password_account => {
                ("https://nube.ejemplo.com".to_string(), format!("Si lo dejas vacío, se busca en {domain}."))
            }
            _ => ("https://nube.ejemplo.com".to_string(), "Microsoft y Google no ofrecen CalDAV con contraseña: escribe el servidor donde quieres guardarlo.".to_string()),
        };
        let login = MailAccount { caldav_username: String::new(), ..account.clone() }.caldav_login().to_string();
        vstack((
            text_box(account.caldav_url.clone())
                .header("Servidor CalDAV")
                .placeholder_text(server_hint)
                .on_text_changed(|value: String| store::update_form(|form| form.account.caldav_url = value)),
            note(format!(
                "{server_help} iCloud: https://caldav.icloud.com · Fastmail: https://caldav.fastmail.com · Nextcloud: la dirección de tu nube."
            )),
            text_box(account.caldav_username.clone())
                .header("Usuario de CalDAV")
                .placeholder_text(if login.is_empty() { "Si se deja vacío, se usa el correo electrónico".to_string() } else { format!("Si se deja vacío, se usa {login}") })
                .on_text_changed(|value: String| store::update_form(|form| form.account.caldav_username = value)),
            PasswordBox::new()
                .value(form.caldav_password.clone())
                .header("Contraseña de CalDAV")
                .placeholder_text(if is_password_account {
                    "Déjala vacía para usar la guardada o la del correo"
                } else {
                    "Déjala vacía para conservar la guardada"
                })
                .on_password_changed(|value: String| store::update_form(|form| form.caldav_password = value)),
            note("Casi todos los proveedores piden aquí una contraseña de aplicación. Se guarda cifrada en tu equipo y solo se envía por HTTPS a ese servidor.".to_string()),
            button("Probar CalDAV").icon(Symbol::Sync).enabled(!form.testing).on_click(store::test_caldav_form),
        ))
        .spacing(8.0)
        .into()
    } else {
        Element::Empty
    };
    let local: Element = if account.tasks_source == ServiceSource::ThisPc {
        note("Las tareas «En este equipo» no se copian a ningún servidor: no las verás en el móvil ni en otro ordenador.".to_string())
    } else {
        Element::Empty
    };
    card(
        vstack((
            subtitle("Calendario y tareas"),
            note("Pueden venir de un sitio distinto al del correo. Los cambios se aplican al guardar la cuenta.".to_string()),
            grid((service_picker(account, false), service_picker(account, true).grid_column(1)))
                .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
                .column_spacing(12.0),
            local,
            server,
        ))
        .spacing(10.0),
    )
    .into()
}

fn app_password_guide_panel(guide: &'static presets::AppPasswordGuide) -> Element {
    let steps: Vec<Element> = guide
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| -> Element {
            grid((
                text_block(format!("{}.", index + 1)).semibold(),
                text_block(*step).wrap().grid_column(1),
            ))
            .columns([GridLength::Pixel(20.0), GridLength::Star(1.0)])
            .into()
        })
        .collect();
    border(
        vstack((
            text_block(format!("Cómo conectar {}", guide.provider)).semibold(),
            vstack(steps).spacing(6.0),
            button(guide.button)
                .icon(Symbol::World)
                .on_click(move || store::open_app_password_page(guide.url)),
            text_block("Pulse Mail solo usa esa contraseña para conectarse por IMAP y SMTP, y la guarda cifrada en tu equipo. Puedes revocarla desde tu cuenta en cualquier momento.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(14.0))
    .corner_radius(8.0)
    .background(ThemeRef::LayerFill)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn imap_fields(form: &store::AccountForm) -> Element {
    let account = &form.account;
    vstack((
        text_box(account.username.clone())
            .header("Usuario")
            .placeholder_text("Si se deja vacío, se usa el correo electrónico")
            .on_text_changed(|value: String| store::update_form(|form| form.account.username = value)),
        PasswordBox::new()
            .value(form.password.clone())
            .header("Contraseña o contraseña de aplicación")
            .placeholder_text("Déjala vacía para conservar la guardada")
            .on_password_changed(|value: String| store::update_form(|form| form.password = value)),
        grid((
            text_box(account.imap_host.clone())
                .header("Servidor IMAP")
                .placeholder_text("imap.ejemplo.com")
                .on_text_changed(|value: String| store::update_form(|form| form.account.imap_host = value)),
            text_box(form.imap_port.clone())
                .header("Puerto")
                .placeholder_text("993")
                .on_text_changed(|value: String| store::update_form(|form| form.imap_port = value))
                .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Pixel(110.0)])
        .column_spacing(8.0),
        grid((
            text_box(account.smtp_host.clone())
                .header("Servidor SMTP")
                .placeholder_text("smtp.ejemplo.com")
                .on_text_changed(|value: String| store::update_form(|form| form.account.smtp_host = value)),
            text_box(form.smtp_port.clone())
                .header("Puerto")
                .placeholder_text("587")
                .on_text_changed(|value: String| store::update_form(|form| form.smtp_port = value))
                .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Pixel(110.0)])
        .column_spacing(8.0),
        text_block("Conexión siempre cifrada: IMAP 993 (TLS) o 143 (STARTTLS); SMTP 465 (TLS) o 587 (STARTTLS).")
            .font_size(12.0)
            .foreground(ThemeRef::SecondaryText)
            .wrap(),
        hstack((
            button("Probar IMAP")
                .icon(Symbol::Sync)
                .enabled(!form.testing)
                .on_click(|| store::test_form(false)),
            button("Probar SMTP")
                .icon(Symbol::Send)
                .enabled(!form.testing)
                .on_click(|| store::test_form(true)),
        ))
        .spacing(8.0),
    ))
    .spacing(8.0)
    .into()
}

fn web_login_fields(state: &AppState) -> Element {
    let account = &state.form.account;
    let is_microsoft = account.provider == AccountProvider::Microsoft365;
    // El Client ID es de la aplicacion. Solo se pregunta si esta version no trae ninguno, o si la
    // cuenta se creo con uno propio.
    let needs_client_id = is_microsoft
        && (!account.microsoft_client_id.trim().is_empty()
            || !connectors::oauth::has_builtin_client(AccountProvider::Microsoft365));
    let client_fields: Element = if needs_client_id {
        vstack((
            text_box(account.microsoft_client_id.clone())
                .header("Client ID del registro en Microsoft Entra")
                .placeholder_text("00000000-0000-0000-0000-000000000000")
                .on_text_changed(|value: String| store::update_form(|form| form.account.microsoft_client_id = value)),
            text_box(account.microsoft_tenant.clone())
                .header("Inquilino (tenant)")
                .placeholder_text("common, consumers u organizations")
                .on_text_changed(|value: String| store::update_form(|form| form.account.microsoft_tenant = value)),
            text_block("El registro debe incluir http://localhost como URI de redirección de escritorio.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
        ))
        .spacing(8.0)
        .into()
    } else {
        Element::Empty
    };
    let provider = if is_microsoft { "Microsoft" } else { "Google" };
    let shared_help: Element = if account.shared_mailbox {
        let candidate = store::shared_login_candidate(&state.settings.accounts, account);
        let who = match candidate.as_str() {
            "" => "tu usuario de la empresa".to_string(),
            user => user.to_string(),
        };
        InfoBar::new("Entra con tu propia cuenta")
            .message(format!(
                "El buzón compartido no tiene contraseña. Identifícate con {who} (no con la dirección compartida). Necesitas «Acceso total» para leerlo y «Enviar como» para escribir en su nombre; los da el administrador de Microsoft 365."
            ))
            .informational()
            .is_closable(false)
            .into()
    } else {
        Element::Empty
    };
    vstack((
        client_fields,
        shared_help,
        button(format!("Iniciar sesión con {provider}"))
            .icon(Symbol::World)
            .accent()
            .enabled(state.web_login.is_none())
            .on_click(store::start_sign_in),
    ))
    .spacing(8.0)
    .into()
}

fn web_login_panel(state: &AppState) -> Element {
    let Some(login) = &state.web_login else {
        return Element::Empty;
    };
    card(
        vstack((
            subtitle(format!("Continúa en tu navegador con {}", login.provider)),
            text_block("Identifícate en la página que se ha abierto. Esta pantalla seguirá sola cuando termines.").wrap(),
            hstack((
                ProgressRing::indeterminate().width(24.0).height(24.0),
                button("Abrir de nuevo")
                    .icon(Symbol::World)
                    .enabled(!login.url.is_empty())
                    .on_click(store::reopen_web_login),
                button("Cancelar")
                    .icon(Symbol::Cancel)
                    .on_click(store::cancel_web_login),
            ))
            .spacing(8.0),
        ))
        .spacing(10.0),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_attachment_names_keep_their_extension() {
        assert_eq!(short_file_name("factura.pdf"), "factura.pdf");
        let long = "SO-11659_PO-CST-1126-O-001_spareparts_995050152_995050141.pdf";
        let short = short_file_name(long);
        assert_eq!(short.chars().count(), 30);
        assert!(short.ends_with("050141.pdf") && short.contains('…'));
    }
    use crate::model::{FolderRole, MessageBody};

    fn state_with_mail() -> AppState {
        let account = MailAccount {
            id: "a".to_string(),
            email: "yo@example.com".to_string(),
            ..MailAccount::default()
        };
        let message = MailMessage {
            id: "1".to_string(),
            remote_id: "1".to_string(),
            folder_id: "INBOX".to_string(),
            sender: "Ana <ana@example.com>".to_string(),
            subject: "Hola".to_string(),
            unread: true,
            ..MailMessage::default()
        };
        let mut state = AppState {
            selected_account_id: "a".to_string(),
            selected_folder_id: "INBOX".to_string(),
            selected_message_id: Some("1".to_string()),
            visible_count: services::PAGE_SIZE,
            ..AppState::default()
        };
        state.settings.accounts.push(account);
        state.mail.insert(
            "a".to_string(),
            store::AccountMail {
                folders: vec![MailFolder {
                    id: "INBOX".to_string(),
                    name: "Entrada".to_string(),
                    role: FolderRole::Inbox,
                    unread: 1,
                    total: 1,
                }],
                messages: vec![message],
                error: Some("sin conexión".to_string()),
                ..store::AccountMail::default()
            },
        );
        state
    }

    /// Cada pantalla se construye en cada estado relevante sin paniquear.
    #[test]
    fn every_view_builds_in_every_state() {
        let empty = AppState::default();
        let mut with_body = state_with_mail();
        with_body.bodies.clear();
        let warned = [scam::Level::Caution, scam::Level::Danger].map(|level| {
            let mut state = state_with_mail();
            let report = scam::Report { level, reasons: vec!["Motivo".into()] };
            state.scam.insert(state.selected_body_key().unwrap(), store::scam::Check::Done(std::sync::Arc::new(report)));
            state
        });
        let reading = state_with_mail();
        let mut composing = state_with_mail();
        composing.compose.open = true;
        composing.compose.draft.to = "mala dirección".to_string();
        composing.compose.draft.attachments.push("C:\\a\\b.pdf".to_string());
        composing.compose.link_prompt = Some("https://".to_string());
        let mut loaded = state_with_mail();
        loaded.bodies.insert(
            loaded.selected_body_key().expect("clave"),
            BodyState::Loaded(std::sync::Arc::new(MessageBody {
                html: Some("<p>hola</p>".to_string()),
                has_remote_images: true,
                attachments: vec![model::AttachmentInfo::default()],
                ..MessageBody::default()
            })),
        );
        let mut plain = state_with_mail();
        plain.settings.html_view = false;
        let mut signature_source = state_with_mail();
        signature_source.signature_source = true;
        signature_source.signature_html = "<b>firma</b>".into();
        let mut plain_composing = composing.clone();
        plain_composing.settings.html_view = false;
        let mut ribbon_tabs = Vec::new();
        for tab in [RibbonTab::Insert, RibbonTab::Options, RibbonTab::TextFormat] {
            let mut state = composing.clone();
            state.compose.ribbon_tab = tab;
            ribbon_tabs.push(state);
        }
        let mut view_tab = state_with_mail();
        view_tab.mail_tab = MailTab::View;
        view_tab.settings.compact_list = true;
        view_tab.settings.sort_by = "sender".to_string();
        view_tab.settings.hide_folder_pane = true;
        let mut chrome_states = Vec::from(warned);
        let mut unified = reading.clone();
        unified.unified_inbox = true;
        unified.settings.ai.enabled = true;
        unified.ai.replies.insert(unified.selected_body_key().unwrap(), store::ai::WritingState::Ready("Una respuesta sugerida.".into()));
        unified.settings.smart_inbox.views.push(intelligence::smart_inbox::views::SmartView {
            id: "custom-1".into(), name: "Alta prioridad".into(), ..Default::default()
        });
        chrome_states.push(unified);
        let mut rewriting = composing.clone();
        rewriting.settings.ai.enabled = true;
        rewriting.ai.rewrite = Some((rewriting.compose.generation, "a".into(), store::ai::WritingState::Ready("Un texto sugerido.".into())));
        chrome_states.push(rewriting);
        let mut local_file = AppState::default();
        let (header, body) = connectors::read_eml(b"From: ana@example.test\r\nSubject: Correo local\r\n\r\nHola").unwrap();
        assert_eq!(body.text.trim(), "Hola");
        local_file.external_mail = Some(std::sync::Arc::new((header, body)));
        chrome_states.push(local_file);
        for tab in [MailTab::File, MailTab::SendReceive, MailTab::Help] {
            let mut state = state_with_mail();
            state.mail_tab = tab;
            state.offline = tab == MailTab::SendReceive;
            chrome_states.push(state);
        }
        let mut searching = state_with_mail();
        searching.search_open = true;
        searching.settings.recent_searches = vec!["factura".to_string()];
        chrome_states.push(searching.clone());
        searching.query = "a".to_string();
        searching.search_tab = store::SearchTab::Files;
        chrome_states.push(searching.clone());
        searching.search_tab = store::SearchTab::All;
        searching.help_dialog = Some(store::HelpDialog::News);
        searching.server_search = Some(store::mail_search::ServerSearch {
            id: 1,
            query: searching.query.clone(),
            hits: std::sync::Arc::new(vec![storage::mail_db::SearchHit {
                account_id: "a".into(),
                message: MailMessage { id: "remote".into(), folder_id: "INBOX".into(), subject: "Acta".into(), ..MailMessage::default() },
                has_files: false,
            }]),
            errors: vec!["Una cuenta no respondió.".into()],
            has_more: true,
            ..store::mail_search::ServerSearch::default()
        });
        chrome_states.push(searching);
        let mut dialogs = state_with_mail();
        dialogs.confirm_permanent_delete.push("1".to_string());
        let mut login = state_with_mail();
        login.form.account.provider = AccountProvider::Microsoft365;
        login.web_login = Some(store::WebLogin {
            account_id: "a".to_string(),
            provider: "Google",
            url: "https://example.com".to_string(),
        });
        let mut picking = state_with_mail();
        picking.form.picking = true;
        let mut shared = state_with_mail();
        shared.form.account.provider = AccountProvider::Microsoft365;
        shared.form.account.shared_mailbox = true;
        shared.form.account.email = "info@example.com".to_string();
        shared.form.is_new = true;
        shared.page = AppPage::Settings;
        shared.settings_section = store::SettingsSection::Accounts;
        chrome_states.push(shared);
        let mut google = state_with_mail();
        google.form.account.provider = AccountProvider::Gmail;
        let mut services = state_with_mail();
        services.page = AppPage::Settings;
        services.settings_section = store::SettingsSection::Accounts;
        services.form.account.tasks_source = ServiceSource::ThisPc;
        services.form.account.calendar_source = ServiceSource::CalDav;
        chrome_states.push(services);
        let mut calendar_access = state_with_mail();
        calendar_access.page = AppPage::Calendar;
        calendar_access.cal.needs_access.push("a".to_string());
        chrome_states.push(calendar_access);
        for metric in store::digest::Metric::ALL {
            let mut summary = state_with_mail();
            summary.selected_message_id = None;
            summary.digest.open = Some(("a".to_string(), metric));
            summary.digest.shown = store::digest::LIST_PAGE;
            summary.digest.confirm = Some(Some(("a".to_string(), metric)));
            summary.digest.undo = Some(Default::default());
            chrome_states.push(summary);
        }
        let _ = MessageBody::default();

        let mut organized = state_with_mail();
        organized.selection_mode = true;
        organized.color_picker_open = true;
        organized.rename = Some(store::AccountRename { account_id: "a".to_string(), text: "Trabajo".to_string() });
        organized.settings.selection_color = "no es un color".to_string();
        let mut synced = state_with_mail();
        synced.settings.accounts[0].provider = AccountProvider::Microsoft365;
        synced.show_completed_tasks = true;
        synced.pim.insert(
            "a".to_string(),
            store::AccountPim {
                loaded: true,
                lists: vec![model::TaskList { id: "l".to_string(), name: "Tareas".to_string() }],
                tasks: vec![
                    TaskItem { id: "1".to_string(), list_id: "l".to_string(), title: "Pagar".to_string(), completed: false, due: Some(chrono::Local::now().date_naive()) },
                    TaskItem { id: "2".to_string(), list_id: "l".to_string(), title: "Hecha".to_string(), completed: true, due: None },
                ],
                contacts: std::sync::Arc::new(vec![ContactCard {
                    name: "Ana".to_string(),
                    company: "ACME".to_string(),
                    emails: vec!["ana@example.com".to_string()],
                    phones: vec!["111".to_string()],
                    ..ContactCard::default()
                }]),
                ..store::AccountPim::default()
            },
        );
        let mut no_consent = synced.clone();
        no_consent.pim.get_mut("a").expect("cuenta").needs_consent = true;
        let mut failed = synced.clone();
        failed.pim.get_mut("a").expect("cuenta").error = Some("sin conexión".to_string());

        // Calendario en sus tres vistas, con eventos solapados, de todo el dia y uno elegido.
        let today = chrono::Local::now().date_naive();
        let at = |hour: i64| planner::local_midnight(today) + hour * 3600;
        let event = |id: &str, from: i64, to: i64| CalendarEvent {
            id: id.to_string(),
            title: id.to_string(),
            start_epoch: Some(at(from)),
            end_epoch: Some(at(to)),
            calendar: "Microsoft 365".to_string(),
            ..CalendarEvent::default()
        };
        let mut planned = synced.clone();
        planned.calendar_events = vec![event("a", 9, 11), event("b", 10, 12), event("c", 0, 24), event("d", 3, 4)];
        planned.calendar_events[2].all_day = true;
        planned.local_events = (0..6).map(|index| event(&format!("l{index}"), 13, 14)).collect();
        planned.selected_event = Some("/b".to_string());
        planned.calendar_events[1].attendees = vec![model::EventAttendee { name: "Ana".into(), response: "accepted".into(), ..Default::default() }];
        planned.calendar_events[1].notes = "Notas https://zoom.us/j/1".into();
        planned.cal.quick_text = "Comida con Ana mañana a las 14 en Bilbao".into();
        planned.cal.calendars = vec![model::CalendarInfo { id: "c".into(), account_id: "a".into(), name: "Calendario".into(), can_edit: true, is_default: true, ..Default::default() }];
        planned.task_view = store::TaskView::Today;
        planned.selected_contact = Some("no existe".to_string());
        let mut views = Vec::new();
        for mode in planner::CalendarMode::ALL {
            let mut state = planned.clone();
            state.calendar_mode = mode;
            views.push(state);
        }
        // Un evento propio de una serie: con sus botones, la pregunta de borrado y el formulario.
        let mut own = planned.clone();
        own.calendar_events[1].can_edit = true;
        own.calendar_events[1].recurring = true;
        own.cal.confirm_delete = Some(own.calendar_events[1].clone());
        views.push(own.clone());
        for (series, all_day) in [(false, false), (false, true), (true, false)] {
            let mut state = own.clone();
            state.cal.editor = Some(store::event_edit::EventEditor {
                event: own.calendar_events[1].clone(),
                series,
                all_day,
                error: Some("El fin no puede ser anterior al inicio.".into()),
                ..Default::default()
            });
            views.push(state);
        }
        // Y una invitacion, en el calendario y en el correo.
        for response in ["", "accepted"] {
            let mut state = with_body.clone();
            state.calendar_events = planned.calendar_events.clone();
            state.selected_event = planned.selected_event.clone();
            state.calendar_events[1].can_respond = true;
            state.calendar_events[1].my_response = response.into();
            for body in state.bodies.values_mut() {
                if let BodyState::Loaded(body) = body {
                    std::sync::Arc::make_mut(body).invitation = Some(model::Invitation {
                        title: "Comité".into(),
                        organizer_email: "eva@example.com".into(),
                        start_epoch: Some(at(9)),
                        end_epoch: Some(at(10)),
                        response: response.into(),
                        ..Default::default()
                    });
                }
            }
            views.push(state);
        }
        let mut in_list = planned.clone();
        in_list.task_view = store::TaskView::List { account_id: "a".to_string(), list_id: "l".to_string() };
        views.push(in_list);

        let fixed = [&empty, &with_body, &reading, &composing, &view_tab, &dialogs, &login, &loaded, &plain, &plain_composing, &signature_source, &picking, &google, &organized, &synced, &no_consent, &failed];
        let states: Vec<&AppState> =
            fixed.into_iter().chain(ribbon_tabs.iter()).chain(chrome_states.iter()).chain(views.iter()).collect();
        // Una ventana de cada tamano: ancha, media y estrecha.
        for width in [1600.0, 1000.0, 600.0] {
            layout::set_window(width, 1.0);
            for state in &states {
                let _ = mail_view(state);
                let _ = chrome::search_box(state);
                let _ = chrome::title_tools(state);
                let _ = chrome::search_layer(state);
                let _ = calendar_view(state);
                let _ = signatures_view(state);
                let _ = settings_view(state);
                let _ = tasks_view(state);
                let _ = contacts_view(state);
            }
            let mut settings = state_with_mail();
            for section in store::SettingsSection::ALL {
                settings.settings_section = section;
                let _ = settings_view(&settings);
            }
            settings.folders_open = true;
            settings.settings.ribbon_tabs_only = true;
            settings.settings.background = String::new();
            let _ = mail_view(&settings);
        }
    }

    #[test]
    fn settings_search_ignores_accents_and_finds_inner_options() {
        use store::SettingsSection;
        assert!(SettingsSection::Notifications.matches("sonido"));
        assert!(SettingsSection::Accounts.matches("CONTRASEÑA"));
        assert!(SettingsSection::Appearance.matches("imágen fondo"));
        assert!(!SettingsSection::Rules.matches("sonido"));
        assert!(SettingsSection::ALL.into_iter().all(|section| section.matches("")));
    }
}

fn provider_label(provider: AccountProvider) -> &'static str {
    match provider {
        AccountProvider::ImapSmtp => "IMAP/SMTP",
        AccountProvider::Microsoft365 => "Microsoft",
        AccountProvider::Gmail => "Gmail",
    }
}

// ---------- Firmas y configuracion ----------

fn signatures_view(state: &AppState) -> Element {
    let default_name = state.settings.default_signature().name;
    let current = state.signature_name.trim().to_string();
    let exists = state.settings.signatures.iter().any(|item| item.name == current);
    let chips: Vec<Element> = state
        .settings
        .signatures
        .iter()
        .map(|signature| {
            let name = signature.name.clone();
            let label = if signature.name == default_name {
                format!("{} (predeterminada)", signature.name)
            } else {
                signature.name.clone()
            };
            let base = button(label).on_click(move || store::edit_signature(&name));
            if signature.name == current { base.accent().into() } else { base.into() }
        })
        .collect();
    let html_view = state.settings.html_view;
    let source_mode = state.signature_source || !html_view;
    let editor: Element = if source_mode {
        text_box(state.signature_html.to_string())
            .header("Código HTML de la firma")
            .placeholder_text("<table>...</table>")
            .multiline()
            .height(280.0)
            .on_text_changed(store::set_signature_html)
            .into()
    } else {
        border(webhost::element())
            .height(280.0)
            .corner_radius(4.0)
            .border_brush(ThemeRef::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .into()
    };
    let format = state.compose.format;
    let tools: Element = if source_mode {
        Element::Empty
    } else {
        hstack((
            format_tool(icons::BOLD, "Negrita", format.bold, "bold"),
            format_tool(icons::ITALIC, "Cursiva", format.italic, "italic"),
            format_tool(icons::UNDERLINE, "Subrayado", format.underline, "underline"),
            tool(icons::LINK, "Insertar vínculo", open_link_prompt),
            labeled_tool("Imagen", icons::PICTURE, store::pick_inline_image),
        ))
        .spacing(2.0)
        .into()
    };
    scroll_viewer(
        vstack((
            title("Firmas y plantillas"),
            hstack(chips).spacing(6.0),
            card(
                vstack((
                    text_box(state.signature_name.clone())
                        .header("Nombre")
                        .placeholder_text("Firma personal")
                        .on_text_changed(store::set_signature_name),
                    hstack((
                        fluent::tool("\u{E77F}", "Pegar firma con formato")
                            .tooltip("Copia la firma en Word, Outlook o una web y pulsa aquí")
                            .on_click(webhost::paste_signature)
                            .build(),
                        if html_view {
                            let source = state.signature_source;
                            fluent::tool(icons::CODE, "Ver código HTML")
                                .checked(source)
                                .on_click(move || webhost::toggle_signature_source(!source))
                                .into()
                        } else {
                            Element::Empty
                        },
                    ))
                    .spacing(8.0),
                    tools,
                    link_row(state),
                    editor,
                    text_block("Las imágenes y los enlaces se conservan: al guardar, las imágenes quedan dentro de la firma. La predeterminada se añade al redactar, responder y reenviar, salvo en las cuentas que tengan la suya (abajo); las demás, con el botón Firma del ribbon.")
                        .font_size(12.0)
                        .foreground(ThemeRef::SecondaryText)
                        .wrap(),
                ))
                .spacing(10.0),
            ),
            // En dos filas: en una sola no caben con la ventana estrecha.
            hstack((
                button("Guardar firma")
                    .icon(Symbol::Save)
                    .accent()
                    .on_click(webhost::save_signature),
                button("Nueva")
                    .icon(Symbol::Add)
                    .on_click(store::new_signature),
            ))
            .spacing(8.0),
            hstack((
                button("Usar por defecto")
                    .icon(Symbol::Accept)
                    .enabled(exists && current != default_name)
                    .on_click(store::set_default_signature),
                button("Eliminar")
                    .icon(Symbol::Delete)
                    .enabled(exists)
                    .on_click(store::delete_signature),
            ))
            .spacing(8.0),
            notice_bar(&state.signature_notice),
            account_signatures_card(state),
            templates_card(state),
        ))
        .spacing(14.0)
        .padding(Thickness::uniform(24.0))
        .max_width(760.0),
    )
    .into()
}

/// Plantillas guardadas: nombre, asunto, vista previa, abrir para cambiarla y borrar.
fn templates_card(state: &AppState) -> Element {
    let templates = &state.settings.templates;
    let count = templates.len();
    let mut rows: Vec<Element> = vec![
        text_block("Plantillas").semibold().into(),
        text_block("Escribe un correo y elige Plantillas › Guardar el correo como plantilla. Para usarla, elígela en Plantillas o escribe /nombre y pulsa Tab en el texto. {nombre} pone el nombre del destinatario, {mi_nombre} el tuyo y {fecha} la de hoy.")
            .wrap()
            .foreground(ThemeRef::SecondaryText)
            .into(),
    ];
    if templates.is_empty() {
        rows.push(text_block("Aún no tienes plantillas.").foreground(ThemeRef::SecondaryText).into());
    }
    for (index, template) in templates.iter().enumerate() {
        let preview = services::one_line(&template.body, 140);
        rows.push(
            vstack((
                grid((
                    text_box(template.name.clone())
                        .header("Nombre")
                        .on_text_changed(move |value: String| store::templates::rename(index, value)),
                    text_box(template.subject.clone())
                        .header("Asunto (opcional)")
                        .on_text_changed(move |value: String| store::templates::set_subject(index, value))
                        .grid_column(1)
                        .margin(Thickness { left: 8.0, top: 0.0, right: 0.0, bottom: 0.0 }),
                ))
                .columns([GridLength::Star(1.0), GridLength::Star(1.0)]),
                text_block(preview).foreground(ThemeRef::SecondaryText).wrap(),
                hstack((
                    button("Abrir para editar").icon(Symbol::Edit).on_click(move || store::templates::open_in_compose(index)),
                    button("Eliminar").icon(Symbol::Delete).on_click(move || store::templates::delete(index)),
                ))
                .spacing(6.0),
            ))
            .spacing(6.0)
            .padding(Thickness { left: 0.0, top: 8.0, right: 0.0, bottom: 0.0 })
            // Al borrar una, las demas cambian de posicion: la clave cambia con el total.
            .with_key(format!("plantilla:{index}:{count}"))
            .into(),
        );
    }
    card(vstack(rows).spacing(8.0)).into()
}

/// Que firma pone cada cuenta al redactar, responder y reenviar.
fn account_signatures_card(state: &AppState) -> Element {
    if state.settings.accounts.is_empty() {
        return Element::Empty;
    }
    let default_name = state.settings.default_signature().name;
    // Opciones: la predeterminada, ninguna y cada firma por su nombre.
    let mut values = vec![String::new(), model::NO_SIGNATURE.to_string()];
    let mut labels = vec![
        if default_name.is_empty() { "Predeterminada".to_string() } else { format!("Predeterminada ({default_name})") },
        "Sin firma".to_string(),
    ];
    for signature in &state.settings.signatures {
        values.push(signature.name.clone());
        labels.push(signature.name.clone());
    }
    let rows: Vec<Element> = state
        .settings
        .accounts
        .iter()
        .map(|account| {
            let index = values.iter().position(|value| *value == account.signature).unwrap_or(0);
            let id = account.id.clone();
            let current = account.signature.clone();
            let values = values.clone();
            ComboBox::new(labels.clone())
                .header(format!("{} · {}", account.label(), account.email))
                .selected_index(index as i32)
                .min_width(320.0)
                // Tambien salta al fijar la seleccion desde el codigo: solo se guarda un cambio real.
                .on_selection_changed(move |selected: i32| {
                    if let Some(value) = usize::try_from(selected).ok().and_then(|index| values.get(index))
                        && *value != current
                    {
                        store::set_account_signature(&id, value.clone());
                    }
                })
                .with_key(format!("firma-cuenta:{}:{}:{}", account.id, labels.join("|"), account.signature))
                .into()
        })
        .collect();
    card(
        vstack((
            text_block("Firma de cada cuenta").font_size(16.0).semibold(),
            text_block("Se añade al redactar, responder y reenviar desde esa cuenta. Si cambias el remitente de un borrador, la firma cambia con él.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            vstack(rows).spacing(10.0),
        ))
        .spacing(10.0),
    )
    .into()
}

const SELECTION_COLORS: [(&str, &str); 6] = [
    ("Azul", DEFAULT_SELECTION_COLOR),
    ("Morado", "#7719AA"),
    ("Verde", "#107C10"),
    ("Naranja", "#CA5010"),
    ("Rojo", "#C42B1C"),
    ("Gris", "#5D5A58"),
];

fn selection_color_card(state: &AppState) -> Element {
    let current = selection_color(state);
    let swatches: Vec<Element> = SELECTION_COLORS
        .iter()
        .map(|(name, hex)| {
            let color = parse_hex_color(hex).map_or(current, |(r, g, b)| Color::rgb(r, g, b));
            border(Element::Empty)
                .width(32.0)
                .height(32.0)
                .corner_radius(16.0)
                .background(color)
                .border_thickness(Thickness::uniform(if color == current { 3.0 } else { 0.0 }))
                .border_brush(ThemeRef::PrimaryText)
                .tooltip(*name)
                .on_tapped(move || store::set_selection_color(hex.to_string()))
                .into()
        })
        .collect();
    let picker: Element = if state.color_picker_open {
        color_picker(ColorArgb::new(current.r, current.g, current.b))
            .alpha_enabled(false)
            .on_color_changed(|(_, r, g, b): (u8, u8, u8, u8)| {
                store::set_selection_color(format!("#{r:02X}{g:02X}{b:02X}"))
            })
            .into()
    } else {
        Element::Empty
    };
    card(
        vstack((
            text_block("Color de selección").semibold(),
            text_block("Marca el correo y la carpeta que tienes abiertos.")
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            hstack((
                hstack(swatches).spacing(8.0),
                fluent::tool("\u{E790}", "Otro color")
                    .checked(state.color_picker_open)
                    .on_click(store::toggle_color_picker)
                    .build(),
            ))
            .spacing(12.0),
            picker,
        ))
        .spacing(8.0),
    )
    .into()
}

fn swipe_picker(header: &str, current: SwipeAction, left: bool) -> Element {
    let index = SwipeAction::ALL.iter().position(|action| *action == current).unwrap_or(0);
    ComboBox::new(SwipeAction::ALL.iter().map(|action| action.label()))
        .header(header)
        .selected_index(index as i32)
        .on_selection_changed(move |selected: i32| {
            if let Some(action) = usize::try_from(selected).ok().and_then(|index| SwipeAction::ALL.get(index)) {
                store::set_swipe_action(left, *action);
            }
        })
        .into()
}

/// Segundos para deshacer un envio.
/// Respuestas automaticas (fuera de la oficina) de cada cuenta.
fn auto_reply_card(state: &AppState) -> Element {
    use store::auto_reply;
    let Some(account) = auto_reply::editing(state) else {
        return Element::Empty;
    };
    let rule = state.settings.auto_replies.get(&account.id).cloned().unwrap_or_default();
    let index = state.settings.accounts.iter().position(|item| item.id == account.id).unwrap_or(0);
    let labels: Vec<String> = state.settings.accounts.iter().map(|account| account.label()).collect();
    let key = format!("{}:{}:{}", account.id, rule.enabled, state.auto_reply_refused);
    let domain = account.from_address().rsplit_once('@').map(|(_, domain)| domain.to_string()).unwrap_or_default();
    let status = if auto_reply::active(&rule, chrono::Utc::now().timestamp()) {
        "Activadas: se están enviando ahora."
    } else if rule.enabled {
        "Activadas, pero no se envían ahora: fuera de las fechas elegidas o con una fecha que no se entiende."
    } else {
        "Desactivadas."
    };
    card(
        vstack((
            text_block("Respuestas automáticas").semibold(),
            text_block("Para cuando estés fuera: contestan una vez a cada persona que te escriba. No responden a listas de correo, envíos masivos ni a otras respuestas automáticas. Se envían desde este equipo, así que Pulse Mail tiene que estar abierto.")
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            notice_bar(&state.auto_reply_notice),
            hstack((
                ComboBox::new(labels.iter().map(String::as_str))
                    .header("Cuenta")
                    .selected_index(index as i32)
                    .on_selection_changed(|selected: i32| {
                        if let Ok(selected) = usize::try_from(selected) {
                            auto_reply::select_account(selected);
                        }
                    }),
                ToggleSwitch::new(rule.enabled)
                    .header("Enviar respuestas automáticas")
                    .on_toggled(auto_reply::set_enabled),
            ))
            .spacing(16.0)
            .with_key(format!("auto-cabecera:{key}")),
            text_block(status).font_size(12.0).foreground(ThemeRef::SecondaryText).with_key(format!("auto-estado:{key}")),
            text_box(rule.message.clone())
                .header("Mensaje")
                .placeholder_text("Hola. Estoy fuera de la oficina hasta el lunes 5 de enero, con acceso limitado al correo. Para algo urgente, escribe a ...")
                .multiline()
                .height(120.0)
                .on_text_changed(|text: String| auto_reply::update(|rule| rule.message = text))
                .with_key(format!("auto-mensaje:{}", account.id)),
            text_box(rule.subject.clone())
                .header("Asunto (va delante del asunto original)")
                .placeholder_text(auto_reply::DEFAULT_SUBJECT)
                .on_text_changed(|text: String| auto_reply::update(|rule| rule.subject = text))
                .with_key(format!("auto-asunto:{}", account.id)),
            grid((
                text_box(rule.start.clone())
                    .header("Desde (opcional)")
                    .placeholder_text("dd/mm/aaaa")
                    .on_text_changed(|text: String| auto_reply::update(|rule| rule.start = text)),
                text_box(rule.end.clone())
                    .header("Hasta (opcional)")
                    .placeholder_text("dd/mm/aaaa")
                    .on_text_changed(|text: String| auto_reply::update(|rule| rule.end = text))
                    .grid_column(1)
                    .margin(Thickness { left: 8.0, top: 0.0, right: 0.0, bottom: 0.0 }),
            ))
            .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
            .with_key(format!("auto-fechas:{}", account.id)),
            text_block(auto_reply::period_hint(&rule)).font_size(12.0).foreground(ThemeRef::SecondaryText),
            CheckBox::new(rule.only_my_domain)
                .content(if domain.is_empty() {
                    "Solo a personas de mi organización".to_string()
                } else {
                    format!("Solo a personas de mi organización (@{domain})")
                })
                .on_checked(|checked: bool| auto_reply::update(|rule| rule.only_my_domain = checked))
                .with_key(format!("auto-dominio:{}", account.id)),
        ))
        .spacing(8.0),
    )
    .into()
}

/// Aviso fijo en la bandeja mientras haya respuestas automaticas en marcha, como en Outlook.
fn auto_reply_banner(state: &AppState) -> Element {
    let accounts = store::auto_reply::active_accounts(state);
    if accounts.is_empty() {
        return Element::Empty;
    }
    border(
        grid((
            hstack((glyph("\u{E8BD}", 16.0), text_block(format!("Respuestas automáticas activadas: {}", accounts.join(", "))).wrap()))
                .spacing(8.0)
                .vertical_alignment(VerticalAlignment::Center),
            button("Desactivar").on_click(store::auto_reply::disable_all).grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto]),
    )
    .padding(Thickness { left: 12.0, top: 6.0, right: 6.0, bottom: 6.0 })
    .corner_radius(6.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

/// Reglas de la bandeja de entrada y remitentes bloqueados.
fn rules_card(state: &AppState) -> Element {
    use store::rules::{ACTIONS, RuleForm};
    let form = &state.rule_form;
    let rules = &state.settings.rules;
    let count = rules.len();
    let mut rows: Vec<Element> = vec![
        text_block("Reglas").semibold().into(),
        text_block("Se aplican en este equipo al correo que llega a la bandeja de entrada, en todas tus cuentas. Para bloquear a alguien, pulsa con el botón derecho un correo suyo › Remitente › Bloquear remitente.")
            .foreground(ThemeRef::SecondaryText)
            .wrap()
            .into(),
        notice_bar(&state.rule_notice),
    ];
    for (index, rule) in rules.iter().enumerate() {
        let account = if rule.account_id.is_empty() {
            "Todas las cuentas".to_string()
        } else {
            state.settings.accounts.iter().find(|account| account.id == rule.account_id).map_or_else(|| "Cuenta quitada".to_string(), |account| account.label())
        };
        let enabled = rule.enabled;
        rows.push(
            grid((
                vstack((
                    text_block(store::rules::describe(rule)).wrap(),
                    text_block(account).font_size(12.0).foreground(ThemeRef::SecondaryText),
                ))
                .vertical_alignment(VerticalAlignment::Center),
                hstack((
                    ToggleSwitch::new(enabled)
                        .on_content("")
                        .off_content("")
                        .on_toggled(move |on: bool| store::rules::set_enabled(index, on)),
                    button("Aplicar ahora").enabled(enabled).on_click(move || store::rules::apply_now(index)),
                    button("").icon(Symbol::Delete).tooltip("Eliminar la regla").on_click(move || store::rules::delete(index)),
                ))
                .spacing(6.0)
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .with_key(format!("regla:{index}:{count}:{enabled}")).into(),
        );
    }
    // Formulario para una regla nueva.
    let mut accounts = vec!["Todas las cuentas".to_string()];
    accounts.extend(state.settings.accounts.iter().map(|account| account.label()));
    let account_index = state.settings.accounts.iter().position(|account| account.id == form.account_id).map_or(0, |index| index + 1);
    let ids: Vec<String> = state.settings.accounts.iter().map(|account| account.id.clone()).collect();
    let action = form.action;
    let key = format!("{}:{}:{}", form.account_id, action, count);
    rows.push(text_block("Nueva regla").semibold().margin(Thickness { left: 0.0, top: 8.0, right: 0.0, bottom: 0.0 }).into());
    rows.push(
        grid((
            auto_suggest_box(form.words.clone())
                .placeholder_text("Escríbela con tus palabras: «mueve las facturas de Endesa a la carpeta Luz»")
                .items(Vec::<String>::new())
                .on_text_changed(|value: String| store::rules::update_form(|form: &mut RuleForm| form.words = value))
                .on_query_submitted(|_: String| store::rules::from_words()),
            button("Entender").enabled(!form.words.trim().is_empty()).on_click(store::rules::from_words).grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(8.0)
        .with_key(format!("regla-palabras:{count}"))
        .into(),
    );
    rows.push(
        text_block("Se entiende en tu equipo, sin enviar nada. O rellénala tú:").font_size(12.0).foreground(ThemeRef::SecondaryText).wrap().into(),
    );
    rows.push(
        grid((
            text_box(form.from.clone())
                .header("De (varios: sepáralos con comas)")
                .placeholder_text("boletin@tienda.es, @proveedor.es, Endesa")
                .on_text_changed(|value: String| store::rules::update_form(|form: &mut RuleForm| form.from = value)),
            text_box(form.subject.clone())
                .header("El asunto contiene (varios: sepáralos con ;)")
                .on_text_changed(|value: String| store::rules::update_form(|form: &mut RuleForm| form.subject = value))
                .grid_column(1)
                .margin(Thickness { left: 8.0, top: 0.0, right: 0.0, bottom: 0.0 }),
        ))
        .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
        .with_key(format!("regla-texto:{count}")).into(),
    );
    let folder: Element = if action == 3 {
        text_box(form.folder.clone())
            .header("Carpeta")
            .placeholder_text("Proveedores")
            .on_text_changed(|value: String| store::rules::update_form(|form: &mut RuleForm| form.folder = value))
            .into()
    } else {
        Element::Empty
    };
    rows.push(
        hstack((
            ComboBox::new(accounts.iter().map(String::as_str))
                .header("Cuenta")
                .selected_index(account_index as i32)
                .on_selection_changed(move |selected: i32| {
                    let wanted = usize::try_from(selected).ok().and_then(|index| index.checked_sub(1)).and_then(|index| ids.get(index)).cloned().unwrap_or_default();
                    store::rules::update_form(|form: &mut RuleForm| {
                        if form.account_id != wanted {
                            form.account_id = wanted;
                        }
                    });
                }),
            ComboBox::new(ACTIONS.iter().copied())
                .header("Qué hacer")
                .selected_index(action as i32)
                .on_selection_changed(move |selected: i32| {
                    if let Ok(selected) = usize::try_from(selected)
                        && selected != action
                    {
                        store::rules::update_form(|form: &mut RuleForm| form.action = selected);
                    }
                }),
            folder,
        ))
        .spacing(8.0)
        .with_key(format!("regla-opciones:{key}")).into(),
    );
    rows.push(
        hstack((
            CheckBox::new(form.mark_read)
                .content("Marcar como leído")
                .on_checked(|checked: bool| store::rules::update_form(|form: &mut RuleForm| form.mark_read = checked)),
            button("Vista previa").icon(Symbol::View).automation_name("Vista previa").on_click(store::rules::preview),
        ))
        .spacing(12.0)
        .with_key(format!("regla-anadir:{count}"))
        .into(),
    );
    rows.push(border(rule_preview(state)).into());
    card(vstack(rows).spacing(8.0)).into()
}

/// Lo que haria la regla, antes de activarla.
fn rule_preview(state: &AppState) -> Element {
    let Some(preview) = &state.rule_preview else { return Element::Empty };
    let mut rows: Vec<Element> = vec![
        text_block("Vista previa").semibold().into(),
        text_block(store::rules::describe(&preview.rule)).wrap().into(),
        text_block(match preview.total {
            0 => "Ahora no hay ningún correo así en tus bandejas de entrada: se aplicará al que llegue.".to_string(),
            1 => "Coincide 1 correo de tus bandejas de entrada:".to_string(),
            total => format!("Coinciden {total} correos de tus bandejas de entrada:"),
        })
        .foreground(ThemeRef::SecondaryText)
        .wrap()
        .into(),
    ];
    rows.extend(preview.hits.iter().map(|(_, message)| -> Element {
        grid((
            line(model::recipient_name(&message.sender).to_string()).font_size(13.0),
            line(message.subject.clone()).font_size(13.0).foreground(ThemeRef::SecondaryText).grid_column(1),
        ))
        .columns([GridLength::Pixel(200.0), GridLength::Star(1.0)])
        .column_spacing(12.0)
        .into()
    }));
    if preview.total > preview.hits.len() {
        rows.push(text_block(format!("y {} más", preview.total - preview.hits.len())).font_size(12.0).foreground(ThemeRef::SecondaryText).into());
    }
    if !preview.missing.is_empty() {
        rows.push(
            InfoBar::new("")
                .warning()
                .message(format!("La carpeta de destino no existe en {}: ahí la regla no moverá nada hasta que la crees.", preview.missing.join(", ")))
                .is_closable(false)
                .into(),
        );
    }
    let existing: Element = if preview.total > 0 {
        button(if preview.total == 1 { "Activar y aplicar a este".to_string() } else { format!("Activar y aplicar a estos {}", preview.total) })
            .on_click(|| store::rules::activate(true))
            .into()
    } else {
        Element::Empty
    };
    rows.push(
        hstack((
            button("Activar para el correo nuevo").accent().on_click(|| store::rules::activate(false)),
            existing,
            button("Cancelar").on_click(store::rules::cancel_preview),
        ))
        .spacing(8.0)
        .into(),
    );
    border(vstack(rows).spacing(6.0))
        .padding(Thickness::uniform(12.0))
        .corner_radius(6.0)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .with_key(format!("vista-regla:{}", preview.rule.id))
        .into()
}

fn undo_send_picker(state: &AppState) -> Element {
    const OPTIONS: [(u32, &str); 5] = [(0, "No esperar"), (5, "5 segundos"), (10, "10 segundos"), (20, "20 segundos"), (30, "30 segundos")];
    let current = state.settings.undo_send_seconds;
    let index = OPTIONS.iter().position(|(value, _)| *value == current).unwrap_or(1);
    card(
        vstack((
            text_block("Deshacer envío").semibold(),
            text_block("Tras pulsar Enviar, el correo espera este tiempo por si quieres deshacerlo.")
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            ComboBox::new(OPTIONS.iter().map(|(_, label)| *label))
                .selected_index(index as i32)
                .on_selection_changed(move |selected: i32| {
                    if let Some((value, _)) = usize::try_from(selected).ok().and_then(|index| OPTIONS.get(index))
                        && *value != current
                    {
                        store::set_undo_send_seconds(*value);
                    }
                })
                .with_key(format!("deshacer-envio:{current}")),
        ))
        .spacing(8.0),
    )
    .into()
}

fn swipe_card(state: &AppState) -> Element {
    card(
        vstack((
            text_block("Gestos").semibold(),
            text_block("Desliza un correo con el dedo (o arrástralo con el ratón) hasta que aparezca el nombre de la acción y suéltalo. Para actualizar, arrastra hacia abajo el título de la carpeta.")
                .foreground(ThemeRef::SecondaryText)
                .wrap(),
            hstack((
                swipe_picker("Deslizar a la izquierda", state.settings.swipe_left, true),
                swipe_picker("Deslizar a la derecha", state.settings.swipe_right, false),
            ))
            .spacing(16.0),
        ))
        .spacing(8.0),
    )
    .into()
}

// ---------- Tareas y contactos ----------

/// Cuentas que sincronizan y avisos comunes de Tareas y Contactos.
fn pim_status(state: &AppState) -> Element {
    let bars: Vec<Element> = state
        .settings
        .accounts
        .iter()
        .filter_map(|account| Some((account, state.pim.get(&account.id)?)))
        .filter_map(|(account, pim)| {
            let id = account.id.clone();
            if pim.needs_consent {
                Some(
                    card(
                        vstack((
                            text_block(account.label()).semibold(),
                            text_block("Esta cuenta inició sesión antes de que existieran Tareas y Contactos. Vuelve a identificarte para permitirlos; tu correo no se ve afectado.")
                                .foreground(ThemeRef::SecondaryText)
                                .wrap(),
                            button("Permitir acceso").accent().on_click(move || store::request_pim_access(&id)),
                        ))
                        .spacing(8.0),
                    )
                    .into(),
                )
            } else {
                pim.error.as_ref().map(|error| {
                    InfoBar::new(format!("No se ha podido sincronizar {}", account.label()))
                        .message(error.clone())
                        .warning()
                        .is_closable(false)
                        .into()
                })
            }
        })
        .collect();
    vstack((vstack(bars).spacing(8.0), notice_bar(&state.pim_notice))).spacing(8.0).into()
}

/// Version del paquete de la Store (la de Cargo con un .0 final) y arquitectura de esta compilacion.
fn build_label() -> String {
    format!("Pulse Mail {}.0 ({})", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH)
}

/// Ancho del indice de Configuración.
fn settings_index_width() -> f64 {
    if layout::size() == layout::Size::Narrow { 60.0 } else { 260.0 }
}

/// Ajuste con icono, explicacion y su control a la derecha, como en la Configuración de Windows.
fn setting_card(icon: &str, name: &str, detail: &str, control: impl Into<Element>) -> Element {
    card(
        grid((
            glyph(icon, 18.0).foreground(ThemeRef::AccentText),
            vstack((
                text_block(name).semibold(),
                text_block(detail).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap(),
            ))
            .spacing(2.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1),
            border(control).vertical_alignment(VerticalAlignment::Center).grid_column(2),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(14.0),
    )
    .into()
}

/// Fondo de la ventana y cuanto se ve.
fn background_card(state: &AppState) -> Element {
    let current = &state.settings.background;
    let tile = |content: Element, name: &str, selected: bool, on_tap: Box<dyn Fn()>| -> Element {
        vstack((
            border(border(content).corner_radius(5.0).width(104.0).height(65.0).background(ThemeRef::ControlFillSecondary))
                .padding(Thickness::uniform(2.0))
                .corner_radius(8.0)
                .border_thickness(Thickness::uniform(2.0))
                .border_brush(if selected { selection_color(state) } else { Color::transparent() })
                .background(Color::transparent())
                .tooltip(name)
                .on_tapped(move || on_tap()),
            text_block(name).font_size(12.0).horizontal_alignment(HorizontalAlignment::Center),
        ))
        .spacing(2.0)
        .into()
    };
    let symbol = |code: &str| -> Element { glyph(code, 20.0).horizontal_alignment(HorizontalAlignment::Center).into() };
    let mut tiles = vec![tile(symbol("\u{E711}"), "Sin imagen", current.is_empty(), Box::new(|| store::set_background("")))];
    for preset in &backdrop::PRESETS {
        tiles.push(tile(
            backdrop::thumbnail(preset),
            preset.name,
            current == preset.id,
            Box::new(|| store::set_background(preset.id)),
        ));
    }
    let own = backdrop::own_thumbnail(current);
    let is_own = own.is_some();
    tiles.push(tile(own.unwrap_or_else(|| symbol(icons::PICTURES)), "Tu imagen…", is_own, Box::new(store::pick_background)));
    // Reactor no tiene un panel que reparta en varias lineas: se cortan segun el ancho.
    let room = (layout::width() - layout::RAIL - settings_index_width() - 90.0).min(690.0);
    let per_row = ((room / 120.0) as usize).clamp(2, 5);
    let mut rows: Vec<Element> = Vec::new();
    while !tiles.is_empty() {
        let rest = tiles.split_off(per_row.min(tiles.len()));
        rows.push(hstack(std::mem::replace(&mut tiles, rest)).spacing(8.0).into());
    }
    let strength: Element = if current.is_empty() {
        Element::Empty
    } else {
        vstack((
            Slider::new(f64::from(state.settings.background_strength))
                .range(5.0, 100.0)
                .step(5.0)
                .header("Visibilidad del fondo")
                .on_value_changed(store::set_background_strength),
            ToggleSwitch::new(state.settings.background_through_cards)
                .header("Dejar ver el fondo a través de la lista, el resumen y las carpetas")
                .on_toggled(store::set_background_through_cards),
        ))
        .spacing(8.0)
        .into()
    };
    // Con clave por fondo: cada miniatura se carga al montarse.
    let tiles = grid((vstack(rows).spacing(8.0).with_key(format!("fondos:{current}:{per_row}")),));
    card(vstack((text_block("Fondo").semibold(), tiles, border(strength))).spacing(10.0)).into()
}

fn settings_view(state: &AppState) -> Element {
    use store::SettingsSection;
    let section = state.settings_section;
    // Sin sitio, el indice se queda en sus iconos.
    let narrow = layout::size() == layout::Size::Narrow;
    let nav: Vec<Element> = SettingsSection::ALL
        .into_iter()
        .filter(|item| narrow || item.matches(&state.settings_query))
        .map(|item| {
            let selected = item == section;
            let item_border = border(
                grid((
                    // Raya de color a la izquierda de la seccion abierta, como en Windows.
                    border(Element::Empty)
                        .width(3.0)
                        .height(16.0)
                        .corner_radius(2.0)
                        .background(if selected { selection_color(state) } else { Color::transparent() })
                        .vertical_alignment(VerticalAlignment::Center),
                    hstack((glyph(item.glyph(), 16.0), text_block(if narrow { "" } else { item.label() })))
                        .spacing(12.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1),
                ))
                .columns([GridLength::Pixel(11.0), GridLength::Star(1.0)]),
            )
            .height(38.0)
            .padding(Thickness { left: 0.0, top: 0.0, right: 12.0, bottom: 0.0 })
            .corner_radius(6.0);
            let item_border = if selected {
                item_border.background(ThemeRef::SubtleFill)
            } else {
                item_border.background(Color::transparent())
            };
            item_border
            .tooltip(item.label())
            .on_tapped(move || store::set_settings_section(item))
            .into()
        })
        .collect();
    // Los fondos del tema no se repintan solos: el indice se monta de nuevo al cambiar de seccion. La
    // clave va en el conjunto: con una por fila, Reactor las descolocaba al cambiar dos a la vez.
    let empty_index = nav.is_empty();
    let nav_key = format!("indice:{}:{}", section.label(), nav.len());
    let content: Vec<Element> = match section {
        SettingsSection::Accounts => vec![accounts_settings(state)],
        SettingsSection::General => vec![
            setting_card(
                icons::SYNC,
                "Sincronización automática",
                "Busca correo nuevo cada 5 minutos.",
                ToggleSwitch::new(state.settings.background_sync).on_toggled(store::set_background_sync),
            ),
            setting_card(
                "\u{E75B}",
                "Seguir activo al cerrar la ventana",
                "Pulse Mail se queda junto al reloj y sigue avisando. Para salir, clic derecho en su icono.",
                ToggleSwitch::new(state.settings.keep_running).on_toggled(store::set_keep_running),
            ),
            setting_card(
                "\u{E7E8}",
                "Iniciar con Windows",
                "Se abre junto al reloj al iniciar sesión, sin mostrar la ventana.",
                ToggleSwitch::new(state.starts_with_windows).on_toggled(store::set_start_with_windows),
            ),
            setting_card(
                "\u{E715}",
                "App de correo predeterminada",
                "Abre aquí los enlaces de correo de cualquier web y los archivos .eml. Windows pide elegirlo en su Configuración: MAILTO y .eml.",
                button("Elegir en Windows").on_click(activation::open_default_apps),
            ),
            setting_card(
                icons::CODE,
                "Correo en HTML",
                "Muestra y redacta con formato. Usa más memoria.",
                ToggleSwitch::new(state.settings.html_view).on_toggled(store::set_html_view),
            ),
            setting_card(
                "\u{F87B}",
                "Ortografía",
                "Revisa lo que escribes con los idiomas instalados en Windows.",
                ToggleSwitch::new(state.settings.spellcheck).on_toggled(store::set_spellcheck),
            ),
            swipe_card(state),
            card(
                vstack((
                    text_block("Atajos de teclado").semibold(),
                    text_block("Flechas arriba y abajo: correo anterior y siguiente (también Ctrl+, y Ctrl+.)  |  Supr: eliminar  |  Insert: marcar para seguimiento  |  Ctrl+N: nuevo correo  |  Ctrl+R: responder  |  Ctrl+Mayús+R: responder a todos  |  Ctrl+F: reenviar  |  Ctrl+Q: marcar como leído  |  Ctrl+U: marcar como no leído  |  Mayús+clic: marcar varios seguidos  |  Ctrl+clic: marcar o desmarcar uno  |  F5: actualizar  |  Ctrl+Intro: enviar")
                        .foreground(ThemeRef::SecondaryText)
                        .wrap(),
                ))
                .spacing(6.0),
            )
            .into(),
        ],
        SettingsSection::Appearance => vec![
            background_card(state),
            selection_color_card(state),
            setting_card(
                "\u{E70D}",
                "Solo las pestañas de la cinta",
                "Los botones salen al pulsar una pestaña, como en Office.",
                ToggleSwitch::new(state.settings.ribbon_tabs_only).on_toggled(store::set_ribbon_tabs_only),
            ),
            setting_card(
                icons::FOLDERS_PANE,
                "Carpetas y cuentas",
                "A la izquierda de la lista, con la ventana ancha.",
                ToggleSwitch::new(!state.settings.hide_folder_pane).on_toggled(store::show_folder_pane),
            ),
            setting_card(
                icons::DENSITY,
                "Lista compacta",
                "Sin la vista previa del texto de cada correo.",
                ToggleSwitch::new(state.settings.compact_list).on_toggled(store::set_compact_list),
            ),
            setting_card(
                icons::CALENDAR,
                "Mi día",
                "Agenda y tareas a la derecha del correo, con la ventana ancha.",
                ToggleSwitch::new(state.settings.show_my_day).on_toggled(store::set_my_day),
            ),
        ],
        SettingsSection::Notifications => vec![
            setting_card(
                "\u{E715}",
                "Correo nuevo",
                "Avisa cuando llega correo a la bandeja de entrada. El aviso tiene botones para archivarlo, marcarlo como leído, copiar su código o contestar a la invitación.",
                ToggleSwitch::new(state.settings.notify_mail).on_toggled(store::set_notify_mail),
            ),
            setting_card(
                icons::CALENDAR,
                "Citas y tareas",
                "Recuerda las citas 15 minutos antes y las tareas que vencen hoy.",
                ToggleSwitch::new(state.settings.notify_reminders).on_toggled(store::set_notify_reminders),
            ),
            setting_card(
                icons::TODAY,
                "Briefing diario",
                "Agenda, correos por responder y avisos del día, la primera vez que abres la app desde esa hora. Si ya está abierta, te llega un aviso de Windows.",
                briefing_view::settings_control(state),
            ),
            setting_card(
                "\u{E767}",
                "Sonido",
                "Los avisos suenan al aparecer.",
                ToggleSwitch::new(state.settings.notify_sound).on_toggled(store::set_notify_sound),
            ),
            setting_card(
                "\u{E71D}",
                "Número en la barra de tareas",
                "Muestra los correos sin leer sobre el icono de la app.",
                ToggleSwitch::new(state.settings.taskbar_badge).on_toggled(store::set_taskbar_badge),
            ),
            text_block("Los avisos se pueden silenciar también desde Configuración de Windows > Sistema > Notificaciones.")
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap()
                .into(),
        ],
        SettingsSection::Sending => vec![
            undo_send_picker(state),
            auto_reply_card(state),
            button("Abrir firmas y plantillas").icon(Symbol::Edit).on_click(|| store::set_page(AppPage::Signatures)).into(),
        ],
        SettingsSection::Rules => vec![rules_card(state)],
        SettingsSection::SmartInbox => vec![smart_views::settings_card(state)],
        SettingsSection::Ai => vec![ai_views::settings_card(state), ai_views::npu_diagnostics_card(state)],
        SettingsSection::Privacy => vec![
            card(
                vstack((
                    text_block("Privacidad").semibold(),
                    text_block("Nunca se ejecuta el código de un correo. Las imágenes remotas, que permiten saber si has abierto un mensaje, solo se cargan si pulsas Mostrar imágenes en ese mensaje.")
                        .foreground(ThemeRef::SecondaryText)
                        .wrap(),
                ))
                .spacing(6.0),
            )
            .into(),
            ToggleSwitch::new(state.settings.gravatar_photos)
                .header("Buscar en Gravatar las fotos de quien no está en tus contactos (envía a Gravatar una huella, o hash, de su dirección)")
                .on_toggled(store::set_gravatar_photos)
                .into(),
            card(
                vstack((
                    text_block("Caché local").semibold(),
                    text_block(state.cache_summary.clone())
                        .foreground(ThemeRef::SecondaryText)
                        .wrap(),
                    button("Limpiar caché")
                        .icon(Symbol::Delete)
                        .on_click(store::clear_all_caches),
                ))
                .spacing(8.0),
            )
            .into(),
            card(
                vstack((
                    text_block("Datos").semibold(),
                    text_block(format!("Ajustes en {}", storage::settings_path().display()))
                        .foreground(ThemeRef::SecondaryText)
                        .wrap()
                        .selectable(),
                    button("Exportar configuración").on_click(store::export_settings),
                ))
                .spacing(6.0),
            )
            .into(),
        ],
        SettingsSection::About => vec![
            card(
                grid((
                    backdrop::logo(52.0),
                    vstack((
                        text_block("Pulse Mail").font_size(18.0).semibold(),
                        text_block(build_label()).foreground(ThemeRef::SecondaryText).selectable(),
                        text_block(format!("Arranque: {} ms", perf::first_render_ms())).foreground(ThemeRef::SecondaryText),
                    ))
                    .spacing(2.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1),
                ))
                .columns([GridLength::Auto, GridLength::Star(1.0)])
                .column_spacing(16.0),
            )
            .into(),
            chrome::news_card(),
        ],
    };
    let mut page: Vec<Element> = vec![
        text_block(section.label()).font_size(20.0).semibold().into(),
        notice_bar(&state.settings_notice),
    ];
    page.extend(content);
    let nothing: Element = if empty_index {
        text_block("Nada coincide.").foreground(ThemeRef::SecondaryText).margin(Thickness::xy(12.0, 0.0)).into()
    } else {
        Element::Empty
    };
    let heading: Element = if narrow {
        Element::Empty
    } else {
        vstack((
            title("Configuración"),
            auto_suggest_box(state.settings_query.clone())
                .placeholder_text("Buscar en Configuración")
                .on_text_changed(store::search_settings),
        ))
        .spacing(12.0)
        .into()
    };
    let nav_padding = if narrow {
        Thickness { left: 8.0, top: 24.0, right: 4.0, bottom: 24.0 }
    } else {
        Thickness { left: 16.0, top: 24.0, right: 8.0, bottom: 24.0 }
    };
    // El dialogo va en su propia rejilla: no ocupa sitio y Reactor no sabe sustituirlo por otro
    // control. El borde evita que se compare con la raiz de otra pantalla.
    border(grid((
        delete_account_dialog(state),
        grid((
            vstack((border(heading), grid((vstack(nav).spacing(2.0).with_key(nav_key),)), border(nothing))).spacing(12.0).padding(nav_padding),
            // Clave por seccion: al cambiar, el desplazamiento vuelve arriba.
            scroll_viewer(
                vstack(page)
                    .spacing(14.0)
                    .padding(Thickness { left: 16.0, top: 28.0, right: 24.0, bottom: 24.0 })
                    // Ancho fijo: si no, cada seccion tomaba el de su texto mas largo.
                    .width((layout::width() - layout::RAIL - settings_index_width() - 12.0).min(760.0))
                    .horizontal_alignment(HorizontalAlignment::Left),
            )
            .grid_column(1)
            .with_key(format!("ajustes:{}", section.label())),
        ))
        .columns([GridLength::Pixel(settings_index_width()), GridLength::Star(1.0)]),
    )))
    .into()
}
