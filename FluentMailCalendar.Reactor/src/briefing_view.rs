//! Panel del briefing diario, sobre toda la ventana. Los datos salen de `store::briefing`.

use chrono::{DateTime, Datelike, Local, NaiveDate};
use windows_reactor::*;

use crate::fluent::{icon_tool, icons};
use crate::model::{CalendarEvent, TaskItem};
use crate::planner;
use crate::scam::Level;
use crate::services::{format_list_date, one_line, sender_display_name};
use crate::store::AppState;
use crate::store::briefing::{self, Briefing, Entry, Pending};

const CARD_WIDTH: f64 = 600.0;
const CARD_HEIGHT: f64 = 680.0;
const MAX_EVENTS: usize = 5;
const MAX_TASKS: usize = 4;
const MAX_MAILS: usize = 5;
const MAX_BULK: usize = 12;
const WARNING: &str = "\u{E7BA}";

thread_local! {
    // Reactor compara los atajos por identidad: creados en cada render, se reinstalarian siempre.
    static KEYS: KeyboardAccelerator =
        KeyboardAccelerator::new(VirtualKey::Escape, VirtualKeyModifiers::None, briefing::close);
}

/// Cerrado no tiene fondo y deja pasar los clics, como el panel del buscador.
pub fn layer(state: &AppState) -> Element {
    if !state.briefing.open {
        return border(Element::Empty).into();
    }
    let now = Local::now();
    let data = briefing::build(state, now.timestamp(), now.date_naive());
    let shade = border(Element::Empty).background(Color { a: 0x73, r: 0, g: 0, b: 0 }).on_tapped(briefing::close);
    let card = border(panel(state, &data, now))
        .width(CARD_WIDTH.min(crate::layout::width() - 32.0))
        .max_height(CARD_HEIGHT)
        .margin(Thickness::uniform(16.0))
        .horizontal_alignment(HorizontalAlignment::Center)
        .vertical_alignment(VerticalAlignment::Center)
        .corner_radius(8.0)
        .background(ThemeRef::SolidBackground)
        .border_brush(ThemeRef::SurfaceStroke)
        .border_thickness(Thickness::uniform(1.0));
    let layer = grid((shade, card));
    border(KEYS.with(|key| layer.keyboard_accelerator(key.clone()))).into()
}

fn panel(state: &AppState, data: &Briefing, now: DateTime<Local>) -> Grid {
    let today = now.date_naive();
    let status = if state.offline {
        "Sin conexión: la agenda puede no estar al día."
    } else if state.briefing.loading {
        "Actualizando la agenda…"
    } else {
        "Lo importante de hoy"
    };
    let header = grid((
        vstack((
            subtitle(briefing::greeting(now.naive_local())).heading_level(AutomationHeadingLevel::Level1).wrap(),
            detail(status).accessibility_live_setting(AutomationLiveSetting::Polite),
        ))
        .spacing(2.0),
        border(icon_tool(icons::CLOSE, "Cerrar (Esc)").on_click(briefing::close).build())
            .vertical_alignment(VerticalAlignment::Top)
            .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .padding(Thickness { left: 20.0, top: 16.0, right: 12.0, bottom: 10.0 });

    let mut sections: Vec<Element> = Vec::new();
    if data.has_agenda {
        sections.push(section("hoy", "Hoy", agenda(state, data, today)));
    }
    if !data.alerts.is_empty() {
        sections.push(section("ojo", "Ojo con estos correos", alerts(data)));
    }
    if !data.replies.is_empty() {
        sections.push(section("responder", &titled("Te esperan", data.replies.len()), mails(&data.replies, MAX_MAILS, icons::REPLY, now)));
    }
    if !data.waiting.is_empty() {
        let rows = data.waiting.iter().take(MAX_MAILS).map(|item| waiting_row(item, today)).collect();
        sections.push(section("esperas", &titled("Esperas tú", data.waiting.len()), rows));
    }
    if !data.bulk.is_empty() {
        sections.push(section("boletines", "Lo demás", bulk(state, data, now)));
    }
    if data.is_quiet() && !state.briefing.loading {
        sections.push(body("No hay correos por responder ni nada más pendiente. Buen día.").wrap().with_key("nada").into());
    }

    let footer = grid((
        check_box(state.settings.briefing_daily).content("Mostrar cada mañana").on_checked(briefing::set_daily),
        button("Empezar el día").accent().on_click(briefing::close).grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .padding(Thickness { left: 20.0, top: 10.0, right: 20.0, bottom: 14.0 });

    grid((
        header,
        scroll_viewer(vstack(sections).spacing(14.0).padding(Thickness { left: 20.0, top: 2.0, right: 20.0, bottom: 10.0 })).grid_row(1),
        border(footer).border_brush(ThemeRef::DividerStroke).border_thickness(Thickness { top: 1.0, ..Thickness::default() }).grid_row(2),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
}

fn section(key: &str, name: &str, rows: Vec<Element>) -> Element {
    vstack((body_strong(name).heading_level(AutomationHeadingLevel::Level2), vstack(rows).spacing(2.0)))
        .spacing(4.0)
        .with_key(format!("briefing:{key}"))
        .into()
}

fn titled(name: &str, count: usize) -> String {
    if count > 1 { format!("{name} · {count}") } else { name.to_string() }
}

fn detail(text: impl Into<String>) -> TextBlock {
    caption(text).foreground(ThemeRef::SecondaryText).wrap()
}

// ---------- Hoy ----------

fn agenda(state: &AppState, data: &Briefing, today: NaiveDate) -> Vec<Element> {
    let mut rows: Vec<Element> = vec![body(agenda_line(data, state.briefing.loading)).wrap().with_key("resumen").into()];
    for event in data.events.iter().take(MAX_EVENTS) {
        let place = if event.location == "Sin ubicación" { "" } else { event.location.trim() };
        let when = planner::time_span(event);
        let more = if place.is_empty() { when } else { format!("{when} · {}", one_line(place, 50)) };
        let key = event.key();
        rows.push(row(&format!("cita:{key}:{}", event.start_epoch.unwrap_or_default()), icons::CALENDAR, false, &event.title, &more, "", Some(move || briefing::open_event(key.clone()))));
    }
    if data.events.len() > MAX_EVENTS {
        rows.push(detail(format!("y {} citas más", data.events.len() - MAX_EVENTS)).with_key("mas-citas").into());
    }
    for task in data.tasks.iter().take(MAX_TASKS) {
        rows.push(row(&format!("tarea:{}", task.id), icons::TASKS, false, &task.title, &task_due(task, today), "", Some(briefing::open_tasks)));
    }
    if data.tasks.len() > MAX_TASKS {
        rows.push(detail(format!("y {} tareas más", data.tasks.len() - MAX_TASKS)).with_key("mas-tareas").into());
    }
    if !state.briefing.failed.is_empty() {
        let text = format!("No se ha podido leer toda la agenda de {}. En Calendario y en Tareas verás el motivo.", state.briefing.failed.join(", "));
        rows.push(detail(text).with_key("fallo").into());
    }
    rows
}

/// «3 citas, la primera a las 09:30. Libre de 12:00 a 14:00.»
fn agenda_line(data: &Briefing, loading: bool) -> String {
    if data.events.is_empty() && data.past_events == 0 && loading {
        return "Consultando tu calendario…".to_string();
    }
    let timed: Vec<&CalendarEvent> = data.events.iter().filter(|event| !planner::is_banner(event)).collect();
    let mut text = match (data.events.len(), data.past_events) {
        (0, 0) if data.complete => "Sin citas hoy.".to_string(),
        (0, 0) => "No hay citas en lo que se ha podido leer.".to_string(),
        (0, _) if !data.complete => "No quedan citas en lo que se ha podido leer.".to_string(),
        (0, _) => "No te quedan citas hoy.".to_string(),
        (count, past) => {
            let count = match (count, past) {
                (1, 0) => "1 cita".to_string(),
                (count, 0) => format!("{count} citas"),
                (1, _) => "Te queda 1 cita".to_string(),
                (count, _) => format!("Te quedan {count} citas"),
            };
            match timed.first() {
                Some(first) if timed.len() > 1 => format!("{count}, la primera a las {}.", planner::hour_label(first.start_epoch)),
                Some(first) => format!("{count}, a las {}.", planner::hour_label(first.start_epoch)),
                None => format!("{count}."),
            }
        }
    };
    if let Some((from, to)) = data.free {
        text.push_str(&format!(" Libre de {} a {}.", planner::hour_label(Some(from)), planner::hour_label(Some(to))));
    }
    text
}

fn task_due(task: &TaskItem, today: NaiveDate) -> String {
    match task.due {
        Some(due) if due < today => format!("Venció {}", since_label(due, today)),
        _ => "Vence hoy".to_string(),
    }
}

/// «ayer», «el lunes» o «el 3 de diciembre».
fn since_label(day: NaiveDate, today: NaiveDate) -> String {
    match (today - day).num_days() {
        0 => "hoy".to_string(),
        1 => "ayer".to_string(),
        2..=6 => format!("el {}", planner::WEEKDAY_LONG[day.weekday().num_days_from_monday() as usize]),
        _ => format!("el {} de {}", day.day(), planner::month_name(day.month())),
    }
}

// ---------- Correo ----------

fn mails(entries: &[Entry], limit: usize, icon: &'static str, now: DateTime<Local>) -> Vec<Element> {
    let mut rows: Vec<Element> = entries
        .iter()
        .take(limit)
        .map(|entry| {
            let sender = one_line(&sender_display_name(&entry.message.sender), 40);
            mail_row(entry, icon, false, &sender, &format_list_date(entry.message.date_epoch, now))
        })
        .collect();
    if entries.len() > limit {
        rows.push(detail(format!("y {} más", entries.len() - limit)).with_key("mas").into());
    }
    rows
}

fn alerts(data: &Briefing) -> Vec<Element> {
    let mut rows: Vec<Element> = data
        .alerts
        .iter()
        .take(MAX_MAILS)
        .map(|(entry, level)| {
            let verdict = if *level == Level::Danger { "Parece una estafa" } else { "Comprueba quién lo envía" };
            let text = format!("{verdict} · {}", one_line(&sender_display_name(&entry.message.sender), 40));
            mail_row(entry, WARNING, true, &text, "")
        })
        .collect();
    if data.alerts.len() > MAX_MAILS {
        rows.push(detail(format!("y {} más", data.alerts.len() - MAX_MAILS)).with_key("mas").into());
    }
    rows
}

fn mail_row(entry: &Entry, icon: &'static str, strong: bool, text: &str, side: &str) -> Element {
    let (account, folder, id) = (entry.account.to_string(), entry.message.display_folder().to_string(), entry.message.id.clone());
    let key = format!("correo:{account}:{id}");
    row(&key, icon, strong, &entry.message.subject, text, side, Some(move || briefing::open_mail(&account, &folder, &id)))
}

fn waiting_row(pending: &Pending, today: NaiveDate) -> Element {
    let since = planner::local_date(pending.item.sent_at).map_or_else(String::new, |day| format!(" desde {}", since_label(day, today)));
    let others = match pending.item.people.len() {
        0 | 1 => String::new(),
        2 => " ni 1 persona más".to_string(),
        count => format!(" ni {} personas más", count - 1),
    };
    let text = format!("{}{others}: sin respuesta{since}", one_line(&pending.who, 40));
    let key = format!("espera:{}:{}", pending.item.account_id, pending.item.sent_at);
    let open = pending.sent.map(|message| {
        let (account, folder, id) = (pending.item.account_id.clone(), message.display_folder().to_string(), message.id.clone());
        move || briefing::open_mail(&account, &folder, &id)
    });
    row(&key, icons::WAITING, false, &pending.item.subject, &text, "", open)
}

fn bulk(state: &AppState, data: &Briefing, now: DateTime<Local>) -> Vec<Element> {
    let count = data.bulk.len();
    let summary = if count == 1 { "1 boletín o aviso automático sin leer".to_string() } else { format!("{count} boletines y avisos automáticos sin leer") };
    let shown = state.briefing.show_bulk;
    let control: Element = match &state.briefing.confirm {
        Some(groups) => {
            let total: usize = groups.iter().map(|(_, ids)| ids.len()).sum();
            let (question, possible) = match total {
                0 => ("Estas cuentas no tienen carpeta de archivo.".to_string(), false),
                1 => ("Se moverá 1 correo a Archivo, también en el servidor.".to_string(), true),
                _ => (format!("Se moverán {total} correos a Archivo, también en el servidor."), true),
            };
            vstack((
                body(question).wrap(),
                hstack((
                    button("Archivar").accent().enabled(possible).on_click(|| briefing::close_archive(true)),
                    button("Cancelar").on_click(|| briefing::close_archive(false)),
                ))
                .spacing(8.0),
            ))
            .spacing(6.0)
            .with_key("confirmar")
            .into()
        }
        None => hstack((
            button(if shown { "Ocultar" } else { "Ver cuáles" }).on_click(briefing::toggle_bulk),
            button(if count == 1 { "Archivar" } else { "Archivar todos" }).on_click(briefing::ask_archive),
        ))
        .spacing(8.0)
        .with_key("acciones")
        .into(),
    };
    let mut rows: Vec<Element> = vec![
        body(summary).wrap().with_key("resumen").into(),
        border(control).margin(Thickness::xy(0.0, 4.0)).with_key("control").into(),
    ];
    if shown {
        rows.extend(mails(&data.bulk, MAX_BULK, icons::MAIL, now));
    }
    rows
}

/// Fila con icono, titulo y detalle. Sin `open` solo informa.
fn row<F: Fn() + 'static>(key: &str, icon: &str, strong: bool, title: &str, text: &str, side: &str, open: Option<F>) -> Element {
    let title = one_line(if title.trim().is_empty() { "(Sin asunto)" } else { title }, 90);
    let name = [title.as_str(), text, side].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
    let visual = grid((
        crate::glyph(icon, 16.0).foreground(if strong { ThemeRef::SystemCritical } else { ThemeRef::AccentText }),
        vstack((body(title).wrap(), detail(text))).spacing(1.0).grid_column(1),
        detail(side).vertical_alignment(VerticalAlignment::Center).grid_column(2),
    ))
    .columns([GridLength::Pixel(20.0), GridLength::Star(1.0), GridLength::Auto])
    .column_spacing(10.0)
    .padding(Thickness::xy(8.0, 6.0));
    let hit: Element = match open {
        Some(open) => button("")
            .subtle()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .automation_name(name)
            .on_click(open)
            .into(),
        None => Element::Empty,
    };
    grid((visual, hit)).with_key(key.to_string()).into()
}

/// Ajustes, en Configuración › Notificaciones.
pub fn settings_control(state: &AppState) -> Element {
    let selected = briefing::HOURS.iter().position(|hour| *hour == state.settings.briefing_hour).map_or(-1, |index| index as i32);
    hstack((
        ComboBox::new(briefing::HOURS.iter().map(|hour| format!("{hour}:00")))
            .automation_name("Hora del briefing")
            .selected_index(selected)
            .enabled(state.settings.briefing_daily)
            .on_selection_changed(briefing::set_hour),
        ToggleSwitch::new(state.settings.briefing_daily).on_toggled(briefing::set_daily),
    ))
    .spacing(12.0)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::briefing::tests::{at, busy_state, today};

    #[test]
    fn the_agenda_is_told_in_one_sentence() {
        let mut state = busy_state();
        let line = |state: &AppState, hour| agenda_line(&briefing::build(state, at(hour), today()), false);
        assert_eq!(line(&state, 5), "3 citas, la primera a las 06:00. Libre de 14:00 a 18:00.");
        assert_eq!(line(&state, 8), "Te quedan 2 citas, la primera a las 09:00. Libre de 14:00 a 18:00.");
        assert_eq!(line(&state, 11), "Te queda 1 cita, a las 13:00. Libre de 14:00 a 18:00.");
        assert_eq!(line(&state, 20), "No te quedan citas hoy.");
        state.briefing.failed = vec!["Trabajo".into()];
        assert_eq!(line(&state, 20), "No quedan citas en lo que se ha podido leer.");
        state.briefing = Default::default();
        assert_eq!(line(&state, 8), "No hay citas en lo que se ha podido leer.");
    }

    #[test]
    fn past_days_are_named_like_people_do() {
        let label = |days: i64| since_label(today() - chrono::Duration::days(days), today());
        assert_eq!([label(1), label(3), label(14)], ["ayer", "el lunes", "el 3 de diciembre"]);
    }

    #[test]
    fn the_panel_builds_in_every_state() {
        let noon = planner::local_midnight(today()) + 12 * 3600;
        let now = DateTime::from_timestamp(noon, 0).unwrap().with_timezone(&Local);
        let mut state = busy_state();
        let draw = |state: &AppState| drop(panel(state, &briefing::build(state, noon, today()), now));
        draw(&state);
        state.briefing.show_bulk = true;
        state.briefing.failed = vec!["Trabajo".into()];
        state.briefing.confirm = Some(vec![("a".into(), vec!["boletin".into()])]);
        draw(&state);
        state.briefing.confirm = Some(Vec::new());
        state.offline = true;
        draw(&state);
        draw(&AppState::default());
        state.settings.briefing_hour = 23;
        drop((layer(&state), layer(&AppState::default()), settings_control(&state)));
    }
}
