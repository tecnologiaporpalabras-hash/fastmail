//! Importar un archivo `.ics`: se lee, se enseña lo que trae y se copia al calendario elegido.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{Duration, Local};

use super::calendar::{Banner, refresh_calendar};
use super::{AppState, Notice, Severity, mutate, read, spawn};
use crate::connectors;
use crate::connectors::ical::import::{ImportedEvent, read_file};
use crate::model::CalendarInfo;

const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Dias que se miran de una vez para no repetir citas: Microsoft no admite mas de cinco años.
const MAX_RANGE: i64 = 1800;

#[derive(Clone, Debug, PartialEq)]
pub struct IcsImport {
    pub file: String,
    pub events: Arc<Vec<ImportedEvent>>,
    /// Clave `cuenta/calendario` de destino.
    pub target: String,
    /// Cuantas van, mientras se copian.
    pub done: Option<usize>,
}

impl AppState {
    pub fn writable_calendars(&self) -> Vec<&CalendarInfo> {
        self.cal.calendars.iter().filter(|calendar| calendar.can_edit).collect()
    }
}

fn show(severity: Severity, text: impl Into<String>) {
    let notice = Notice::new(severity, text);
    mutate(|state| state.cal.banner = Some(Banner { notice, undo: None }));
}

pub fn pick_ics() {
    let dialog = crate::native::owned_file_dialog(rfd::FileDialog::new().set_title("Importar citas").add_filter("Calendario", &["ics"]));
    spawn("read-ics", move || {
        let Some(path) = dialog.pick_file() else { return };
        let parsed = std::fs::metadata(&path)
            .map_err(|error| error.to_string())
            .and_then(|info| if info.len() > MAX_BYTES { Err("El archivo supera los 10 MB.".to_string()) } else { Ok(()) })
            .and_then(|()| std::fs::read(&path).map_err(|error| error.to_string()))
            .and_then(|bytes| read_file(&String::from_utf8_lossy(&bytes), Local::now().date_naive()));
        let file = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        match parsed {
            Err(error) => show(Severity::Error, format!("No se pudo importar {file}: {error}")),
            Ok(events) => mutate(|state| {
                let calendars = state.writable_calendars();
                let preferred = calendars
                    .iter()
                    .find(|calendar| calendar.is_default && calendar.account_id == state.selected_account_id)
                    .or_else(|| calendars.iter().find(|calendar| calendar.is_default))
                    .or(calendars.first());
                let Some(target) = preferred.map(|calendar| calendar.key()) else {
                    state.cal.banner = Some(Banner {
                        notice: Notice::new(Severity::Warning, "No hay ningún calendario en el que se puedan guardar citas."),
                        undo: None,
                    });
                    return;
                };
                state.cal.banner = None;
                state.cal.import = Some(IcsImport { file, events: Arc::new(events), target, done: None });
            }),
        }
    });
}

pub fn set_target(key: &str) {
    if read(|state| state.cal.import.as_ref().is_some_and(|import| import.done.is_none() && import.target != key)) {
        mutate(|state| {
            if let Some(import) = &mut state.cal.import {
                import.target = key.to_string();
            }
        });
    }
}

pub fn cancel() {
    mutate(|state| {
        if state.cal.import.as_ref().is_some_and(|import| import.done.is_none()) {
            state.cal.import = None;
        }
    });
}

fn epoch(value: chrono::NaiveDateTime) -> i64 {
    connectors::events::in_zone(value, connectors::events::local_zone()).timestamp()
}

pub fn run() {
    let job = mutate(|state| {
        let import = state.cal.import.as_mut().filter(|import| import.done.is_none())?;
        let calendar = state.cal.calendars.iter().find(|calendar| calendar.key() == import.target)?.clone();
        let account = state.settings.accounts.iter().find(|account| account.id == calendar.account_id)?.clone();
        import.done = Some(0);
        Some((account, calendar, import.events.clone()))
    });
    let Some((account, calendar, events)) = job else { return };
    spawn("import-ics", move || {
        let starts = || events.iter().filter_map(|item| item.events.first()).map(|event| event.start.date());
        let (Some(first), Some(last)) = (starts().min(), starts().max()) else { return };
        // Lo que ya esta no se copia otra vez: importar dos veces el mismo archivo no duplica nada.
        let known: Result<HashSet<(String, i64)>, String> =
            connectors::calendar_range(&account, first.max(last - Duration::days(MAX_RANGE)), last + Duration::days(1)).map(|(_, found)| {
                found
                    .into_iter()
                    .filter(|event| event.calendar_id == calendar.id)
                    .filter_map(|event| Some((event.title.trim().to_string(), event.start_epoch?)))
                    .collect()
            });
        let (mut added, mut repeated, mut failed) = (0, 0, 0);
        let mut problem = known.as_ref().err().cloned();
        if let Ok(known) = known {
            for (index, item) in events.iter().enumerate() {
                if index > 0 && index % 5 == 0 {
                    mutate(|state| {
                        if let Some(import) = &mut state.cal.import {
                            import.done = Some(index);
                        }
                    });
                }
                if item.events.first().is_some_and(|event| known.contains(&(event.title.trim().to_string(), epoch(event.start)))) {
                    repeated += 1;
                    continue;
                }
                match connectors::import_event(&account, &calendar.id, item) {
                    Ok(()) => added += 1,
                    Err(error) => {
                        failed += 1;
                        let no_permission = error.contains(connectors::oauth::NEEDS_CALENDAR_CONSENT);
                        problem = Some(error);
                        // Sin permiso o con varios fallos seguidos al empezar no tiene sentido insistir.
                        if no_permission || (added == 0 && failed >= 3) {
                            break;
                        }
                    }
                }
            }
        }
        let text = summary(added, repeated, failed, &calendar.name);
        mutate(|state| {
            state.cal.import = None;
            if added > 0 && let Some(day) = starts().find(|day| *day >= Local::now().date_naive()).or_else(|| starts().last()) {
                state.calendar_day = Some(day);
            }
            let notice = match problem {
                Some(error) => {
                    if error.contains(connectors::oauth::NEEDS_CALENDAR_CONSENT) {
                        state.cal.needs_consent = Some(account.id.clone());
                    }
                    Notice::new(if added > 0 { Severity::Warning } else { Severity::Error }, format!("{text} {error}"))
                }
                None => Notice::new(Severity::Success, text),
            };
            state.cal.banner = Some(Banner { notice, undo: None });
        });
        if added > 0 {
            refresh_calendar();
        }
    });
}

fn summary(added: usize, repeated: usize, failed: usize, calendar: &str) -> String {
    let count = |total: usize, one: &str, many: &str| if total == 1 { format!("1 {one}") } else { format!("{total} {many}") };
    let mut text = match added {
        0 => "No se ha añadido ninguna cita.".to_string(),
        added => format!("{} en {calendar}.", count(added, "cita añadida", "citas añadidas")),
    };
    if repeated > 0 {
        text.push_str(&format!(" {} ya estaba{}.", count(repeated, "cita", "citas"), if repeated == 1 { "" } else { "n" }));
    }
    if failed > 0 {
        text.push_str(&format!(" {} sin copiar.", count(failed, "cita", "citas")));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_says_what_happened() {
        assert_eq!(summary(2, 0, 0, "Casa"), "2 citas añadidas en Casa.");
        assert_eq!(summary(1, 1, 3, "Casa"), "1 cita añadida en Casa. 1 cita ya estaba. 3 citas sin copiar.");
        assert_eq!(summary(0, 4, 0, "Casa"), "No se ha añadido ninguna cita. 4 citas ya estaban.");
    }
}
