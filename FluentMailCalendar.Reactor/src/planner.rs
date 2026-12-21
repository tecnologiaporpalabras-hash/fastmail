//! Logica pura del calendario y de las tareas: rangos visibles, columnas de eventos solapados y
//! grupos por fecha. Sin estado ni red, para poder probarla.

use chrono::{Datelike, Duration, Local, Months, NaiveDate, TimeZone, Timelike};

use std::collections::HashMap;

use crate::model::{CalendarEvent, TaskItem};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CalendarMode {
    Day,
    #[default]
    Week,
    Month,
    Year,
}

impl CalendarMode {
    pub const ALL: [CalendarMode; 4] = [CalendarMode::Day, CalendarMode::Week, CalendarMode::Month, CalendarMode::Year];

    pub fn label(self) -> &'static str {
        match self {
            CalendarMode::Day => "Día",
            CalendarMode::Week => "Semana",
            CalendarMode::Month => "Mes",
            CalendarMode::Year => "Año",
        }
    }
}

const MONTHS: [&str; 12] = [
    "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre",
    "diciembre",
];
pub const WEEKDAY_INITIALS: [&str; 7] = ["L", "M", "X", "J", "V", "S", "D"];
pub const WEEKDAY_SHORT: [&str; 7] = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];
pub const WEEKDAY_LONG: [&str; 7] = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"];

pub fn month_name(month: u32) -> &'static str {
    MONTHS[(month.clamp(1, 12) - 1) as usize]
}

pub fn monday_of(day: NaiveDate) -> NaiveDate {
    day - Duration::days(day.weekday().num_days_from_monday() as i64)
}

/// Primer dia de la cuadricula de un mes: el lunes de la semana del dia 1. Siempre 6 semanas.
pub fn month_grid_start(day: NaiveDate) -> NaiveDate {
    monday_of(day.with_day(1).unwrap_or(day))
}

/// Dias que se ven, con el final excluido.
pub fn visible_range(mode: CalendarMode, day: NaiveDate) -> (NaiveDate, NaiveDate) {
    match mode {
        CalendarMode::Day => (day, day + Duration::days(1)),
        CalendarMode::Week => {
            let start = monday_of(day);
            (start, start + Duration::days(7))
        }
        CalendarMode::Month => {
            let start = month_grid_start(day);
            (start, start + Duration::days(42))
        }
        CalendarMode::Year => {
            let start = NaiveDate::from_ymd_opt(day.year(), 1, 1).unwrap_or(day);
            (start, NaiveDate::from_ymd_opt(day.year() + 1, 1, 1).unwrap_or(day))
        }
    }
}

/// Dias que se piden al servidor: lo que se ve, la cuadricula del mes (para el mini calendario) y
/// las dos semanas siguientes al dia elegido (para la lista de proximos).
pub fn load_range(mode: CalendarMode, day: NaiveDate) -> (NaiveDate, NaiveDate) {
    let (first, end) = visible_range(mode, day);
    let (month_first, month_end) = visible_range(CalendarMode::Month, day);
    (first.min(month_first).min(day), end.max(month_end).max(day + Duration::days(AGENDA_DAYS)))
}

/// Dias de la lista de proximos eventos.
pub const AGENDA_DAYS: i64 = 14;

pub fn step(mode: CalendarMode, day: NaiveDate, delta: i32) -> NaiveDate {
    match mode {
        CalendarMode::Day => day + Duration::days(delta as i64),
        CalendarMode::Week => day + Duration::days(7 * delta as i64),
        CalendarMode::Month | CalendarMode::Year => {
            let count = if mode == CalendarMode::Year { 12 } else { 1 };
            let months = Months::new(delta.unsigned_abs() * count);
            let shifted = if delta >= 0 { day.checked_add_months(months) } else { day.checked_sub_months(months) };
            shifted.unwrap_or(day)
        }
    }
}

/// «noviembre de 2026», o «10 – 16 nov. 2026» en la vista de semana.
pub fn range_title(mode: CalendarMode, day: NaiveDate) -> String {
    match mode {
        CalendarMode::Month => format!("{} de {}", month_name(day.month()), day.year()),
        CalendarMode::Year => day.year().to_string(),
        CalendarMode::Day => format!(
            "{} {} de {} de {}",
            WEEKDAY_LONG[day.weekday().num_days_from_monday() as usize],
            day.day(),
            month_name(day.month()),
            day.year()
        ),
        CalendarMode::Week => {
            let start = monday_of(day);
            let end = start + Duration::days(6);
            if start.month() == end.month() {
                format!("{} – {} de {} de {}", start.day(), end.day(), month_name(end.month()), end.year())
            } else {
                format!(
                    "{} de {} – {} de {} de {}",
                    start.day(),
                    &month_name(start.month())[..3],
                    end.day(),
                    &month_name(end.month())[..3],
                    end.year()
                )
            }
        }
    }
}

/// Titulo corto de la barra: «7 – 13 dic 2026», «28 dic – 3 ene 2027», «Viernes 11 dic 2026».
pub fn short_range_title(mode: CalendarMode, day: NaiveDate) -> String {
    let short = |date: NaiveDate| format!("{} {}", date.day(), &month_name(date.month())[..3]);
    match mode {
        CalendarMode::Day => {
            format!("{} {} {}", capitalize(WEEKDAY_LONG[day.weekday().num_days_from_monday() as usize]), short(day), day.year())
        }
        CalendarMode::Week => {
            let start = monday_of(day);
            let end = start + Duration::days(6);
            match (start.month() == end.month(), start.year() == end.year()) {
                (true, _) => format!("{} – {} {}", start.day(), short(end), end.year()),
                (false, true) => format!("{} – {} {}", short(start), short(end), end.year()),
                (false, false) => format!("{} {} – {} {}", short(start), start.year(), short(end), end.year()),
            }
        }
        _ => capitalize(&range_title(mode, day)),
    }
}

pub fn local_date(epoch: i64) -> Option<NaiveDate> {
    Local.timestamp_opt(epoch, 0).single().map(|value| value.date_naive())
}

pub fn local_midnight(day: NaiveDate) -> i64 {
    Local
        .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap_or_default())
        .earliest()
        .map(|value| value.timestamp())
        .unwrap_or_default()
}

/// Minuto del dia en que empieza el evento, si empieza ese dia.
fn minute_of_day(epoch: i64) -> i64 {
    Local
        .timestamp_opt(epoch, 0)
        .single()
        .map(|value| (value.hour() * 60 + value.minute()) as i64)
        .unwrap_or_default()
}

/// Tramo de un evento en un dia concreto, en minutos desde medianoche.
#[derive(Clone, Debug, PartialEq)]
pub struct DaySlot {
    pub event: CalendarEvent,
    pub start_minute: i64,
    pub end_minute: i64,
    pub lane: usize,
    pub lanes: usize,
}

/// El evento ocupa todo el dia (o varios dias) y va en la franja superior, no en las horas.
pub fn is_banner(event: &CalendarEvent) -> bool {
    if event.all_day {
        return true;
    }
    match (event.start_epoch, event.end_epoch) {
        (Some(start), Some(end)) => local_date(start) != local_date(end - 1) && end - start >= 24 * 3600,
        _ => event.start_epoch.is_none(),
    }
}

/// Si el evento cae (aunque sea en parte) en ese dia.
pub fn occurs_on(event: &CalendarEvent, day: NaiveDate) -> bool {
    let Some(start) = event.start_epoch else {
        return false;
    };
    let end = event.end_epoch.filter(|end| *end > start).unwrap_or(start + 1);
    let (from, to) = (local_midnight(day), local_midnight(day + Duration::days(1)));
    start < to && end > from
}

/// Eventos con hora de un dia, repartidos en columnas cuando se solapan (como Outlook).
pub fn day_slots(events: &[CalendarEvent], day: NaiveDate) -> Vec<DaySlot> {
    let midnight = local_midnight(day);
    let mut slots: Vec<DaySlot> = events
        .iter()
        .filter(|event| !is_banner(event) && occurs_on(event, day))
        .map(|event| {
            let start = event.start_epoch.unwrap_or(midnight);
            let start_minute = if start < midnight { 0 } else { minute_of_day(start) };
            let end_minute = match event.end_epoch {
                Some(end) if end > start => ((end - midnight) / 60).min(24 * 60),
                _ => start_minute + 30,
            };
            DaySlot {
                event: event.clone(),
                start_minute,
                // Un evento muy corto se dibuja con al menos 20 minutos de alto para poder leerlo.
                end_minute: end_minute.max(start_minute + 20),
                lane: 0,
                lanes: 1,
            }
        })
        .collect();
    slots.sort_by_key(|slot| (slot.start_minute, -slot.end_minute));

    // Grupos de eventos encadenados por solapamiento; dentro, cada uno en la primera columna libre.
    let mut group_start = 0;
    let mut group_end = i64::MIN;
    let mut lane_ends: Vec<i64> = Vec::new();
    for index in 0..slots.len() {
        if slots[index].start_minute >= group_end {
            close_group(&mut slots[group_start..index], lane_ends.len());
            group_start = index;
            lane_ends.clear();
        }
        let lane = match lane_ends.iter().position(|end| *end <= slots[index].start_minute) {
            Some(lane) => lane,
            None => {
                lane_ends.push(0);
                lane_ends.len() - 1
            }
        };
        lane_ends[lane] = slots[index].end_minute;
        slots[index].lane = lane;
        group_end = group_end.max(slots[index].end_minute);
    }
    let lanes = lane_ends.len();
    close_group(&mut slots[group_start..], lanes);
    slots
}

fn close_group(slots: &mut [DaySlot], lanes: usize) {
    for slot in slots {
        slot.lanes = lanes.max(1);
    }
}

/// Eventos de un dia en orden: primero los de todo el dia y luego por hora.
pub fn events_on(events: &[CalendarEvent], day: NaiveDate) -> Vec<CalendarEvent> {
    let mut found: Vec<CalendarEvent> = events.iter().filter(|event| occurs_on(event, day)).cloned().collect();
    found.sort_by_key(|event| (!is_banner(event), event.start_epoch));
    found
}

pub fn hour_label(epoch: Option<i64>) -> String {
    epoch
        .and_then(|epoch| Local.timestamp_opt(epoch, 0).single())
        .map(|value| value.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// «09:00 – 10:30», «Todo el día» o vacio.
pub fn time_span(event: &CalendarEvent) -> String {
    if is_banner(event) {
        return "Todo el día".to_string();
    }
    match (event.start_epoch, event.end_epoch) {
        (Some(_), Some(_)) => format!("{} – {}", hour_label(event.start_epoch), hour_label(event.end_epoch)),
        (Some(_), None) => hour_label(event.start_epoch),
        _ => String::new(),
    }
}

/// Horas que se dibujan en la rejilla: de 7 a 22 como minimo, ampliadas si hay eventos fuera.
pub fn visible_hours(slots: &[DaySlot]) -> (i64, i64) {
    let first = slots.iter().map(|slot| slot.start_minute / 60).min().unwrap_or(7).min(7);
    let last = slots.iter().map(|slot| (slot.end_minute + 59) / 60).max().unwrap_or(22).max(22);
    (first.clamp(0, 23), last.clamp(first + 1, 24))
}

/// Grupo de una tarea por su fecha, en el orden de la vista Próximas.
pub fn due_group(due: Option<NaiveDate>, today: NaiveDate) -> (u8, String) {
    let Some(due) = due else {
        return (9, "Sin fecha".to_string());
    };
    let days = (due - today).num_days();
    match days {
        ..0 => (0, "Vencidas".to_string()),
        0 => (1, format!("Hoy · {} {}", due.day(), &month_name(due.month())[..3])),
        1 => (2, format!("Mañana · {} {}", due.day(), &month_name(due.month())[..3])),
        2..=6 => (
            3,
            format!(
                "{} · {} {}",
                capitalize(WEEKDAY_LONG[due.weekday().num_days_from_monday() as usize]),
                due.day(),
                &month_name(due.month())[..3]
            ),
        ),
        _ => (8, "Más adelante".to_string()),
    }
}

pub fn short_date(day: NaiveDate) -> String {
    format!("{} {}", day.day(), &month_name(day.month())[..3])
}

pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Opciones de fecha al crear una tarea, como en el selector rapido de Todoist.
pub const DUE_CHOICES: [&str; 4] = ["Sin fecha", "Hoy", "Mañana", "Próxima semana"];

pub fn due_from_choice(choice: usize, today: NaiveDate) -> Option<NaiveDate> {
    match choice {
        1 => Some(today),
        2 => Some(today + Duration::days(1)),
        3 => Some(monday_of(today) + Duration::days(7)),
        _ => None,
    }
}

/// Lee el dia de «2026-11-12T00:00:00.0000000» o «2026-11-12T00:00:00.000Z».
pub fn parse_day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

/// Letra con la que se agrupa un contacto en la lista.
pub fn index_letter(name: &str) -> String {
    let first = name.trim().chars().next().map(|ch| ch.to_uppercase().next().unwrap_or(ch));
    match first {
        Some('Á' | 'À' | 'Ä') => "A".to_string(),
        Some('É' | 'È') => "E".to_string(),
        Some('Í') => "I".to_string(),
        Some('Ó' | 'Ö') => "O".to_string(),
        Some('Ú' | 'Ü') => "U".to_string(),
        Some(ch) if ch.is_alphabetic() => ch.to_string(),
        _ => "#".to_string(),
    }
}

// ---------- Lista de proximos ----------

/// Elemento de la lista: un evento o una tarea con fecha (con la cuenta que la trae).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AgendaItem<'a> {
    Event(&'a CalendarEvent),
    Task(&'a str, &'a TaskItem),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgendaDay<'a> {
    pub day: NaiveDate,
    pub label: String,
    pub items: Vec<AgendaItem<'a>>,
}

/// «Hoy · miércoles 9 dic», «Mañana · jueves 10 dic», «Viernes 11 dic».
pub fn agenda_label(day: NaiveDate, today: NaiveDate) -> String {
    let weekday = WEEKDAY_LONG[day.weekday().num_days_from_monday() as usize];
    let mut date = format!("{} {}", day.day(), &month_name(day.month())[..3]);
    if day.year() != today.year() {
        date.push_str(&format!(" {}", day.year()));
    }
    match (day - today).num_days() {
        0 => format!("Hoy · {weekday} {date}"),
        1 => format!("Mañana · {weekday} {date}"),
        -1 => format!("Ayer · {weekday} {date}"),
        _ => format!("{} {date}", capitalize(weekday)),
    }
}

/// Eventos y tareas de `days` dias desde `from`, agrupados por dia. En cada dia van primero los de
/// todo el dia, luego las tareas y luego los demas por hora. Un evento de varios dias sale en cada
/// uno; los dias sin nada no salen.
pub fn agenda<'a>(
    events: &'a [CalendarEvent],
    tasks: &'a [(String, TaskItem)],
    from: NaiveDate,
    days: i64,
    today: NaiveDate,
) -> Vec<AgendaDay<'a>> {
    let mut groups = Vec::new();
    for offset in 0..days.max(0) {
        let day = from + Duration::days(offset);
        let mut on_day: Vec<&CalendarEvent> = events.iter().filter(|event| occurs_on(event, day)).collect();
        on_day.sort_by(|a, b| {
            (!is_banner(a), a.start_epoch, a.title.to_lowercase()).cmp(&(!is_banner(b), b.start_epoch, b.title.to_lowercase()))
        });
        let (banners, timed): (Vec<&CalendarEvent>, Vec<&CalendarEvent>) = on_day.into_iter().partition(|event| is_banner(event));
        let mut due: Vec<&(String, TaskItem)> = tasks.iter().filter(|(_, task)| task.due == Some(day)).collect();
        due.sort_by_key(|(_, task)| (task.completed, task.title.to_lowercase()));
        let mut items: Vec<AgendaItem<'a>> = banners.into_iter().map(AgendaItem::Event).collect();
        items.extend(due.into_iter().map(|(account, task)| AgendaItem::Task(account.as_str(), task)));
        items.extend(timed.into_iter().map(AgendaItem::Event));
        if !items.is_empty() {
            groups.push(AgendaDay { day, label: agenda_label(day, today), items });
        }
    }
    groups
}

/// Cuantos eventos tiene cada dia entre `from` y `to` (excluido), para el mapa del año.
pub fn events_per_day(events: &[CalendarEvent], from: NaiveDate, to: NaiveDate) -> HashMap<NaiveDate, usize> {
    let mut counts = HashMap::new();
    for event in events {
        let Some(start) = event.start_epoch.and_then(local_date) else {
            continue;
        };
        let last = event
            .end_epoch
            .filter(|end| Some(*end) > event.start_epoch)
            .and_then(|end| local_date(end - 1))
            .unwrap_or(start);
        let mut day = start.max(from);
        while day <= last && day < to {
            *counts.entry(day).or_insert(0) += 1;
            day += Duration::days(1);
        }
    }
    counts
}

// ---------- Videollamadas ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeetingLink {
    pub service: &'static str,
    pub url: String,
}

/// Servicios de videollamada que se reconocen por el dominio del enlace.
const MEETING_HOSTS: [(&str, &str); 9] = [
    ("teams.microsoft.com", "Microsoft Teams"),
    ("teams.live.com", "Microsoft Teams"),
    ("zoom.us", "Zoom"),
    ("meet.google.com", "Google Meet"),
    ("webex.com", "Webex"),
    ("whereby.com", "Whereby"),
    ("meet.jit.si", "Jitsi Meet"),
    ("gotomeeting.com", "GoTo Meeting"),
    ("chime.aws", "Amazon Chime"),
];

fn meeting_service(url: &str) -> Option<&'static str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    if host.contains('@') {
        return None;
    }
    MEETING_HOSTS
        .iter()
        .find(|(domain, _)| host == *domain || host.ends_with(&format!(".{domain}")))
        .map(|(_, service)| *service)
}

/// Enlace para unirse: el que declara el servidor o, si no, el primero de un servicio conocido que
/// aparezca en la ubicacion o en las notas. Solo `https`.
pub fn meeting_link(event: &CalendarEvent) -> Option<MeetingLink> {
    if event.online_url.starts_with("https://") {
        let service = meeting_service(&event.online_url).unwrap_or("Reunión en línea");
        return Some(MeetingLink { service, url: event.online_url.clone() });
    }
    for text in [&event.location, &event.notes] {
        let mut rest = text.as_str();
        while let Some(at) = rest.find("https://") {
            let candidate: String = rest[at..]
                .chars()
                .take_while(|ch| !ch.is_whitespace() && !matches!(ch, '<' | '>' | '"' | '\'' | ')' | ']'))
                .collect();
            let candidate = candidate.trim_end_matches(['.', ',', ';']).to_string();
            if let Some(service) = meeting_service(&candidate) {
                return Some(MeetingLink { service, url: candidate });
            }
            rest = &rest[at + 8..];
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn event(id: &str, day: NaiveDate, from: (u32, u32), to: (u32, u32)) -> CalendarEvent {
        let at = |(h, m): (u32, u32)| local_midnight(day) + (h * 3600 + m * 60) as i64;
        CalendarEvent {
            id: id.to_string(),
            title: id.to_string(),
            start_epoch: Some(at(from)),
            end_epoch: Some(at(to)),
            ..CalendarEvent::default()
        }
    }

    #[test]
    fn ranges_cover_the_visible_days() {
        let day = date(2026, 11, 10);
        assert_eq!(visible_range(CalendarMode::Day, day), (day, date(2026, 11, 11)));
        assert_eq!(visible_range(CalendarMode::Week, day), (date(2026, 11, 9), date(2026, 11, 16)));
        let (start, end) = visible_range(CalendarMode::Month, day);
        assert_eq!(start, date(2026, 10, 26));
        assert_eq!((end - start).num_days(), 42);
        assert_eq!(step(CalendarMode::Month, date(2026, 1, 31), 1), date(2026, 2, 28));
        assert_eq!(step(CalendarMode::Week, day, -1), date(2026, 11, 3));
        assert_eq!(range_title(CalendarMode::Month, day), "noviembre de 2026");
        assert_eq!(range_title(CalendarMode::Week, day), "9 – 15 de noviembre de 2026");
        assert_eq!(range_title(CalendarMode::Week, date(2026, 12, 30)), "28 de dic – 3 de ene de 2027");
        assert_eq!(short_range_title(CalendarMode::Week, day), "9 – 15 nov 2026");
        assert_eq!(short_range_title(CalendarMode::Week, date(2026, 11, 30)), "30 nov – 6 dic 2026");
        assert_eq!(short_range_title(CalendarMode::Week, date(2026, 12, 30)), "28 dic 2026 – 3 ene 2027");
        assert_eq!(short_range_title(CalendarMode::Day, day), "Martes 10 nov 2026");
    }

    #[test]
    fn overlapping_events_share_the_width() {
        let day = date(2026, 11, 10);
        let slots = day_slots(
            &[
                event("a", day, (9, 0), (10, 0)),
                event("b", day, (9, 30), (11, 0)),
                event("c", day, (10, 0), (10, 30)),
                event("d", day, (12, 0), (13, 0)),
            ],
            day,
        );
        let lane = |id: &str| slots.iter().find(|slot| slot.event.id == id).map(|slot| (slot.lane, slot.lanes)).unwrap();
        assert_eq!(lane("a"), (0, 2));
        assert_eq!(lane("b"), (1, 2));
        assert_eq!(lane("c"), (0, 2));
        assert_eq!(lane("d"), (0, 1));
        assert_eq!(visible_hours(&slots), (7, 22));
    }

    #[test]
    fn all_day_and_multi_day_events_go_on_top() {
        let day = date(2026, 11, 10);
        let mut all_day = event("todo", day, (0, 0), (0, 0));
        all_day.end_epoch = Some(local_midnight(day + Duration::days(1)));
        all_day.all_day = true;
        assert!(is_banner(&all_day));
        assert!(occurs_on(&all_day, day));
        assert!(!occurs_on(&all_day, day + Duration::days(1)));
        assert!(day_slots(&[all_day.clone()], day).is_empty());
        assert_eq!(events_on(&[event("x", day, (8, 0), (9, 0)), all_day], day)[0].id, "todo");
    }

    #[test]
    fn year_mode_and_load_range() {
        let day = date(2026, 12, 30);
        assert_eq!(visible_range(CalendarMode::Year, day), (date(2026, 1, 1), date(2027, 1, 1)));
        assert_eq!(step(CalendarMode::Year, day, 1), date(2027, 12, 30));
        assert_eq!(range_title(CalendarMode::Year, day), "2026");
        // El dia 30 necesita la lista de las dos semanas siguientes, mas alla de la cuadricula.
        let (first, end) = load_range(CalendarMode::Week, day);
        assert_eq!(first, date(2026, 11, 30));
        assert_eq!(end, date(2027, 1, 13));
    }

    #[test]
    fn agenda_groups_by_day_with_all_day_first_and_skips_empty_days() {
        let today = date(2026, 12, 9);
        let mut trip = event("viaje", today, (0, 0), (0, 0));
        trip.all_day = true;
        trip.start_epoch = Some(local_midnight(today + Duration::days(1)));
        trip.end_epoch = Some(local_midnight(today + Duration::days(3)));
        let events = vec![
            event("tarde", today, (17, 0), (18, 0)),
            event("pronto", today, (9, 0), (9, 30)),
            trip,
            event("lejos", today + Duration::days(20), (9, 0), (10, 0)),
        ];
        let task = TaskItem { id: "t".into(), title: "Pagar".into(), due: Some(today + Duration::days(1)), ..TaskItem::default() };
        let tasks = vec![("cuenta".to_string(), task)];
        let groups = agenda(&events, &tasks, today, AGENDA_DAYS, today);
        let ids: Vec<(String, Vec<String>)> = groups
            .iter()
            .map(|group| {
                let items = group
                    .items
                    .iter()
                    .map(|item| match item {
                        AgendaItem::Event(event) => event.id.clone(),
                        AgendaItem::Task(account, task) => format!("{account}:{}", task.title),
                    })
                    .collect();
                (group.label.clone(), items)
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                ("Hoy · miércoles 9 dic".to_string(), vec!["pronto".to_string(), "tarde".to_string()]),
                ("Mañana · jueves 10 dic".to_string(), vec!["viaje".to_string(), "cuenta:Pagar".to_string()]),
                ("Viernes 11 dic".to_string(), vec!["viaje".to_string()]),
            ]
        );
        assert_eq!(agenda_label(date(2027, 1, 4), today), "Lunes 4 ene 2027");
        let counts = events_per_day(&events, date(2026, 1, 1), date(2027, 1, 1));
        assert_eq!(counts.get(&today), Some(&2));
        assert_eq!(counts.get(&(today + Duration::days(2))), Some(&1));
        assert_eq!(counts.get(&(today + Duration::days(3))), None, "el fin es excluido");
        assert_eq!(counts.get(&(today + Duration::days(20))), Some(&1));
    }

    #[test]
    fn meeting_links_come_from_the_server_or_from_known_services() {
        let mut call = CalendarEvent { online_url: "https://teams.microsoft.com/l/meetup-join/x".into(), ..CalendarEvent::default() };
        assert_eq!(meeting_link(&call).map(|link| link.service), Some("Microsoft Teams"));
        call.online_url.clear();
        call.notes = "Únete: https://us02web.zoom.us/j/123?pwd=abc. Gracias".into();
        assert_eq!(
            meeting_link(&call),
            Some(MeetingLink { service: "Zoom", url: "https://us02web.zoom.us/j/123?pwd=abc".into() })
        );
        call.notes = "Enlace: http://meet.google.com/abc y https://example.com/zoom.us".into();
        assert_eq!(meeting_link(&call), None, "ni http ni dominios que solo lo imitan");
        call.location = "https://meet.google.com/abc-defg-hij".into();
        assert_eq!(meeting_link(&call).map(|link| link.service), Some("Google Meet"));
        call.location = "https://zoom.us@evil.example/j/1".into();
        call.notes.clear();
        assert_eq!(meeting_link(&call), None);
    }

    #[test]
    fn times_and_due_dates_read_like_people_write_them() {
        let today = date(2026, 11, 10);
        assert_eq!(due_group(Some(date(2026, 11, 9)), today).1, "Vencidas");
        assert_eq!(due_group(Some(today), today).1, "Hoy · 10 nov");
        assert_eq!(due_group(Some(date(2026, 11, 12)), today).1, "Jueves · 12 nov");
        assert_eq!(due_group(None, today).0, 9);
        assert_eq!(due_from_choice(3, today), Some(date(2026, 11, 16)));
        assert_eq!(index_letter("álvaro"), "A");
        assert_eq!(index_letter("3M"), "#");
    }
}
