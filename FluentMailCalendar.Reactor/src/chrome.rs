//! Marco de la ventana al estilo Outlook: el buscador de la barra de titulo con su panel, la cinta
//! de Correo (Archivo, Inicio, Enviar y recibir, Vista, Ayuda), la vista Archivo y los dialogos
//! de Ayuda.

use std::rc::Rc;

use super::*;
use crate::model::FolderRole;
use crate::services::{ListFilter, SortBy};
use crate::fluent::{self as fluent_tools, icon_tool, icons, tool};
use crate::store::{HelpDialog, SearchTab};

const STORE_PRODUCT: &str = "ms-windows-store://pdp/?productid=9MZ8QTJBH714";
const STORE_REVIEW: &str = "ms-windows-store://review/?ProductId=9MZ8QTJBH714";
const FLUENT_ICONS: &str = "Segoe Fluent Icons";

fn fluent(code: &str) -> Icon {
    Icon::font_family(code, FLUENT_ICONS)
}

// ---------- Buscador ----------

/// Texto del buscador.
fn search_input(state: &AppState) -> AutoSuggestBox {
    auto_suggest_box(state.query.clone())
        .placeholder_text("Buscar")
        .on_text_changed(store::type_search)
        .on_query_submitted(store::submit_search)
}

const SYNC_NOW: &str = "Sincronizar";
const MY_DAY: &str = "Mi día";
const BRIEFING: &str = "Mi briefing";
const BACKGROUNDS: &str = "Fondo y apariencia";
const ACCOUNTS: &str = "Cuentas";
const SETTINGS: &str = "Configuración";
const NEWS: &str = "Novedades";

/// Botones de la derecha de la barra de titulo, como en el nuevo Outlook: con sitio van sueltos y,
/// si no, dentro de `···`.
pub fn title_tools(state: &AppState) -> Element {
    let my_day = state.settings.show_my_day;
    let wide = crate::layout::size() == crate::layout::Size::Wide;
    let more = icon_tool(icons::MORE, "Más").on_click(move || {
        use context_menu::Entry;
        let mut entries = Vec::new();
        if !wide {
            entries.push(Entry::item(SYNC_NOW, icons::SYNC));
        }
        entries.extend([
            Entry::item(BRIEFING, icons::TODAY),
            Entry::item(BACKGROUNDS, icons::PICTURES),
            Entry::item(ACCOUNTS, icons::ADDRESS_BOOK),
            Entry::item(SETTINGS, icons::SETTING),
            Entry::Separator,
            Entry::item(NEWS, icons::NEWS),
        ]);
        context_menu::show(entries, None, |label| match label.as_str() {
            SYNC_NOW => store::sync_all(),
            BRIEFING => store::briefing::open(),
            BACKGROUNDS => store::open_settings(store::SettingsSection::Appearance),
            ACCOUNTS => store::open_settings(store::SettingsSection::Accounts),
            SETTINGS => store::set_page(AppPage::Settings),
            NEWS => store::open_settings(store::SettingsSection::About),
            _ => {}
        });
    });
    let mut tools: Vec<Element> = Vec::new();
    if wide {
        // Mi dia solo acompana al correo, y solo con sitio para el.
        if state.page == AppPage::Mail && crate::layout::my_day_fits(crate::layout::width(), state.settings.hide_folder_pane) {
            tools.push(
                icon_tool(icons::CALENDAR, if my_day { "Ocultar Mi día" } else { MY_DAY })
                    .checked(my_day)
                    .on_click(store::toggle_my_day)
                    .build(),
            );
        }
        tools.push(icon_tool(icons::SYNC, "Sincronizar todo").on_click(store::sync_all).build());
        tools.push(
            icon_tool(icons::SETTING, SETTINGS).on_click(|| store::set_page(AppPage::Settings)).build(),
        );
    }
    tools.push(more.build());
    // Con clave en el conjunto: cambian a la vez los botones y sus fondos.
    let key = format!("titulo:{}:{my_day}", tools.len());
    grid((hstack(tools).spacing(2.0).vertical_alignment(VerticalAlignment::Center).with_key(key),)).into()
}

/// Cuadro de la barra de titulo. Al escribir, o al pulsar el boton de opciones, se despliega el panel.
/// Si no cabe, queda la lupa y el texto se escribe en el panel.
pub fn search_box(state: &AppState) -> Element {
    // En un panel: como contenido directo de la barra de titulo, Reactor no cambia el cuadro por la
    // lupa. El margen deja sitio al logo.
    grid((search_control(state),)).margin(Thickness { left: crate::layout::RAIL - 8.0, top: 0.0, right: 0.0, bottom: 0.0 }).into()
}

fn search_control(state: &AppState) -> Element {
    let Some(width) = crate::layout::search_width() else {
        return border(
            icon_tool(icons::SEARCH, "Buscar")
                .on_click(|| if store::read_state(|state| state.search_open) { store::close_search() } else { store::open_search() })
                .build(),
        )
        .vertical_alignment(VerticalAlignment::Center)
        .with_key("buscador-icono")
        .into();
    };
    let options = icon_tool(icons::FILTER, "Opciones de búsqueda").on_click(|| if store::read_state(|state| state.search_open) { store::close_search() } else { store::open_search() });
    border(
        grid((
            search_input(state),
            border(options.build()).vertical_alignment(VerticalAlignment::Center).grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(4.0),
    )
    .width(width)
    .vertical_alignment(VerticalAlignment::Center)
    .background(Color::transparent())
    .on_tapped(store::open_search)
    .with_key("buscador")
    .into()
}

/// Capa sobre la ventana con el panel del buscador. El borde de fuera nunca tiene fondo: cerrada
/// no hay nada dentro y los clics pasan a la ventana.
pub fn search_layer(state: &AppState) -> Element {
    if !state.search_open {
        return border(Element::Empty).into();
    }
    // Pulsar fuera del panel lo cierra.
    let dismiss = border(Element::Empty).background(Color::transparent()).on_tapped(store::close_search);
    let window = crate::layout::width();
    let input: Element = match crate::layout::search_width() {
        Some(_) => Element::Empty,
        None => border(search_input(state)).margin(Thickness { left: 0.0, top: 0.0, right: 0.0, bottom: 6.0 }).into(),
    };
    let card = border(vstack((border(input), search_panel(state))))
        .width(760.0_f64.min(window - 24.0))
        .max_height(620.0)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Top)
        .margin(Thickness { left: 0.0, top: 2.0, right: 0.0, bottom: 0.0 })
        .corner_radius(8.0)
        .background(ThemeRef::SolidBackground)
        .border_brush(ThemeRef::SurfaceStroke)
        .border_thickness(Thickness::uniform(1.0))
        .padding(Thickness::uniform(8.0));
    border(grid((dismiss, card))).into()
}

fn search_panel(state: &AppState) -> Element {
    let tab = state.search_tab;
    let query = state.query.trim().to_string();
    let tabs = hstack((
        search_tab_header("Todos", SearchTab::All, tab),
        search_tab_header("Correo", SearchTab::Mail, tab),
        search_tab_header("Archivos", SearchTab::Files, tab),
        search_tab_header("Contactos", SearchTab::Contacts, tab),
    ))
    .spacing(4.0);

    let remote = state.server_search.as_ref().filter(|search| {
        search.query == state.query && search.files_only == (tab == SearchTab::Files) && tab != SearchTab::Contacts
    });
    let search_server: Element = if !query.is_empty() && tab != SearchTab::Contacts {
        let pending = remote.is_some_and(|search| search.pending);
        button(if pending { "Buscando en el servidor…" } else { "Buscar en el servidor" })
            .enabled(!pending && !state.offline && !state.settings.accounts.is_empty())
            .tooltip("Envía la consulta a tus cuentas de correo. Usa cuenta: para limitar dónde buscar.")
            .on_click(store::mail_search::start_server_search)
            .margin(Thickness::xy(12.0, 4.0))
            .into()
    } else {
        Element::Empty
    };

    let local = state.semantic.search.as_ref().filter(|search| search.query == state.query);
    let semantic_available = cfg!(target_arch = "aarch64") && state.settings.smart_inbox.semantic_enabled && !query.is_empty()
        && matches!(tab, SearchTab::All | SearchTab::Mail);
    let search_semantic: Element = if semantic_available {
        let pending = local.is_some_and(|search| search.pending);
        button(if pending { "Buscando por significado…" } else { "Buscar por significado" })
            .enabled(!pending)
            .on_click(store::semantic::start_search)
            .margin(Thickness::xy(12.0, 4.0)).into()
    } else { Element::Empty };

    let mut rows: Vec<Element> = Vec::new();
    if query.is_empty() {
        if matches!(tab, SearchTab::All | SearchTab::Mail) && !state.settings.recent_searches.is_empty() {
            for recent in &state.settings.recent_searches {
                let text = recent.clone();
                rows.push(result_row("\u{E721}", recent, "", move || store::type_search(text.clone())));
            }
        } else {
            rows.push(hint("Busca por texto o combina filtros como de:ana asunto:factura adjunto:sí. También puedes usar para:, texto:, cuenta:, desde: y hasta:."));
        }
    } else {
        let now = Local::now();
        let limit = if tab == SearchTab::All { 4 } else { 10 };
        let mut shown = std::collections::HashSet::new();
        if matches!(tab, SearchTab::All | SearchTab::Mail) {
            let results = mail_results(state, &query, false, limit);
            shown.extend(results.iter().map(|(account, message)| result_identity(account, message)));
            section(&mut rows, "Correo", results.into_iter().map(|(account, message)| {
                mail_result_row(state, account, message, now, false, None)
            }).collect());
        }
        if matches!(tab, SearchTab::All | SearchTab::Files) {
            let results = mail_results(state, &query, true, limit);
            shown.extend(results.iter().map(|(account, message)| result_identity(account, message)));
            section(&mut rows, "Archivos", results.into_iter().map(|(account, message)| {
                mail_result_row(state, account, message, now, true, None)
            }).collect());
        }
        if matches!(tab, SearchTab::All | SearchTab::Contacts) {
            section(&mut rows, "Contactos", contact_results(state, &query, limit));
        }
        if let Some(search) = state.indexed_search.as_ref().filter(|search| search.query == state.query)
            && let Err(error) = &search.result
            && tab != SearchTab::Contacts
        {
            rows.push(hint(error));
        } else if rows.is_empty() && remote.is_none() && !(semantic_available && local.is_some()) {
            let detail = if state.indexed_search.is_none() && tab != SearchTab::Contacts {
                "Buscando en el correo descargado…"
            } else {
                "No hay coincidencias."
            };
            rows.push(hint(detail));
        }
        if semantic_available && let Some(local) = local && !local.pending {
            match &local.result {
                Ok(results) => {
                    let mut unique = std::collections::HashSet::new();
                    let hits = results.iter().filter_map(|hit| {
                        let account = state.settings.accounts.iter().find(|account| account.id == hit.account_id)?;
                        if !store::semantic::enabled_for(&state.settings.smart_inbox, &account.id) { return None; }
                        unique.insert(result_identity(account, &hit.message))
                            .then(|| mail_result_row(state, account, &hit.message, now, false, None))
                    }).collect::<Vec<_>>();
                    if hits.is_empty() {
                        rows.push(hint("El índice local no encontró correos relacionados."));
                    } else {
                        let label = local.engine.map_or_else(|| "Resultados por significado".to_string(),
                            |engine| format!("Resultados por significado · {engine}"));
                        section(&mut rows, &label, hits);
                    }
                    if state.semantic.indexing { rows.push(hint("El índice sigue actualizándose.")); }
                }
                Err(error) => rows.push(hint(error)),
            }
        }
        if let Some(remote) = remote {
            let mut hidden = false;
            let hits: Vec<_> = remote.hits.iter().filter_map(|hit| {
                let account = state.settings.accounts.iter().find(|account| account.id == hit.account_id)?;
                shown.insert(result_identity(account, &hit.message)).then_some((account, &hit.message))
            }).enumerate().filter_map(|(index, (account, message))| {
                if index >= 60 {
                    hidden = true;
                    return None;
                }
                Some(mail_result_row(state, account, message, now, tab == SearchTab::Files, Some(remote.id)))
            }).collect();
            if !hits.is_empty() {
                section(&mut rows, "Resultados del servidor", hits);
            } else if !remote.pending && remote.errors.is_empty() {
                rows.push(hint(if remote.hits.is_empty() { "El servidor no encontró coincidencias." }
                    else { "Los resultados del servidor ya aparecen arriba." }));
            }
            if hidden || remote.has_more {
                rows.push(hint("Hay más resultados. Acota con una cuenta, una fecha o más palabras."));
            }
            rows.extend(remote.errors.iter().map(|error| hint(error)));
        }
        let submit = query.clone();
        rows.push(result_row("\u{E8A4}", &format!("Ver resultados de \u{201C}{query}\u{201D} en la lista"), "Intro", move || {
            store::submit_search(submit.clone())
        }));
    }
    if tab == SearchTab::All {
        let actions = action_rows(state, &query);
        if !actions.is_empty() {
            rows.push(divider().margin(Thickness::xy(4.0, 6.0)).into());
            rows.push(section_title("Acciones"));
            rows.extend(actions);
        }
    }

    vstack((
        tabs,
        border(Element::Empty).height(6.0),
        search_server,
        search_semantic,
        scroll_viewer(vstack(rows).spacing(2.0)).max_height(520.0),
    ))
    .into()
}

fn search_tab_header(label: &str, tab: SearchTab, current: SearchTab) -> Element {
    tab_header(label, tab == current, move || store::set_search_tab(tab))
}

fn hint(text: &str) -> Element {
    text_block(text)
        .foreground(ThemeRef::SecondaryText)
        .wrap()
        .margin(Thickness::xy(12.0, 10.0))
        .into()
}

fn section_title(text: &str) -> Element {
    text_block(text).font_size(14.0).semibold().margin(Thickness { left: 12.0, top: 6.0, right: 0.0, bottom: 2.0 }).into()
}

fn section(rows: &mut Vec<Element>, title: &str, found: Vec<Element>) {
    if found.is_empty() {
        return;
    }
    rows.push(section_title(title));
    rows.extend(found);
}

/// Fila del panel: icono, texto y, a la derecha, un detalle en gris.
fn result_row(icon: &str, title: &str, detail: &str, on_tap: impl Fn() + 'static) -> Element {
    border(
        grid((
            glyph(icon, 16.0).foreground(ThemeRef::SecondaryText),
            text_block(title.to_string())
                .font_size(14.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
            text_block(detail.to_string())
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(2),
        ))
        .columns([GridLength::Pixel(32.0), GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(6.0),
    )
    .padding(Thickness::xy(12.0, 9.0))
    .corner_radius(4.0)
    .background(Color::transparent())
    .on_tapped(on_tap)
    .into()
}

fn mail_results<'a>(state: &'a AppState, query: &str, attachments_only: bool, limit: usize) -> Vec<(&'a MailAccount, &'a MailMessage)> {
    if let Some(indexed) = state.indexed_search.as_ref().filter(|search| search.query == state.query)
        && let Ok(results) = &indexed.result
    {
        return results.iter().filter(|hit| !attachments_only || hit.has_files)
            .filter_map(|hit| {
                let account = state.settings.accounts.iter().find(|account| account.id == hit.account_id)?;
                Some((account, &hit.message))
            }).take(limit).collect();
    }
    let mut rows = Vec::new();
    for account in &state.settings.accounts {
        let Some(mail) = state.mail.get(&account.id) else {
            continue;
        };
        for message in services::search_loaded(&mail.messages, query, attachments_only, limit - rows.len().min(limit)) {
            rows.push((account, message));
        }
        if rows.len() >= limit {
            break;
        }
    }
    rows
}

fn result_identity<'a>(account: &'a MailAccount, message: &'a MailMessage) -> (&'a str, &'a str) {
    let id = if account.provider == AccountProvider::Gmail && !message.remote_id.is_empty() {
        &message.remote_id
    } else {
        &message.id
    };
    (&account.id, id)
}

fn mail_result_row(
    state: &AppState, account: &MailAccount, message: &MailMessage, now: chrono::DateTime<Local>, attachment: bool,
    server_request: Option<u64>,
) -> Element {
    let display_folder = state.find_message(&account.id, &message.id).map_or(message.display_folder(), MailMessage::display_folder);
    let folder = state.mail.get(&account.id).and_then(|mail| {
        mail.folders.iter().find(|folder| folder.id == display_folder)
    }).map_or("Carpeta del servidor", |folder| folder.name.as_str());
    let subject = if message.subject.trim().is_empty() { "(Sin asunto)" } else { message.subject.trim() };
    let title = format!("{} · {}", one_line(subject, 48), one_line(&sender_display_name(&message.sender), 28));
    let detail = format!("{} · {folder} · {}", one_line(&account.label(), 20), services::format_list_date(message.date_epoch, now));
    let (account_id, folder_id, id) = (account.id.clone(), message.folder_id.clone(), message.id.clone());
    result_row(if attachment { "\u{E723}" } else { "\u{E715}" }, &title, &detail, move || {
        if let Some(request) = server_request {
            store::open_server_search_result(request, &account_id, &id);
        } else {
            store::open_search_result(account_id.clone(), folder_id.clone(), id.clone());
        }
    })
}

fn contact_results(state: &AppState, query: &str, limit: usize) -> Vec<Element> {
    let lower = query.to_lowercase();
    state
        .pim
        .values()
        .flat_map(|pim| pim.contacts.iter())
        .filter(|contact| {
            contact.name.to_lowercase().contains(&lower)
                || contact.company.to_lowercase().contains(&lower)
                || contact.emails.iter().any(|email| email.to_lowercase().contains(&lower))
        })
        .take(limit)
        .map(|contact| {
            let id = contact.id.clone();
            let detail = contact.emails.first().cloned().unwrap_or_default();
            result_row("\u{E77B}", &contact.name, &detail, move || store::open_contact_result(id.clone()))
        })
        .collect()
}

/// Acciones del buscador, como en Outlook: escribir parte del nombre las encuentra.
fn action_rows(state: &AppState, query: &str) -> Vec<Element> {
    let spell = if state.settings.spellcheck { "Activada" } else { "Desactivada" };
    let offline = if state.offline { "Activado" } else { "Desactivado" };
    let actions: Vec<(&str, &str, String, Rc<dyn Fn()>)> = vec![
        ("\u{EE56}", "Firmas y plantillas", String::new(), Rc::new(|| store::set_page(AppPage::Signatures))),
        ("\u{E715}", "Bandeja de entrada", String::new(), Rc::new(open_inbox)),
        ("\u{F87B}", "Ortografía y gramática", spell.to_string(), Rc::new(toggle_spellcheck)),
        ("\u{E710}", "Nuevo correo", "Ctrl+N".to_string(), Rc::new(|| {
            store::set_page(AppPage::Mail);
            store::start_compose();
        })),
        ("\u{E895}", "Enviar y recibir todas las carpetas", "F5".to_string(), Rc::new(store::sync_all)),
        ("\u{E709}", "Trabajar sin conexión", offline.to_string(), Rc::new(store::toggle_offline)),
        ("\u{E787}", "Calendario", String::new(), Rc::new(|| store::set_page(AppPage::Calendar))),
        ("\u{E73E}", "Tareas", String::new(), Rc::new(|| store::set_page(AppPage::Tasks))),
        ("\u{E77B}", "Contactos", String::new(), Rc::new(|| store::set_page(AppPage::Contacts))),
        ("\u{E713}", "Configuración", String::new(), Rc::new(|| store::set_page(AppPage::Settings))),
        ("\u{E946}", "Novedades", String::new(), Rc::new(|| open_help(HelpDialog::News))),
    ];
    let lower = query.to_lowercase();
    let matching = actions.into_iter().filter(|(_, label, _, _)| lower.is_empty() || label.to_lowercase().contains(&lower));
    let shown = if lower.is_empty() { 3 } else { 6 };
    matching
        .take(shown)
        .map(|(icon, label, detail, action)| {
            result_row(icon, label, &detail, move || {
                store::close_search();
                action();
            })
        })
        .collect()
}

fn open_inbox() {
    let target = store::read_state(|state| {
        let account = state.selected_account()?;
        let mail = state.mail.get(&account.id)?;
        let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
        Some((account.id.clone(), inbox.id.clone()))
    });
    store::set_page(AppPage::Mail);
    if let Some((account_id, folder_id)) = target {
        store::select_folder(&account_id, &folder_id);
    }
}

fn toggle_spellcheck() {
    let enabled = !store::read_state(|state| state.settings.spellcheck);
    webhost::set_spellcheck(enabled);
    store::set_spellcheck(enabled);
}

fn open_help(dialog: HelpDialog) {
    store::set_page(AppPage::Mail);
    store::show_help_dialog(Some(dialog));
}

// ---------- Cinta ----------

const MAIL_TABS: [(MailTab, &str); 5] = [
    (MailTab::File, "Archivo"),
    (MailTab::Home, "Inicio"),
    (MailTab::SendReceive, "Enviar y recibir"),
    (MailTab::View, "Vista"),
    (MailTab::Help, "Ayuda"),
];

/// Lo que hay en la cinta.
enum RibbonItem {
    Tool(Box<fluent_tools::Tool>),
    Separator,
    /// Control propio, con lo que ocupa. Sin sitio desaparece: lo que hace esta tambien en otro boton.
    Custom(Element, f64),
}

impl From<fluent_tools::Tool> for RibbonItem {
    fn from(tool: fluent_tools::Tool) -> Self {
        Self::Tool(Box::new(tool))
    }
}

/// Hueco entre botones de la cinta.
const RIBBON_SPACING: f64 = 2.0;

/// Cinta de Correo con pestanas, como la simplificada de Office: siempre a la vista salvo que se
/// elija ver solo las pestanas, y adaptada al ancho (textos, iconos y menu `···`).
pub fn mail_ribbon(state: &AppState) -> Element {
    let current = state.mail_tab;
    let tabs_only = state.settings.ribbon_tabs_only;
    let items = match current {
        // Archivo ocupa la vista entera y ya trae su flecha para volver: sin cinta debajo.
        MailTab::File => Vec::new(),
        _ if tabs_only && !state.ribbon_peek => Vec::new(),
        MailTab::Home => home_tools(state),
        MailTab::SendReceive => send_receive_tools(state),
        MailTab::View => view_tools(state),
        MailTab::Help => help_tools(),
    };
    let mut tabs: Vec<Element> = vec![folders_toggle(state)];
    tabs.extend(MAIL_TABS.iter().map(|(tab, label)| {
        let tab = *tab;
        tab_header(label, current == tab, move || store::press_mail_tab(tab))
    }));
    let band: Element = if items.is_empty() {
        Element::Empty
    } else {
        // Margenes de la tarjeta (16), su relleno (12), el borde (2) y la flecha de opciones (40).
        let available = crate::layout::width() - crate::layout::RAIL - 70.0;
        border(
            grid((
                ribbon_tools(items, available, &format!("{current:?}")),
                border(ribbon_options(tabs_only)).vertical_alignment(VerticalAlignment::Center).grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto]),
        )
        .corner_radius(8.0)
        .background(ThemeRef::CardBackground)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .padding(Thickness { left: 0.0, top: 0.0, right: 4.0, bottom: 0.0 })
        .margin(Thickness { left: 8.0, top: 0.0, right: 8.0, bottom: 8.0 })
        .into()
    };
    // Con la cinta recogida, la flecha para recuperarla queda junto a las pestanas.
    let restore: Element = if tabs_only && !state.ribbon_peek { ribbon_options(true) } else { Element::Empty };
    let tab_row = grid((hstack(tabs).spacing(2.0), border(restore).grid_column(1)))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .padding(Thickness { left: 8.0, top: 2.0, right: 12.0, bottom: if tabs_only && !state.ribbon_peek { 6.0 } else { 2.0 } });
    vstack((tab_row, border(band))).into()
}

/// Muestra u oculta las carpetas: en su columna si cabe y, si no, por encima de la lista.
fn folders_toggle(state: &AppState) -> Element {
    let wide = crate::layout::size() == crate::layout::Size::Wide;
    let shown = if wide { !state.settings.hide_folder_pane } else { state.folders_open };
    icon_tool(icons::FOLDERS_PANE, if shown { "Ocultar las carpetas" } else { "Mostrar las carpetas" })
        .on_click(move || if wide { store::toggle_folder_pane() } else { store::toggle_folders_overlay() })
        .into()
}

const RIBBON_ALWAYS: &str = "Mostrar siempre la cinta";
const RIBBON_TABS_ONLY: &str = "Mostrar solo las pestañas";

/// Flecha del final de la cinta, como "Opciones de presentacion de la cinta" de Office.
fn ribbon_options(tabs_only: bool) -> Element {
    icon_tool(icons::CHEVRON_DOWN, "Opciones de la cinta")
        .menu_without_arrow(
            vec![choice(RIBBON_ALWAYS, !tabs_only), choice(RIBBON_TABS_ONLY, tabs_only)],
            |label: String| store::set_ribbon_tabs_only(label == RIBBON_TABS_ONLY),
        )
        .into()
}

/// Los botones que caben, y `···` con el resto.
fn ribbon_tools(mut items: Vec<RibbonItem>, available: f64, scope: &str) -> Element {
    use crate::layout::{Extent, Show, fit_ribbon};

    let extents = |items: &[RibbonItem]| -> Vec<Extent> {
        items
            .iter()
            .map(|item| {
                let extent = match item {
                    RibbonItem::Tool(tool) => tool.extent(),
                    RibbonItem::Separator => Extent { full: 9.0, icon: 9.0 },
                    RibbonItem::Custom(_, width) => Extent { full: *width, icon: *width },
                };
                Extent { full: extent.full + RIBBON_SPACING, icon: extent.icon + RIBBON_SPACING }
            })
            .collect()
    };
    // Lo primero que se sacrifica son los cuadros de texto, antes que los nombres de los botones.
    if extents(&items).iter().map(|item| item.full).sum::<f64>() > available {
        items.retain(|item| !matches!(item, RibbonItem::Custom(..)));
    }
    let show = fit_ribbon(&extents(&items), available, 40.0);
    // Al cambiar el reparto se monta la cinta entera: Reactor desordena los botones si cambian
    // varias claves a la vez.
    let layout_key = format!("cinta:{scope}:{}", show.iter().map(|show| match show { Show::Full => 't', Show::Icon => 'i', Show::Overflow => 'm' }).collect::<String>());

    let mut shown: Vec<Element> = Vec::new();
    let mut separators: Vec<usize> = Vec::new();
    let mut entries: Vec<context_menu::Entry> = Vec::new();
    let mut actions: Vec<(String, Rc<dyn Fn()>)> = Vec::new();
    for (index, (item, show)) in items.into_iter().zip(show).enumerate() {
        match (item, show) {
            (RibbonItem::Separator, Show::Overflow) => {
                if !entries.is_empty() && !matches!(entries.last(), Some(context_menu::Entry::Separator)) {
                    entries.push(context_menu::Entry::Separator);
                }
            }
            (RibbonItem::Tool(tool), Show::Overflow) => {
                let (entry, what) = tool.into_entry();
                entries.push(entry);
                actions.extend(what);
            }
            (RibbonItem::Custom(..), Show::Overflow) => {}
            (RibbonItem::Separator, _) => {
                separators.push(shown.len());
                shown.push(group_separator().with_key(format!("{scope}-{index}")));
            }
            (RibbonItem::Custom(element, _), _) => shown.push(element.with_key(format!("{scope}-{index}"))),
            (RibbonItem::Tool(tool), Show::Icon) => shown.push(tool.compact().build().with_key(format!("{scope}-{index}-icono"))),
            (RibbonItem::Tool(tool), Show::Full) => shown.push(tool.build().with_key(format!("{scope}-{index}"))),
        }
    }
    // Nada que separar al final.
    while separators.last().is_some_and(|index| index + 1 == shown.len()) {
        separators.pop();
        shown.pop();
    }
    while matches!(entries.last(), Some(context_menu::Entry::Separator)) {
        entries.pop();
    }
    if !entries.is_empty() {
        let actions = Rc::new(actions);
        shown.push(
            icon_tool(icons::MORE, "Más opciones")
                .on_click(move || {
                    let actions = actions.clone();
                    context_menu::show(entries.clone(), None, move |label| {
                        if let Some((_, action)) = actions.iter().find(|(name, _)| *name == label) {
                            action();
                        }
                    });
                })
                .build()
                .with_key(format!("{scope}-mas")),
        );
    }
    grid((ribbon_scroller(shown).with_key(layout_key),)).into()
}

fn selection_toggle(state: &AppState) -> fluent_tools::Tool {
    tool(icons::SELECT, "Seleccionar")
        .tooltip("Seleccionar varios")
        .enabled(!state.unified_inbox)
        .checked(state.selection_mode)
        .on_click(store::toggle_selection_mode)
}

fn sync_all_button() -> fluent_tools::Tool {
    tool(icons::SYNC, "Enviar y recibir")
        .tint(context_menu::GREEN)
        .tooltip("Enviar y recibir todas las carpetas (F5)")
        .on_click(store::sync_all)
}

/// Opcion de un menu desplegable: la elegida lleva la marca.
fn choice(label: &str, chosen: bool) -> CommandBarCommandDef {
    if chosen { app_bar_button_icon(label, Symbol::Accept) } else { app_bar_button(label) }
}

fn home_tools(state: &AppState) -> Vec<RibbonItem> {
    let targets = store::shortcut_targets(state);
    let idle = !state.compose.open;
    let any = idle && !targets.is_empty();
    let opened = idle && state.selected_message().is_some();
    let (delete_ids, archive_ids, read_ids, flag_ids, move_ids) = (targets.clone(), targets.clone(), targets.clone(), targets.clone(), targets);
    let snooze_menu = tool(icons::SNOOZE, "Posponer")
        .tint(context_menu::PURPLE)
        .tooltip("Ocultar hasta más tarde: vuelve sin leer y te avisa")
        .enabled(any && state.list_filter != ListFilter::Snoozed)
        .menu(
            store::later::snooze_options(store::later::local_now())
                .into_iter()
                .map(|(label, _)| app_bar_button_icon(label, fluent(icons::SNOOZE)))
                .collect(),
            // El menu puede conservar la funcion de cuando se dibujo: la seleccion se lee al pulsar.
            |label: String| store::later::snooze(store::read_state(store::shortcut_targets), &label),
        );

    let folders: Vec<(String, String)> = state
        .selected_mail()
        .map(|mail| {
            mail.folders
                .iter()
                .filter(|folder| folder.id != state.selected_folder_id)
                .map(|folder| (folder.name.clone(), folder.id.clone()))
                .collect()
        })
        .unwrap_or_default();
    let folder_items = folders.iter().map(|(name, _)| app_bar_button_icon(name.clone(), fluent(icons::FOLDER))).collect();
    let move_menu = tool(icons::MOVE, "Mover").tint(context_menu::BLUE).tooltip("Mover a otra carpeta").enabled(any).menu(folder_items, move |name: String| {
        if let Some((_, id)) = folders.iter().find(|(label, _)| *label == name) {
            store::move_to_folder(move_ids.clone(), id.clone());
        }
    });

    let filter = state.list_filter;
    let filter_menu = tool(icons::FILTER, if filter == ListFilter::All { "Filtro" } else { filter.label() })
        .tooltip("Filtrar la lista")
        .checked(filter != ListFilter::All)
        .menu(ListFilter::ALL.iter().map(|(item, label)| choice(label, *item == filter)).collect(), |label: String| {
            if let Some((item, _)) = ListFilter::ALL.iter().find(|(_, name)| *name == label) {
                store::set_list_filter(*item);
            }
        });

    let people = border(
        auto_suggest_box(state.people_query.clone())
            .placeholder_text("Buscar personas")
            .on_text_changed(store::set_people_query)
            .on_query_submitted(store::search_people),
    )
    .width(180.0)
    .vertical_alignment(VerticalAlignment::Center)
    .margin(Thickness::xy(4.0, 0.0));

    vec![
        tool(icons::EDIT, "Nuevo correo").tooltip("Nuevo correo (Ctrl+N)").filled().on_click(store::start_compose).into(),
        RibbonItem::Separator,
        tool(icons::DELETE, "Eliminar")
            .tint(context_menu::RED)
            .tooltip("Eliminar (Supr)")
            .enabled(any)
            .on_click(move || store::delete_messages(delete_ids.clone()))
            .into(),
        tool(icons::ARCHIVE, "Archivar").tint(context_menu::GREEN).enabled(any).on_click(move || store::archive_messages(archive_ids.clone())).into(),
        move_menu.into(),
        RibbonItem::Separator,
        icon_tool(icons::REPLY, "Responder (Ctrl+R)").tint(context_menu::PURPLE).enabled(opened).on_click(|| store::start_reply(false)).into(),
        icon_tool(icons::REPLY_ALL, "Responder a todos (Ctrl+Mayús+R)").tint(context_menu::PURPLE).enabled(opened).on_click(|| store::start_reply(true)).into(),
        icon_tool(icons::FORWARD, "Reenviar (Ctrl+F)").tint(context_menu::BLUE).enabled(opened).on_click(store::start_forward).into(),
        RibbonItem::Separator,
        tool(icons::READ, "No leído/Leído").tint(context_menu::BLUE).enabled(any).on_click(move || store::toggle_read(read_ids.clone())).into(),
        tool(icons::FLAG, "Marcar")
            .tint(context_menu::ORANGE)
            .tooltip("Marcar para seguimiento o quitar la marca (Insert)")
            .enabled(any)
            .on_click(move || store::toggle_flag(flag_ids.clone()))
            .into(),
        snooze_menu.into(),
        later_menu(state).into(),
        tool(icons::TODAY, BRIEFING)
            .tint(context_menu::BLUE)
            .tooltip("Agenda, correos por responder y avisos de hoy")
            .on_click(store::briefing::open)
            .into(),
        filter_menu.into(),
        RibbonItem::Separator,
        RibbonItem::Custom(people.into(), 188.0),
        icon_tool(icons::ADDRESS_BOOK, "Libreta de direcciones").tint(context_menu::BLUE).on_click(|| store::set_page(AppPage::Contacts)).into(),
        RibbonItem::Separator,
        selection_toggle(state).into(),
        sync_all_button().into(),
    ]
}

/// Lo que espera en el tiempo: envios programados, pospuestos y correos sin respuesta. Pulsar
/// uno lo abre para editarlo, lo devuelve ya a la bandeja o quita el recordatorio.
fn later_menu(state: &AppState) -> fluent_tools::Tool {
    let now = store::later::local_now();
    let later = &state.later;
    let subject = |text: &str| one_line(if text.trim().is_empty() { "(Sin asunto)" } else { text }, 44);
    let mut entries: Vec<(String, &'static str, Box<dyn Fn()>)> = Vec::new();
    for item in &later.scheduled {
        let when = store::later::when_label(item.at, now);
        let failed = if item.last_error.is_empty() { "" } else { " · reintentando" };
        let id = item.id.clone();
        entries.push((format!("Se envía {when}{failed} · {} — editar", subject(&item.draft.subject)), icons::SEND_LATER,
            Box::new(move || store::later::edit_scheduled(&id))));
    }
    for item in &later.snoozed {
        let when = store::later::when_label(item.until, now);
        let (account, message) = (item.account_id.clone(), item.message_id.clone());
        entries.push((format!("Vuelve {when} · {} — devolver ya", subject(&item.subject)), icons::SNOOZE,
            Box::new(move || store::later::unsnooze(&account, &message))));
    }
    for item in &later.waiting {
        let state_text = if item.notified { "Sin respuesta".to_string() } else { format!("Esperando hasta {}", store::later::when_label(item.due, now)) };
        let (sent_at, text) = (item.sent_at, item.subject.clone());
        entries.push((format!("{state_text} · {} — quitar recordatorio", subject(&item.subject)), icons::WAITING,
            Box::new(move || store::later::dismiss_waiting(sent_at, &text))));
    }
    let count = entries.len();
    let items = entries.iter().map(|(label, glyph, _)| app_bar_button_icon(label.clone(), fluent(glyph))).collect();
    let actions: Vec<(String, Box<dyn Fn()>)> = entries.into_iter().map(|(label, _, action)| (label, action)).collect();
    tool(icons::WAITING, if count == 0 { "Más tarde".to_string() } else { format!("Más tarde ({count})") })
        .tooltip("Envíos programados, correos pospuestos y los que esperan respuesta")
        .enabled(count > 0)
        .menu(items, move |label: String| {
            if let Some((_, action)) = actions.iter().find(|(name, _)| *name == label) {
                action();
            }
        })
}

fn send_receive_tools(state: &AppState) -> Vec<RibbonItem> {
    let can_load_more = state.selected_mail().is_some() && !state.offline;
    vec![
        sync_all_button().into(),
        tool(icons::REFRESH, "Actualizar carpeta").enabled(!state.offline).on_click(store::refresh_selected).into(),
        tool(icons::DOWNLOAD, "Descargar más mensajes").enabled(can_load_more).on_click(store::load_more).into(),
        RibbonItem::Separator,
        tool(icons::PROGRESS, "Mostrar progreso").note(store::sync_progress(state)).into(),
        pending_move_menu(state).into(),
        RibbonItem::Separator,
        tool(icons::AIRPLANE, "Trabajar sin conexión").checked(state.offline).on_click(store::toggle_offline).into(),
    ]
}

fn pending_move_menu(state: &AppState) -> fluent_tools::Tool {
    let actions: Vec<_> = state.settings.accounts.iter().flat_map(|account| {
        state.mail.get(&account.id).into_iter().flat_map(move |mail| mail.pending_moves.iter().map(move |item| {
            let subject = if item.message.subject.is_empty() { "(Sin asunto)" } else { item.message.subject.as_str() };
            (format!("{} · {} → {} ({})", one_line(&account.label(), 20), one_line(subject, 42),
                one_line(&item.destination.name, 24), item.sequence), account.id.clone(), item.sequence)
        }))
    }).collect();
    let items = actions.iter().map(|(label, _, _)| app_bar_button_icon(label.clone(), fluent(icons::MOVE))).collect();
    tool(icons::MOVE, "Movimientos pendientes")
        .tooltip("Consultar o quitar movimientos de la cola")
        .enabled(!actions.is_empty())
        .menu(items, move |label| {
            if let Some((_, account, sequence)) = actions.iter().find(|(candidate, _, _)| candidate == &label) {
                store::show_pending_move(account.clone(), *sequence);
            }
        })
}

pub fn pending_move_dialog(state: &AppState) -> Element {
    use crate::storage::mail_db::moves::MoveStatus;

    let item = state.pending_move_detail.as_ref().and_then(|(account, sequence)| {
        state.mail.get(account)?.pending_moves.iter().find(|item| item.sequence == *sequence)
    });
    let text = item.map(|item| {
        let status = match item.status {
            MoveStatus::Queued => "En cola para sincronizar",
            MoveStatus::Sending => "En curso",
            MoveStatus::Review => "Por revisar",
        };
        let detail = if item.detail.is_empty() { String::new() } else { format!("\n{}", item.detail) };
        let review = if item.status == MoveStatus::Review {
            "\nComprueba el buzón antes de repetir el movimiento."
        } else {
            ""
        };
        format!("{}\nDestino: {}\n{status}{detail}{review}", item.message.subject, item.destination.name)
    }).unwrap_or_default();
    ContentDialog::new("Movimiento pendiente")
        .content(text)
        .primary_button_text(if item.is_some_and(|item| item.status != MoveStatus::Sending) { "Quitar de la cola" } else { "" })
        .close_button_text("Cerrar")
        .is_open(item.is_some())
        .on_closed(|result| store::close_pending_move(matches!(result, ContentDialogResult::Primary)))
        .into()
}

fn view_tools(state: &AppState) -> Vec<RibbonItem> {
    let pages = [
        ("Correo", icons::MAIL, AppPage::Mail),
        ("Calendario", icons::CALENDAR, AppPage::Calendar),
        ("Contactos", icons::CONTACT, AppPage::Contacts),
        ("Tareas", icons::TASKS, AppPage::Tasks),
    ];
    let change_view = tool(icons::SWITCH, "Cambiar vista").menu(
        pages.iter().map(|(label, icon, _)| app_bar_button_icon(*label, fluent(icon))).collect(),
        move |label: String| {
            if let Some((_, _, page)) = pages.iter().find(|(name, _, _)| *name == label) {
                store::set_page(*page);
            }
        },
    );

    let sort = state.list_options().sort;
    let arrange = tool(icons::SORT, format!("Organizar por: {}", sort.label())).menu(
        SortBy::ALL.iter().map(|(item, label)| choice(label, *item == sort)).collect(),
        |label: String| {
            if let Some((item, _)) = SortBy::ALL.iter().find(|(_, name)| *name == label) {
                store::set_sort(*item);
            }
        },
    );

    let folders_shown = !state.settings.hide_folder_pane;
    let layout = tool(icons::LAYOUT, "Diseño").menu(
        vec![app_bar_button_icon(
            if folders_shown { "Ocultar panel de carpetas" } else { "Mostrar panel de carpetas" },
            fluent(icons::LAYOUT),
        )],
        |_| store::toggle_folder_pane(),
    );

    let can_show_images = state.settings.html_view && !state.compose.open && state.selected_message().is_some()
        && !state.selected_body_key().is_some_and(|key| state.scam_blocks(&key));
    let html = state.settings.html_view;
    vec![
        change_view.into(),
        RibbonItem::Separator,
        arrange.into(),
        tool(icons::SORT, "Orden inverso").checked(state.settings.sort_reverse).on_click(store::toggle_sort_reverse).into(),
        RibbonItem::Separator,
        tool(icons::DENSITY, "Usar espaciado más estrecho")
            .checked(state.settings.compact_list)
            .on_click(store::toggle_compact_list)
            .into(),
        layout.into(),
        tool(icons::CALENDAR, "Mi día")
            .tooltip("Agenda del día junto al correo; arrastra un correo para agendarlo")
            .checked(state.settings.show_my_day)
            .on_click(store::toggle_my_day)
            .into(),
        RibbonItem::Separator,
        tool(icons::CODE, "Formato HTML").checked(html).on_click(move || store::set_html_view(!html)).into(),
        tool(icons::PICTURES, "Mostrar imágenes").enabled(can_show_images).on_click(store::allow_remote_images).into(),
    ]
}

fn help_tools() -> Vec<RibbonItem> {
    vec![
        tool(icons::HELP, "Ayuda").on_click(|| store::show_help_dialog(Some(HelpDialog::Help))).into(),
        tool(icons::SUPPORT, "Ponerse en contacto con el soporte técnico").on_click(|| store::open_uri(STORE_PRODUCT)).into(),
        tool(icons::REPAIR, "Solucionar problemas")
            .tooltip("Abre la carpeta con el registro de errores")
            .on_click(store::open_data_folder)
            .into(),
        RibbonItem::Separator,
        tool(icons::COMMENT, "Comentarios")
            .tooltip("Valorar Pulse Mail en Microsoft Store")
            .on_click(|| store::open_uri(STORE_REVIEW))
            .into(),
        tool(icons::NEWS, "Novedades").on_click(|| store::show_help_dialog(Some(HelpDialog::News))).into(),
        tool(icons::INFO, "Acerca de").on_click(|| store::show_help_dialog(Some(HelpDialog::About))).into(),
    ]
}

// ---------- Archivo ----------

/// Vista Archivo sobre la lista y el lector, que siguen montados debajo (el lector hace falta para
/// imprimir). Cerrada no tiene fondo y deja pasar los clics.
pub fn backstage_layer(state: &AppState) -> Element {
    if state.mail_tab != MailTab::File {
        return border(Element::Empty).into();
    }
    border(border(backstage(state)).background(ThemeRef::SolidBackground)).into()
}

fn backstage(state: &AppState) -> Element {
    let opened = state.selected_message().is_some();
    let loaded = matches!(state.selected_body(), Some(store::BodyState::Loaded(_)));
    let can_print = loaded && state.settings.html_view;
    let nav = vstack((
        tool(icons::BACK, "").tooltip("Volver al correo").on_click(|| store::set_mail_tab(MailTab::Home)),
        tool(icons::HOME, "Información").wide().checked(true),
        divider().margin(Thickness::xy(12.0, 8.0)),
        tool(icons::MAIL, "Abrir correo EML").wide().on_click(store::pick_eml),
        tool(icons::SAVE, "Guardar como HTML").wide().enabled(opened && loaded).on_click(store::save_message_as),
        tool(icons::SAVE, "Exportar correo EML").wide().enabled(opened && !state.offline).on_click(store::export_eml),
        tool(icons::ATTACH, "Guardar datos adjuntos").wide().enabled(opened && loaded).on_click(store::save_all_attachments),
        tool(icons::PRINT, "Imprimir").wide().enabled(can_print).on_click(|| {
            // La vista previa de impresion sale dentro del lector, que tiene que quedar a la vista.
            store::set_mail_tab(MailTab::Home);
            webhost::print();
        }),
        divider().margin(Thickness::xy(12.0, 8.0)),
        tool(icons::SETTING, "Opciones").wide().on_click(|| store::set_page(AppPage::Settings)),
        tool(icons::CLOSE, "Salir").wide().on_click(crate::tray::quit),
    ))
    .spacing(2.0)
    .padding(Thickness::xy(8.0, 12.0));

    grid((
        border(nav).background(ThemeRef::LayerFill),
        scroll_viewer(account_info(state)).grid_column(1),
    ))
    .columns([GridLength::Pixel(260.0), GridLength::Star(1.0)])
    .into()
}

fn account_info(state: &AppState) -> Element {
    let accounts = &state.settings.accounts;
    let selected = accounts.iter().position(|account| account.id == state.selected_account_id).unwrap_or(0);
    let ids: Vec<String> = accounts.iter().map(|account| account.id.clone()).collect();
    let labels: Vec<String> = accounts
        .iter()
        .map(|account| format!("{}  \u{00B7}  {}", account.from_address(), provider_name(account)))
        .collect();
    let account = accounts.get(selected).cloned();

    let picker = ComboBox::new(labels)
        .selected_index(selected as i32)
        .on_selection_changed(move |index: i32| {
            if let Some(id) = usize::try_from(index).ok().and_then(|index| ids.get(index)) {
                store::select_account(id);
            }
        });

    let settings_tile = {
        let account = account.clone();
        info_tile("\u{E77B}", "Configuración de la cuenta", move || {
            store::open_settings(store::SettingsSection::Accounts);
            if let Some(account) = account.clone() {
                store::form_edit(account);
            }
        })
    };

    vstack((
        text_block("Información de cuentas").font_size(28.0).semibold(),
        border(picker).width(560.0).horizontal_alignment(HorizontalAlignment::Left),
        tool(icons::ADD, "Agregar cuenta").primary().on_click(store::begin_add_account),
        info_card(
            settings_tile,
            "Configuración de la cuenta",
            "Cambia el servidor, el nombre o el inicio de sesión de esta cuenta, o vuelve a conectarla.",
            Element::Empty,
        ),
        info_card(
            info_tile("\u{E90F}", "Herramientas", store::open_data_folder),
            "Configuración del buzón",
            "Libera espacio borrando la copia local del correo; se vuelve a descargar al sincronizar.",
            hstack((
                tool(icons::DELETE, "Vaciar caché local").on_click(store::clear_all_caches),
                tool(icons::FOLDER, "Abrir carpeta de datos").on_click(store::open_data_folder),
                tool(icons::SYNC, "Sincronizar todo").on_click(store::sync_all),
            ))
            .spacing(8.0)
            .into(),
        ),
        info_card(
            info_tile("\u{EA8F}", "Avisos y alertas", || store::open_settings(store::SettingsSection::Notifications)),
            "Avisos y alertas",
            "Elige qué avisos muestra Windows al llegar correo, antes de tus citas y con las tareas del día, y el número sobre el icono de la barra de tareas.",
            Element::Empty,
        ),
    ))
    .spacing(18.0)
    .padding(Thickness { left: 40.0, top: 24.0, right: 40.0, bottom: 24.0 })
    .max_width(1100.0)
    .horizontal_alignment(HorizontalAlignment::Left)
    .into()
}

fn provider_name(account: &MailAccount) -> &'static str {
    match account.provider {
        AccountProvider::Microsoft365 if account.shared_mailbox => "Buzón compartido",
        AccountProvider::Microsoft365 => "Microsoft 365",
        AccountProvider::Gmail => "Gmail",
        AccountProvider::ImapSmtp => "IMAP/SMTP",
    }
}

/// Recuadro grande con icono y texto, como los de la vista Archivo de Outlook.
fn info_tile(icon: &str, label: &str, on_tap: impl Fn() + 'static) -> Element {
    let visual = border(
        vstack((
            glyph(icon, 32.0).foreground(ThemeRef::AccentText).horizontal_alignment(HorizontalAlignment::Center),
            text_block(label.to_string())
                .font_size(14.0)
                .semibold()
                .wrap()
                .horizontal_alignment(HorizontalAlignment::Center),
        ))
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center),
    )
    .width(150.0)
    .height(130.0)
    .padding(Thickness::uniform(10.0))
    .corner_radius(6.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::ControlStroke)
    .border_thickness(Thickness::uniform(1.0));
    // Un boton sutil encima da el resalte al pasar, el foco y la pulsacion de WinUI.
    let hit = button("")
        .subtle()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .automation_name(label.to_string())
        .on_click(on_tap);
    grid((visual, hit)).vertical_alignment(VerticalAlignment::Top).into()
}

fn info_card(tile: Element, title: &str, detail: &str, extra: Element) -> Element {
    let text = vstack((
        text_block(title.to_string()).font_size(20.0).semibold().wrap(),
        text_block(detail.to_string()).font_size(14.0).wrap(),
        extra,
    ))
    .spacing(6.0);
    // Estrecha, el texto va debajo del boton.
    if crate::layout::size() == crate::layout::Size::Narrow {
        return vstack((tile, text)).spacing(8.0).into();
    }
    grid((tile, text.grid_column(1)))
    .columns([GridLength::Auto, GridLength::Star(1.0)])
    .column_spacing(24.0)
    .into()
}

// ---------- Ayuda ----------

const HELP_TEXT: &str = "Atajos de teclado en Correo\n\
Ctrl+N  Nuevo correo\n\
Ctrl+R  Responder  ·  Ctrl+Mayús+R  Responder a todos\n\
Ctrl+F  Reenviar\n\
Ctrl+Q  Marcar como leído  ·  Ctrl+U  Marcar como no leído\n\
Insert  Marcar para seguimiento o quitar la marca\n\
Supr  Eliminar\n\
F5  Enviar y recibir\n\
Ctrl+Intro  Enviar el correo que estás escribiendo\n\n\
En la lista, desliza un correo a la izquierda o a la derecha para eliminarlo o archivarlo (se elige en Configuración).\n\
El buscador de arriba busca en el correo ya descargado de todas tus cuentas, en los adjuntos y en tus contactos.";

/// Novedades, dentro de Configuración › Acerca de.
pub fn news_card() -> Element {
    card(vstack((text_block("Novedades").semibold(), text_block(NEWS_TEXT).foreground(ThemeRef::SecondaryText).wrap())).spacing(6.0)).into()
}

const NEWS_TEXT: &str = "0.2.55\n\
· Al cerrar la ventana, Pulse Mail sigue activo junto al reloj y te avisa del correo nuevo. Desde su icono puedes abrirlo, escribir, sincronizar o salir. Se cambia en Configuración › General, donde también puedes hacer que se inicie con Windows.\n\
· Mueve citas arrastrándolas en las vistas de día, semana y mes, con Deshacer. Si hay invitados, pregunta antes de avisarles.\n\
· Añade o quita invitados al editar un evento.\n\
· Importa archivos .ics desde el calendario: ves lo que traen antes de copiarlo, sin avisar a nadie y sin repetir lo que ya está.\n\
· Escribe las reglas con tus palabras («mueve las facturas de Endesa a la carpeta Luz») y mira a qué correos afectan antes de activarlas.\n\
· Pulse Mail puede ser tu app de correo predeterminada: abre los enlaces de correo de cualquier web y los archivos .eml.\n\n\
0.2.51\n\
· El aviso de un correo nuevo tiene botones para archivarlo o marcarlo como leído sin abrir la ventana.\n\
· Las invitaciones tienen su propio aviso, con la fecha y el lugar, y se contestan ahí mismo. Pulse Mail tiene que estar abierto.\n\n\
0.2.50\n\
· Edita, mueve y borra eventos desde el calendario. En una serie puedes borrar solo una cita o todas.\n\
· Contesta invitaciones con Aceptar, Quizá o Rechazar, desde el calendario o desde el propio correo.\n\
· Cambia el ancho de las cuentas, la lista y el correo arrastrando el hueco que los separa. Se recuerda al volver a abrir; doble clic lo deja como estaba.\n\n\
0.2.49\n\
· Códigos de verificación: cuando llega un correo con un código, el aviso de Windows trae un botón para copiarlo sin abrir el correo. Se busca en tu equipo, sin IA, y no queda en el historial del portapapeles.\n\n\
0.2.48\n\
· Cada tema tiene su color: Factura en rojo, Pedido en naranja, Reunión en verde… y lo puedes cambiar, o quitar, en Configuración › Bandeja inteligente › Colores de las etiquetas. Se ve en la lista y en el correo abierto.\n\n\
0.2.47\n\
· Selección de varios correos: Mayús+clic marca todos los que hay entre dos, Ctrl+clic marca o desmarca uno, y pulsar el título de un día («Hoy», «Ayer»…) marca todos los de ese día. Se archivan, eliminan, marcan como leídos o llevan a No deseado de una vez, también en la bandeja unificada.\n\
· Filtro de correo no deseado que aprende de ti: cada correo que llevas a No deseado, o sacas de ahí, le enseña. Cuando ha visto bastantes, aparta él solo el correo nuevo que se parece mucho, nunca el de alguien a quien has escrito. Se desactiva o se reinicia en Configuración › Bandeja inteligente.\n\
· El tema del correo (Pedido, Newsletter, Factura…) aparece en la lista junto al remitente cuando cabe.\n\
· La conversación se abre con un icono de bocadillos junto al de la etiqueta.\n\n\
0.2.46\n\
· Pestañas como en Outlook: la bandeja se divide en Prioritarios y Otros. Las demás vistas (Todos, Requieren respuesta, Clientes…) vuelven al desactivarlo en Configuración › Bandeja inteligente.\n\
· El correo abierto tiene más sitio: la fecha va junto al remitente, la conversación y la clasificación junto a «Para», y las correcciones de interés, tema, prioridad y remitente están en un solo botón con forma de etiqueta.\n\n\
0.2.45\n\
· Briefing diario: la primera vez que abres Pulse Mail cada mañana ves tus citas y huecos libres, las tareas que vencen, los correos que esperan tu respuesta, los que siguen sin contestarte y los sospechosos. Los boletines sin leer se archivan juntos. Se elige la hora, o se quita, en Configuración › Notificaciones, y «Mi briefing» lo vuelve a abrir. Se prepara en tu equipo, sin IA.\n\n\
0.2.44\n\
· Aviso de estafas: al abrir un correo, Pulse Mail te dice si el remitente se hace pasar por otro, si cambia la cuenta bancaria de siempre o si los enlaces engañan, y por qué lo cree. En los casos graves desactiva los enlaces y las imágenes hasta que digas que es de confianza. Se comprueba en tu equipo, sin IA.\n\n\
0.2.43\n\
· Ya no se repite el aviso «Cambios de lectura pendientes» por correos que se movieron o borraron desde otro sitio.\n\
· Al despertar el equipo, si la red aún no está lista, la sincronización se reintenta a los pocos segundos y no a los cinco minutos.\n\n\
0.2.42\n\
· Resumen de correo: pulsa Últimas 24 h, Sin leer, Por responder o Por revisar para ver sus correos, quitarlos uno a uno o dejar el contador a cero. «Dejar todo a cero» vacía los de todas las cuentas.\n\
· Los contadores ya bajan solos: un correo leído deja de estar por revisar y uno respondido, por responder. Actualizar sincroniza todas las cuentas y se ve la hora de la última vez.\n\
· Los correos antiguos que lees o borras desde el móvil u otro programa también se ponen al día aquí.\n\
· El texto de los avisos largos ya no se corta.\n\n\
0.2.41\n\
· El calendario ya no es solo de Microsoft: también se ve el de Google (Pulse Mail te pedirá permiso una vez) y, por CalDAV, el de iCloud, Fastmail, Yahoo, GMX, Zoho, Nextcloud o tu propio servidor.\n\
· Cada cuenta elige de dónde trae el calendario y dónde guarda las tareas: su proveedor, un servidor CalDAV o este equipo (Configuración › Cuentas › Calendario y tareas).\n\n\
0.2.40\n\
· Al buscar, filtrar o eliminar, la lista ya no descoloca ni esconde correos.\n\n\
0.2.39\n\
· Diseño en tarjetas, con fondos a elegir y la visibilidad que prefieras (Configuración › Apariencia).\n\
· La cinta está siempre a la vista, con iconos de color, y se adapta al ancho: lo que no cabe pasa al botón ···. La flecha del final deja solo las pestañas.\n\
· La ventana puede ser mucho más estrecha: las carpetas se abren por encima y el correo ocupa todo el sitio.\n\
· Los correos sin leer se distinguen mejor, y cada remitente tiene su avatar.\n\
· Las cuentas están en Configuración, que ahora tiene buscador y secciones de Apariencia, Notificaciones y Acerca de.\n\
· Pasar de un correo a otro: flechas arriba y abajo, sin saltos en la lista y con el siguiente ya preparado.\n\n\
0.2.38\n\
· Al pulsar Intro en el buscador, la lista muestra lo encontrado en todas las carpetas y cuentas, también lo que solo está en el servidor. Cada correo dice su cuenta y su carpeta.\n\
· «Todo el correo» o solo la carpeta abierta, con un clic.\n\
· La búsqueda en el servidor pregunta a todas las cuentas a la vez y ya no falla con servidores IMAP que avisan del progreso.\n\n\
0.2.37\n\
· Configuración por secciones, con índice a la izquierda como en la Configuración de Windows.\n\
· «Crear una regla…» lleva directamente a Reglas.\n\
· La cinta de redacción se desplaza con la rueda del ratón cuando la ventana es estrecha.\n\n\
0.2.36\n\
· Respuestas automáticas para cuando estés fuera, por cuenta y con fechas opcionales (Configuración).\n\
· Menú del botón derecho renovado: iconos, atajos de teclado y Posponer. Con el dedo, las opciones se separan más.\n\n\
0.2.35\n\
· Reglas: mueve, archiva o marca como leído el correo que llega según remitente o asunto (Configuración › Reglas).\n\
· Bloquear remitente: botón derecho en un correo › Remitente; su correo va a No deseado.\n\n\
0.2.34\n\
· Plantillas: guarda un correo como plantilla e insértala desde el redactor o escribiendo /nombre y Tab.\n\
· Las plantillas rellenan {nombre}, {mi_nombre} y {fecha}. Se gestionan en Firmas y plantillas.\n\n\
0.2.33\n\
· Posponer: el correo desaparece y vuelve sin leer a la hora elegida, con aviso.\n\
· Enviar más tarde: programa el envío desde el redactor.\n\
· Recordar: te avisa si nadie responde a un correo en 1, 3 o 7 días.\n\
· Todo lo pendiente está en el botón Más tarde de Inicio.\n\n\
0.2.32\n\
· Marca correos para seguimiento (Insert) y filtra los marcados; se sincroniza con Outlook, Gmail e IMAP.\n\
· Deshacer envío: el correo espera unos segundos antes de salir (se ajusta en Configuración).\n\
· Cada cuenta puede tener su firma, y cambia sola al cambiar el remitente.\n\
· Reenviar incluye los adjuntos del original. Iconos de respondido y reenviado en las cuentas Microsoft.\n\
· La lista ya no deja de responder a los clics tras ciertos cambios.\n\n\
0.2.31\n\
· Calendario rediseñado: vista de año, alta rápida en lenguaje natural y conjuntos de calendarios.\n\n\
0.2.25\n\
· Separa Interesantes y Otros, enseña tus preferencias y autoriza el autoarchivo por remitente.\n\n\
0.2.24\n\
· Clasifica correo descargado y busca por significado con MiniLM-v2 en la NPU.\n\n\
0.2.23\n\
· Diagnóstico local de MiniLM-v2 en la NPU Qualcomm desde Configuración.\n\n\
0.2.22\n\
· Abre Conversación para recuperar del servidor los mensajes del hilo.\n\n\
0.2.21\n\
· Archiva, mueve y manda a la papelera sin conexión. Revisa la cola en Enviar y recibir.\n\n\
0.2.20\n\
· Busca correos antiguos en el servidor desde el buscador.\n\n\
0.2.19\n\
· Pon un logo propio a cada cuenta desde su menú (⋯): Cambiar logo… / Quitar logo.\n\n\
0.2.18\n\
· Las cuentas pasan a la barra de navegación de la izquierda, con los círculos completos.\n\n\
0.2.17\n\
· Barra de cuentas a la izquierda, como en Outlook para Mac: todas juntas o una sola.\n\
· Elige el color de cada cuenta en su menú (⋯).\n\
· Una @ marca los correos en los que te mencionan.\n\
· Reacciona con emoji a un correo (se ve como reacción en Gmail).\n\
· Mi día (Vista): agenda junto al correo; arrastra un correo a un día para agendarlo como tarea.\n\
· Prioritarios y Otros, ahora como interruptor.\n\n\
0.2.16\n\
· Arrastra archivos desde el Explorador a cualquier parte del correo que estás redactando.\n\
· Arrastra un adjunto de un correo a otro o al Explorador, o usa «Adjuntar a mi correo» en su menú.\n\
· Los correos abiertos en su ventana muestran sus adjuntos.\n\
· Al enviar, un aviso dice si falta el destinatario o el asunto; sin asunto puedes enviar igualmente.\n\
· Opciones: confirmación de entrega y confirmación de lectura con casillas.\n\n\
0.2.15\n\
· Buzones compartidos de Microsoft 365 (info@, ventas@…): se añaden en Cuentas y se abren con tu propia cuenta.\n\
· Cada redacción conserva su remitente aunque cambies de cuenta en la ventana principal.\n\n\
0.2.14\n\
· Aviso de correo sin leer en la barra de tareas como el de Outlook, nítido a cualquier escala.\n\
· Corregido: la marca de la pestaña en la redacción y «Nuevo correo» tras cerrar la ventana de redacción.\n\n\
0.2.13\n\
· Redacción en ventana propia (botón junto a las pestañas) y doble clic en un correo para abrirlo aparte.\n\
· Cinta más limpia: en una sola línea, sin barra de desplazamiento ni botones repetidos.\n\
· Enviar, arriba a la izquierda de la cinta de redacción.\n\
· Para, CC y CCO sugieren contactos y direcciones ya usadas; al elegir una se separa con ;.\n\n\
0.2.12\n\
· Botones al estilo del Windows Community Toolkit: iconos finos, resalte suave al pasar y opciones activas marcadas sin bloques de color.\n\n\
0.2.11\n\
· Buscador en la barra de título con panel de resultados: correo, archivos, contactos y acciones.\n\
· Cinta como la de Outlook: Archivo, Inicio, Enviar y recibir, Vista y Ayuda.\n\
· Mover a cualquier carpeta, filtro de no leídos y con adjuntos, organizar por fecha, remitente o asunto, orden inverso y espaciado estrecho.\n\
· Trabajar sin conexión, mostrar el progreso de la sincronización y descargar más mensajes.\n\
· Archivo: información de cuentas, guardar el mensaje, guardar todos los adjuntos e imprimir.\n\
· Menús con iconos.\n\n\
0.2.9\n\
· Avisos de Windows al llegar correo, antes de las citas y con las tareas del día.\n\
· Número de no leídos sobre el icono de la barra de tareas.\n\
· Número de versión en Configuración.\n\n\
0.2.7 y 0.2.8\n\
· Arreglado el panel de lectura que se quedaba en blanco o mostraba restos al descartar o borrar.";

pub fn help_dialog(state: &AppState) -> Element {
    let dialog = state.help_dialog;
    let (title, text) = match dialog {
        Some(HelpDialog::Help) | None => ("Ayuda de Pulse Mail", HELP_TEXT.to_string()),
        Some(HelpDialog::News) => ("Novedades", NEWS_TEXT.to_string()),
        Some(HelpDialog::About) => (
            "Acerca de Pulse Mail",
            format!(
                "{}\n\nCorreo, calendario, tareas y contactos para Windows.\nTu correo se guarda solo en este equipo y en tus propios servidores de correo.",
                build_label()
            ),
        ),
    };
    ContentDialog::new(title)
        .content(text)
        .close_button_text("Cerrar")
        .is_open(dialog.is_some())
        .on_closed(|_: ContentDialogResult| store::show_help_dialog(None))
        .into()
}
