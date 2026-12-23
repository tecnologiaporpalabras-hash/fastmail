//! Cambiar, mover y borrar eventos, y contestar invitaciones desde el calendario o desde el correo.

use std::sync::Arc;

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};

use super::calendar::{Banner, refresh_calendar};
use super::{AppState, BodyState, Notice, Severity, body_key, mutate, read, set_notice, spawn};
use crate::model::{CalendarEvent, EventAttendee, EventChange, EventResponse, EventScope, EventTimes, FolderRole, Invitation, MailAccount, MailMessage};
use crate::model::{is_valid_address, parse_recipients, recipient_address, recipient_name};
use crate::{connectors, planner, storage};

/// Lo escrito en el formulario. Fechas y horas son texto hasta que se guarda.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventEditor {
    pub event: CalendarEvent,
    pub title: String,
    pub location: String,
    pub guests: Vec<EventAttendee>,
    /// Lo que se esta escribiendo para invitar.
    pub new_guests: String,
    pub all_day: bool,
    pub start_day: String,
    pub start_time: String,
    pub end_day: String,
    pub end_time: String,
    /// Cambiar la serie entera: entonces solo el nombre y el sitio.
    pub series: bool,
    pub saving: bool,
    pub error: Option<String>,
    /// Como estaba, para mandar solo lo que cambie.
    pub before: (String, String, Option<EventTimes>),
    /// Ultimo comienzo valido: al cambiarlo, el fin se mueve lo mismo.
    pub anchor: Option<NaiveDateTime>,
}

fn single_line(text: &str) -> String {
    text.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(", ")
}

fn day_text(day: NaiveDate) -> String {
    day.format("%d/%m/%Y").to_string()
}

fn time_text(time: NaiveTime) -> String {
    format!("{}:{:02}", time.hour(), time.minute())
}

/// «14/12/2026», «14-12-26» o «14/12», que es de este año.
fn parse_day(text: &str) -> Option<NaiveDate> {
    let parts: Vec<i32> = text.trim().split(['/', '-', '.']).map(|part| part.trim().parse().ok()).collect::<Option<_>>()?;
    let (day, month, year) = match parts.as_slice() {
        [day, month] => (*day, *month, Local::now().year()),
        [day, month, year @ 0..=99] => (*day, *month, 2000 + year),
        [day, month, year @ 1900..=2999] => (*day, *month, *year),
        _ => return None,
    };
    NaiveDate::from_ymd_opt(year, u32::try_from(month).ok()?, u32::try_from(day).ok()?)
}

/// «9», «9:30» o «9.30».
fn parse_time(text: &str) -> Option<NaiveTime> {
    let text = text.trim();
    let (hour, minute) = text.split_once([':', '.']).unwrap_or((text, "0"));
    NaiveTime::from_hms_opt(hour.trim().parse().ok()?, minute.trim().parse().ok()?, 0)
}

fn local(epoch: i64) -> Option<NaiveDateTime> {
    Local.timestamp_opt(epoch, 0).single().map(|value| value.naive_local())
}

fn epoch(value: NaiveDateTime) -> i64 {
    Local
        .from_local_datetime(&value)
        .earliest()
        .map_or_else(|| planner::local_midnight(value.date()) + i64::from(value.time().num_seconds_from_midnight()), |found| found.timestamp())
}

impl EventEditor {
    fn new(event: &CalendarEvent) -> Self {
        let start = event.start_epoch.and_then(local).unwrap_or_default();
        let end = event.end_epoch.and_then(local).unwrap_or(start).max(start);
        // Se escribe el ultimo dia, no el siguiente.
        let last = if event.all_day { (end - Duration::days(1)).max(start) } else { end };
        let mut editor = Self {
            event: event.clone(),
            title: single_line(&event.title),
            location: single_line(&event.location),
            guests: event.attendees.clone(),
            all_day: event.all_day,
            start_day: day_text(start.date()),
            start_time: time_text(if event.all_day { NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default() } else { start.time() }),
            end_day: day_text(last.date()),
            end_time: time_text(if event.all_day { NaiveTime::from_hms_opt(10, 0, 0).unwrap_or_default() } else { end.time() }),
            ..Self::default()
        };
        editor.before = (editor.title.clone(), editor.location.clone(), editor.times().ok());
        editor.anchor = editor.start();
        editor
    }

    fn start(&self) -> Option<NaiveDateTime> {
        Some(parse_day(&self.start_day)?.and_time(parse_time(&self.start_time)?))
    }

    fn end(&self) -> Option<NaiveDateTime> {
        Some(parse_day(&self.end_day)?.and_time(parse_time(&self.end_time)?))
    }

    fn times(&self) -> Result<EventTimes, String> {
        let first = parse_day(&self.start_day).ok_or("Escribe el día de inicio como 14/12/2026.")?;
        let last = parse_day(&self.end_day).ok_or("Escribe el día de fin como 14/12/2026.")?;
        let (start, end) = if self.all_day {
            (first.and_time(NaiveTime::MIN), (last + Duration::days(1)).and_time(NaiveTime::MIN))
        } else {
            (
                first.and_time(parse_time(&self.start_time).ok_or("Escribe la hora de inicio como 9:30.")?),
                last.and_time(parse_time(&self.end_time).ok_or("Escribe la hora de fin como 9:30.")?),
            )
        };
        if end < start || (self.all_day && end == start) {
            return Err("El fin no puede ser anterior al inicio.".to_string());
        }
        Ok(EventTimes { start, end, all_day: self.all_day })
    }

    /// Tras cambiar el comienzo, el fin conserva la duracion.
    fn follow_start(&mut self) {
        let Some(start) = self.start() else { return };
        if let Some(before) = self.anchor.replace(start)
            && let Some(end) = self.end().and_then(|end| end.checked_add_signed(start - before))
        {
            self.end_day = day_text(end.date());
            self.end_time = time_text(end.time());
        }
    }

    pub fn shift_days(&mut self, days: i64) {
        if let Some(day) = parse_day(&self.start_day).and_then(|day| day.checked_add_signed(Duration::days(days))) {
            self.start_day = day_text(day);
            self.follow_start();
        }
    }

    /// Pasa a la lista las direcciones escritas. El error dice cual no vale.
    pub fn add_guests(&mut self) -> Result<(), String> {
        for item in parse_recipients(&self.new_guests) {
            let email = recipient_address(&item).to_string();
            if !is_valid_address(&email) || email.contains([';', ',', ':', '"', '<', '>']) {
                return Err(format!("«{}» no es una dirección de correo.", item.trim()));
            }
            if !self.guests.iter().any(|guest| guest.email.eq_ignore_ascii_case(&email)) {
                self.guests.push(EventAttendee {
                    name: recipient_name(&item).to_string(),
                    email,
                    response: "none".to_string(),
                    kind: "required".to_string(),
                });
            }
        }
        self.new_guests.clear();
        Ok(())
    }

    /// Los que se invitan y los que se quitan.
    pub fn guest_changes(&self) -> (Vec<&EventAttendee>, Vec<&EventAttendee>) {
        let missing = |list: &[EventAttendee], guest: &EventAttendee| !list.iter().any(|other| other.email.eq_ignore_ascii_case(&guest.email));
        (
            self.guests.iter().filter(|guest| missing(&self.event.attendees, guest)).collect(),
            self.event.attendees.iter().filter(|guest| missing(&self.guests, guest)).collect(),
        )
    }

    pub fn change(&self) -> Result<EventChange, String> {
        if self.title.trim().is_empty() {
            return Err("Escribe un título.".to_string());
        }
        let (added, removed) = self.guest_changes();
        let times = if self.series { None } else { Some(self.times()?).filter(|times| Some(*times) != self.before.2) };
        Ok(EventChange {
            title: (self.title != self.before.0).then(|| self.title.trim().to_string()),
            location: (self.location != self.before.1).then(|| self.location.trim().to_string()),
            times,
            guests: (!added.is_empty() || !removed.is_empty()).then(|| self.guests.clone()),
        })
    }
}

impl AppState {
    /// Una cita anulada por otro tampoco se puede cambiar, pero si quitar del calendario.
    pub fn can_delete(&self, event: &CalendarEvent) -> bool {
        event.account_id.is_empty()
            || event.can_edit
            || (event.cancelled && self.cal.calendars.iter().any(|calendar| calendar.key() == event.calendar_key() && calendar.can_edit))
    }

    pub fn can_edit(&self, event: &CalendarEvent) -> bool {
        event.account_id.is_empty() || (event.can_edit && !event.cancelled)
    }

    /// Por que no se debe contestar esa invitacion, o `None` si se puede.
    pub fn invitation_refusal(&self, account: &MailAccount, message: &MailMessage, invitation: &Invitation) -> Option<&'static str> {
        let folder = self.mail.get(&account.id).and_then(|mail| mail.folders.iter().find(|folder| folder.id == message.display_folder()));
        if invitation.cancelled {
            Some("Quien la organiza ha anulado esta cita.")
        } else if invitation.organizer_email.eq_ignore_ascii_case(account.from_address()) {
            Some("La organizas tú.")
        } else if self.scam_blocks(&body_key(&account.id, &message.id)) {
            Some("No se puede contestar porque este correo parece una estafa.")
        } else if folder.is_some_and(|folder| folder.role == FolderRole::Junk) {
            Some("Está en No deseado: contestar confirmaría tu dirección. Muévelo a la bandeja de entrada para responder.")
        } else {
            None
        }
    }
}

fn account_of(event: &CalendarEvent) -> Option<MailAccount> {
    read(|state| state.settings.accounts.iter().find(|account| account.id == event.account_id).cloned())
}

// ---------- Cambiar ----------

pub fn edit_event(event: &CalendarEvent) {
    mutate(|state| {
        state.cal.event_notice = None;
        state.cal.editor = Some(EventEditor::new(event));
    });
}

pub fn cancel_edit() {
    mutate(|state| state.cal.editor = None);
}

/// Cambia un campo. Si no cambia nada no se avisa: las casillas tambien llaman al recibir su valor.
pub fn update_editor(change: impl FnOnce(&mut EventEditor)) {
    let Some(mut editor) = read(|state| state.cal.editor.clone()).filter(|editor| !editor.saving) else { return };
    let before = editor.clone();
    change(&mut editor);
    if editor.start_day != before.start_day || editor.start_time != before.start_time {
        editor.follow_start();
    }
    if editor != before {
        editor.error = None;
        mutate(|state| state.cal.editor = Some(editor));
    }
}

pub fn invite() {
    let Some(mut editor) = read(|state| state.cal.editor.clone()).filter(|editor| !editor.saving) else { return };
    editor.error = editor.add_guests().err();
    mutate(|state| state.cal.editor = Some(editor));
}

pub fn save_edit() {
    let Some(mut editor) = read(|state| state.cal.editor.clone()).filter(|editor| !editor.saving) else { return };
    // Lo escrito sin pulsar «Invitar» tambien cuenta.
    let change = match editor.add_guests().and_then(|()| editor.change()) {
        Ok(change) if change.is_empty() => return cancel_edit(),
        Ok(change) => change,
        Err(error) => {
            return mutate(|state| {
                if let Some(editor) = &mut state.cal.editor {
                    editor.error = Some(error);
                }
            });
        }
    };
    let event = editor.event.clone();
    if event.account_id.is_empty() {
        mutate(|state| {
            state.cal.editor = None;
            if let Some(found) = state.local_events.iter_mut().find(|found| found.key() == event.key()) {
                apply_change(found, &change);
            }
        });
        return;
    }
    let Some(account) = account_of(&event) else { return };
    let scope = if editor.series { EventScope::Series } else { EventScope::One };
    mutate(|state| {
        if let Some(editor) = &mut state.cal.editor {
            editor.saving = true;
            editor.error = None;
        }
    });
    spawn("edit-event", move || {
        let result = connectors::update_event(&account, &event, &change, scope);
        let saved = result.is_ok();
        mutate(|state| match result {
            Ok(warning) => {
                state.cal.editor = None;
                state.cal.event_notice = Some(match warning {
                    Some(warning) => Notice::new(Severity::Warning, warning),
                    None => Notice::new(Severity::Success, "Cambios guardados."),
                });
                // Lo cambiado se ve ya; la recarga trae lo demas.
                if let Some(found) = state.calendar_events.iter_mut().find(|found| found.key() == event.key()) {
                    apply_change(found, &change);
                }
                if let Some(times) = change.times {
                    state.calendar_day = Some(times.start.date());
                }
            }
            Err(error) => {
                note_consent(state, &account.id, &error);
                if let Some(editor) = &mut state.cal.editor {
                    editor.saving = false;
                    editor.error = Some(error);
                }
            }
        });
        if saved {
            refresh_calendar();
        }
    });
}

fn apply_change(event: &mut CalendarEvent, change: &EventChange) {
    if let Some(title) = &change.title {
        event.title = title.clone();
    }
    if let Some(location) = &change.location {
        event.location = location.clone();
    }
    if let Some(guests) = &change.guests {
        event.attendees = guests.clone();
    }
    if let Some(times) = &change.times {
        event.all_day = times.all_day;
        event.start_epoch = Some(epoch(times.start));
        event.end_epoch = Some(epoch(times.end));
        event.time = connectors::events::time_text(event.start_epoch, event.end_epoch, event.all_day);
    }
}

fn note_consent(state: &mut AppState, account_id: &str, error: &str) {
    if error.contains(connectors::oauth::NEEDS_CALENDAR_CONSENT) {
        state.cal.needs_consent = Some(account_id.to_string());
    }
}

// ---------- Mover ----------

/// Invitados que recibiran un aviso si el evento cambia: quien lo organiza no se avisa a si mismo.
pub fn guest_count(event: &CalendarEvent) -> usize {
    event
        .attendees
        .iter()
        .filter(|person| person.kind != "resource" && person.response != "organizer" && !person.email.eq_ignore_ascii_case(&event.organizer_email))
        .count()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub event: CalendarEvent,
    pub from: EventTimes,
    pub to: EventTimes,
}

fn times_of(event: &CalendarEvent) -> Option<EventTimes> {
    let start = event.start_epoch.and_then(local)?;
    let end = event.end_epoch.and_then(local).unwrap_or(start).max(start);
    Some(EventTimes { start, end, all_day: event.all_day })
}

/// Cuando quedaria al moverlo esos dias y minutos. Un cambio de hora no altera la que se lee.
pub fn moved(event: &CalendarEvent, days: i64, minutes: i64) -> Option<EventTimes> {
    let from = times_of(event)?;
    let by = Duration::days(days) + Duration::minutes(if event.all_day { 0 } else { minutes });
    Some(EventTimes { start: from.start.checked_add_signed(by)?, end: from.end.checked_add_signed(by)?, ..from })
}

/// Mueve la cita arrastrada; si tiene invitados, antes pregunta.
pub fn ask_move(event: &CalendarEvent, days: i64, minutes: i64) {
    let (Some(from), Some(to)) = (times_of(event), moved(event, days, minutes)) else { return };
    let job = Move { event: event.clone(), from, to };
    if guest_count(event) > 0 {
        mutate(|state| state.cal.confirm_move = Some(job));
    } else {
        run_move(job, true);
    }
}

pub fn close_move(accepted: bool) {
    let job = mutate(|state| state.cal.confirm_move.take());
    if let Some(job) = job.filter(|_| accepted) {
        // Deshacerlo mandaria otro aviso: con invitados no se ofrece.
        run_move(job, false);
    }
}

pub fn undo_move() {
    let job = mutate(|state| state.cal.banner.take()).and_then(|banner| banner.undo);
    if let Some(job) = job {
        run_move(job, false);
    }
}

pub fn dismiss_banner() {
    if read(|state| state.cal.banner.is_some()) {
        mutate(|state| state.cal.banner = None);
    }
}

fn when_text(times: &EventTimes) -> String {
    let day = planner::short_date(times.start.date());
    if times.all_day { format!("al {day}") } else { format!("al {day} a las {}", times.start.format("%H:%M")) }
}

fn run_move(job: Move, can_undo: bool) {
    let change = EventChange { times: Some(job.to), ..EventChange::default() };
    let mut after = job.event.clone();
    apply_change(&mut after, &change);
    let banner = Banner {
        notice: Notice::new(
            Severity::Success,
            format!("«{}» movida {}.{}", job.event.title, when_text(&job.to), if job.event.recurring { " El resto de la serie sigue igual." } else { "" }),
        ),
        undo: can_undo.then(|| Move { event: after.clone(), from: job.to, to: job.from }),
    };
    let key = job.event.key();
    let place = move |state: &mut AppState, event: &CalendarEvent| {
        let AppState { calendar_events, local_events, .. } = state;
        if let Some(found) = calendar_events.iter_mut().chain(local_events.iter_mut()).find(|found| found.key() == key) {
            found.start_epoch = event.start_epoch;
            found.end_epoch = event.end_epoch;
            found.time = event.time.clone();
        }
    };
    if job.event.account_id.is_empty() {
        return mutate(|state| {
            place(state, &after);
            state.cal.banner = Some(banner);
        });
    }
    let Some(account) = account_of(&job.event) else { return };
    if !start_work() {
        return;
    }
    // Se ve ya en su sitio nuevo; si el servidor lo rechaza, vuelve.
    mutate(|state| {
        state.cal.banner = None;
        place(state, &after);
    });
    spawn("move-event", move || {
        let result = connectors::update_event(&account, &job.event, &change, EventScope::One);
        let saved = result.is_ok();
        mutate(|state| {
            state.cal.working = false;
            state.cal.banner = Some(match result {
                Ok(None) => banner,
                Ok(Some(warning)) => Banner { notice: Notice::new(Severity::Warning, warning), undo: None },
                Err(error) => {
                    place(state, &job.event);
                    note_consent(state, &account.id, &error);
                    Banner { notice: Notice::new(Severity::Error, format!("No se ha podido mover «{}»: {error}", job.event.title)), undo: None }
                }
            });
        });
        if saved {
            refresh_calendar();
        }
    });
}

// ---------- Borrar ----------

pub fn ask_delete(event: &CalendarEvent) {
    mutate(|state| state.cal.confirm_delete = Some(event.clone()));
}

/// Cierra la pregunta. `None`: no borrar.
pub fn close_delete(scope: Option<EventScope>) {
    let Some(event) = mutate(|state| state.cal.confirm_delete.take()) else { return };
    let Some(scope) = scope else { return };
    if event.account_id.is_empty() {
        mutate(|state| {
            state.local_events.retain(|found| found.key() != event.key());
            state.selected_event = None;
        });
        return;
    }
    let Some(account) = account_of(&event) else { return };
    if !start_work() {
        return;
    }
    spawn("delete-event", move || {
        let result = connectors::delete_event(&account, &event, scope);
        let deleted = result.is_ok();
        mutate(|state| {
            state.cal.working = false;
            match result {
                Ok(()) => {
                    state.calendar_events.retain(|found| found.key() != event.key());
                    if state.selected_event.as_ref() == Some(&event.key()) {
                        state.selected_event = None;
                    }
                }
                Err(error) => {
                    note_consent(state, &account.id, &error);
                    state.cal.event_notice = Some(Notice::new(Severity::Error, error));
                }
            }
        });
        if deleted {
            refresh_calendar();
        }
    });
}

/// Una operacion cada vez: un segundo clic no manda otro aviso a los invitados.
fn start_work() -> bool {
    mutate(|state| {
        state.cal.event_notice = None;
        !std::mem::replace(&mut state.cal.working, true)
    })
}

// ---------- Contestar ----------

pub fn respond(event: &CalendarEvent, response: EventResponse) {
    let Some(account) = account_of(event) else { return };
    if !start_work() {
        return;
    }
    let event = event.clone();
    spawn("answer-event", move || {
        let result = connectors::respond_event(&account, &event, response);
        let answered = result.is_ok();
        mutate(|state| {
            state.cal.working = false;
            state.cal.event_notice = Some(match result {
                Ok(None) => Notice::new(Severity::Success, format!("Has {} la invitación.", response.done())),
                Ok(Some(warning)) => Notice::new(Severity::Warning, warning),
                Err(error) => {
                    note_consent(state, &account.id, &error);
                    Notice::new(Severity::Error, error)
                }
            });
            if answered && let Some(found) = state.calendar_events.iter_mut().find(|found| found.key() == event.key()) {
                found.my_response = response.id().to_string();
            }
        });
        if answered {
            refresh_calendar();
        }
    });
}

/// Contesta la invitacion de un correo abierto.
pub fn answer_mail(account_id: &str, message_id: &str, response: EventResponse) {
    answer(account_id, message_id, response, false);
}

/// Como [`answer_mail`], pero los fallos se dicen con otro aviso. `false` si no se ha podido empezar.
pub(super) fn answer_from_toast(account_id: &str, message_id: &str, response: EventResponse) -> bool {
    answer(account_id, message_id, response, true)
}

fn answer(account_id: &str, message_id: &str, response: EventResponse, from_toast: bool) -> bool {
    let key = body_key(account_id, message_id);
    let job = read(|state| {
        let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
        let message = state.find_message(account_id, message_id)?;
        let Some(BodyState::Loaded(body)) = state.bodies.get(&key) else { return None };
        let invitation = body.invitation.clone()?;
        state.invitation_refusal(&account, message, &invitation).is_none().then_some((account, invitation))
    });
    let Some((account, invitation)) = job else { return false };
    if !start_work() {
        return false;
    }
    let message_id = message_id.to_string();
    spawn("answer-invitation", move || {
        let result = connectors::answer_invitation(&account, &invitation, response);
        let answered = result.is_ok();
        let body = mutate(|state| {
            state.cal.working = false;
            if let Err(error) = &result {
                note_consent(state, &account.id, error);
            }
            let Some(BodyState::Loaded(body)) = state.bodies.get_mut(&key).filter(|_| answered) else { return None };
            Arc::make_mut(body).invitation.as_mut()?.response = response.id().to_string();
            Some(body.clone())
        });
        // Para que siga contestada al volver a abrir el correo.
        if let Some(body) = body
            && let Err(error) = storage::mail_db::save_body(&account.id, &message_id, &body)
        {
            storage::log_fault("mail-cache-body", &error);
        }
        if from_toast && let Ok(Some(text)) | Err(text) = &result {
            crate::notify::show(super::toast_actions::answer_toast(answered, text));
        }
        match result {
            Ok(None) => set_notice(Severity::Success, format!("«{}»: has {}.", invitation.title, response.done())),
            Ok(Some(warning)) => set_notice(Severity::Warning, warning),
            Err(error) => set_notice(Severity::Error, error),
        }
        // Si el calendario no se ha abierto aun, ya se cargara al entrar.
        if answered && read(|state| state.calendar_range.is_some()) {
            refresh_calendar();
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meeting() -> CalendarEvent {
        let at = |text: &str| epoch(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").expect("hora"));
        CalendarEvent {
            title: "Reunión".into(),
            location: "Sala 1\r\nPlanta 2".into(),
            start_epoch: Some(at("2026-12-14 09:00")),
            end_epoch: Some(at("2026-12-14 10:30")),
            ..CalendarEvent::default()
        }
    }

    #[test]
    fn dates_and_times_are_read_as_people_write_them() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 4);
        assert_eq!([parse_day("4/12/2026"), parse_day(" 04-12-26 "), parse_day("4.12.2026")], [day; 3]);
        assert_eq!(parse_day("4/12").map(|day| day.year()), Some(Local::now().year()));
        assert_eq!([parse_day("31/2/2026"), parse_day("hoy"), parse_day("")], [None; 3]);
        assert_eq!([parse_time("9"), parse_time("9:00"), parse_time("09.00")], [NaiveTime::from_hms_opt(9, 0, 0); 3]);
        assert_eq!([parse_time("25:00"), parse_time("9:75"), parse_time("")], [None; 3]);
    }

    #[test]
    fn only_what_changes_is_sent() {
        let mut editor = EventEditor::new(&meeting());
        assert_eq!(editor.location, "Sala 1, Planta 2");
        assert!(editor.change().expect("igual").is_empty());
        editor.title = "Comité".into();
        let change = editor.change().expect("titulo");
        assert_eq!((change.title.as_deref(), change.location, change.times), (Some("Comité"), None, None));
        editor.title = " ".into();
        assert!(editor.change().is_err());
    }

    #[test]
    fn dragging_keeps_the_length_and_the_hour() {
        let event = meeting();
        let to = moved(&event, 1, 60).expect("movida");
        assert_eq!((to.start.to_string(), to.end.to_string()), ("2026-12-15 10:00:00".into(), "2026-12-15 11:30:00".into()));
        // Al cruzar el cambio de hora sigue a las 9:00.
        assert_eq!(moved(&event, 120, 0).expect("movida").start.hour(), 9);
        let whole = CalendarEvent { all_day: true, ..event };
        assert_eq!(moved(&whole, 2, 45).expect("movida").start.minute(), 0);
    }

    #[test]
    fn guests_are_added_and_removed() {
        let mut event = meeting();
        event.attendees = vec![EventAttendee { email: "eva@x.com".into(), ..EventAttendee::default() }];
        let mut editor = EventEditor::new(&event);
        editor.new_guests = "\"Gil, Luis\" <luis@x.com>; EVA@x.com".into();
        editor.add_guests().expect("validas");
        assert_eq!((editor.guests.len(), editor.guests[1].name.as_str(), editor.new_guests.as_str()), (2, "Gil, Luis", ""));
        editor.guests.remove(0);
        let (added, removed) = editor.guest_changes();
        assert_eq!((added[0].email.as_str(), removed[0].email.as_str()), ("luis@x.com", "eva@x.com"));
        assert_eq!(editor.change().expect("cambio").guests.map(|guests| guests.len()), Some(1));
        editor.new_guests = "luis".into();
        assert!(editor.add_guests().is_err());
    }

    #[test]
    fn the_end_follows_the_start() {
        let mut editor = EventEditor::new(&meeting());
        editor.shift_days(20);
        assert_eq!((editor.start_day.as_str(), editor.end_day.as_str()), ("03/01/2027", "03/01/2027"));
        // Pasar por un texto a medias no pierde la duracion.
        for text in ["", "1", "1x", "16:00"] {
            editor.start_time = text.into();
            editor.follow_start();
        }
        assert_eq!(editor.end_time, "17:30");
        editor.end_time = "15:00".into();
        assert!(editor.change().is_err());
    }

    #[test]
    fn whole_days_show_their_last_day() {
        let mut event = meeting();
        event.all_day = true;
        event.start_epoch = Some(planner::local_midnight(NaiveDate::from_ymd_opt(2026, 12, 14).expect("dia")));
        event.end_epoch = Some(planner::local_midnight(NaiveDate::from_ymd_opt(2026, 12, 16).expect("dia")));
        let mut editor = EventEditor::new(&event);
        assert_eq!((editor.start_day.as_str(), editor.end_day.as_str()), ("14/12/2026", "15/12/2026"));
        assert!(editor.change().expect("igual").is_empty());
        editor.all_day = false;
        let times = editor.change().expect("con hora").times.expect("cambia");
        assert_eq!((times.start.hour(), times.end.hour(), times.all_day), (9, 10, false));
        apply_change(&mut event, &EventChange { times: Some(times), ..EventChange::default() });
        assert!(!event.all_day && event.time.contains("9:00"));
    }

    #[test]
    fn dangerous_or_pointless_answers_are_refused() {
        let account = MailAccount { id: "a".into(), email: "ana@example.com".into(), ..MailAccount::default() };
        let mut state = AppState::default();
        let mail = state.mail.entry("a".into()).or_default();
        mail.folders = vec![crate::model::MailFolder { id: "spam".into(), role: FolderRole::Junk, ..Default::default() }];
        let inbox = MailMessage { id: "m".into(), folder_id: "in".into(), ..Default::default() };
        let junk = MailMessage { folder_id: "spam".into(), ..inbox.clone() };
        let invitation = Invitation { organizer_email: "eva@example.com".into(), ..Default::default() };
        assert_eq!(state.invitation_refusal(&account, &inbox, &invitation), None);
        assert!(state.invitation_refusal(&account, &junk, &invitation).is_some());
        assert!(state.invitation_refusal(&account, &inbox, &Invitation { cancelled: true, ..invitation.clone() }).is_some());
        assert!(state.invitation_refusal(&account, &inbox, &Invitation { organizer_email: "ANA@example.com".into(), ..invitation }).is_some());
    }
}
