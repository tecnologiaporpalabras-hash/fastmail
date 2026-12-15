//! Tareas y Contactos (el calendario esta en `calendar_views.rs`). Ocupan todo el ancho: panel lateral fijo y contenido elastico,
//! como Fantastical, Todoist o la libreta de Outlook.

use super::*;
use crate::planner;
use crate::store::TaskView;
use chrono::{Datelike, NaiveDate};

const NOW_RED: Color = Color { a: 255, r: 0xC4, g: 0x2B, b: 0x1C };
const WHITE: Color = Color { a: 255, r: 0xFF, g: 0xFF, b: 0xFF };

pub(crate) fn today() -> NaiveDate {
    Local::now().date_naive()
}

pub(crate) fn tint(color: Color, alpha: u8) -> Color {
    Color { a: alpha, ..color }
}

/// Boton plano sin borde que ocupa su celda, para elementos de navegacion.
pub(crate) fn pane_item(content: impl Into<Element>, selected: bool, on_tap: impl Fn() + 'static) -> Element {
    border(content)
        .padding(Thickness::xy(10.0, 6.0))
        .corner_radius(6.0)
        .background(if selected { BrushBinding::from(ThemeRef::ControlFillSecondary) } else { BrushBinding::from(Color::transparent()) })
        .on_tapped(on_tap)
        .into()
}

pub(crate) fn side_panel(content: impl Into<Element>) -> Element {
    border(content)
        .background(ThemeRef::LayerFill)
        .border_brush(ThemeRef::DividerStroke)
        .border_thickness(Thickness { left: 0.0, top: 0.0, right: 1.0, bottom: 0.0 })
        .into()
}

/// Numero de dia; hoy va en un circulo de color, como en todos los calendarios.
pub(crate) fn day_number(day: NaiveDate, size: f64, dimmed: bool) -> Element {
    let is_today = day == today();
    let number = line(day.day().to_string())
        .font_size(size * 0.45)
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center);
    let number = if is_today {
        number.semibold().foreground(WHITE)
    } else if dimmed {
        number.foreground(ThemeRef::TertiaryText)
    } else {
        number
    };
    border(number)
        .width(size)
        .height(size)
        .corner_radius(size / 2.0)
        .background(if is_today { BrushBinding::from(ThemeRef::Accent) } else { BrushBinding::from(Color::transparent()) })
        .into()
}

// ---------- Tareas ----------

pub fn tasks_view(state: &AppState) -> Element {
    if !state.settings.accounts.iter().any(crate::connectors::supports_tasks) {
        return empty_state("Tareas", "Ninguna cuenta tiene tareas. Elige en Configuración › Cuentas si quieres guardarlas en un servidor CalDAV o en este equipo.")
            .margin(Thickness::uniform(24.0))
            .into();
    }
    grid((side_panel(tasks_sidebar(state)), tasks_main(state).grid_column(1)))
        .columns([GridLength::Pixel(crate::layout::side_column(250.0)), GridLength::Star(1.0)])
        .into()
}

/// Tareas con su cuenta, en el orden de las cuentas y de las listas.
pub(crate) fn all_tasks(state: &AppState) -> Vec<(String, String, TaskItem)> {
    let mut found = Vec::new();
    for account in &state.settings.accounts {
        let Some(pim) = state.pim.get(&account.id) else {
            continue;
        };
        for list in &pim.lists {
            for task in pim.tasks.iter().filter(|task| task.list_id == list.id) {
                found.push((account.id.clone(), list.name.clone(), task.clone()));
            }
        }
    }
    found
}

fn in_view(view: &TaskView, account_id: &str, task: &TaskItem) -> bool {
    match view {
        TaskView::Upcoming => true,
        TaskView::Today => task.due.is_some_and(|due| due <= today()),
        TaskView::List { account_id: account, list_id } => account == account_id && list_id == &task.list_id,
    }
}

fn tasks_sidebar(state: &AppState) -> Element {
    let tasks = all_tasks(state);
    let pending = |view: &TaskView| tasks.iter().filter(|(account, _, task)| !task.completed && in_view(view, account, task)).count();
    let entry = |icon: &str, name: String, view: TaskView| -> Element {
        let count = pending(&view);
        let selected = state.task_view == view;
        pane_item(
            grid((
                glyph(icon, 15.0).foreground(ThemeRef::AccentText).vertical_alignment(VerticalAlignment::Center),
                line(name).vertical_alignment(VerticalAlignment::Center).grid_column(1),
                line(if count > 0 { count.to_string() } else { String::new() })
                    .font_size(12.0)
                    .foreground(ThemeRef::TertiaryText)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(2),
            ))
            .columns([GridLength::Pixel(22.0), GridLength::Star(1.0), GridLength::Auto])
            .column_spacing(8.0),
            selected,
            move || store::set_task_view(view.clone()),
        )
    };
    let mut items: Vec<Element> = vec![
        entry("\u{E787}", "Próximas".to_string(), TaskView::Upcoming),
        entry("\u{E8D1}", "Hoy".to_string(), TaskView::Today),
    ];
    for account in &state.settings.accounts {
        let Some(pim) = state.pim.get(&account.id) else {
            continue;
        };
        if pim.lists.is_empty() {
            continue;
        }
        items.push(
            line(account.label())
                .font_size(12.0)
                .semibold()
                .foreground(ThemeRef::TertiaryText)
                .margin(Thickness { left: 10.0, top: 14.0, right: 0.0, bottom: 2.0 })
                .into(),
        );
        for list in &pim.lists {
            items.push(entry(
                "\u{EA37}",
                list.name.clone(),
                TaskView::List { account_id: account.id.clone(), list_id: list.id.clone() },
            ));
        }
    }
    let loading = state.pim.values().any(|pim| pim.loading);
    let progress: Element =
        if loading { ProgressRing::indeterminate().width(18.0).height(18.0).into() } else { Element::Empty };
    scroll_viewer(
        vstack((
            vstack(items).spacing(1.0),
            hstack((
                fluent::tool(icons::SYNC, "Actualizar").enabled(!loading).on_click(store::load_tasks_and_contacts).build(),
                progress,
            ))
            .spacing(8.0)
            .margin(Thickness { left: 0.0, top: 12.0, right: 0.0, bottom: 0.0 }),
        ))
        .padding(Thickness::uniform(10.0)),
    )
    .into()
}

fn view_title(state: &AppState) -> String {
    match &state.task_view {
        TaskView::Upcoming => "Próximas".to_string(),
        TaskView::Today => "Hoy".to_string(),
        TaskView::List { account_id, list_id } => state
            .pim
            .get(account_id)
            .and_then(|pim| pim.lists.iter().find(|list| &list.id == list_id))
            .map_or_else(|| "Lista".to_string(), |list| list.name.clone()),
    }
}

fn quick_add(state: &AppState) -> Element {
    let targets = state.task_targets();
    let can_add = !targets.is_empty() && !state.new_task_title.trim().is_empty();
    let list_picker: Element = if targets.len() > 1 && !matches!(state.task_view, TaskView::List { .. }) {
        ComboBox::new(targets.iter().map(|target| target.label.clone()))
            .selected_index(state.task_target.min(targets.len() - 1) as i32)
            .on_selection_changed(store::set_task_target)
            .grid_column(3)
            .into()
    } else {
        Element::Empty
    };
    border(
        grid((
            glyph("\u{E710}", 15.0).foreground(ThemeRef::AccentText).vertical_alignment(VerticalAlignment::Center),
            text_box(state.new_task_title.clone())
                .placeholder_text("Añadir tarea")
                .on_text_changed(store::set_new_task_title)
                .grid_column(1),
            ComboBox::new(planner::DUE_CHOICES.iter().map(|choice| choice.to_string()))
                .selected_index(state.new_task_due as i32)
                .on_selection_changed(store::set_new_task_due)
                .grid_column(2),
            list_picker,
            button("Añadir").accent().enabled(can_add).on_click(store::add_task).grid_column(4),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto, GridLength::Auto, GridLength::Auto])
        .column_spacing(8.0),
    )
    .padding(Thickness::xy(10.0, 8.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

fn tasks_main(state: &AppState) -> Element {
    let view = &state.task_view;
    let show_list = !matches!(view, TaskView::List { .. });
    let mut scoped: Vec<(String, String, TaskItem)> =
        all_tasks(state).into_iter().filter(|(account, _, task)| in_view(view, account, task)).collect();
    scoped.sort_by_key(|(_, _, task)| (task.due.is_none(), task.due));
    let (done, pending): (Vec<_>, Vec<_>) = scoped.into_iter().partition(|(_, _, task)| task.completed);

    let mut sections: Vec<Element> = Vec::new();
    let mut current_group: Option<u8> = None;
    let mut group_rows: Vec<Element> = Vec::new();
    let mut group_label = String::new();
    let flush = |label: &str, rows: &mut Vec<Element>, sections: &mut Vec<Element>| {
        if !rows.is_empty() {
            sections.push(task_section(label, std::mem::take(rows)));
        }
    };
    for (account_id, list_name, task) in &pending {
        let (order, label) = planner::due_group(task.due, today());
        if current_group != Some(order) || label != group_label {
            flush(&group_label, &mut group_rows, &mut sections);
            current_group = Some(order);
            group_label = label;
        }
        group_rows.push(task_row(account_id, list_name, task, show_list));
    }
    flush(&group_label, &mut group_rows, &mut sections);
    if pending.is_empty() {
        sections.push(
            text_block(match view {
                TaskView::Today => "Nada para hoy. Disfruta del día.",
                _ => "No hay tareas pendientes.",
            })
            .foreground(ThemeRef::SecondaryText)
            .margin(Thickness::xy(4.0, 8.0))
            .into(),
        );
    }
    let completed: Element = if done.is_empty() {
        Element::Empty
    } else {
        let toggle = fluent::tool(
            if state.show_completed_tasks { "\u{E70E}" } else { "\u{E70D}" },
            format!("Completadas ({})", done.len()),
        )
        .on_click(store::toggle_show_completed_tasks)
        .build();
        let rows: Element = if state.show_completed_tasks {
            vstack(done.iter().map(|(account, list, task)| task_row(account, list, task, show_list)).collect::<Vec<_>>()).into()
        } else {
            Element::Empty
        };
        vstack((toggle, rows)).spacing(6.0).into()
    };
    let count = pending.len();
    scroll_viewer(
        vstack((
            hstack((
                line(view_title(state)).font_size(26.0).semibold(),
                line(if count == 1 { "1 tarea".to_string() } else { format!("{count} tareas") })
                    .foreground(ThemeRef::TertiaryText)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness { left: 0.0, top: 0.0, right: 0.0, bottom: 4.0 }),
            ))
            .spacing(12.0),
            pim_status(state),
            quick_add(state),
            vstack(sections).spacing(18.0),
            completed,
        ))
        .spacing(16.0)
        .padding(Thickness { left: 32.0, top: 20.0, right: 32.0, bottom: 24.0 }),
    )
    .into()
}

fn task_section(label: &str, rows: Vec<Element>) -> Element {
    let overdue = label == "Vencidas";
    vstack((
        line(label.to_string())
            .semibold()
            .foreground(if overdue { BrushBinding::from(NOW_RED) } else { BrushBinding::from(ThemeRef::PrimaryText) }),
        divider(),
        vstack(rows),
    ))
    .spacing(4.0)
    .into()
}

fn task_row(account_id: &str, list_name: &str, task: &TaskItem, show_list: bool) -> Element {
    let (toggle_account, toggle_task) = (account_id.to_string(), task.clone());
    let (delete_account, delete_task) = (account_id.to_string(), task.clone());
    let name = text_block(task.title.clone()).wrap();
    let mut meta: Vec<Element> = Vec::new();
    if let Some(due) = task.due {
        let color = match (due - today()).num_days() {
            ..0 => BrushBinding::from(NOW_RED),
            0 => BrushBinding::from(Color::rgb(0x0E, 0x7A, 0x0D)),
            _ => BrushBinding::from(ThemeRef::SecondaryText),
        };
        meta.push(
            hstack((glyph("\u{E787}", 11.0).foreground(color.clone()), line(planner::short_date(due)).font_size(12.0).foreground(color)))
                .spacing(4.0)
                .into(),
        );
    }
    if show_list {
        meta.push(
            hstack((glyph("\u{EA37}", 11.0).foreground(ThemeRef::TertiaryText), line(list_name.to_string()).font_size(12.0).foreground(ThemeRef::TertiaryText)))
                .spacing(4.0)
                .into(),
        );
    }
    let meta: Element = if meta.is_empty() || task.completed { Element::Empty } else { hstack(meta).spacing(12.0).into() };
    vstack((
        grid((
            border(
                glyph(if task.completed { "\u{EC61}" } else { "\u{EA3A}" }, 18.0)
                    .foreground(if task.completed { ThemeRef::AccentText } else { ThemeRef::SecondaryText })
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center),
            )
            .width(32.0)
            .height(32.0)
            .corner_radius(16.0)
            .background(Color::transparent())
            .tooltip(if task.completed { "Marcar como pendiente" } else { "Completar" })
            .on_tapped(move || store::toggle_task(&toggle_account, &toggle_task)),
            vstack((if task.completed { name.foreground(ThemeRef::TertiaryText) } else { name }, meta))
                .spacing(2.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1),
            border(fluent::icon_tool(icons::DELETE, "Eliminar tarea").on_click(move || store::delete_task(&delete_account, &delete_task)).build())
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(2),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(8.0)
        .padding(Thickness::xy(0.0, 5.0)),
        divider(),
    ))
    .with_key(format!("tarea:{}", task.id))
    .into()
}

// ---------- Contactos ----------

const AVATAR_COLORS: [Color; 6] = [
    Color { a: 255, r: 0x0F, g: 0x6C, b: 0xBD },
    Color { a: 255, r: 0x88, g: 0x17, b: 0x98 },
    Color { a: 255, r: 0x0E, g: 0x7A, b: 0x0D },
    Color { a: 255, r: 0xC2, g: 0x39, b: 0xB3 },
    Color { a: 255, r: 0xCA, g: 0x50, b: 0x10 },
    Color { a: 255, r: 0x03, g: 0x83, b: 0x87 },
];

fn avatar_color(name: &str) -> Color {
    let sum: usize = name.bytes().map(usize::from).sum();
    AVATAR_COLORS[sum % AVATAR_COLORS.len()]
}

fn contact_name(contact: &ContactCard) -> String {
    if contact.name.trim().is_empty() {
        contact.emails.first().cloned().unwrap_or_else(|| "Sin nombre".to_string())
    } else {
        contact.name.clone()
    }
}

pub fn contacts_view(state: &AppState) -> Element {
    if !state.settings.accounts.iter().any(crate::connectors::supports_contacts) {
        return empty_state("Contactos", "Los contactos se sincronizan con las cuentas de Microsoft y Google. Añade una en Configuración › Cuentas.")
            .margin(Thickness::uniform(24.0))
            .into();
    }
    let (contacts, total) = state.visible_contacts();
    let selected = state
        .selected_contact
        .as_ref()
        .and_then(|id| contacts.iter().find(|contact| &contact.id == id))
        .or(contacts.first())
        .cloned();
    grid((
        side_panel(contact_list(state, &contacts, total, selected.as_ref().map(|contact| contact.id.as_str()))),
        border(selected.map_or_else(
            || {
                empty_state("Contactos", "Selecciona un contacto para ver sus datos.")
                    .margin(Thickness::uniform(32.0))
                    .into()
            },
            |contact| contact_details(&contact),
        ))
        .grid_column(1),
    ))
    .columns([GridLength::Pixel(crate::layout::side_column(340.0)), GridLength::Star(1.0)])
    .into()
}

fn contact_list(state: &AppState, contacts: &[ContactCard], total: usize, selected: Option<&str>) -> Element {
    let mut rows: Vec<Element> = Vec::new();
    let mut letter = String::new();
    for contact in contacts {
        let name = contact_name(contact);
        let initial = planner::index_letter(&name);
        if initial != letter {
            rows.push(
                line(initial.clone())
                    .semibold()
                    .foreground(ThemeRef::AccentText)
                    .margin(Thickness { left: 10.0, top: 10.0, right: 0.0, bottom: 2.0 })
                    .into(),
            );
            letter = initial;
        }
        let detail = contact.emails.first().cloned().unwrap_or_else(|| contact.company.clone());
        let id = contact.id.clone();
        rows.push(pane_item(
            grid((
                provider_badge(&initials_from_text(&name), avatar_color(&name), 32.0),
                vstack((line(name).font_size(13.5), line(detail).font_size(12.0).foreground(ThemeRef::SecondaryText)))
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1),
            ))
            .columns([GridLength::Pixel(32.0), GridLength::Star(1.0)])
            .column_spacing(10.0),
            selected == Some(contact.id.as_str()),
            move || store::select_contact(id.clone()),
        ));
    }
    let summary = if total > contacts.len() {
        format!("{} de {total}: busca para ver el resto", contacts.len())
    } else if total == 1 {
        "1 contacto".to_string()
    } else {
        format!("{total} contactos")
    };
    let loading = state.pim.values().any(|pim| pim.loading);
    let progress: Element =
        if loading { ProgressRing::indeterminate().width(18.0).height(18.0).grid_column(1).into() } else { Element::Empty };
    grid((
        vstack((
            grid((
                line("Contactos").font_size(22.0).semibold(),
                progress,
                fluent::icon_tool(icons::SYNC, "Actualizar")
                    .enabled(!loading)
                    .on_click(store::load_tasks_and_contacts)
                    .build()
                    .grid_column(2),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
            .column_spacing(6.0),
            auto_suggest_box(state.contact_query.clone())
                .placeholder_text("Buscar contactos")
                .on_text_changed(store::set_contact_query),
            line(summary).font_size(12.0).foreground(ThemeRef::TertiaryText),
            pim_status(state),
        ))
        .spacing(8.0)
        .padding(Thickness { left: 14.0, top: 14.0, right: 14.0, bottom: 6.0 }),
        scroll_viewer(vstack(rows).padding(Thickness { left: 6.0, top: 0.0, right: 6.0, bottom: 12.0 })).grid_row(1),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0)])
    .into()
}

fn contact_details(contact: &ContactCard) -> Element {
    let name = contact_name(contact);
    let company: Element = if contact.company.trim().is_empty() {
        Element::Empty
    } else {
        text_block(contact.company.clone()).foreground(ThemeRef::SecondaryText).into()
    };
    let field = |icon: &str, label: &str, values: Vec<Element>| -> Element {
        if values.is_empty() {
            return Element::Empty;
        }
        border(
            vstack((
                hstack((glyph(icon, 14.0).foreground(ThemeRef::SecondaryText), line(label.to_string()).semibold()))
                    .spacing(8.0),
                vstack(values).spacing(2.0),
            ))
            .spacing(6.0),
        )
        .padding(Thickness::uniform(14.0))
        .corner_radius(8.0)
        .background(ThemeRef::CardBackground)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .into()
    };
    let emails: Vec<Element> = contact
        .emails
        .iter()
        .map(|email| {
            let address = email.clone();
            fluent::tool(icons::MAIL, email.clone())
                .tooltip("Escribir un correo")
                .on_click(move || store::compose_to(&address))
                .into()
        })
        .collect();
    let phones: Vec<Element> = contact.phones.iter().map(|phone| text_block(phone.clone()).selectable().into()).collect();
    let write: Element = match contact.emails.first() {
        Some(address) => {
            let address = address.clone();
            button("Enviar correo").icon(Symbol::Mail).accent().on_click(move || store::compose_to(&address)).into()
        }
        None => Element::Empty,
    };
    scroll_viewer(
        vstack((
            hstack((
                provider_badge(&initials_from_text(&name), avatar_color(&name), 72.0),
                vstack((line(name).font_size(28.0).semibold(), company, write))
                    .spacing(6.0)
                    .vertical_alignment(VerticalAlignment::Center),
            ))
            .spacing(20.0),
            grid((
                field("\u{E715}", "Correo electrónico", emails),
                border(field("\u{E717}", "Teléfono", phones)).grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
            .column_spacing(12.0),
        ))
        .spacing(24.0)
        .padding(Thickness { left: 36.0, top: 28.0, right: 36.0, bottom: 28.0 }),
    )
    .into()
}
