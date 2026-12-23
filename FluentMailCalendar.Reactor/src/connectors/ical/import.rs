//! Lectura de un archivo `.ics` para copiar sus citas a un calendario. Nunca lleva invitados: guardarlos
//! mandaria invitaciones en nombre del usuario.

use super::*;
use crate::quick_add::{Frequency, Recurrence};

const MAX_EVENTS: usize = 2000;
/// Citas sueltas de una serie que no se puede copiar tal cual.
const MAX_LOOSE: usize = 100;
const LOOSE_DAYS: i64 = 366;

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedEvent {
    /// Lo que se crea en Microsoft y Google: una cita, una serie o, si su regla no cabe, citas sueltas.
    pub events: Vec<NewEvent>,
    /// La serie se copia como citas sueltas.
    pub loose: bool,
    /// El objeto completo para CalDAV, que admite cualquier regla.
    pub source: String,
}

/// Las citas del archivo, por orden de fecha. Las anuladas y las que no tienen fecha no cuentan.
pub fn read_file(text: &str, today: NaiveDate) -> Result<Vec<ImportedEvent>, String> {
    const START: &str = "BEGIN:VCALENDAR";
    let starts: Vec<usize> = text.match_indices(START).map(|(index, _)| index).collect();
    if starts.is_empty() {
        return Err("Este archivo no es un calendario .ics.".to_string());
    }
    let mut found = Vec::new();
    for (position, start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(text.len());
        read_calendar(&text[*start..end], today, &mut found)?;
    }
    if found.is_empty() {
        return Err("Este archivo no tiene citas que se puedan importar.".to_string());
    }
    found.sort_by_key(|item: &ImportedEvent| item.events.first().map(|event| event.start));
    Ok(found)
}

fn read_calendar(text: &str, today: NaiveDate, found: &mut Vec<ImportedEvent>) -> Result<(), String> {
    let lines = unfold(text);
    let calendar = parse(text).ok_or("El archivo está dañado y no se puede leer.")?;
    if calendar.raw("METHOD").eq_ignore_ascii_case("CANCEL") {
        return Ok(());
    }
    let blocks = edit::blocks_of(&lines, "VEVENT");
    if blocks.len() != calendar.children("VEVENT").count() {
        return Err("El archivo está dañado y no se puede leer.".to_string());
    }
    let zones: Vec<String> = edit::blocks_of(&lines, "VTIMEZONE").into_iter().flat_map(|range| lines[range].to_vec()).collect();
    // Una serie y sus citas cambiadas comparten identificador y van juntas.
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (event, range) in calendar.children("VEVENT").zip(blocks) {
        if event.raw("STATUS").eq_ignore_ascii_case("CANCELLED") {
            continue;
        }
        let uid = event.raw("UID").to_string();
        let mut block = edit::without_people(&lines[range]);
        // Obligatorio, y hay servidores que rechazan la cita sin el.
        if event.get("DTSTAMP").is_none() {
            block.insert(1, format!("DTSTAMP:{}", stamp(Utc::now())));
        }
        match groups.iter_mut().find(|(known, _)| !uid.is_empty() && *known == uid) {
            Some((_, group)) => group.append(&mut block),
            None => {
                if uid.is_empty() {
                    let id = new_id(found.len() + groups.len());
                    block.insert(1, format!("UID:{id}"));
                }
                groups.push((uid, block));
            }
        }
        if found.len() + groups.len() > MAX_EVENTS {
            return Err(format!("El archivo tiene más de {MAX_EVENTS} citas. Divídelo e impórtalo por partes."));
        }
    }
    for (_, block) in groups {
        let source = wrap_calendar(zones.iter().cloned().chain(block).collect());
        if let Some((events, loose)) = parse(&source).and_then(|calendar| new_events(&source, &calendar, today)) {
            found.push(ImportedEvent { events, loose, source });
        }
    }
    Ok(())
}

fn new_id(index: usize) -> String {
    format!("pulse-import-{}-{index}", Utc::now().timestamp_micros())
}

fn new_events(source: &str, calendar: &Component, today: NaiveDate) -> Option<(Vec<NewEvent>, bool)> {
    let between = |first: NaiveDate, days: i64| {
        let mut events = events_between(source, "", &CalendarInfo::default(), first, first.checked_add_signed(Duration::days(days))?);
        events.sort_by_key(|event| event.start_epoch);
        Some(events)
    };
    let master = calendar.children("VEVENT").find(|event| event.get("RECURRENCE-ID").is_none());
    let event = master.or_else(|| calendar.children("VEVENT").next())?;
    let start = When::of(event, "DTSTART", calendar)?;
    let first = start.local_day();
    let repeats = master.is_some() && (event.get("RRULE").is_some() || event.get("RDATE").is_some());
    if !repeats {
        // Tambien las citas cambiadas de una serie que no viene en el archivo.
        let events: Vec<NewEvent> = calendar
            .children("VEVENT")
            .filter_map(|event| When::of(event, "DTSTART", calendar))
            .filter_map(|when| between(when.local_day(), 1)?.into_iter().find(|event| event.start_epoch == Some(when.epoch())))
            .filter_map(|event| copy_of(&event, None))
            .collect();
        return (!events.is_empty()).then_some((events, false));
    }
    if calendar.children("VEVENT").count() == 1
        && let Some(rule) = simple_rule(event, calendar, start)
        && let Some(found) = between(first, 1)?.into_iter().find(|event| event.start_epoch == Some(start.epoch()))
    {
        return Some((vec![copy_of(&found, Some(rule))?], false));
    }
    let coming = between(first.max(today), LOOSE_DAYS)?;
    let found = if coming.is_empty() { between(first, LOOSE_DAYS)? } else { coming };
    let events: Vec<NewEvent> = found.iter().take(MAX_LOOSE).filter_map(|event| copy_of(event, None)).collect();
    (!events.is_empty()).then_some((events, true))
}

fn copy_of(event: &CalendarEvent, recurrence: Option<Recurrence>) -> Option<NewEvent> {
    let local = |epoch: i64| chrono::Local.timestamp_opt(epoch, 0).single().map(|value| value.naive_local());
    let start = local(event.start_epoch?)?;
    Some(NewEvent {
        title: event.title.clone(),
        start,
        end: local(event.end_epoch?)?.max(start),
        all_day: event.all_day,
        location: event.location.clone(),
        notes: event.notes.clone(),
        recurrence,
    })
}

/// La regla si es de las que se crean igual en todos los calendarios.
fn simple_rule(event: &Component, calendar: &Component, start: When) -> Option<Recurrence> {
    let mut rules = event.all("RRULE");
    let rule = rules.next()?;
    if rules.next().is_some() || ["RDATE", "EXDATE", "EXRULE"].iter().any(|name| event.get(name).is_some()) {
        return None;
    }
    let day = start.naive().date();
    // En otra zona puede caer en otro dia de la semana o del mes.
    if day != start.local_day() {
        return None;
    }
    let (mut frequency, mut interval, mut weekdays, mut ends) = (None, 1, Vec::new(), false);
    for part in rule.value.split(';').filter(|part| !part.trim().is_empty()) {
        let (key, value) = part.split_once('=')?;
        let value = value.trim().to_ascii_uppercase();
        match key.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                frequency = Some(match value.as_str() {
                    "DAILY" => Frequency::Daily,
                    "WEEKLY" => Frequency::Weekly,
                    "MONTHLY" => Frequency::Monthly,
                    "YEARLY" => Frequency::Yearly,
                    _ => return None,
                });
            }
            "INTERVAL" => interval = value.parse().ok().filter(|interval| *interval > 0)?,
            "BYDAY" => {
                for name in value.split(',') {
                    let day = (0..7).filter_map(|index| chrono::Weekday::try_from(index).ok()).find(|day| events::day_code(*day) == name)?;
                    weekdays.push(day);
                }
            }
            "BYMONTHDAY" if value == day.day().to_string() => {}
            "BYMONTH" if value == day.month().to_string() => {}
            "WKST" if value == "MO" || interval == 1 => {}
            "UNTIL" | "COUNT" => ends = true,
            _ => return None,
        }
    }
    let mut frequency = frequency?;
    if !weekdays.is_empty() {
        match frequency {
            Frequency::Daily if interval == 1 => frequency = Frequency::Weekly,
            Frequency::Weekly => {}
            _ => return None,
        }
        // Una serie que no empieza en uno de sus dias tendria una cita de mas o de menos.
        if !weekdays.contains(&day.weekday()) {
            return None;
        }
    }
    // Los meses sin dia 29, 30 o 31 se tratan distinto en cada calendario.
    if matches!(frequency, Frequency::Monthly | Frequency::Yearly) && day.day() > 28 {
        return None;
    }
    let until = if ends {
        let from = start.anchor().with_timezone(&Utc);
        let all = occurrences(event, calendar, start, from, from + Duration::days(366 * 50), MAX_OCCURRENCES);
        if all.len() >= usize::from(MAX_OCCURRENCES) {
            return None;
        }
        Some(all.last()?.local_day())
    } else {
        None
    };
    Some(Recurrence { frequency, interval, weekdays, until })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("dia")
    }

    fn read(body: &str) -> Vec<ImportedEvent> {
        read_file(&format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:REQUEST\r\n{body}\r\nEND:VCALENDAR\r\n"), day("2026-07-01")).expect("archivo")
    }

    #[test]
    fn events_are_copied_without_their_guests() {
        let found = read(
            "BEGIN:VEVENT\nUID:b\nDTSTART;VALUE=DATE:20260812\nDTEND;VALUE=DATE:20260814\nSUMMARY:Feria\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:a\nDTSTART:20260706T070000Z\nDTEND:20260706T080000Z\nSUMMARY:Comité\\, junta\nDESCRIPTION:Uno\\nDos\nORGANIZER:mailto:eva@x.com\nATTENDEE:mailto:ana@x.com\nBEGIN:VALARM\nATTENDEE:mailto:aviso@x.com\nTRIGGER:-PT5M\nEND:VALARM\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:c\nDTSTART:20260707T070000Z\nSTATUS:CANCELLED\nSUMMARY:Anulada\nEND:VEVENT\n\
             BEGIN:VEVENT\nUID:d\nSUMMARY:Sin fecha\nEND:VEVENT",
        );
        let titles: Vec<&str> = found.iter().map(|item| item.events[0].title.as_str()).collect();
        assert_eq!(titles, ["Comité, junta", "Feria"]);
        assert_eq!(found[0].events[0].notes, "Uno\nDos");
        assert!(found[1].events[0].all_day && (found[1].events[0].end - found[1].events[0].start).num_days() == 2);
        let source = &found[0].source;
        assert!(!source.contains("@x.com") && !source.contains("METHOD") && source.contains("TRIGGER:-PT5M"), "{source}");
        assert_eq!(source.matches("DTSTAMP:").count(), 1);
        assert!(source.contains("UID:a") && !source.contains("Feria"));
    }

    #[test]
    fn plain_series_stay_series_and_the_rest_become_single_events() {
        let series = |rule: &str| {
            read(&format!("BEGIN:VEVENT\nUID:s\nDTSTART;VALUE=DATE:20260706\nSUMMARY:Serie\n{rule}\nEND:VEVENT")).remove(0)
        };
        let weekly = series("RRULE:FREQ=WEEKLY;BYDAY=MO,WE;COUNT=4;WKST=MO");
        let rule = weekly.events[0].recurrence.clone().expect("serie");
        assert_eq!((rule.weekdays.len(), rule.until, weekly.loose), (2, Some(day("2026-07-15")), false));
        let workdays = series("RRULE:FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR");
        assert_eq!(workdays.events[0].recurrence.as_ref().map(|rule| (rule.frequency, rule.until)), Some((Frequency::Weekly, None)));

        // El primer lunes de cada mes no se puede crear igual: trece citas en un año justo.
        let first_monday = series("RRULE:FREQ=MONTHLY;BYDAY=1MO");
        assert!(first_monday.loose && first_monday.events.iter().all(|event| event.recurrence.is_none()));
        assert_eq!(first_monday.events.len(), 13);
        let skipping = series("RRULE:FREQ=WEEKLY;COUNT=3\nEXDATE;VALUE=DATE:20260713");
        assert_eq!((skipping.loose, skipping.events.len()), (true, 2));
        // Y en CalDAV la regla va entera.
        assert!(first_monday.source.contains("BYDAY=1MO"));
    }

    #[test]
    fn other_files_are_refused() {
        assert!(read_file("<html>", day("2026-07-01")).is_err());
        assert!(read_file("BEGIN:VCALENDAR\nEND:VCALENDAR", day("2026-07-01")).is_err());
        assert!(read_file("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1", day("2026-07-01")).is_err());
    }
}
