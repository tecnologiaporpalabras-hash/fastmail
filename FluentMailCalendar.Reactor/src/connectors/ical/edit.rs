//! Cambios sobre un iCalendar que ya existe. Se trabaja con sus lineas, no con lo que se ha
//! entendido de ellas: avisos, categorias y propiedades de otros programas se conservan.

use std::ops::Range;

use super::*;
use crate::model::{EventAttendee, EventChange, EventResponse, EventScope, Invitation};

const UNREADABLE: &str = "El servidor ha devuelto un evento que no se entiende.";
const GONE: &str = "Este evento ha cambiado en el servidor. Actualiza el calendario y vuelve a intentarlo.";
/// Un iCalendar de invitacion ocupa unos pocos KB; mas alla no se guarda con el correo.
const MAX_INVITATION: usize = 256 * 1024;

fn line_name(line: &str) -> String {
    line.split([';', ':']).next().unwrap_or_default().trim().to_ascii_uppercase()
}

/// Lineas de cada componente `kind`, con su `BEGIN` y su `END`, en el orden de `Component::children`.
pub(super) fn blocks_of(lines: &[String], kind: &str) -> Vec<Range<usize>> {
    let ending = format!(":{kind}");
    let mut blocks = Vec::new();
    let mut depth = 0_usize;
    let mut start = None;
    for (index, line) in lines.iter().enumerate() {
        match line_name(line).as_str() {
            "BEGIN" => {
                if depth == 1 && line.trim_end().to_ascii_uppercase().ends_with(&ending) {
                    start = Some(index);
                }
                depth += 1;
            }
            "END" => {
                depth = depth.saturating_sub(1);
                if depth == 1 && let Some(first) = start.take() {
                    blocks.push(first..index + 1);
                }
            }
            _ => {}
        }
    }
    blocks
}

/// Las propiedades del propio evento por las que `change` devuelve otra linea, o ninguna. Lo que
/// hay dentro de sus avisos no se toca.
fn map_properties(block: &[String], mut change: impl FnMut(&str, &str) -> Option<String>) -> Vec<String> {
    let mut depth = 0;
    let mut out = Vec::with_capacity(block.len());
    for line in block {
        let name = line_name(line);
        if name == "END" {
            depth -= 1;
        }
        if depth == 1 && name != "BEGIN" && name != "END" {
            out.extend(change(&name, line));
        } else {
            out.push(line.clone());
        }
        if name == "BEGIN" {
            depth += 1;
        }
    }
    out
}

/// Quita esas propiedades y pone las nuevas al principio: deben ir antes que los avisos.
fn replace_properties(block: &[String], remove: &[&str], add: Vec<String>) -> Vec<String> {
    let mut out = map_properties(block, |name, line| (!remove.contains(&name)).then(|| line.to_string()));
    out.splice(1..1, add);
    out
}

/// El evento sin quien lo organiza ni sus invitados. En los avisos, un `ATTENDEE` es a quien escribir:
/// tambien sobra.
pub(super) fn without_people(block: &[String]) -> Vec<String> {
    block.iter().filter(|line| !matches!(line_name(line).as_str(), "ORGANIZER" | "ATTENDEE")).cloned().collect()
}

/// Las lineas de los que siguen quedan como estaban, con su respuesta; las de los nuevos se escriben.
fn guest_lines(event: &[String], guests: &[EventAttendee], organizer: &str) -> Vec<String> {
    let mut current = Vec::new();
    let mut organized = false;
    map_properties(event, |name, line| {
        match name {
            "ATTENDEE" => current.extend(Property::parse(line).map(|person| (mail_address(&person.value), line.to_string()))),
            "ORGANIZER" => organized = true,
            _ => {}
        }
        None
    });
    let mut lines: Vec<String> = guests
        .iter()
        .map(|guest| {
            if let Some((_, line)) = current.iter().find(|(address, _)| address.eq_ignore_ascii_case(&guest.email)) {
                return line.clone();
            }
            let name: String = guest.name.trim().chars().filter(|ch| *ch != '"' && !ch.is_control()).collect();
            let name = if name.is_empty() { String::new() } else { format!(";CN=\"{name}\"") };
            format!("ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE{name}:mailto:{}", guest.email.trim())
        })
        .collect();
    if !organized && !lines.is_empty() && !organizer.is_empty() {
        lines.push(format!("ORGANIZER:mailto:{organizer}"));
    }
    lines
}

/// Escribe un instante como lo hace `reference`: dia suelto, UTC u hora en su zona.
fn moment_line(name: &str, epoch: i64, reference: &Property, calendar: &Component) -> String {
    let utc = DateTime::from_timestamp(epoch, 0).unwrap_or_default();
    if matches!(When::list(reference, calendar).first(), Some(When::Day(_))) {
        let day = crate::planner::local_date(epoch).unwrap_or_default();
        return format!("{name};VALUE=DATE:{}", day.format("%Y%m%d"));
    }
    if reference.value.trim().ends_with(['Z', 'z']) {
        return format!("{name}:{}", stamp(utc));
    }
    let zone = zone_of(reference, calendar).unwrap_or_else(events::local_zone);
    let id = reference.param("TZID");
    let params = match id {
        "" => String::new(),
        id if id.contains([':', ';', ',']) => format!(";TZID=\"{id}\""),
        id => format!(";TZID={id}"),
    };
    format!("{name}{params}:{}", utc.with_timezone(&zone).format("%Y%m%dT%H%M%S"))
}

fn local_epoch(value: NaiveDateTime, zone: Tz) -> i64 {
    in_zone(value, zone).timestamp()
}

struct Object {
    lines: Vec<String>,
    calendar: Component,
    blocks: Vec<Range<usize>>,
}

impl Object {
    fn parse(text: &str) -> Result<Self, String> {
        let lines = unfold(text);
        let calendar = parse(text).ok_or(UNREADABLE)?;
        let blocks = blocks_of(&lines, "VEVENT");
        if blocks.is_empty() || blocks.len() != calendar.children("VEVENT").count() {
            return Err(UNREADABLE.to_string());
        }
        Ok(Self { lines, calendar, blocks })
    }

    fn event(&self, index: usize) -> &Component {
        self.calendar.children("VEVENT").nth(index).unwrap_or(&self.calendar)
    }

    fn starts_at(&self, index: usize, epoch: i64) -> bool {
        When::of(self.event(index), "DTSTART", &self.calendar).is_some_and(|when| when.epoch() == epoch)
    }

    fn is_override(&self, index: usize) -> bool {
        self.event(index).get("RECURRENCE-ID").is_some()
    }

    fn repeats(&self, index: usize) -> bool {
        !self.is_override(index) && (self.event(index).get("RRULE").is_some() || self.event(index).get("RDATE").is_some())
    }

    fn master(&self) -> Option<usize> {
        (0..self.blocks.len()).find(|index| !self.is_override(*index))
    }

    /// La repeticion cambiada a mano que empieza en ese momento.
    fn moved(&self, epoch: i64) -> Option<usize> {
        (0..self.blocks.len()).find(|index| self.is_override(*index) && self.starts_at(*index, epoch))
    }

    fn block(&self, index: usize) -> &[String] {
        &self.lines[self.blocks[index].clone()]
    }

    /// El texto con unos bloques cambiados, quitados (`None`) y otros nuevos al final.
    fn rebuild(&self, changed: Vec<(usize, Option<Vec<String>>)>, added: Vec<Vec<String>>) -> String {
        let mut out = Vec::with_capacity(self.lines.len() + 16);
        let mut next = 0;
        for (index, range) in self.blocks.iter().enumerate() {
            out.extend_from_slice(&self.lines[next..range.start]);
            match changed.iter().find(|(changed, _)| *changed == index) {
                Some((_, Some(lines))) => out.extend_from_slice(lines),
                Some((_, None)) => {}
                None => out.extend_from_slice(&self.lines[range.clone()]),
            }
            next = range.end;
        }
        out.extend(added.into_iter().flatten());
        out.extend_from_slice(&self.lines[next..]);
        fold(&out)
    }

    /// El bloque con lo cambiado, la marca de tiempo y el numero de version al dia.
    fn changed_block(&self, index: usize, block: &[String], change: &EventChange, me: &str, now: DateTime<Utc>, zone: Tz) -> Vec<String> {
        let event = self.event(index);
        let sequence = event.raw("SEQUENCE").parse::<u32>().unwrap_or(0).saturating_add(1);
        let mut remove = vec!["DTSTAMP", "LAST-MODIFIED", "SEQUENCE"];
        let mut add = vec![
            format!("DTSTAMP:{}", stamp(now)),
            format!("LAST-MODIFIED:{}", stamp(now)),
            format!("SEQUENCE:{sequence}"),
        ];
        if let Some(title) = &change.title {
            remove.push("SUMMARY");
            add.push(format!("SUMMARY:{}", escape(title.trim())));
        }
        if let Some(location) = &change.location {
            // Las coordenadas son del sitio anterior.
            remove.extend(["LOCATION", "GEO", "X-APPLE-STRUCTURED-LOCATION"]);
            if !location.trim().is_empty() {
                add.push(format!("LOCATION:{}", escape(location.trim())));
            }
        }
        if let Some(times) = &change.times {
            remove.extend(["DTSTART", "DTEND", "DURATION"]);
            let start = event.get("DTSTART");
            let was_day = start.is_some_and(|start| matches!(When::list(start, &self.calendar).first(), Some(When::Day(_))));
            for (name, value) in [("DTSTART", times.start), ("DTEND", times.end)] {
                add.push(match start {
                    _ if times.all_day => format!("{name};VALUE=DATE:{}", value.format("%Y%m%d")),
                    Some(start) if !was_day => moment_line(name, local_epoch(value, zone), start, &self.calendar),
                    _ => format!("{name}:{}", stamp(in_zone(value, zone).with_timezone(&Utc))),
                });
            }
        }
        if let Some(guests) = &change.guests {
            remove.push("ATTENDEE");
            add.extend(guest_lines(block, guests, me));
        }
        replace_properties(block, &remove, add)
    }

    /// Una repeticion de la serie como evento propio, sin cambiar todavia nada de el.
    fn detached(&self, master: usize, epoch: i64) -> Result<Vec<String>, String> {
        let event = self.event(master);
        let start = event.get("DTSTART").ok_or(UNREADABLE)?;
        let first = When::of(event, "DTSTART", &self.calendar).ok_or(UNREADABLE)?;
        let length = match (first, When::of(event, "DTEND", &self.calendar)) {
            (When::Day(_), Some(end)) => end.naive() - first.naive(),
            (_, Some(end)) => Duration::seconds(end.epoch() - first.epoch()),
            (_, None) => event.get("DURATION").and_then(|value| parse_duration(&value.value)).unwrap_or_default(),
        };
        let end = match first {
            When::Day(_) => {
                let day = crate::planner::local_date(epoch).ok_or(UNREADABLE)?;
                local_midnight(day + length.max(Duration::days(1)))
            }
            When::At(..) => epoch + length.num_seconds().max(0),
        };
        let line = |name: &str, epoch: i64| moment_line(name, epoch, start, &self.calendar);
        Ok(replace_properties(
            self.block(master),
            &["RRULE", "RDATE", "EXDATE", "EXRULE", "DTSTART", "DTEND", "DURATION"],
            vec![line("RECURRENCE-ID", epoch), line("DTSTART", epoch), line("DTEND", end)],
        ))
    }
}

/// Cambia un evento, una sola de sus repeticiones o la serie. `epoch` es el comienzo que se ve y `me`,
/// quien pasa a organizarlo si se invita a alguien por primera vez.
pub fn change_event(
    text: &str,
    epoch: i64,
    scope: EventScope,
    change: &EventChange,
    me: &str,
    now: DateTime<Utc>,
    zone: Tz,
) -> Result<String, String> {
    let object = Object::parse(text)?;
    if scope == EventScope::Series {
        let master = object.master().ok_or(GONE)?;
        if change.times.is_some() && object.repeats(master) {
            return Err("La fecha y la hora se cambian repetición a repetición.".to_string());
        }
        let old = object.event(master);
        let changed = (0..object.blocks.len())
            .filter_map(|index| {
                // Una repeticion con titulo o sitio propios los conserva.
                let own = |name: &str| index != master && object.event(index).text(name) != old.text(name);
                let change = EventChange {
                    title: change.title.clone().filter(|_| !own("SUMMARY")),
                    location: change.location.clone().filter(|_| !own("LOCATION")),
                    times: change.times.filter(|_| index == master),
                    guests: change.guests.clone(),
                };
                (!change.is_empty()).then(|| (index, Some(object.changed_block(index, object.block(index), &change, me, now, zone))))
            })
            .collect();
        return Ok(object.rebuild(changed, Vec::new()));
    }
    if let Some(index) = object.moved(epoch) {
        let block = object.changed_block(index, object.block(index), change, me, now, zone);
        return Ok(object.rebuild(vec![(index, Some(block))], Vec::new()));
    }
    let master = object.master().ok_or(GONE)?;
    if object.repeats(master) {
        let block = object.detached(master, epoch)?;
        let block = object.changed_block(master, &block, change, me, now, zone);
        return Ok(object.rebuild(Vec::new(), vec![block]));
    }
    if !object.starts_at(master, epoch) {
        return Err(GONE.to_string());
    }
    let block = object.changed_block(master, object.block(master), change, me, now, zone);
    Ok(object.rebuild(vec![(master, Some(block))], Vec::new()))
}

/// Quita una repeticion. `None`: no queda nada, hay que borrar el objeto entero.
pub fn remove_occurrence(text: &str, epoch: i64, now: DateTime<Utc>) -> Result<Option<String>, String> {
    let object = Object::parse(text)?;
    let moved = object.moved(epoch);
    let master = object.master().filter(|index| object.repeats(*index));
    let mut changed = Vec::new();
    let mut original = epoch;
    if let Some(index) = moved {
        changed.push((index, None));
        original = When::of(object.event(index), "RECURRENCE-ID", &object.calendar).ok_or(UNREADABLE)?.epoch();
    }
    let Some(master) = master else {
        return match moved {
            // Invitado solo a algunas repeticiones: el objeto lleva solo esas.
            Some(_) if object.blocks.len() > 1 => Ok(Some(object.rebuild(changed, Vec::new()))),
            Some(_) => Ok(None),
            None if object.master().is_some_and(|index| object.starts_at(index, epoch)) => Ok(None),
            None => Err(GONE.to_string()),
        };
    };
    let start = object.event(master).get("DTSTART").ok_or(UNREADABLE)?;
    let skip = moment_line("EXDATE", original, start, &object.calendar);
    let block = object.changed_block(master, object.block(master), &EventChange::default(), "", now, Tz::UTC);
    changed.push((master, Some(replace_properties(&block, &[], vec![skip]))));
    Ok(Some(object.rebuild(changed, Vec::new())))
}

// ---------- Invitaciones ----------

fn partstat(response: EventResponse) -> &'static str {
    match response {
        EventResponse::Accept => "ACCEPTED",
        EventResponse::Tentative => "TENTATIVE",
        EventResponse::Decline => "DECLINED",
    }
}

fn is_me(value: &str, me: &[String]) -> bool {
    let address = mail_address(value);
    !address.is_empty() && me.iter().any(|mine| mine.eq_ignore_ascii_case(&address))
}

/// Parte la linea por `separator` sin mirar dentro de las comillas.
fn split_unquoted(line: &str, separator: char) -> Vec<&str> {
    let mut quoted = false;
    line.split(|ch| {
        if ch == '"' {
            quoted = !quoted;
        }
        ch == separator && !quoted
    })
    .collect()
}

/// La linea `ATTENDEE` con la respuesta puesta; lo demas queda como estaba.
fn answered_line(line: &str, response: EventResponse) -> String {
    let head = split_unquoted(line, ':')[0];
    let value = line.get(head.len()..).unwrap_or_default();
    let mut parts: Vec<&str> = split_unquoted(head, ';')
        .into_iter()
        .filter(|part| {
            let name = part.split('=').next().unwrap_or_default().trim().to_ascii_uppercase();
            !matches!(name.as_str(), "PARTSTAT" | "RSVP")
        })
        .collect();
    let answer = format!("PARTSTAT={}", partstat(response));
    parts.push(&answer);
    format!("{}{value}", parts.join(";"))
}

/// Contesta en el propio evento, en todas sus repeticiones a las que se este invitado.
pub fn respond(text: &str, me: &[String], response: EventResponse, now: DateTime<Utc>) -> Result<String, String> {
    let object = Object::parse(text)?;
    let mut changed = Vec::new();
    for index in 0..object.blocks.len() {
        if !object.event(index).all("ATTENDEE").any(|person| is_me(&person.value, me)) {
            continue;
        }
        let block = map_properties(object.block(index), |name, line| {
            Some(match name {
                "ATTENDEE" if Property::parse(line).is_some_and(|person| is_me(&person.value, me)) => answered_line(line, response),
                "DTSTAMP" => format!("DTSTAMP:{}", stamp(now)),
                _ => line.to_string(),
            })
        });
        changed.push((index, Some(block)));
    }
    if changed.is_empty() {
        return Err("Esta cuenta no está entre los invitados de la cita.".to_string());
    }
    Ok(object.rebuild(changed, Vec::new()))
}

/// Lo recibido por correo, listo para guardarlo en un calendario: alli no puede llevar `METHOD`.
pub fn without_method(text: &str) -> String {
    let lines: Vec<String> = unfold(text).into_iter().filter(|line| line_name(line) != "METHOD").collect();
    fold(&lines)
}

pub fn uid_of(text: &str) -> Option<String> {
    let calendar = parse(text)?;
    let uid = calendar.children("VEVENT").next()?.raw("UID").to_string();
    (!uid.is_empty()).then_some(uid)
}

/// Respuesta para quien organiza (RFC 5546, `METHOD:REPLY`): solo quien contesta, no los demas.
pub fn reply(text: &str, me: &str, name: &str, response: EventResponse, now: DateTime<Utc>) -> Result<String, String> {
    let object = Object::parse(text)?;
    let index = object.master().unwrap_or(0);
    let event = object.event(index);
    let organizer = event.get("ORGANIZER").ok_or("La invitación no dice quién la organiza.")?;
    let instant = |name: &str| {
        When::of(event, name, &object.calendar).map(|when| match when {
            When::Day(day) => format!("{name};VALUE=DATE:{}", day.format("%Y%m%d")),
            when => format!("{name}:{}", stamp(DateTime::from_timestamp(when.epoch(), 0).unwrap_or_default())),
        })
    };
    let uid = event.raw("UID");
    if uid.is_empty() {
        return Err("La invitación no tiene identificador y no se puede contestar.".to_string());
    }
    // Las comillas no se pueden escribir dentro de un parametro.
    let name: String = name.trim().chars().filter(|ch| *ch != '"' && !ch.is_control()).collect();
    let person = if name.is_empty() { String::new() } else { format!(";CN=\"{name}\"") };
    let mut lines = vec![
        "METHOD:REPLY".to_string(),
        "BEGIN:VEVENT".to_string(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", stamp(now)),
        format!("SEQUENCE:{}", event.raw("SEQUENCE").parse::<u32>().unwrap_or(0)),
        format!("ORGANIZER:mailto:{}", mail_address(&organizer.value)),
        format!("ATTENDEE;PARTSTAT={}{person}:mailto:{me}", partstat(response)),
        format!("SUMMARY:{}", escape(&event.text("SUMMARY"))),
    ];
    // En una serie, el comienzo sin su regla diria que solo se contesta a la primera cita.
    if !object.repeats(index) {
        lines.extend(["RECURRENCE-ID", "DTSTART", "DTEND"].into_iter().filter_map(instant));
    }
    lines.push("END:VEVENT".to_string());
    Ok(wrap_calendar(lines))
}

/// La cita de una invitacion recibida por correo, o de su anulacion.
pub fn invitation(text: &str) -> Option<Invitation> {
    if text.len() > MAX_INVITATION {
        return None;
    }
    let calendar = parse(text)?;
    let cancelled = match calendar.raw("METHOD").to_ascii_uppercase().as_str() {
        "REQUEST" => false,
        "CANCEL" => true,
        _ => return None,
    };
    let event = calendar
        .children("VEVENT")
        .find(|event| event.get("RECURRENCE-ID").is_none())
        .or_else(|| calendar.children("VEVENT").next())?;
    let start = When::of(event, "DTSTART", &calendar);
    let all_day = matches!(start, Some(When::Day(_)));
    let end = When::of(event, "DTEND", &calendar).map(When::epoch).or_else(|| {
        let length = event.get("DURATION").and_then(|value| parse_duration(&value.value));
        start.map(|start| start.epoch() + length.unwrap_or(Duration::days(i64::from(all_day))).num_seconds())
    });
    let fields = event_fields(event, &CalendarInfo::default());
    if event.raw("UID").is_empty() || fields.organizer_email.is_empty() {
        return None;
    }
    Some(Invitation {
        uid: event.raw("UID").to_string(),
        title: fields.title,
        start_epoch: start.map(When::epoch),
        end_epoch: end,
        all_day,
        location: fields.location,
        organizer: fields.organizer,
        organizer_email: fields.organizer_email,
        recurring: event.get("RRULE").is_some(),
        cancelled: cancelled || fields.cancelled,
        response: String::new(),
        event_id: String::new(),
        source: text.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventTimes;

    const MASTER: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Casa\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Madrid\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:u1\r\nDTSTAMP:20260101T000000Z\r\nDTSTART;TZID=Europe/Madrid:20260105T090000\r\nDTEND;TZID=Europe/Madrid:20260105T100000\r\nRRULE:FREQ=WEEKLY\r\nSUMMARY:Clase\r\nX-OTRO;X-A=\"b;c\":valor\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\nSUMMARY:Aviso\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 2, 0, 0, 0).single().expect("ahora")
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("dia")
    }

    fn madrid(text: &str) -> i64 {
        local_epoch(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").expect("hora"), Tz::Europe__Madrid)
    }

    fn found(text: &str) -> Vec<CalendarEvent> {
        events_between(text, "/x.ics", &CalendarInfo::default(), day("2026-01-01"), day("2026-02-01"))
    }

    fn at(start: &str, end: &str) -> EventTimes {
        let parse = |text: &str| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").expect("hora");
        EventTimes { start: parse(start), end: parse(end), all_day: false }
    }

    #[test]
    fn one_occurrence_moves_and_the_rest_stay() {
        let change = EventChange { times: Some(at("2026-01-13 17:00", "2026-01-13 18:30")), ..EventChange::default() };
        let text = change_event(MASTER, madrid("2026-01-12 09:00"), EventScope::One, &change, "ana@x.com", now(), Tz::Europe__Madrid).expect("cambio");
        let mut starts: Vec<i64> = found(&text).iter().filter_map(|event| event.start_epoch).collect();
        starts.sort();
        assert_eq!(starts, ["2026-01-05 09:00", "2026-01-13 17:00", "2026-01-19 09:00", "2026-01-26 09:00"].map(madrid).to_vec());
        assert!(text.contains("RECURRENCE-ID;TZID=Europe/Madrid:20260112T090000\r\n"), "{text}");
        assert_eq!(text.matches("RRULE").count(), 1);
        assert_eq!(text.matches("X-OTRO;X-A=\"b;c\":valor").count(), 2);

        // Volver a cambiarla no crea otra: se edita la que ya es distinta.
        let title = EventChange { title: Some("Examen; final".into()), ..EventChange::default() };
        let again = change_event(&text, madrid("2026-01-13 17:00"), EventScope::One, &title, "ana@x.com", now(), Tz::Europe__Madrid).expect("otra vez");
        assert_eq!(again.matches("BEGIN:VEVENT").count(), 2);
        assert_eq!(found(&again).iter().filter(|event| event.title == "Examen; final").count(), 1);
        assert_eq!(again.matches("SUMMARY:Aviso").count(), 2, "los avisos no se tocan");

        // Y al borrarla no reaparece la original.
        let gone = remove_occurrence(&again, madrid("2026-01-13 17:00"), now()).expect("borrar").expect("queda la serie");
        assert_eq!(found(&gone).len(), 3);
        assert!(gone.contains("EXDATE;TZID=Europe/Madrid:20260112T090000"), "{gone}");
    }

    #[test]
    fn guests_come_and_go_and_the_rest_keep_their_answer() {
        let guest = |email: &str| EventAttendee { name: "Luis \"L\" Gil".into(), email: email.into(), ..EventAttendee::default() };
        let invite = |list: &[&str]| EventChange { guests: Some(list.iter().map(|email| guest(email)).collect()), ..EventChange::default() };
        let start = madrid("2026-01-12 09:00");
        let change = |text: &str, scope, change: &EventChange| change_event(text, start, scope, change, "ana@x.com", now(), Tz::Europe__Madrid).expect("cambio");
        let text = change(MASTER, EventScope::Series, &invite(&["luis@x.com", "eva@x.com"]));
        assert!(text.replace("\r\n ", "").contains("CN=\"Luis L Gil\":mailto:luis@x.com") && text.contains("ORGANIZER:mailto:ana@x.com"), "{text}");
        let answered = respond(&text, &["eva@x.com".to_string()], EventResponse::Accept, now()).expect("contestada");
        let text = change(&answered, EventScope::Series, &invite(&["EVA@x.com", "nuevo@x.com"]));
        let people: Vec<(String, String)> = found(&text)[0].attendees.iter().map(|person| (person.email.clone(), person.response.clone())).collect();
        assert_eq!(people, [("eva@x.com".to_string(), "accepted".to_string()), ("nuevo@x.com".to_string(), "none".to_string())]);
        assert_eq!(text.matches("ORGANIZER").count(), 1);
        // Solo en una cita, la serie sigue como estaba.
        let one = change(&text, EventScope::One, &invite(&[]));
        let counts: Vec<usize> = found(&one).iter().map(|event| event.attendees.len()).collect();
        assert_eq!((counts.iter().filter(|count| **count == 0).count(), counts.len()), (1, 4));
    }

    #[test]
    fn the_whole_series_changes_its_name_but_not_its_dates() {
        let title = EventChange { title: Some("Taller".into()), location: Some("Aula 3".into()), ..EventChange::default() };
        let text = change_event(MASTER, madrid("2026-01-12 09:00"), EventScope::Series, &title, "ana@x.com", now(), Tz::UTC).expect("serie");
        assert!(found(&text).iter().all(|event| event.title == "Taller" && event.location == "Aula 3"));
        assert_eq!(found(&text).len(), 4);
        assert!(text.contains("SEQUENCE:1") && text.contains("X-WR-CALNAME:Casa"));
        let times = EventChange { times: Some(at("2026-01-13 17:00", "2026-01-13 18:00")), ..EventChange::default() };
        assert!(change_event(MASTER, 0, EventScope::Series, &times, "ana@x.com", now(), Tz::UTC).is_err());
    }

    #[test]
    fn single_events_change_in_place_and_stale_ones_are_refused() {
        let single = MASTER.replace("RRULE:FREQ=WEEKLY\r\n", "");
        let start = madrid("2026-01-05 09:00");
        let all_day = EventTimes { all_day: true, ..at("2026-01-07 00:00", "2026-01-09 00:00") };
        let change = EventChange { times: Some(all_day), ..EventChange::default() };
        let text = change_event(&single, start, EventScope::One, &change, "ana@x.com", now(), Tz::Europe__Madrid).expect("cambio");
        let events = found(&text);
        assert_eq!((events.len(), events[0].all_day), (1, true));
        assert_eq!(events[0].end_epoch, Some(local_midnight(day("2026-01-09"))));
        assert!(change_event(&single, start + 60, EventScope::One, &change, "ana@x.com", now(), Tz::UTC).is_err());
        assert_eq!(remove_occurrence(&single, start, now()), Ok(None));
        assert!(remove_occurrence(&single, start + 60, now()).is_err());

        // Y de todo el dia a una hora.
        let back = EventChange { times: Some(at("2026-01-07 12:00", "2026-01-07 13:00")), ..EventChange::default() };
        let text = change_event(&text, local_midnight(day("2026-01-07")), EventScope::One, &back, "ana@x.com", now(), Tz::Europe__Madrid).expect("vuelta");
        assert_eq!(found(&text)[0].start_epoch, Some(madrid("2026-01-07 12:00")));
        assert!(!found(&text)[0].all_day);
    }

    #[test]
    fn all_day_series_lose_one_day() {
        let text = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:d\nDTSTART;VALUE=DATE:20260105\nRRULE:FREQ=DAILY;COUNT=3\nEND:VEVENT\nEND:VCALENDAR\n";
        let left = remove_occurrence(text, local_midnight(day("2026-01-06")), now()).expect("borrar").expect("serie");
        assert!(left.contains("EXDATE;VALUE=DATE:20260106"));
        assert_eq!(found(&left).len(), 2);
    }

    const INVITE: &str = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:cita-1@x\r\nSEQUENCE:2\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:20260110T090000Z\r\nDTEND:20260110T100000Z\r\nSUMMARY:Reunión\\, cuentas\r\nLOCATION:Sala\r\nORGANIZER;CN=Eva:mailto:eva@example.com\r\nATTENDEE;CN=\"Ana; de Bilbao: jefa\";RSVP=TRUE;PARTSTAT=NEEDS-ACTION:MAILTO:Ana@example.com\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:luis@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn invitations_are_read_answered_and_replied() {
        let read = invitation(INVITE).expect("invitacion");
        assert_eq!((read.uid.as_str(), read.title.as_str(), read.organizer_email.as_str()), ("cita-1@x", "Reunión, cuentas", "eva@example.com"));
        assert!(!read.cancelled && !read.recurring && read.response.is_empty());
        assert!(invitation(&INVITE.replace("REQUEST", "CANCEL")).expect("anulada").cancelled);
        assert_eq!(invitation(&INVITE.replace("REQUEST", "REPLY")), None);
        assert_eq!(invitation(&INVITE.replace("METHOD:REQUEST\r\n", "")), None);

        let me = ["ana@example.com".to_string()];
        let kept = without_method(&respond(INVITE, &me, EventResponse::Accept, now()).expect("aceptar"));
        assert!(!kept.contains("METHOD"));
        let event = &found(&kept)[0];
        assert_eq!(event.attendees.iter().map(|person| person.response.as_str()).collect::<Vec<_>>(), ["accepted", "none"]);
        assert_eq!(event.attendees[0].name, "Ana; de Bilbao: jefa");
        assert!(respond(INVITE, &["otra@example.com".to_string()], EventResponse::Accept, now()).is_err());

        let answer = reply(INVITE, "ana@example.com", "Ana \"B\"", EventResponse::Decline, now()).expect("respuesta");
        assert!(answer.contains("METHOD:REPLY") && answer.contains("UID:cita-1@x") && answer.contains("SEQUENCE:2"));
        assert!(answer.contains("DTSTART:20260110T090000Z"));
        let plain = unfold(&answer).join("\n");
        assert!(plain.contains("ATTENDEE;PARTSTAT=DECLINED;CN=\"Ana B\":mailto:ana@example.com"), "{plain}");
        assert!(!plain.contains("luis"), "la respuesta no habla de los demas");
    }
}
