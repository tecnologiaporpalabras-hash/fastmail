//! Estado y acciones del calendario: carga de todas las cuentas, calendarios visibles y sus
//! conjuntos, y el alta rapida en lenguaje natural.

use chrono::{TimeZone, Timelike};

use super::{AppState, Notice, Severity, TaskTarget, mutate, read, save_settings_after, spawn};
use crate::connectors;
use crate::model::{CalendarEvent, CalendarInfo, CalendarSet, MailAccount, NewEvent};
use crate::planner::{self, CalendarMode};
use crate::quick_add::{self, EntryKind, QuickEntry};

/// Resultado de mover o importar, encima del calendario.
#[derive(Clone, Debug, PartialEq)]
pub struct Banner {
    pub notice: Notice,
    /// El movimiento que lo dejaria como estaba.
    pub undo: Option<super::event_edit::Move>,
}

/// Lo nuevo del calendario. El resto (vista, dia, eventos) sigue en `AppState`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CalendarUi {
    /// Calendarios de todas las cuentas, en el orden de las cuentas.
    pub calendars: Vec<CalendarInfo>,
    /// Texto del alta rapida.
    pub quick_text: String,
    pub creating: bool,
    pub quick_notice: Option<Notice>,
    /// Cuenta que debe volver a iniciar sesion para poder crear eventos.
    pub needs_consent: Option<String>,
    /// Cuentas cuya sesion es anterior al calendario: hay que volver a iniciarla para leerlo.
    pub needs_access: Vec<String>,
    /// Nombre del conjunto que se esta guardando; `None` si no se esta guardando.
    pub new_set_name: Option<String>,
    /// Evento que se esta cambiando.
    pub editor: Option<super::event_edit::EventEditor>,
    /// Evento por el que se pregunta antes de borrarlo.
    pub confirm_delete: Option<CalendarEvent>,
    /// Cita con invitados que se acaba de arrastrar: se pregunta antes de avisarles.
    pub confirm_move: Option<super::event_edit::Move>,
    pub banner: Option<Banner>,
    /// Archivo `.ics` leido, a falta de confirmar.
    pub import: Option<super::ics::IcsImport>,
    /// Se esta borrando un evento o contestando una invitacion.
    pub working: bool,
    /// Resultado de lo ultimo que se hizo con el evento elegido.
    pub event_notice: Option<Notice>,
}

/// Donde acabara lo que se escribe en el alta rapida.
#[derive(Clone, Debug, PartialEq)]
pub enum QuickTarget {
    Calendar(CalendarInfo),
    /// Sin ningun calendario sincronizado: un evento local de esta sesion.
    Local,
    TaskList(TaskTarget),
    /// Una tarea sin listas de tareas sincronizadas.
    Nowhere,
}

impl AppState {
    pub fn calendar_hidden(&self, key: &str) -> bool {
        self.settings.calendar.hidden.iter().any(|hidden| hidden == key)
    }

    /// Eventos de los calendarios visibles, mas los locales de la sesion.
    pub fn visible_events(&self) -> Vec<CalendarEvent> {
        let mut events: Vec<CalendarEvent> =
            self.calendar_events.iter().filter(|event| !self.calendar_hidden(&event.calendar_key())).cloned().collect();
        events.extend(self.local_events.iter().cloned());
        events
    }

    /// Color del calendario: el suyo; si no tiene, el de su cuenta; si no, uno fijo por posicion.
    pub fn calendar_color(&self, account_id: &str, calendar_id: &str) -> String {
        const PALETTE: [&str; 6] = ["#0F6CBD", "#C239B3", "#038387", "#CA5010", "#8764B8", "#107C10"];
        if account_id.is_empty() {
            return "#8764B8".to_string();
        }
        let position = self.cal.calendars.iter().position(|calendar| calendar.account_id == account_id && calendar.id == calendar_id);
        if let Some(calendar) = position.map(|index| &self.cal.calendars[index])
            && !calendar.color.is_empty()
        {
            return calendar.color.clone();
        }
        let account = self.settings.accounts.iter().find(|account| account.id == account_id);
        // El predeterminado toma el color de la cuenta; los demas, de la paleta para distinguirlos.
        let is_default = position.is_none_or(|index| self.cal.calendars[index].is_default);
        match account.map(|account| account.color.trim()).filter(|color| !color.is_empty()) {
            Some(color) if is_default => color.to_string(),
            _ => PALETTE[position.unwrap_or(0) % PALETTE.len()].to_string(),
        }
    }

    /// Lo que se entiende ahora mismo del alta rapida.
    pub fn quick_entry(&self) -> Option<QuickEntry> {
        let text = self.cal.quick_text.trim();
        (!text.is_empty()).then(|| quick_add::parse(text, chrono::Local::now().naive_local()))
    }

    pub fn quick_target(&self, entry: &QuickEntry) -> QuickTarget {
        let hint = entry.calendar.as_deref().unwrap_or_default();
        if entry.kind == EntryKind::Task {
            let targets = self.task_targets();
            let named = quick_add::match_calendar(hint, &targets, |target| {
                target.label.split(" (").next().unwrap_or(&target.label)
            });
            return match named.cloned().or_else(|| self.new_task_target()) {
                Some(target) => QuickTarget::TaskList(target),
                None => QuickTarget::Nowhere,
            };
        }
        let writable: Vec<CalendarInfo> = self
            .cal
            .calendars
            .iter()
            .filter(|calendar| calendar.can_edit && !self.calendar_hidden(&calendar.key()))
            .cloned()
            .collect();
        // Por nombre se buscan tambien los ocultos: «/trabajo» es una eleccion explicita.
        let all_writable: Vec<CalendarInfo> = self.cal.calendars.iter().filter(|calendar| calendar.can_edit).cloned().collect();
        if let Some(calendar) = quick_add::match_calendar(hint, &all_writable, |calendar| calendar.name.as_str()) {
            return QuickTarget::Calendar(calendar.clone());
        }
        let preferred = writable
            .iter()
            .find(|calendar| calendar.is_default && self.selected_account().is_some_and(|account| account.id == calendar.account_id))
            .or_else(|| writable.iter().find(|calendar| calendar.is_default))
            .or_else(|| writable.first())
            .or_else(|| all_writable.iter().find(|calendar| calendar.is_default));
        match preferred {
            Some(calendar) => QuickTarget::Calendar(calendar.clone()),
            None if self.cal.calendars.is_empty()
                && self.settings.accounts.iter().any(|account| connectors::supports_calendar(account) && !self.cal.needs_access.contains(&account.id)) =>
            {
                // Aun cargando: mejor no crear nada local por error.
                QuickTarget::Nowhere
            }
            None => QuickTarget::Local,
        }
    }
}

fn calendar_accounts() -> Vec<MailAccount> {
    read(|state| state.settings.accounts.iter().filter(|account| connectors::supports_calendar(account)).cloned().collect())
}

/// Pide los eventos de todas las cuentas con calendario, si lo que se ve no esta ya cargado.
pub fn load_calendar() {
    let accounts = calendar_accounts();
    if accounts.is_empty() {
        mutate(|state| {
            state.calendar_events.clear();
            state.cal.calendars.clear();
            state.cal.needs_access.clear();
            state.calendar_notice = Some(Notice::new(
                Severity::Info,
                "Ninguna cuenta tiene calendario. Elige de dónde traerlo en Configuración › Cuentas › Calendario y tareas.",
            ));
        });
        return;
    }
    let wanted = mutate(|state| {
        let range = planner::load_range(state.calendar_mode, state.calendar_day());
        let covered = state.calendar_range.is_some_and(|(from, to)| from <= range.0 && range.1 <= to);
        if covered {
            return None;
        }
        state.calendar_loading = true;
        state.calendar_notice = None;
        state.calendar_range = Some(range);
        Some(range)
    });
    let Some((first, end)) = wanted else {
        return;
    };
    spawn("calendar", move || {
        let mut calendars = Vec::new();
        let mut events = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let mut needs_access: Vec<String> = Vec::new();
        for account in &accounts {
            match connectors::calendar_range(account, first, end) {
                Ok((found, items)) => {
                    calendars.extend(found);
                    events.extend(items);
                }
                Err(error) => {
                    failed.push(account.id.clone());
                    if error.contains(connectors::oauth::NEEDS_CALENDAR_ACCESS) {
                        needs_access.push(account.id.clone());
                        continue;
                    }
                    errors.push(if accounts.len() > 1 { format!("{}: {error}", account.label()) } else { error });
                }
            }
        }
        let stale = mutate(|state| {
            // Si mientras tanto se ha ido a otro mes, esta respuesta ya no sirve.
            if state.calendar_range != Some((first, end)) {
                return false;
            }
            // Ni si una cuenta se ha quitado, se ha añadido o trae ya su calendario de otro sitio.
            let current: Vec<&MailAccount> =
                state.settings.accounts.iter().filter(|account| connectors::supports_calendar(account)).collect();
            if current.len() != accounts.len()
                || current.iter().zip(&accounts).any(|(now, asked)| now.id != asked.id || !now.same_services(asked))
            {
                return true;
            }
            state.calendar_loading = false;
            state.cal.needs_access = needs_access;
            if failed.len() == accounts.len() {
                state.calendar_range = None;
            }
            // Una cuenta que falla conserva lo que ya se veia de ella.
            let kept = |account_id: &str| failed.iter().any(|id| id == account_id);
            let mut merged_calendars: Vec<CalendarInfo> =
                state.cal.calendars.iter().filter(|calendar| kept(&calendar.account_id)).cloned().collect();
            merged_calendars.extend(calendars);
            let order = |account_id: &str| state.settings.accounts.iter().position(|account| account.id == account_id);
            merged_calendars.sort_by_key(|calendar| order(&calendar.account_id));
            state.cal.calendars = merged_calendars;
            let mut merged_events: Vec<CalendarEvent> =
                state.calendar_events.iter().filter(|event| kept(&event.account_id)).cloned().collect();
            merged_events.extend(events);
            state.calendar_events = merged_events;
            if !errors.is_empty() {
                state.calendar_notice = Some(Notice::new(Severity::Error, errors.join("\n")));
            }
            false
        });
        if stale {
            refresh_calendar();
        }
    });
}

/// Vuelve a pedir los eventos aunque ya esten cargados.
pub fn refresh_calendar() {
    mutate(|state| state.calendar_range = None);
    load_calendar();
}

pub fn set_calendar_mode(mode: CalendarMode) {
    mutate(|state| state.calendar_mode = mode);
    load_calendar();
}

/// Avanza o retrocede un dia, una semana, un mes o un año, segun la vista.
pub fn calendar_step(delta: i32) {
    mutate(|state| state.calendar_day = Some(planner::step(state.calendar_mode, state.calendar_day(), delta)));
    load_calendar();
}

pub fn calendar_today() {
    mutate(|state| state.calendar_day = None);
    load_calendar();
}

pub fn select_calendar_day(day: chrono::NaiveDate) {
    mutate(|state| state.calendar_day = Some(day));
    load_calendar();
}

/// Desde el mes o el año, un dia se abre en la vista de dia.
pub fn open_calendar_day(day: chrono::NaiveDate) {
    mutate(|state| {
        state.calendar_day = Some(day);
        state.calendar_mode = CalendarMode::Day;
    });
    load_calendar();
}

/// Desde el año, un mes se abre en la vista de mes.
pub fn open_calendar_month(day: chrono::NaiveDate) {
    mutate(|state| {
        state.calendar_day = Some(day);
        state.calendar_mode = CalendarMode::Month;
    });
    load_calendar();
}

pub fn toggle_calendar_tasks() {
    mutate(|state| state.calendar_hide_tasks = !state.calendar_hide_tasks);
}

/// `key` es la de `CalendarEvent::key`: el ID solo no es unico entre cuentas.
pub fn select_event(key: Option<String>) {
    mutate(|state| {
        if state.selected_event != key {
            state.cal.event_notice = None;
            // Con un cambio guardandose, el formulario espera a saber si ha salido bien.
            state.cal.editor = state.cal.editor.take().filter(|editor| editor.saving);
        }
        state.selected_event = key;
    });
}

// ---------- Calendarios visibles y conjuntos ----------

/// Muestra u oculta un calendario. Fija el valor recibido: la casilla tambien avisa cuando la
/// interfaz le pone el valor por codigo, y entonces no hay nada que cambiar.
pub fn set_calendar_visible(key: String, visible: bool) {
    if read(|state| state.calendar_hidden(&key) != visible) {
        return;
    }
    save_settings_after(|state| {
        let hidden = &mut state.settings.calendar.hidden;
        hidden.retain(|item| item != &key);
        if !visible {
            hidden.push(key.clone());
        }
        state.settings.calendar.active_set = matching_set(state);
    });
}

/// Nombre del conjunto que coincide con lo que se ve, o vacio si se ven todos o ninguno coincide.
fn matching_set(state: &AppState) -> String {
    let keys: Vec<String> = state.cal.calendars.iter().map(CalendarInfo::key).collect();
    let mut visible: Vec<&String> = keys.iter().filter(|key| !state.calendar_hidden(key)).collect();
    if visible.len() == keys.len() {
        return String::new();
    }
    visible.sort();
    state
        .settings
        .calendar
        .sets
        .iter()
        .find(|set| {
            // Solo cuentan los calendarios que existen: uno borrado no impide reconocer el conjunto.
            let mut members: Vec<&String> = set.calendars.iter().filter(|key| keys.contains(key)).collect();
            members.sort();
            members.dedup();
            members == visible
        })
        .map(|set| set.name.clone())
        .unwrap_or_default()
}

/// Aplica un conjunto: se ven sus calendarios y se ocultan los demas. Vacio: todos.
pub fn apply_calendar_set(name: String) {
    save_settings_after(|state| {
        let keys: Vec<String> = state.cal.calendars.iter().map(CalendarInfo::key).collect();
        let members = state.settings.calendar.sets.iter().find(|set| set.name == name).map(|set| set.calendars.clone());
        state.settings.calendar.hidden = match &members {
            Some(members) => keys.into_iter().filter(|key| !members.contains(key)).collect(),
            None => Vec::new(),
        };
        state.settings.calendar.active_set = if members.is_some() { name.clone() } else { String::new() };
    });
}

pub fn start_new_calendar_set() {
    mutate(|state| state.cal.new_set_name = Some(String::new()));
}

pub fn set_new_calendar_set_name(name: String) {
    mutate(|state| {
        if state.cal.new_set_name.is_some() {
            state.cal.new_set_name = Some(name);
        }
    });
}

pub fn cancel_new_calendar_set() {
    mutate(|state| state.cal.new_set_name = None);
}

/// Guarda los calendarios visibles como un conjunto. Con el mismo nombre, lo sustituye.
pub fn save_calendar_set() {
    let Some(name) = read(|state| state.cal.new_set_name.clone()).map(|name| name.trim().to_string()) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    save_settings_after(|state| {
        let calendars: Vec<String> =
            state.cal.calendars.iter().map(CalendarInfo::key).filter(|key| !state.calendar_hidden(key)).collect();
        let sets = &mut state.settings.calendar.sets;
        sets.retain(|set| set.name != name);
        sets.push(CalendarSet { name: name.clone(), calendars });
        state.settings.calendar.active_set = name.clone();
        state.cal.new_set_name = None;
    });
}

pub fn delete_calendar_set(name: String) {
    save_settings_after(|state| {
        state.settings.calendar.sets.retain(|set| set.name != name);
        if state.settings.calendar.active_set == name {
            state.settings.calendar.active_set.clear();
        }
    });
}

// ---------- Alta rapida ----------

pub fn set_quick_text(text: String) {
    mutate(|state| {
        if state.cal.quick_text != text {
            state.cal.quick_text = text;
            state.cal.quick_notice = None;
        }
    });
}

pub fn cancel_quick_add() {
    mutate(|state| {
        state.cal.quick_text.clear();
        state.cal.quick_notice = None;
    });
}

/// Pide permiso para crear eventos: vuelve a iniciar la sesion de esa cuenta.
pub fn allow_calendar_writes() {
    if let Some(account_id) = read(|state| state.cal.needs_consent.clone()) {
        mutate(|state| state.cal.needs_consent = None);
        super::request_pim_access(&account_id);
    }
}

/// Crea lo que se ve en la vista previa.
pub fn submit_quick_add() {
    let job = read(|state| {
        if state.cal.creating {
            return None;
        }
        let entry = state.quick_entry()?;
        if entry.title.trim().is_empty() {
            return None;
        }
        let target = state.quick_target(&entry);
        let account = match &target {
            QuickTarget::Calendar(calendar) => state.settings.accounts.iter().find(|account| account.id == calendar.account_id).cloned(),
            QuickTarget::TaskList(target) => state.settings.accounts.iter().find(|account| account.id == target.account_id).cloned(),
            _ => None,
        };
        Some((entry, target, account))
    });
    let Some((entry, target, account)) = job else {
        return;
    };
    match target {
        QuickTarget::Nowhere => mutate(|state| {
            state.cal.quick_notice = Some(Notice::new(
                Severity::Info,
                if entry.kind == EntryKind::Task {
                    "Ninguna cuenta tiene listas de tareas. Elige dónde guardarlas en Configuración › Cuentas › Calendario y tareas."
                } else {
                    "Espera a que se carguen tus calendarios."
                },
            ));
        }),
        QuickTarget::Local => mutate(|state| {
            let (start, end) = entry.span();
            let epoch = |value: chrono::NaiveDateTime| {
                chrono::Local
                    .from_local_datetime(&value)
                    .earliest()
                    .map(|local| local.timestamp())
                    .unwrap_or_else(|| planner::local_midnight(value.date()) + i64::from(value.time().num_seconds_from_midnight()))
            };
            let id = format!("local-event-{}", state.local_events.len() + 1);
            state.local_events.push(CalendarEvent {
                id,
                title: entry.title.clone(),
                start_epoch: Some(epoch(start)),
                end_epoch: Some(epoch(end)),
                all_day: entry.all_day(),
                time: quick_add::when_text(&entry, chrono::Local::now().date_naive()),
                location: entry.location.clone(),
                calendar: "Local".to_string(),
                ..CalendarEvent::default()
            });
            state.cal.quick_text.clear();
            state.cal.quick_notice =
                Some(Notice::new(Severity::Success, format!("«{}» creado solo en esta sesión.", entry.title)));
        }),
        QuickTarget::TaskList(target) => {
            let Some(account) = account else { return };
            mutate(|state| state.cal.creating = true);
            let due = entry.date_given.then_some(entry.date);
            spawn("quick-task", move || {
                let result = connectors::add_task(&account, &target.list_id, &entry.title, due);
                mutate(|state| {
                    state.cal.creating = false;
                    match result {
                        Ok(task) => {
                            state.pim.entry(account.id.clone()).or_default().tasks.insert(0, task);
                            state.cal.quick_text.clear();
                            state.cal.quick_notice =
                                Some(Notice::new(Severity::Success, format!("Tarea «{}» añadida a {}.", entry.title, target.label)));
                        }
                        Err(error) => state.cal.quick_notice = Some(Notice::new(Severity::Error, error)),
                    }
                });
            });
        }
        QuickTarget::Calendar(calendar) => {
            let Some(account) = account else { return };
            mutate(|state| state.cal.creating = true);
            let (start, end) = entry.span();
            let event = NewEvent {
                title: entry.title.clone(),
                start,
                end,
                all_day: entry.all_day(),
                location: entry.location.clone(),
                notes: String::new(),
                recurrence: entry.recurrence.clone(),
            };
            spawn("quick-event", move || {
                let result = connectors::create_event(&account, &calendar.id, &event);
                let created = result.is_ok();
                mutate(|state| {
                    state.cal.creating = false;
                    match result {
                        Ok(()) => {
                            state.cal.quick_text.clear();
                            state.cal.quick_notice =
                                Some(Notice::new(Severity::Success, format!("«{}» creado en {}.", event.title, calendar.name)));
                            state.calendar_day = Some(event.start.date());
                        }
                        Err(error) => {
                            if error.contains(connectors::oauth::NEEDS_CALENDAR_CONSENT) {
                                state.cal.needs_consent = Some(account.id.clone());
                            }
                            state.cal.quick_notice = Some(Notice::new(Severity::Error, error));
                        }
                    }
                });
                if created {
                    refresh_calendar();
                }
            });
        }
    }
}

