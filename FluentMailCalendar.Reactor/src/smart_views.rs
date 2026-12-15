//! Vistas de la bandeja inteligente: pestanas del Split Inbox, marca discreta en la fila,
//! clasificacion con su motivo en el lector y ajustes.

use windows_reactor::*;

use crate::intelligence::rules::Category;
use crate::intelligence::smart_inbox::{ConversationStatus, Priority, SmartEmailAnalysis, Source};
use crate::intelligence::smart_inbox::interest::Interest;
use crate::store::{
    AppState,
    interest,
    smart::{self, SenderRule},
};
use crate::{card, fluent, notice_bar};

fn note(text: impl Into<String>) -> TextBlock {
    text_block(text.into()).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap()
}

fn tab(id: String, name: &str, count: usize, active: bool) -> Element {
    let label = if count > 0 { format!("{name}  {count}") } else { name.to_string() };
    let text = text_block(label).font_size(13.0);
    border(if active { text.semibold().foreground(Color::rgb(0xFF, 0xFF, 0xFF)) } else { text.foreground(ThemeRef::PrimaryText) })
        .padding(Thickness::xy(12.0, 5.0))
        .corner_radius(14.0)
        .background(if active { BrushBinding::from(ThemeRef::Accent) } else { BrushBinding::from(ThemeRef::ControlFillSecondary) })
        .tooltip(if count > 0 { format!("{count} sin leer") } else { String::new() })
        .on_tapped({
            let id = id.clone();
            move || smart::set_view(&id)
        })
        .into()
}

/// Pestanas del Split Inbox sobre la lista. `None` si no aplica (otra carpeta o desactivado).
pub fn view_tabs(state: &AppState) -> Option<Element> {
    if !state.smart_view_active() {
        return None;
    }
    let current = state.current_view_id();
    let counts = smart::view_counts(state);
    // La fila entera se monta de nuevo si cambia la vista activa o algun contador: el fondo de tema
    // no se repinta, y sustituir pestañas sueltas con clave las dejaba sin responder a los toques
    // (windows-reactor).
    let row_key = counts.iter().fold(format!("vistas:{current}"), |key, (id, _, count)| format!("{key}:{id}={count}"));
    let tabs: Vec<Element> = counts
        .into_iter()
        .map(|(id, name, count)| {
            let active = id == current;
            tab(id, &name, count, active)
        })
        .collect();
    // El anillo esta siempre y solo se activa: meterlo y sacarlo junto a las pestanas dejaba a
    // estas sin responder a los toques (windows-reactor).
    let status: Element = ProgressRing { is_active: state.smart.processing, ..ProgressRing::indeterminate() }
        .width(14.0)
        .height(14.0)
        .vertical_alignment(VerticalAlignment::Center)
        .into();
    Some(
        vstack((
            // La barra de desplazamiento de WinUI aparece encima del contenido al pasar el raton y se
            // quedaba con los clics de la mitad baja de las pestañas: abajo tiene su propio carril.
            scroll_viewer(
                hstack((hstack(tabs).spacing(6.0).with_key(row_key), status))
                    .spacing(8.0)
                    .padding(Thickness { left: 0.0, top: 0.0, right: 0.0, bottom: 12.0 }),
            )
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Disabled),
            notice_bar(&state.smart.notice),
        ))
        .spacing(6.0)
        .into(),
    )
}

/// Marca de la fila: prioridad alta y si piden respuesta. Nada para lo normal, para no hacer ruido.
pub fn row_mark(analysis: Option<&SmartEmailAnalysis>) -> Option<(String, String)> {
    let analysis = analysis?;
    let topics: Vec<&str> = analysis.categories.iter().map(|category| category.label()).collect();
    let tooltip = format!(
        "{} · {} · prioridad {}\n{}",
        topics.join(", "),
        analysis.status.label(),
        analysis.priority.label().to_lowercase(),
        analysis.reason()
    );
    let glyph = match (analysis.priority >= Priority::High, analysis.status == ConversationStatus::RequiresReply) {
        (true, _) => "\u{E8C9}",
        (false, true) => "\u{E97A}",
        _ => return None,
    };
    Some((glyph.to_string(), tooltip))
}

fn chip(text: impl Into<String>) -> Element {
    border(text_block(text.into()).font_size(12.0))
        .padding(Thickness::xy(8.0, 2.0))
        .corner_radius(10.0)
        .background(ThemeRef::ControlFillSecondary)
        .into()
}

/// Linea bajo la cabecera del mensaje: como se ha clasificado, por que, y como corregirlo.
pub fn reader_line(state: &AppState) -> Element {
    if !state.settings.smart_inbox.enabled {
        return Element::Empty;
    }
    let Some((account, message)) = state.selected_account().zip(state.selected_message()) else { return Element::Empty };
    let manual = state.manual_interest(account, message);
    let (account_id, message_id) = (account.id.clone(), message.id.clone());
    // En un lector estrecho los botones se quedan en su icono: con texto tapaban la clasificacion.
    let compact = crate::layout::reader_width(state.settings.hide_folder_pane, state.settings.show_my_day) < 800.0;
    let fit = |tool: fluent::Tool| if compact { tool.compact() } else { tool };
    let interest_menu = fit(fluent::tool("\u{E734}", "Interés"))
        .tooltip("Marca este mensaje para afinar Interesantes y Otros")
        .text_menu(["Interesante", "No me interesa", "Quitar marca"].into_iter().map(menu_item).collect(), move |label: String| {
            let value = match label.as_str() {
                "Interesante" => Some(Interest::Interesting),
                "No me interesa" => Some(Interest::Other),
                "Quitar marca" => None,
                _ => return,
            };
            interest::mark_message(&account_id, &message_id, value);
        })
        .build();
    let Some(analysis) = state.selected_analysis() else { return interest_menu };
    let mut chips: Vec<Element> = analysis.categories.iter().map(|category| chip(category.label())).collect();
    chips.push(chip(analysis.status.label()));
    chips.push(chip(format!("Prioridad {}", analysis.priority.label().to_lowercase())));
    if let Some(value) = manual {
        chips.push(chip(value.label()));
    } else if let Some(value) = state.learned_interest(account, message).filter(|value| *value == state.message_interest(account, message)) {
        chips.push(chip(format!("{} · sugerido", value.label())));
    }

    let topic_menu = fit(fluent::tool("\u{E8EC}", "Tema"))
        .tooltip("Corregir el tema de este correo")
        .text_menu(
            Category::ALL.iter().map(|category| menu_item(category.label())).collect(),
            |label: String| {
                if let Some(category) = Category::ALL.into_iter().find(|category| category.label() == label) {
                    smart::correct_category(category);
                }
            },
        )
        .build();
    let priority_menu = fit(fluent::tool("\u{E8C9}", "Prioridad"))
        .tooltip("Corregir la prioridad de este correo")
        .text_menu(
            Priority::ALL.iter().map(|priority| menu_item(priority.label())).collect(),
            |label: String| {
                if let Some(priority) = Priority::ALL.into_iter().find(|priority| priority.label() == label) {
                    smart::correct_priority(priority);
                }
            },
        )
        .build();
    const SENDER_ITEMS: [&str; 7] = [
        "Remitente VIP",
        "Nunca requiere respuesta",
        "Este remitente es cliente",
        "Este remitente es proveedor",
        "Todo su dominio es cliente",
        "Todo su dominio es proveedor",
        "Autoarchivar próximos correos…",
    ];
    let sender_menu = fit(fluent::tool("\u{E77B}", "Remitente"))
        .tooltip("Aprender de este remitente: se aplica a todo lo que envíe, también a lo ya recibido")
        .text_menu(SENDER_ITEMS.iter().map(|item| menu_item(*item)).collect(), |label: String| {
            match label.as_str() {
                "Remitente VIP" => smart::prefer_sender(SenderRule::Vip, false),
                "Nunca requiere respuesta" => smart::prefer_sender(SenderRule::NoReply, false),
                "Este remitente es cliente" => smart::prefer_sender(SenderRule::Category(Category::Clientes), false),
                "Este remitente es proveedor" => smart::prefer_sender(SenderRule::Category(Category::Proveedores), false),
                "Todo su dominio es cliente" => smart::prefer_sender(SenderRule::Category(Category::Clientes), true),
                "Todo su dominio es proveedor" => smart::prefer_sender(SenderRule::Category(Category::Proveedores), true),
                "Autoarchivar próximos correos…" => interest::request_archive_rule(),
                _ => {}
            }
        })
        .build();
    let undo: Element = if analysis.manually_overridden {
        fit(fluent::tool("\u{E7A7}", "Deshacer corrección")).on_click(smart::reset_correction).build()
    } else {
        Element::Empty
    };

    let origin = match analysis.source {
        Source::User => "por ti".to_string(),
        Source::Rules => format!("por reglas, confianza orientativa {:.0} %", analysis.confidence * 100.0),
        Source::LocalMl | Source::LocalLlm => "por un modelo local".to_string(),
        Source::CloudLlm => "por un modelo remoto".to_string(),
    };
    vstack((
        grid((
            hstack(chips).spacing(6.0).vertical_alignment(VerticalAlignment::Center),
            // Con clave: quitar un hijo junto a botones con menú falla en windows-reactor (E_BOUNDS),
            // así que la barra se monta de nuevo cuando aparece o desaparece «Deshacer».
            hstack((interest_menu, topic_menu, priority_menu, sender_menu, undo))
                .spacing(2.0)
                .with_key(format!("correccion:{}:{compact}", analysis.manually_overridden))
                .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(8.0),
        note(format!("Clasificado {origin}. {}", analysis.reason())),
    ))
    .spacing(4.0)
    .into()
}

pub fn archive_rule_dialog(state: &AppState) -> Element {
    let prompt = state.smart.archive_prompt.as_ref();
    ContentDialog::new("¿Autoarchivar el correo nuevo de este remitente?")
        .content(prompt.map(|rule| format!("Los mensajes nuevos de {} en {} podrán ir a Archivo. Se conservan en la bandeja los marcados como interesantes, los de prioridad alta y los pendientes de respuesta o acción. Puedes quitar la regla en Lo aprendido.",
            rule.sender, rule.account.label())).unwrap_or_default())
        .primary_button_text("Activar autoarchivo")
        .close_button_text("Cancelar")
        .is_open(prompt.is_some())
        .on_closed(|result| interest::close_archive_rule(matches!(result, ContentDialogResult::Primary)))
        .into()
}

pub fn settings_card(state: &AppState) -> Element {
    let smart = &state.settings.smart_inbox;
    let mut rows: Vec<Element> = vec![
        text_block("Bandeja inteligente").semibold().into(),
        note("Separa Interesantes y Otros con tus marcas, reglas y ejemplos guardados en el equipo. Activa el autoarchivo para cada remitente desde un correo.")
        .into(),
        ToggleSwitch::new(smart.enabled).header("Activar la bandeja inteligente").on_toggled(smart::set_enabled).into(),
    ];
    if !smart.enabled {
        return card(vstack(rows).spacing(8.0)).into();
    }
    rows.push(ToggleSwitch::new(smart.start_with_interesting).header("Empezar en Interesantes")
        .on_toggled(interest::set_default).into());
    rows.push(text_block("Pestañas").semibold().margin(Thickness { left: 0.0, top: 8.0, right: 0.0, bottom: 0.0 }).into());
    let last = smart.views.len().saturating_sub(1);
    for (index, view) in smart.views.iter().enumerate() {
        let id = view.id.clone();
        let fixed = view.id == "all";
        rows.push(
            grid((
                text_box(view.name.clone())
                    .on_text_changed({
                        let id = id.clone();
                        move |value: String| smart::rename_view(id.clone(), value)
                    }),
                fluent::icon_tool("\u{E74A}", "Subir")
                    .enabled(index > 0)
                    .on_click({
                        let id = id.clone();
                        move || smart::move_view(id.clone(), -1)
                    })
                    .build()
                    .grid_column(1),
                fluent::icon_tool("\u{E74B}", "Bajar")
                    .enabled(index < last)
                    .on_click({
                        let id = id.clone();
                        move || smart::move_view(id.clone(), 1)
                    })
                    .build()
                    .grid_column(2),
                check_box(!view.hidden)
                    .content("Visible")
                    .enabled(!fixed)
                    .on_checked(move |visible: bool| smart::set_view_visible(id.clone(), visible))
                    .grid_column(3),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto, GridLength::Auto])
            .column_spacing(6.0)
            .into(),
        );
        if view.id.starts_with("custom-") {
            rows.push(custom_view_filter(view));
        }
    }
    rows.push(button("Añadir vista personalizada").on_click(smart::add_view).into());

    rows.push(text_block("Lo aprendido").semibold().margin(Thickness { left: 0.0, top: 8.0, right: 0.0, bottom: 0.0 }).into());
    let marked: usize = state.smart.feedback.values().map(|feedback| feedback.len()).sum();
    if marked > 0 { rows.push(note(format!("{marked} correos marcados por interés. Puedes quitar una marca desde el correo.")).into()); }
    if state.smart.preferences.is_empty() {
        rows.push(note("Aún nada. En un correo, usa Remitente para marcar VIP, clientes o proveedores.").into());
    }
    for preference in state.smart.preferences.iter() {
        let id = preference.id;
        let account = state
            .settings
            .accounts
            .iter()
            .find(|account| account.id == preference.account_id)
            .map(|account| account.email.clone())
            .unwrap_or_else(|| "todas las cuentas".into());
        rows.push(
            grid((
                text_block(format!("{} ({account})", preference.describe())).wrap().vertical_alignment(VerticalAlignment::Center),
                button("Quitar").on_click(move || smart::delete_preference(id)).grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(8.0)
            .into(),
        );
        if preference.auto_archive.is_some() {
            rows.push(button("Desactivar autoarchivo").on_click(move || interest::disable_archive_rule(id)).into());
        }
    }
    rows.push(button("Borrar todo lo aprendido y las correcciones").on_click(smart::forget_everything).into());
    card(vstack(rows).spacing(8.0)).into()
}

fn custom_view_filter(view: &crate::intelligence::smart_inbox::views::SmartView) -> Element {
    use crate::intelligence::smart_inbox::{ConversationStatus as Status, Priority};

    let statuses = [Status::RequiresReply, Status::RequiresAction, Status::PendingReview, Status::InformationalOnly, Status::Resolved];
    let selection = |index: Option<usize>| index.map_or(0, |index| index as i32 + 1);
    let item = |index: i32| index.checked_sub(1).and_then(|index| usize::try_from(index).ok());
    let category_id = view.id.clone();
    let status_id = view.id.clone();
    let priority_id = view.id.clone();
    let unread_id = view.id.clone();
    let remove_id = view.id.clone();
    let category = selection(Category::ALL.iter().position(|choice| view.filter.categories_any.contains(choice)));
    let status = selection(statuses.iter().position(|choice| view.filter.statuses_any.contains(choice)));
    let priority = selection(Priority::ALL.iter().position(|choice| Some(*choice) == view.filter.min_priority));

    vstack((
        grid((
            ComboBox::new(std::iter::once("Cualquier tema").chain(Category::ALL.iter().map(|value| value.label())))
                .header("Tema")
                .selected_index(category)
                .on_selection_changed(move |index| smart::update_custom_view(&category_id, |filter| {
                    filter.categories_any = item(index).and_then(|index| Category::ALL.get(index).copied()).into_iter().collect();
                })),
            ComboBox::new(std::iter::once("Cualquier estado").chain(statuses.iter().map(|value| value.label())))
                .header("Estado")
                .selected_index(status)
                .on_selection_changed(move |index| smart::update_custom_view(&status_id, |filter| {
                    filter.statuses_any = item(index).and_then(|index| statuses.get(index).copied()).into_iter().collect();
                }))
                .grid_column(1),
            ComboBox::new(std::iter::once("Cualquier prioridad").chain(Priority::ALL.iter().map(|value| value.label())))
                .header("Prioridad mínima")
                .selected_index(priority)
                .on_selection_changed(move |index| smart::update_custom_view(&priority_id, |filter| {
                    filter.min_priority = item(index).and_then(|index| Priority::ALL.get(index).copied());
                }))
                .grid_column(2),
        )).columns([GridLength::Star(1.0); 3]).column_spacing(6.0),
        hstack((
            check_box(view.filter.unread_only)
                .content("Solo no leídos")
                .on_checked(move |value| smart::update_custom_view(&unread_id, |filter| filter.unread_only = value)),
            button("Quitar vista").on_click(move || smart::remove_custom_view(&remove_id)),
        )).spacing(8.0),
    )).spacing(3.0).padding(Thickness::xy(8.0, 4.0)).into()
}
