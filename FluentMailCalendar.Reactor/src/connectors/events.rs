//! Lo comun a los calendarios de Google y CalDAV: zonas horarias, reglas de repeticion y textos.

use chrono::{DateTime, Datelike, Duration, Local, LocalResult, NaiveDateTime, TimeZone, Utc, Weekday};
use chrono_tz::Tz;

use crate::model::NewEvent;
use crate::quick_add::{Frequency, Recurrence};

/// Las notas se muestran en el detalle; las de las invitaciones de Teams pueden ser largas.
const MAX_NOTES: usize = 4000;

pub fn clip_notes(text: &str) -> String {
    let notes = text.replace("\r\n", "\n").trim().to_string();
    if notes.chars().count() > MAX_NOTES {
        notes.chars().take(MAX_NOTES).collect::<String>() + "…"
    } else {
        notes
    }
}

/// «15/12 09:00 - 10:30», en la hora local del equipo.
pub fn time_text(start: Option<i64>, end: Option<i64>, all_day: bool) -> String {
    let local = |epoch: i64| Local.timestamp_opt(epoch, 0).single();
    match (start.and_then(local), end.and_then(local)) {
        (Some(start), _) if all_day => format!("{} - Todo el día", start.format("%d/%m")),
        (Some(start), Some(end)) => format!("{} {} - {}", start.format("%d/%m"), start.format("%H:%M"), end.format("%H:%M")),
        _ => "Hora no disponible".to_string(),
    }
}

// ---------- Zonas horarias ----------

/// Zona del equipo con su nombre IANA («Europe/Madrid»): una cita semanal a las 9:00 debe seguir a
/// las 9:00 tras el cambio de hora.
pub fn local_zone() -> Tz {
    iana_time_zone::get_timezone().ok().and_then(|name| name.parse().ok()).unwrap_or(Tz::UTC)
}

/// Zona de un `TZID`. Cada programa la escribe a su manera: nombre IANA, con un prefijo delante
/// («/freeassociation.sourceforge.net/Europe/Madrid») o el nombre de Windows («Romance Standard Time»).
pub fn zone_named(name: &str) -> Option<Tz> {
    let name = name.trim().trim_matches('"');
    if name.is_empty() {
        return None;
    }
    let mut rest = name.trim_start_matches('/');
    loop {
        if let Ok(zone) = rest.parse::<Tz>() {
            return Some(zone);
        }
        match rest.split_once('/') {
            Some((_, tail)) => rest = tail,
            None => break,
        }
    }
    windows_zone(name)
}

#[cfg(windows)]
fn windows_zone(name: &str) -> Option<Tz> {
    let wide: Vec<u16> = name.encode_utf16().collect();
    let mut buffer = [0_u16; 128];
    let mut status = 0;
    // SAFETY: los punteros y sus longitudes describen `wide` y `buffer`, vivos durante la llamada.
    let length = unsafe {
        windows_sys::Win32::Globalization::ucal_getTimeZoneIDForWindowsID(
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null(),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            &mut status,
        )
    };
    let length = usize::try_from(length).ok().filter(|length| status <= 0 && (1..=buffer.len()).contains(length))?;
    String::from_utf16_lossy(&buffer[..length]).parse().ok()
}

#[cfg(not(windows))]
fn windows_zone(_: &str) -> Option<Tz> {
    None
}

/// Una hora que se salta el cambio de hora pasa a la siguiente que existe.
pub fn in_zone(value: NaiveDateTime, zone: Tz) -> DateTime<Tz> {
    match zone.from_local_datetime(&value) {
        LocalResult::Single(found) | LocalResult::Ambiguous(found, _) => found,
        LocalResult::None => zone
            .from_local_datetime(&(value + Duration::hours(1)))
            .earliest()
            .unwrap_or_else(|| zone.from_utc_datetime(&value)),
    }
}

// ---------- Repeticiones ----------

pub fn day_code(day: Weekday) -> &'static str {
    ["MO", "TU", "WE", "TH", "FR", "SA", "SU"][day.num_days_from_monday() as usize]
}

/// Valor de `RRULE` de un evento nuevo. `UNTIL` va en la misma clase de valor que el inicio: fecha
/// en los de todo el dia e instante UTC en los demas, como pide el RFC 5545.
pub fn recurrence_rule(rule: &Recurrence, event: &NewEvent, zone: Tz) -> String {
    let frequency = match rule.frequency {
        Frequency::Daily => "DAILY",
        Frequency::Weekly => "WEEKLY",
        Frequency::Monthly => "MONTHLY",
        Frequency::Yearly => "YEARLY",
    };
    let mut text = format!("FREQ={frequency}");
    if rule.interval > 1 {
        text.push_str(&format!(";INTERVAL={}", rule.interval));
    }
    if rule.frequency == Frequency::Weekly {
        let days: Vec<&str> = if rule.weekdays.is_empty() {
            vec![day_code(event.start.date().weekday())]
        } else {
            rule.weekdays.iter().map(|day| day_code(*day)).collect()
        };
        text.push_str(&format!(";BYDAY={}", days.join(",")));
    }
    if let Some(until) = rule.until {
        if event.all_day {
            text.push_str(&format!(";UNTIL={}", until.format("%Y%m%d")));
        } else {
            let last = in_zone(until.and_hms_opt(23, 59, 59).unwrap_or_default(), zone).with_timezone(&Utc);
            text.push_str(&format!(";UNTIL={}", last.format("%Y%m%dT%H%M%SZ")));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn zones_are_found_by_any_of_their_names() {
        assert_eq!(zone_named("Europe/Madrid"), Some(Tz::Europe__Madrid));
        assert_eq!(zone_named("/freeassociation.sourceforge.net/Europe/Madrid"), Some(Tz::Europe__Madrid));
        assert_eq!(zone_named("\"America/Argentina/Buenos_Aires\""), Some(Tz::America__Argentina__Buenos_Aires));
        // ICU elige Paris para esta zona de Windows: mismas horas que Madrid.
        assert_eq!(zone_named("Romance Standard Time"), Some(Tz::Europe__Paris));
        assert_eq!(zone_named("Pacific Standard Time"), Some(Tz::America__Los_Angeles));
        assert_eq!(zone_named("Zona inventada"), None);
        assert_eq!(zone_named(""), None);
    }

    #[test]
    fn until_matches_the_kind_of_start() {
        let day = NaiveDate::from_ymd_opt(2026, 7, 6).expect("lunes");
        let mut event = NewEvent {
            title: "Reunión".into(),
            start: day.and_hms_opt(9, 0, 0).expect("hora"),
            end: day.and_hms_opt(10, 0, 0).expect("hora"),
            all_day: false,
            location: String::new(),
            notes: String::new(),
            recurrence: None,
        };
        let mut rule = Recurrence {
            frequency: Frequency::Weekly,
            interval: 2,
            weekdays: vec![Weekday::Mon, Weekday::Wed],
            until: NaiveDate::from_ymd_opt(2026, 7, 31),
        };
        let zone = Tz::Europe__Madrid;
        // Medianoche de Madrid en verano son las 22:00 UTC.
        assert_eq!(recurrence_rule(&rule, &event, zone), "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE;UNTIL=20260731T215959Z");
        event.all_day = true;
        rule.weekdays.clear();
        assert_eq!(recurrence_rule(&rule, &event, zone), "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO;UNTIL=20260731");
    }
}
