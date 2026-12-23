//! iCalendar (RFC 5545): lo justo para mostrar eventos y tareas de CalDAV, crearlos y completar una
//! tarea sin perder nada de lo que otro programa haya guardado en ella.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;

use super::events::{self, clip_notes, in_zone, time_text, zone_named};
use crate::model::{CalendarEvent, CalendarInfo, EventAttendee, NewEvent, TaskItem};
use crate::planner::local_midnight;

pub mod edit;
pub mod import;

/// Anidamiento maximo: un calendario real tiene tres niveles.
const MAX_DEPTH: usize = 16;
/// Tope de repeticiones de una serie en el rango pedido.
const MAX_OCCURRENCES: u16 = 2000;

#[derive(Clone, Debug, Default, PartialEq)]
struct Property {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Component {
    name: String,
    properties: Vec<Property>,
    children: Vec<Component>,
}

impl Property {
    fn parse(line: &str) -> Option<Self> {
        let mut quoted = false;
        let mut parts = Vec::new();
        let mut start = 0;
        for (index, ch) in line.char_indices() {
            match ch {
                '"' => quoted = !quoted,
                ';' if !quoted => {
                    parts.push(&line[start..index]);
                    start = index + 1;
                }
                ':' if !quoted => {
                    parts.push(&line[start..index]);
                    let mut parts = parts.into_iter();
                    let name = parts.next()?.trim().to_ascii_uppercase();
                    let params = parts
                        .filter_map(|part| part.split_once('='))
                        .map(|(key, value)| (key.trim().to_ascii_uppercase(), value.trim().trim_matches('"').to_string()))
                        .collect();
                    return Some(Self { name, params, value: line[index + 1..].to_string() });
                }
                _ => {}
            }
        }
        None
    }

    fn param(&self, name: &str) -> &str {
        self.params.iter().find(|(key, _)| key == name).map_or("", |(_, value)| value)
    }

    fn text(&self) -> String {
        let mut out = String::with_capacity(self.value.len());
        let mut chars = self.value.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some('n' | 'N') => out.push('\n'),
                    Some(other) => out.push(other),
                    None => {}
                },
                _ => out.push(ch),
            }
        }
        out.trim().to_string()
    }
}

impl Component {
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> {
        self.properties.iter().filter(move |property| property.name == name)
    }

    fn get(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|property| property.name == name)
    }

    fn text(&self, name: &str) -> String {
        self.get(name).map(Property::text).unwrap_or_default()
    }

    fn raw(&self, name: &str) -> &str {
        self.get(name).map_or("", |property| property.value.trim())
    }

    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Component> {
        self.children.iter().filter(move |child| child.name == name)
    }
}

/// Lineas logicas: las que empiezan por espacio o tabulador continuan la anterior.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match (line.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ if line.trim().is_empty() => {}
            _ => lines.push(line.to_string()),
        }
    }
    lines
}

/// Como mucho 75 bytes por linea, sin partir un caracter.
fn fold(lines: &[String]) -> String {
    let mut out = String::new();
    for line in lines {
        let mut used = 0;
        for ch in line.chars() {
            if used + ch.len_utf8() > 74 {
                out.push_str("\r\n ");
                used = 1;
            }
            out.push(ch);
            used += ch.len_utf8();
        }
        out.push_str("\r\n");
    }
    out
}

fn parse(text: &str) -> Option<Component> {
    let mut stack: Vec<Component> = Vec::new();
    for line in unfold(text) {
        let Some(property) = Property::parse(&line) else { continue };
        match property.name.as_str() {
            "BEGIN" => {
                if stack.len() >= MAX_DEPTH {
                    return None;
                }
                stack.push(Component { name: property.value.trim().to_ascii_uppercase(), ..Component::default() });
            }
            "END" => {
                let done = stack.pop()?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => return (done.name == "VCALENDAR").then_some(done),
                }
            }
            _ => {
                if let Some(current) = stack.last_mut() {
                    current.properties.push(property);
                }
            }
        }
    }
    None
}

// ---------- Fechas ----------

/// Un dia suelto o un momento, con su hora local y la zona en la que se repite.
#[derive(Clone, Copy, Debug, PartialEq)]
enum When {
    Day(NaiveDate),
    At(NaiveDateTime, Tz),
}

impl When {
    fn parse(value: &str, zone: Option<Tz>) -> Option<Self> {
        let value = value.trim();
        let day = NaiveDate::parse_from_str(value.get(..8)?, "%Y%m%d").ok()?;
        let Some(time) = value.get(8..).and_then(|rest| rest.strip_prefix(['T', 't'])) else {
            return (value.len() == 8).then_some(Self::Day(day));
        };
        let (digits, utc) = match time.strip_suffix(['Z', 'z']) {
            Some(digits) => (digits, true),
            None => (time, false),
        };
        let number = |range: std::ops::Range<usize>| digits.get(range).and_then(|part| part.parse::<u32>().ok());
        // Un segundo intercalar (60) no existe para chrono.
        let time = NaiveTime::from_hms_opt(number(0..2)?, number(2..4)?, number(4..6).unwrap_or(0).min(59))?;
        Some(Self::At(day.and_time(time), if utc { Tz::UTC } else { zone.unwrap_or_else(events::local_zone) }))
    }

    /// Fechas de una propiedad, que puede llevar varias (`EXDATE`, `RDATE`).
    fn list(property: &Property, calendar: &Component) -> Vec<Self> {
        let zone = zone_of(property, calendar);
        // Un periodo de `RDATE` es inicio/fin: cuenta el inicio.
        property.value.split(',').filter_map(|value| Self::parse(value.split('/').next()?, zone)).collect()
    }

    fn of(component: &Component, name: &str, calendar: &Component) -> Option<Self> {
        component.get(name).and_then(|property| Self::list(property, calendar).into_iter().next())
    }

    fn epoch(self) -> i64 {
        match self {
            Self::Day(day) => local_midnight(day),
            Self::At(value, zone) => in_zone(value, zone).timestamp(),
        }
    }

    fn naive(self) -> NaiveDateTime {
        match self {
            Self::Day(day) => day.and_time(NaiveTime::MIN),
            Self::At(value, _) => value,
        }
    }

    fn local_day(self) -> NaiveDate {
        match self {
            Self::Day(day) => day,
            Self::At(value, zone) => in_zone(value, zone).with_timezone(&chrono::Local).date_naive(),
        }
    }

    /// Los de todo el dia se repiten en UTC: alli todos los dias tienen medianoche.
    fn anchor(self) -> DateTime<rrule::Tz> {
        match self {
            Self::Day(day) => rrule::Tz::UTC.from_utc_datetime(&day.and_time(NaiveTime::MIN)),
            Self::At(value, zone) => in_zone(value, zone).with_timezone(&rrule::Tz::Tz(zone)),
        }
    }
}

fn zone_of(property: &Property, calendar: &Component) -> Option<Tz> {
    let id = property.param("TZID");
    if id.is_empty() {
        return None;
    }
    // Un nombre propio («Madrid») puede ir explicado en su VTIMEZONE.
    zone_named(id).or_else(|| {
        let zone = calendar.children("VTIMEZONE").find(|zone| zone.raw("TZID").trim_matches('"') == id)?;
        zone_named(zone.raw("X-LIC-LOCATION"))
    })
}

/// `P1DT2H30M`, `PT45M`, `-PT15M`, `P2W`.
fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.trim_start_matches('+')),
    };
    let mut seconds = 0_i64;
    let mut number = 0_i64;
    for ch in text.strip_prefix('P')?.chars() {
        if let Some(digit) = ch.to_digit(10) {
            number = number.checked_mul(10)?.checked_add(i64::from(digit))?;
            continue;
        }
        let unit = match ch {
            'W' => 604_800,
            'D' => 86_400,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            'T' => 0,
            _ => return None,
        };
        seconds = seconds.checked_add(number.checked_mul(unit)?)?;
        number = 0;
    }
    // Mas de un siglo es un dato roto, y desbordaria al sumarlo.
    (seconds < 3_200_000_000).then(|| Duration::seconds(if negative { -seconds } else { seconds }))
}

// ---------- Repeticiones ----------

/// La regla como la exige el motor: `UNTIL` siempre como instante UTC. Muchos programas lo escriben
/// como fecha suelta o en hora local aunque el evento tenga hora.
fn normalized_rule(rule: &str, start: When) -> String {
    let zone = match start {
        When::Day(_) => Tz::UTC,
        When::At(_, zone) => zone,
    };
    rule.split(';')
        .filter(|part| !part.trim().is_empty())
        .map(|part| match part.split_once('=') {
            Some((key, value)) if key.trim().eq_ignore_ascii_case("UNTIL") => match When::parse(value, Some(zone)) {
                Some(until) => {
                    let end_of_day = |day: NaiveDate| day.and_hms_opt(23, 59, 59).unwrap_or_default();
                    let (value, zone) = match (until, start) {
                        (When::At(value, _), When::Day(_)) => (end_of_day(value.date()), Tz::UTC),
                        (When::At(value, zone), _) => (value, zone),
                        (When::Day(day), _) => (end_of_day(day), zone),
                    };
                    format!("UNTIL={}", in_zone(value, zone).with_timezone(&Utc).format("%Y%m%dT%H%M%SZ"))
                }
                None => part.to_string(),
            },
            _ => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// Comienzos de una serie entre dos instantes, incluidos, sin las excepciones.
fn occurrences(
    component: &Component,
    calendar: &Component,
    start: When,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    limit: u16,
) -> Vec<When> {
    let excluded: Vec<When> = component.all("EXDATE").flat_map(|property| When::list(property, calendar)).collect();
    // Una excepcion sin hora quita todo ese dia.
    let is_excluded = |when: When| {
        excluded.iter().any(|skip| match (*skip, when) {
            (When::Day(day), when) => day == when.naive().date(),
            (skip @ When::At(..), When::At(..)) => skip.epoch() == when.epoch(),
            (When::At(value, _), When::Day(day)) => value.date() == day,
        })
    };
    let anchor = start.anchor();
    let mut found = Vec::new();
    let mut valid_rule = false;
    for rule in component.all("RRULE") {
        let Ok(rule) = normalized_rule(&rule.value, start)
            .parse::<rrule::RRule<rrule::Unvalidated>>()
            .and_then(|rule| rule.validate(anchor))
        else {
            continue;
        };
        valid_rule = true;
        let dates = rrule::RRuleSet::new(anchor)
            .rrule(rule)
            .after(from.with_timezone(&rrule::Tz::UTC))
            .before(to.with_timezone(&rrule::Tz::UTC))
            .all(limit)
            .dates;
        found.extend(dates.into_iter().map(|date| match start {
            When::Day(_) => When::Day(date.date_naive()),
            When::At(_, zone) => When::At(date.with_timezone(&zone).naive_local(), zone),
        }));
    }
    if !valid_rule {
        // Una regla que no se entiende no debe esconder la primera cita.
        found.push(start);
    }
    found.extend(component.all("RDATE").flat_map(|property| When::list(property, calendar)));
    found.retain(|when| {
        let moment = when.anchor();
        from <= moment && moment <= to && !is_excluded(*when)
    });
    found.sort_by_key(|when| when.epoch());
    found.dedup();
    found
}

// ---------- Eventos ----------

fn mail_address(value: &str) -> String {
    let value = value.trim();
    match value.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("mailto:") => value[7..].to_string(),
        _ if value.contains('@') => value.to_string(),
        _ => String::new(),
    }
}

/// Eventos del objeto `href` entre dos dias, el ultimo excluido, con las series desplegadas.
pub fn events_between(text: &str, href: &str, info: &CalendarInfo, first: NaiveDate, last: NaiveDate) -> Vec<CalendarEvent> {
    let Some(calendar) = parse(text) else { return Vec::new() };
    let (from, to) = (local_midnight(first), local_midnight(last));
    let overlaps = |start: i64, end: i64| start < to && (end > from || (end == start && start >= from));
    let moved: Vec<(&str, When)> = calendar
        .children("VEVENT")
        .filter_map(|event| Some((event.raw("UID"), When::of(event, "RECURRENCE-ID", &calendar)?)))
        .collect();
    let was_moved = |uid: &str, when: When| {
        moved.iter().any(|(owner, original)| {
            *owner == uid
                && match *original {
                    When::Day(day) => day == when.naive().date(),
                    original => original.epoch() == when.epoch(),
                }
        })
    };
    let mut found = Vec::new();
    for event in calendar.children("VEVENT") {
        let Some(start) = When::of(event, "DTSTART", &calendar) else { continue };
        let all_day = matches!(start, When::Day(_));
        let length = match When::of(event, "DTEND", &calendar) {
            Some(end) if all_day => end.naive() - start.naive(),
            Some(end) => Duration::seconds(end.epoch() - start.epoch()),
            None => event.get("DURATION").and_then(|value| parse_duration(&value.value)).unwrap_or_default(),
        };
        let length = length.max(if all_day { Duration::days(1) } else { Duration::zero() });
        let is_override = event.get("RECURRENCE-ID").is_some();
        let repeats = !is_override && (event.get("RRULE").is_some() || event.get("RDATE").is_some());
        let starts = if repeats {
            let moment = |epoch: i64, margin: Duration| DateTime::from_timestamp(epoch, 0).unwrap_or_default() + margin;
            // Margen de un dia: los de todo el dia se calculan en UTC, y no en la hora del equipo.
            let (after, before) = (moment(from, -length - Duration::days(1)), moment(to, Duration::days(1)));
            let mut starts = occurrences(event, &calendar, start, after, before, MAX_OCCURRENCES);
            starts.retain(|when| !was_moved(event.raw("UID"), *when));
            starts
        } else {
            vec![start]
        };
        for when in starts {
            let (start_epoch, end_epoch) = match when {
                When::Day(day) => (local_midnight(day), local_midnight(day + length)),
                When::At(..) => (when.epoch(), when.epoch() + length.num_seconds()),
            };
            if overlaps(start_epoch, end_epoch) {
                found.push(CalendarEvent {
                    id: format!("{href}#{start_epoch}"),
                    start_epoch: Some(start_epoch),
                    end_epoch: Some(end_epoch),
                    all_day,
                    time: time_text(Some(start_epoch), Some(end_epoch), all_day),
                    recurring: repeats || is_override,
                    ..event_fields(event, info)
                });
            }
        }
    }
    found
}

fn event_fields(event: &Component, info: &CalendarInfo) -> CalendarEvent {
    let title = event.text("SUMMARY");
    let attendees = event
        .all("ATTENDEE")
        .map(|person| EventAttendee {
            name: person.param("CN").to_string(),
            email: mail_address(&person.value),
            response: match person.param("PARTSTAT").to_ascii_uppercase().as_str() {
                "ACCEPTED" => "accepted",
                "DECLINED" => "declined",
                "TENTATIVE" => "tentativelyAccepted",
                _ => "none",
            }
            .to_string(),
            kind: match (person.param("CUTYPE").to_ascii_uppercase().as_str(), person.param("ROLE").to_ascii_uppercase().as_str()) {
                ("ROOM" | "RESOURCE", _) => "resource",
                (_, "OPT-PARTICIPANT" | "NON-PARTICIPANT") => "optional",
                _ => "required",
            }
            .to_string(),
        })
        .collect();
    let web_address = |name: &str| Some(event.raw(name)).filter(|value| value.starts_with("https://")).map(str::to_string);
    let status = event.raw("STATUS").to_ascii_uppercase();
    let show_as = match event.raw("X-MICROSOFT-CDO-BUSYSTATUS").to_ascii_uppercase().as_str() {
        "OOF" => "oof",
        "WORKINGELSEWHERE" => "workingElsewhere",
        "TENTATIVE" => "tentative",
        "FREE" => "free",
        _ if event.raw("TRANSP").eq_ignore_ascii_case("TRANSPARENT") => "free",
        _ if status == "TENTATIVE" => "tentative",
        _ => "busy",
    };
    let organizer = event.get("ORGANIZER").map(|person| match person.param("CN") {
        "" => mail_address(&person.value),
        name => name.to_string(),
    });
    CalendarEvent {
        title: if title.is_empty() { "(Sin título)".to_string() } else { title },
        location: event.text("LOCATION"),
        calendar: info.name.clone(),
        account_id: info.account_id.clone(),
        calendar_id: info.id.clone(),
        notes: clip_notes(&event.text("DESCRIPTION")),
        organizer: organizer.unwrap_or_default(),
        organizer_email: event.get("ORGANIZER").map(|person| mail_address(&person.value)).unwrap_or_default(),
        attendees,
        online_url: ["X-GOOGLE-CONFERENCE", "X-MICROSOFT-SKYPETEAMSMEETINGURL", "CONFERENCE"]
            .into_iter()
            .find_map(web_address)
            .unwrap_or_default(),
        web_link: web_address("URL").unwrap_or_default(),
        cancelled: status == "CANCELLED",
        show_as: show_as.to_string(),
        ..CalendarEvent::default()
    }
}

// ---------- Escritura ----------

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.replace("\r\n", "\n").chars() {
        match ch {
            '\\' | ';' | ',' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            ch if ch.is_control() => out.push(' '),
            ch => out.push(ch),
        }
    }
    out
}

fn stamp(now: DateTime<Utc>) -> String {
    now.format("%Y%m%dT%H%M%SZ").to_string()
}

fn wrap_calendar(body: Vec<String>) -> String {
    let mut lines: Vec<String> =
        ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//Pulse Mail//Pulse Mail//ES", "CALSCALE:GREGORIAN"].map(str::to_string).to_vec();
    lines.extend(body);
    lines.push("END:VCALENDAR".to_string());
    fold(&lines)
}

/// Sin asistentes ni avisos. Un evento suelto va en UTC; uno que se repite necesita su zona, para
/// que el cambio de hora no lo mueva.
pub fn new_event(event: &NewEvent, uid: &str, now: DateTime<Utc>, zone: Tz) -> String {
    let mut lines = Vec::new();
    let with_zone = event.recurrence.is_some() && !event.all_day && zone != Tz::UTC;
    if with_zone {
        lines.extend(time_zone_lines(zone, event.start.year()));
    }
    let moment = |name: &str, value: NaiveDateTime| {
        if event.all_day {
            format!("{name};VALUE=DATE:{}", value.format("%Y%m%d"))
        } else if with_zone {
            format!("{name};TZID={}:{}", zone.name(), value.format("%Y%m%dT%H%M%S"))
        } else {
            format!("{name}:{}", stamp(in_zone(value, zone).with_timezone(&Utc)))
        }
    };
    lines.extend([
        "BEGIN:VEVENT".to_string(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", stamp(now)),
        moment("DTSTART", event.start),
        moment("DTEND", event.end),
        format!("SUMMARY:{}", escape(event.title.trim())),
    ]);
    if !event.location.trim().is_empty() {
        lines.push(format!("LOCATION:{}", escape(event.location.trim())));
    }
    if !event.notes.trim().is_empty() {
        lines.push(format!("DESCRIPTION:{}", escape(event.notes.trim())));
    }
    if let Some(rule) = &event.recurrence {
        lines.push(format!("RRULE:{}", events::recurrence_rule(rule, event, zone)));
    }
    lines.push("END:VEVENT".to_string());
    wrap_calendar(lines)
}

/// `VTIMEZONE` con los cambios de hora de ese año, que se repiten todos los años.
fn time_zone_lines(zone: Tz, year: i32) -> Vec<String> {
    let offset_at = |moment: NaiveDateTime| zone.offset_from_utc_datetime(&moment).fix().local_minus_utc();
    let offset_text = |seconds: i32| {
        let minutes = seconds.abs() / 60;
        format!("{}{:02}{:02}", if seconds < 0 { '-' } else { '+' }, minutes / 60, minutes % 60)
    };
    let mut lines = vec!["BEGIN:VTIMEZONE".to_string(), format!("TZID:{}", zone.name())];
    let first = NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or_default().and_time(NaiveTime::MIN);
    let mut before = offset_at(first);
    let mut changes = Vec::new();
    for hour in 1..(365 * 24) {
        let moment = first + Duration::hours(hour);
        let after = offset_at(moment);
        if after != before {
            changes.push((moment + Duration::seconds(i64::from(before)), before, after));
            before = after;
        }
    }
    // Solo el patron habitual, dos cambios al año, se puede repetir con una regla sencilla.
    if changes.len() != 2 {
        let offset = offset_text(offset_at(first));
        changes.clear();
        lines.extend([
            "BEGIN:STANDARD".to_string(),
            "DTSTART:19700101T000000".to_string(),
            format!("TZOFFSETFROM:{offset}"),
            format!("TZOFFSETTO:{offset}"),
            "END:STANDARD".to_string(),
        ]);
    }
    for (at, from, to) in changes {
        let kind = if to > from { "DAYLIGHT" } else { "STANDARD" };
        let day = at.date();
        let is_last = (day + Duration::days(7)).month() != day.month();
        let week = if is_last { -1 } else { (day.day() as i32 - 1) / 7 + 1 };
        lines.extend([
            format!("BEGIN:{kind}"),
            format!("DTSTART:{}", at.format("%Y%m%dT%H%M%S")),
            format!("RRULE:FREQ=YEARLY;BYMONTH={};BYDAY={week}{}", day.month(), events::day_code(day.weekday())),
            format!("TZOFFSETFROM:{}", offset_text(from)),
            format!("TZOFFSETTO:{}", offset_text(to)),
            format!("END:{kind}"),
        ]);
    }
    lines.push("END:VTIMEZONE".to_string());
    lines
}

// ---------- Tareas ----------

/// La tarea del objeto `href` y cuando se completo.
pub fn task_from(text: &str, href: &str, list_id: &str) -> Option<(TaskItem, Option<DateTime<Utc>>)> {
    let calendar = parse(text)?;
    let todo = calendar
        .children("VTODO")
        .find(|todo| todo.get("RECURRENCE-ID").is_none())
        .or_else(|| calendar.children("VTODO").next())?;
    let title = todo.text("SUMMARY");
    let finished = When::of(todo, "COMPLETED", &calendar).and_then(|when| DateTime::from_timestamp(when.epoch(), 0));
    let status = todo.raw("STATUS").to_ascii_uppercase();
    let item = TaskItem {
        id: href.to_string(),
        list_id: list_id.to_string(),
        title: if title.is_empty() { "(Sin título)".to_string() } else { title },
        // Una tarea cancelada tampoco esta pendiente.
        completed: matches!(status.as_str(), "COMPLETED" | "CANCELLED") || (status.is_empty() && finished.is_some()),
        due: When::of(todo, "DUE", &calendar).map(When::local_day),
    };
    Some((item, finished))
}

pub fn new_task(title: &str, due: Option<NaiveDate>, uid: &str, now: DateTime<Utc>) -> String {
    let mut lines = vec![
        "BEGIN:VTODO".to_string(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", stamp(now)),
        format!("CREATED:{}", stamp(now)),
        format!("SUMMARY:{}", escape(title.trim())),
        "STATUS:NEEDS-ACTION".to_string(),
    ];
    if let Some(due) = due {
        lines.push(format!("DUE;VALUE=DATE:{}", due.format("%Y%m%d")));
    }
    lines.push("END:VTODO".to_string());
    wrap_calendar(lines)
}

/// Marca o desmarca una tarea cambiando solo lo necesario: avisos, notas y etiquetas se conservan.
/// Una tarea que se repite no termina: pasa a su siguiente fecha.
pub fn complete_task(text: &str, completed: bool, now: DateTime<Utc>) -> Result<String, String> {
    let calendar = parse(text).ok_or("El servidor ha devuelto una tarea que no se entiende.")?;
    let mut todos = calendar.children("VTODO");
    let todo = todos.next().ok_or("El servidor ha devuelto una tarea vacía.")?;
    if todos.next().is_some() {
        return Err("Esta tarea tiene repeticiones cambiadas a mano: complétala en la aplicación donde la creaste.".to_string());
    }
    let next = if completed { next_dates(todo, &calendar) } else { None };
    let mut lines = Vec::new();
    let mut depth = 0;
    let mut inside = false;
    for line in unfold(text) {
        let name = line.split([';', ':']).next().unwrap_or_default().trim().to_ascii_uppercase();
        if name == "BEGIN" {
            if inside {
                depth += 1;
            } else if line.trim_end().to_ascii_uppercase().ends_with(":VTODO") {
                inside = true;
            }
        } else if name == "END" && inside {
            if depth > 0 {
                depth -= 1;
            } else {
                lines.push(format!("DTSTAMP:{}", stamp(now)));
                lines.push(format!("LAST-MODIFIED:{}", stamp(now)));
                if completed && next.is_none() {
                    lines.push("STATUS:COMPLETED".to_string());
                    lines.push("PERCENT-COMPLETE:100".to_string());
                    lines.push(format!("COMPLETED:{}", stamp(now)));
                } else {
                    lines.push("STATUS:NEEDS-ACTION".to_string());
                }
                inside = false;
            }
        } else if inside && depth == 0 {
            if matches!(name.as_str(), "DTSTAMP" | "LAST-MODIFIED" | "STATUS" | "PERCENT-COMPLETE" | "COMPLETED") {
                continue;
            }
            if let Some((_, changed)) = next.as_ref().and_then(|next| next.iter().find(|(key, _)| *key == name)) {
                lines.push(changed.clone());
                continue;
            }
        }
        lines.push(line);
    }
    Ok(fold(&lines))
}

/// Lineas que cambian al pasar una tarea repetida a su siguiente fecha. `None` si no se repite o si
/// esta era la ultima.
fn next_dates(todo: &Component, calendar: &Component) -> Option<Vec<(&'static str, String)>> {
    let rule = todo.get("RRULE")?;
    let start = When::of(todo, "DTSTART", calendar).or_else(|| When::of(todo, "DUE", calendar))?;
    let after = start.anchor().with_timezone(&Utc);
    let next = occurrences(todo, calendar, start, after, after + Duration::days(366 * 10), 50)
        .into_iter()
        .find(|when| when.naive() > start.naive())?;
    let shift = next.naive() - start.naive();
    let mut changes = Vec::new();
    for name in ["DTSTART", "DUE"] {
        let Some(property) = todo.get(name) else { continue };
        let params: String = property
            .params
            .iter()
            .map(|(key, value)| {
                if value.contains([':', ';', ',']) { format!(";{key}=\"{value}\"") } else { format!(";{key}={value}") }
            })
            .collect();
        let value = match When::of(todo, name, calendar)? {
            When::Day(day) => (day + shift).format("%Y%m%d").to_string(),
            When::At(value, _) => {
                let utc = property.value.trim().ends_with(['Z', 'z']);
                format!("{}{}", (value + shift).format("%Y%m%dT%H%M%S"), if utc { "Z" } else { "" })
            }
        };
        changes.push((name, format!("{name}{params}:{value}")));
    }
    // A una serie con numero de veces le queda una menos.
    let mut counted = false;
    let parts: Vec<String> = rule
        .value
        .split(';')
        .map(|part| match part.split_once('=') {
            Some((key, value)) if key.trim().eq_ignore_ascii_case("COUNT") => {
                counted = true;
                format!("COUNT={}", value.trim().parse::<u32>().unwrap_or(2).saturating_sub(1).max(1))
            }
            _ => part.to_string(),
        })
        .collect();
    if counted {
        changes.push(("RRULE", format!("RRULE:{}", parts.join(";"))));
    }
    Some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quick_add::{Frequency, Recurrence};

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("dia")
    }

    fn info() -> CalendarInfo {
        CalendarInfo { id: "cal".into(), account_id: "a".into(), name: "Casa".into(), ..CalendarInfo::default() }
    }

    fn calendar(body: &str) -> String {
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{}\r\nEND:VCALENDAR\r\n", body.trim().replace('\n', "\r\n"))
    }

    fn between(body: &str, first: &str, last: &str) -> Vec<CalendarEvent> {
        events_between(&calendar(body), "/cal/x.ics", &info(), day(first), day(last))
    }

    /// Inicios en UTC, para que la prueba no dependa de la zona del equipo.
    fn starts(events: &[CalendarEvent]) -> Vec<String> {
        events
            .iter()
            .map(|event| DateTime::from_timestamp(event.start_epoch.expect("inicio"), 0).expect("fecha").format("%d/%m %H:%M").to_string())
            .collect()
    }

    #[test]
    fn an_event_keeps_its_text_people_and_links() {
        let found = between(
            "BEGIN:VEVENT\nUID:1\nDTSTART:20260706T070000Z\nDURATION:PT1H30M\nSUMMARY:Comida\\, con Ana\\nY L\n uis\n\
             LOCATION:Bilbao\nDESCRIPTION:Trae \\\\ esto\\; y más\nORGANIZER;CN=\"Pérez: Eva\":mailto:eva@example.com\n\
             ATTENDEE;CN=Ana;PARTSTAT=ACCEPTED:MAILTO:ana@example.com\nATTENDEE;ROLE=OPT-PARTICIPANT:mailto:luis@example.com\n\
             X-GOOGLE-CONFERENCE:https://meet.google.com/x\nTRANSP:TRANSPARENT\nBEGIN:VALARM\nACTION:DISPLAY\nSUMMARY:aviso\nEND:VALARM\nEND:VEVENT",
            "2026-07-01",
            "2026-08-01",
        );
        assert_eq!(found.len(), 1);
        let event = &found[0];
        assert_eq!(event.title, "Comida, con Ana\nY Luis");
        assert_eq!(event.notes, "Trae \\ esto; y más");
        assert_eq!(event.organizer, "Pérez: Eva");
        assert_eq!((event.attendees[0].email.as_str(), event.attendees[0].response.as_str()), ("ana@example.com", "accepted"));
        assert_eq!(event.attendees[1].kind, "optional");
        assert_eq!((event.online_url.as_str(), event.show_as.as_str()), ("https://meet.google.com/x", "free"));
        assert_eq!(event.end_epoch.expect("fin") - event.start_epoch.expect("inicio"), 5400);
        assert_eq!((event.calendar_id.as_str(), event.recurring), ("cal", false));
    }

    /// A las 9:00 de Madrid todo el año: en verano son las 7:00 UTC y en invierno las 8:00.
    #[test]
    fn a_weekly_event_follows_the_clock_change() {
        for zone in ["Europe/Madrid", "Romance Standard Time", "/mozilla.org/Europe/Madrid"] {
            let found = between(
                &format!("BEGIN:VEVENT\nUID:1\nDTSTART;TZID=\"{zone}\":20251020T090000\nDTEND;TZID=\"{zone}\":20251020T100000\nRRULE:FREQ=WEEKLY;BYDAY=MO\nSUMMARY:R\nEND:VEVENT"),
                "2026-10-15",
                "2026-11-05",
            );
            assert_eq!(starts(&found), ["19/10 07:00", "26/10 08:00", "02/11 08:00"], "{zone}");
            assert!(found.iter().all(|event| event.recurring));
            let ids: std::collections::HashSet<&String> = found.iter().map(|event| &event.id).collect();
            assert_eq!(ids.len(), 3, "cada repeticion tiene su propio id");
        }
    }

    #[test]
    fn moved_and_deleted_occurrences_are_respected() {
        let found = between(
            "BEGIN:VEVENT\nUID:1\nDTSTART:20260706T070000Z\nDTEND:20260706T080000Z\nRRULE:FREQ=DAILY;COUNT=5\nEXDATE:20260707T070000Z\nSUMMARY:R\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:1\nRECURRENCE-ID:20260708T070000Z\nDTSTART:20260708T120000Z\nDTEND:20260708T130000Z\nSUMMARY:Movida\nEND:VEVENT",
            "2026-07-01",
            "2026-08-01",
        );
        assert_eq!(starts(&found), ["06/07 07:00", "09/07 07:00", "10/07 07:00", "08/07 12:00"]);
        assert_eq!(found[3].title, "Movida");
    }

    #[test]
    fn until_is_accepted_however_it_is_written() {
        for until in ["20260708", "20260708T090000", "20260708T070000Z"] {
            let found = between(
                &format!("BEGIN:VEVENT\nUID:1\nDTSTART;TZID=Europe/Madrid:20260706T090000\nRRULE:FREQ=DAILY;UNTIL={until}\nSUMMARY:R\nEND:VEVENT"),
                "2026-07-01",
                "2026-08-01",
            );
            assert_eq!(found.len(), 3, "{until}");
        }
        let all_day = between(
            "BEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:20260706\nRRULE:FREQ=DAILY;UNTIL=20260708\nSUMMARY:R\nEND:VEVENT",
            "2026-07-01",
            "2026-08-01",
        );
        assert_eq!(all_day.len(), 3);
        assert!(all_day.iter().all(|event| event.all_day));
        assert_eq!(all_day[2].start_epoch, Some(local_midnight(day("2026-07-08"))));
    }

    #[test]
    fn a_birthday_from_years_ago_and_a_long_holiday_show_up() {
        let birthday = between(
            "BEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:19800229\nRRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=-1\nSUMMARY:R\nEND:VEVENT",
            "2026-02-01",
            "2026-03-01",
        );
        assert_eq!(birthday.iter().map(|event| event.start_epoch).collect::<Vec<_>>(), [Some(local_midnight(day("2026-02-28")))]);
        let holiday = "BEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:20260801\nDTEND;VALUE=DATE:20260901\nSUMMARY:R\nEND:VEVENT";
        assert_eq!(between(holiday, "2026-08-15", "2026-08-16").len(), 1);
        assert!(between(holiday, "2026-09-01", "2026-09-02").is_empty(), "el fin queda excluido");
    }

    #[test]
    fn broken_data_neither_hangs_nor_hides_the_event() {
        let odd = between(
            "BEGIN:VEVENT\nUID:1\nDTSTART:20260706T070000Z\nRRULE:FREQ=A VECES\nSUMMARY:R\nEND:VEVENT",
            "2026-07-01",
            "2026-08-01",
        );
        assert_eq!(starts(&odd), ["06/07 07:00"]);
        // El 30 de febrero no llega nunca.
        between(
            "BEGIN:VEVENT\nUID:1\nDTSTART:20260706T070000Z\nRRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30\nSUMMARY:R\nEND:VEVENT",
            "2026-07-01",
            "2026-08-01",
        );
        assert!(events_between("<html>", "x", &info(), day("2026-07-01"), day("2026-08-01")).is_empty());
        assert!(parse(&"BEGIN:VCALENDAR\n".repeat(1000)).is_none());
        assert!(between("BEGIN:VEVENT\nUID:1\nDTSTART:ñandú\nSUMMARY:R\nEND:VEVENT", "2026-07-01", "2026-08-01").is_empty());
        assert_eq!(parse_duration("P999999999999999999D"), None);
    }

    fn new(recurrence: Option<Recurrence>) -> NewEvent {
        NewEvent {
            title: "Reunión; con, todos".into(),
            start: day("2026-10-19").and_hms_opt(9, 0, 0).expect("hora"),
            end: day("2026-10-19").and_hms_opt(10, 0, 0).expect("hora"),
            all_day: false,
            location: "Calle Larguísima de los Ejemplos Interminables, número 123, planta ñ".into(),
            notes: String::new(),
            recurrence,
        }
    }

    #[test]
    fn what_is_written_can_be_read_back() {
        let now = Utc::now();
        let single = new_event(&new(None), "u", now, Tz::Europe__Madrid);
        assert!(single.contains("DTSTART:20261019T070000Z") && !single.contains("VTIMEZONE"), "{single}");
        assert!(single.lines().all(|line| line.len() <= 75), "{single}");
        let read = events_between(&single, "x", &info(), day("2026-10-01"), day("2026-12-01"));
        assert_eq!((read[0].title.as_str(), read[0].location.as_str()), ("Reunión; con, todos", new(None).location.as_str()));

        let weekly = Recurrence { frequency: Frequency::Weekly, interval: 1, weekdays: Vec::new(), until: Some(day("2026-11-02")) };
        let series = new_event(&new(Some(weekly)), "u", now, Tz::Europe__Madrid);
        for expected in [
            "DTSTART;TZID=Europe/Madrid:20261019T090000",
            "BEGIN:DAYLIGHT\r\nDTSTART:20260329T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200",
            "BEGIN:STANDARD\r\nDTSTART:20261025T030000\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100",
        ] {
            assert!(series.contains(expected), "falta {expected} en {series}");
        }
        let read = events_between(&series, "x", &info(), day("2026-10-01"), day("2026-12-01"));
        assert_eq!(starts(&read), ["19/10 07:00", "26/10 08:00", "02/11 08:00"]);
        // Una zona sin cambio de hora tambien lleva su definicion.
        let daily = Recurrence { frequency: Frequency::Daily, interval: 1, weekdays: Vec::new(), until: None };
        assert!(new_event(&new(Some(daily)), "u", now, Tz::Asia__Tokyo).contains("TZOFFSETTO:+0900"));
    }

    const TODO: &str = "BEGIN:VTODO\nUID:1\nSUMMARY:Pagar\nSTATUS:NEEDS-ACTION\nDUE;TZID=Europe/Madrid:20260706T180000\nX-PROPIO;X-A=\"b:c\":no me pierdas\nBEGIN:VALARM\nTRIGGER:-PT15M\nSTATUS:del aviso\nEND:VALARM\nEND:VTODO";

    #[test]
    fn completing_a_task_changes_only_its_state() {
        let now = Utc.with_ymd_and_hms(2026, 7, 5, 10, 0, 0).single().expect("ahora");
        let done = complete_task(&calendar(TODO), true, now).expect("completada");
        for kept in ["X-PROPIO;X-A=\"b:c\":no me pierdas", "STATUS:del aviso", "DUE;TZID=Europe/Madrid:20260706T180000", "COMPLETED:20260705T100000Z"] {
            assert!(done.contains(kept), "falta {kept} en {done}");
        }
        let (task, finished) = task_from(&done, "h", "l").expect("tarea");
        assert_eq!((task.completed, finished, task.title.as_str()), (true, Some(now), "Pagar"));
        let again = complete_task(&done, false, now).expect("pendiente");
        assert!(!again.contains("COMPLETED") && !task_from(&again, "h", "l").expect("tarea").0.completed);
    }

    #[test]
    fn completing_a_repeating_task_moves_it_to_the_next_date() {
        let repeating = calendar(&TODO.replace(
            "STATUS:NEEDS-ACTION",
            "STATUS:NEEDS-ACTION\nDTSTART;TZID=Europe/Madrid:20260701T090000\nRRULE:FREQ=MONTHLY;COUNT=2",
        ));
        let first = complete_task(&repeating, true, Utc::now()).expect("siguiente");
        assert!(first.contains("DTSTART;TZID=Europe/Madrid:20260801T090000"), "{first}");
        assert!(first.contains("DUE;TZID=Europe/Madrid:20260806T180000"), "{first}");
        assert!(first.contains("COUNT=1") && !task_from(&first, "h", "l").expect("tarea").0.completed);
        let last = complete_task(&first, true, Utc::now()).expect("ultima");
        assert!(task_from(&last, "h", "l").expect("tarea").0.completed, "{last}");
    }

    #[test]
    fn a_new_task_has_its_day() {
        let text = new_task("Pagar, la luz", Some(day("2026-07-06")), "u", Utc::now());
        let (task, _) = task_from(&text, "h", "l").expect("tarea");
        assert_eq!((task.title.as_str(), task.due, task.completed), ("Pagar, la luz", Some(day("2026-07-06")), false));
    }
}
