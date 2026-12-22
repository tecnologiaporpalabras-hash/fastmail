//! Briefing diario: lo importante del dia en un panel que sale una vez cada manana.
//!
//! Todo lo que dice sale de datos que ya tiene la app (correo, agenda, tareas y recordatorios), sin
//! IA. Se calcula al dibujarlo, asi que un correo respondido o archivado desaparece solo.

use std::collections::HashSet;
use std::thread;
use std::time::Duration;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, Timelike};

use super::digest::Metric;
use super::later::Waiting;
use super::{AppState, Severity, calendar, digest, mutate, read, save_settings_after, scam, set_notice, set_page, spawn};
use crate::intelligence::smart_inbox::{ConversationStatus, Priority};
use crate::model::{
    AppPage, CalendarEvent, FolderRole, MailAccount, MailFolder, MailMessage, TaskItem, UserSettings, recipient_address,
};
use crate::scam::Level;
use crate::{connectors, notify, planner, services};

const TICK: Duration = Duration::from_secs(30);
const DAY: i64 = 86_400;
/// Horas que se pueden elegir para recibirlo.
pub const HOURS: [u32; 8] = [5, 6, 7, 8, 9, 10, 11, 12];
/// Lo que lleva mas tiempo sin responder ya no es de hoy: sigue en el resumen de correo.
const REPLY_DAYS: i64 = 14;
const ALERT_DAYS: i64 = 3;
const BULK_DAYS: i64 = 7;
/// Horario en el que tiene sentido hablar de huecos libres.
const WORK_DAY: (i64, i64) = (9, 18);
const MIN_GAP: i64 = 3600;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BriefingUi {
    pub open: bool,
    pub loading: bool,
    /// Dia al que corresponden la agenda y las tareas de aqui abajo.
    day: Option<NaiveDate>,
    events: Vec<CalendarEvent>,
    tasks: Vec<TaskItem>,
    /// Cuentas cuya agenda o tareas no se han podido leer.
    pub failed: Vec<String>,
    /// Cuenta, correo y gravedad.
    alerts: Vec<(String, String, Level)>,
    pub show_bulk: bool,
    /// Correos que se van a archivar, fijados al preguntar: los que lleguen despues no entran.
    pub confirm: Option<Vec<(String, Vec<String>)>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub account: &'a str,
    pub message: &'a MailMessage,
}

pub struct Pending<'a> {
    pub item: &'a Waiting,
    /// Nombre de quien tiene que responder, si se conoce.
    pub who: String,
    /// El correo enviado, si esta descargado.
    pub sent: Option<&'a MailMessage>,
}

pub struct Briefing<'a> {
    /// Alguna cuenta tiene calendario o tareas, o hay algo apuntado para hoy.
    pub has_agenda: bool,
    /// Se ha podido leer entera. Si no, que no haya citas no significa que el dia este libre.
    pub complete: bool,
    /// Citas de hoy que no han terminado.
    pub events: Vec<CalendarEvent>,
    /// Citas de hoy que ya han pasado.
    pub past_events: usize,
    /// El hueco mas largo que queda en la jornada.
    pub free: Option<(i64, i64)>,
    /// Vencen hoy o ya han vencido, la mas antigua primero.
    pub tasks: Vec<TaskItem>,
    pub replies: Vec<Entry<'a>>,
    pub waiting: Vec<Pending<'a>>,
    pub alerts: Vec<(Entry<'a>, Level)>,
    /// Boletines y avisos automaticos sin leer.
    pub bulk: Vec<Entry<'a>>,
}

impl Briefing<'_> {
    pub fn is_quiet(&self) -> bool {
        self.events.is_empty()
            && self.tasks.is_empty()
            && self.replies.is_empty()
            && self.waiting.is_empty()
            && self.alerts.is_empty()
            && self.bulk.is_empty()
    }
}

// ---------- Contenido ----------

pub fn build<'a>(state: &'a AppState, now: i64, today: NaiveDate) -> Briefing<'a> {
    let fresh = state.briefing.day == Some(today);
    let mut all: Vec<CalendarEvent> = Vec::new();
    if fresh {
        all.extend(state.briefing.events.iter().filter(|event| !state.calendar_hidden(&event.calendar_key())).cloned());
    }
    all.extend(state.local_events.iter().cloned());
    all.retain(|event| !event.cancelled);
    let ends = |event: &CalendarEvent| event.end_epoch.or(event.start_epoch).unwrap_or(i64::MAX);
    let (events, past): (Vec<_>, Vec<_>) =
        planner::events_on(&all, today).into_iter().partition(|event| planner::is_banner(event) || ends(event) > now);
    let busy: Vec<(i64, i64)> = events
        .iter()
        .filter(|event| !planner::is_banner(event) && event.show_as != "free")
        .filter_map(|event| Some((event.start_epoch?, ends(event))))
        .collect();
    let midnight = planner::local_midnight(today);
    let free = if busy.is_empty() || !fresh || !state.briefing.failed.is_empty() {
        None
    } else {
        free_gap(busy, now.max(midnight + WORK_DAY.0 * 3600), midnight + WORK_DAY.1 * 3600)
    };
    let mut tasks: Vec<TaskItem> =
        if fresh { notify::due_tasks(&state.briefing.tasks, today).into_iter().cloned().collect() } else { Vec::new() };
    tasks.sort_by_key(|task| task.due);

    let alerts: Vec<(Entry, Level)> = state
        .briefing
        .alerts
        .iter()
        .filter_map(|(account, id, level)| {
            let message = state.find_message(account, id)?;
            (in_inbox(state, account, message) && !state.scam_cleared(account, message))
                .then_some((Entry { account, message }, *level))
        })
        .collect();
    let mut used: HashSet<(&str, &str)> =
        alerts.iter().map(|(entry, _)| (entry.account, entry.message.id.as_str())).collect();

    let mut replies = Vec::new();
    for account in &state.settings.accounts {
        for message in digest::metric_messages(state, &account.id, Metric::Replies, now) {
            if message.date_epoch >= now - REPLY_DAYS * DAY
                && !state.later.is_snoozed(&account.id, &message.id, now)
                && used.insert((&account.id, &message.id))
            {
                replies.push(Entry { account: &account.id, message });
            }
        }
    }
    replies.sort_by_key(|entry| std::cmp::Reverse(entry.message.date_epoch));

    let mut bulk = Vec::new();
    for account in &state.settings.accounts {
        for message in digest::inbox_messages(state, &account.id) {
            if is_bulk(state, &account.id, message, now) && !used.contains(&(account.id.as_str(), message.id.as_str())) {
                bulk.push(Entry { account: &account.id, message });
            }
        }
    }
    bulk.sort_by_key(|entry| std::cmp::Reverse(entry.message.date_epoch));

    // Lo enviado hoy aun no es una espera.
    let mut waiting: Vec<Pending> =
        state.later.waiting.iter().filter(|item| item.sent_at < midnight).map(|item| pending(state, item)).collect();
    waiting.sort_by_key(|pending| pending.item.sent_at);

    let has_agenda = !events.is_empty()
        || !past.is_empty()
        || state.settings.accounts.iter().any(|account| connectors::supports_calendar(account) || connectors::supports_tasks(account));
    let complete = fresh && state.briefing.failed.is_empty();
    Briefing { has_agenda, complete, events, past_events: past.len(), free, tasks, replies, waiting, alerts, bulk }
}

fn in_inbox(state: &AppState, account: &str, message: &MailMessage) -> bool {
    state
        .mail
        .get(account)
        .and_then(|mail| services::folder_with_role(&mail.folders, FolderRole::Inbox))
        .is_some_and(|inbox| inbox.id == message.display_folder())
}

/// Envios masivos que se pueden apartar de golpe. Nada marcado, importante ni que pida algo.
fn is_bulk(state: &AppState, account: &str, message: &MailMessage, now: i64) -> bool {
    let sent_in_bulk = message.bulk || message.list_unsubscribe || !message.list_id.is_empty();
    let asks = state.analysis_for(account, &message.id).is_some_and(|analysis| {
        matches!(analysis.status, ConversationStatus::RequiresReply | ConversationStatus::RequiresAction)
            || analysis.priority >= Priority::High
    });
    sent_in_bulk
        && message.unread
        && !message.flagged
        && !asks
        && message.date_epoch >= now - BULK_DAYS * DAY
        && !state.later.is_snoozed(account, &message.id, now)
}

fn pending<'a>(state: &'a AppState, item: &'a Waiting) -> Pending<'a> {
    let messages = state.mail.get(&item.account_id).map(|mail| mail.messages.as_slice()).unwrap_or_default();
    let first = item.people.first().map(String::as_str).unwrap_or_default();
    let who = messages
        .iter()
        .find(|message| recipient_address(&message.sender).eq_ignore_ascii_case(first))
        .map_or_else(|| first.to_string(), |message| services::sender_display_name(&message.sender));
    let sent = messages.iter().find(|message| {
        (message.date_epoch - item.sent_at).abs() < 600
            && message.subject == item.subject
            && message.to.to_lowercase().contains(first)
    });
    Pending { item, who, sent }
}

/// El hueco mas largo entre `from` y `to`, si dura al menos una hora.
fn free_gap(mut busy: Vec<(i64, i64)>, from: i64, to: i64) -> Option<(i64, i64)> {
    busy.sort_unstable();
    busy.push((to, to));
    let mut free_since = from;
    let mut best: Option<(i64, i64)> = None;
    for (start, end) in busy {
        let until = start.min(to);
        if until - free_since >= MIN_GAP && best.is_none_or(|(a, b)| until - free_since > b - a) {
            best = Some((free_since, until));
        }
        free_since = free_since.max(end);
    }
    best
}

/// «Buenos días. Jueves, 17 de diciembre».
pub fn greeting(now: NaiveDateTime) -> String {
    let hello = match now.hour() {
        6..=13 => "Buenos días",
        14..=20 => "Buenas tardes",
        _ => "Buenas noches",
    };
    let weekday = planner::capitalize(planner::WEEKDAY_LONG[now.weekday().num_days_from_monday() as usize]);
    format!("{hello}. {weekday}, {} de {}", now.day(), planner::month_name(now.month()))
}

// ---------- Cuando sale ----------

fn due(settings: &UserSettings, now: NaiveDateTime) -> bool {
    settings.briefing_daily && now.hour() >= settings.briefing_hour && settings.briefing_shown != now.date().to_string()
}

fn mark_shown() {
    let today = Local::now().date_naive().to_string();
    save_settings_after(|state| state.settings.briefing_shown = today);
}

/// Al arrancar sale el panel. Con la app ya abierta llega un aviso de Windows, para no tapar lo que
/// se este haciendo.
pub(super) fn start() {
    let now = Local::now().naive_local();
    let (due_now, no_accounts, free) = read(|state| {
        (
            due(&state.settings, now),
            state.settings.accounts.is_empty(),
            state.external_mail.is_none() && !state.compose.open && state.mail.values().any(|mail| !mail.messages.is_empty()),
        )
    });
    if no_accounts {
        // Recien instalada: el primer dia todavia no hay nada que contar.
        if due_now {
            mark_shown();
        }
    } else if due_now && free {
        mark_shown();
        open();
    }
    spawn("briefing-clock", || loop {
        thread::sleep(TICK);
        let now = Local::now();
        if read(|state| due(&state.settings, now.naive_local()) && !state.settings.accounts.is_empty()) {
            mark_shown();
            load();
            let lines = read(|state| toast_lines(&build(state, now.timestamp(), now.date_naive())));
            notify::show(notify::Toast {
                title: "Tu briefing de hoy está listo".to_string(),
                lines,
                tag: format!("briefing-{}", now.date_naive()),
                group: notify::BRIEFING_GROUP,
                sound: "ms-winsoundevent:Notification.Default",
                ..notify::Toast::default()
            });
        }
    });
}

fn toast_lines(briefing: &Briefing) -> Vec<String> {
    let count = |value: usize, one: &str, many: &str| match value {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{value} {many}")),
    };
    let parts: Vec<String> = [
        count(briefing.events.len(), "cita", "citas"),
        count(briefing.tasks.len(), "tarea", "tareas"),
        count(briefing.replies.len(), "correo por responder", "correos por responder"),
        count(briefing.alerts.len(), "correo sospechoso", "correos sospechosos"),
    ]
    .into_iter()
    .flatten()
    .collect();
    vec![if parts.is_empty() { "Hoy no tienes nada urgente.".to_string() } else { parts.join(" · ") }]
}

// ---------- Acciones ----------

pub fn open() {
    mutate(|state| {
        state.search_open = false;
        state.briefing.open = true;
        state.briefing.show_bulk = false;
        state.briefing.confirm = None;
    });
    spawn("briefing", load);
}

pub fn close() {
    mutate(|state| {
        state.briefing.open = false;
        state.briefing.confirm = None;
    });
}

/// Pide la agenda y las tareas de hoy y busca correos sospechosos. Bloquea: llamar desde un hilo.
fn load() {
    let today = Local::now().date_naive();
    let Some((accounts, offline)) = mutate(|state| {
        if std::mem::replace(&mut state.briefing.loading, true) {
            return None;
        }
        Some((state.settings.accounts.clone(), state.offline))
    }) else {
        return;
    };
    let alerts = scam::scan_unread(Local::now().timestamp() - ALERT_DAYS * DAY);
    mutate(|state| state.briefing.alerts = alerts);
    let loaded = (!offline).then(|| load_agenda(&accounts, today));
    mutate(|state| {
        let briefing = &mut state.briefing;
        briefing.loading = false;
        if let Some((events, tasks, failed)) = loaded {
            briefing.day = Some(today);
            briefing.events = events;
            briefing.tasks = tasks;
            briefing.failed = failed;
        }
    });
}

fn load_agenda(accounts: &[MailAccount], today: NaiveDate) -> (Vec<CalendarEvent>, Vec<TaskItem>, Vec<String>) {
    let (mut events, mut tasks, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for account in accounts {
        let mut complete = true;
        if connectors::supports_calendar(account) {
            match connectors::calendar_range(account, today, today + chrono::Duration::days(1)) {
                Ok((_, found)) => events.extend(found),
                Err(_) => complete = false,
            }
        }
        if connectors::supports_tasks(account) {
            match connectors::list_tasks(account) {
                Ok((_, found)) => tasks.extend(found),
                Err(_) => complete = false,
            }
        }
        if !complete {
            failed.push(account.label());
        }
    }
    (events, tasks, failed)
}

pub fn open_mail(account: &str, folder: &str, id: &str) {
    close();
    super::open_search_result(account.to_string(), folder.to_string(), id.to_string());
}

pub fn open_event(key: String) {
    close();
    set_page(AppPage::Calendar);
    calendar::open_calendar_day(Local::now().date_naive());
    calendar::select_event(Some(key));
}

pub fn open_tasks() {
    close();
    set_page(AppPage::Tasks);
}

pub fn toggle_bulk() {
    mutate(|state| state.briefing.show_bulk = !state.briefing.show_bulk);
}

/// Primer paso de «Archivar todos»: fija que correos son y pregunta.
pub fn ask_archive() {
    let now = Local::now();
    mutate(|state| {
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for entry in build(state, now.timestamp(), now.date_naive()).bulk {
            if archive_folder(state, entry.account).is_none() {
                continue;
            }
            match groups.iter_mut().find(|(account, _)| account == entry.account) {
                Some((_, ids)) => ids.push(entry.message.id.clone()),
                None => groups.push((entry.account.to_string(), vec![entry.message.id.clone()])),
            }
        }
        state.briefing.confirm = Some(groups);
    });
}

pub fn close_archive(confirmed: bool) {
    let Some(groups) = mutate(|state| state.briefing.confirm.take()).filter(|_| confirmed) else { return };
    for (account_id, ids) in groups {
        let target = read(|state| {
            let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
            Some((account, archive_folder(state, &account_id)?.clone()))
        });
        match target {
            Some((account, folder)) => super::move_in_account(account, ids, folder, "archivado(s)"),
            None => set_notice(Severity::Warning, "Esta cuenta no tiene carpeta de archivo."),
        }
    }
}

fn archive_folder<'a>(state: &'a AppState, account: &str) -> Option<&'a MailFolder> {
    services::folder_with_role(&state.mail.get(account)?.folders, FolderRole::Archive)
}

pub fn set_daily(enabled: bool) {
    save_settings_after(|state| state.settings.briefing_daily = enabled);
}

pub fn set_hour(index: i32) {
    if let Some(hour) = usize::try_from(index).ok().and_then(|index| HOURS.get(index)) {
        save_settings_after(|state| state.settings.briefing_hour = *hour);
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::intelligence::smart_inbox::SmartEmailAnalysis;
    use crate::store::AccountMail;

    pub fn at(hour: i64) -> i64 {
        planner::local_midnight(today()) + hour * 3600
    }

    pub fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 17).unwrap()
    }

    fn event(title: &str, from: i64, to: i64) -> CalendarEvent {
        CalendarEvent {
            id: title.into(),
            title: title.into(),
            start_epoch: Some(at(from)),
            end_epoch: Some(at(to)),
            ..CalendarEvent::default()
        }
    }

    fn mail(id: &str, hours_ago: i64) -> MailMessage {
        MailMessage {
            id: id.into(),
            folder_id: "in".into(),
            sender: format!("Ana <{id}@ejemplo.invalid>"),
            subject: format!("Asunto {id}"),
            date_epoch: at(8) - hours_ago * 3600,
            unread: true,
            ..MailMessage::default()
        }
    }

    /// Un dia con algo en cada apartado.
    pub fn busy_state() -> AppState {
        let mut state = AppState::default();
        state.settings.accounts.push(MailAccount { id: "a".into(), email: "yo@empresa.invalid".into(), ..MailAccount::default() });
        let folder = |id: &str, role| MailFolder { id: id.into(), role, ..MailFolder::default() };
        let newsletter = |id: &str, hours| MailMessage { bulk: true, ..mail(id, hours) };
        state.mail.insert("a".into(), AccountMail {
            folders: vec![folder("in", FolderRole::Inbox), folder("sent", FolderRole::Sent), folder("old", FolderRole::Archive)],
            messages: vec![
                mail("pregunta", 2),
                mail("vieja", 24 * 30),
                mail("estafa", 3),
                newsletter("boletin", 4),
                MailMessage { flagged: true, ..newsletter("marcado", 5) },
                MailMessage { unread: false, ..newsletter("leido", 6) },
                MailMessage { folder_id: "old".into(), ..newsletter("archivado", 6) },
                mail("normal", 7),
            ],
            ..AccountMail::default()
        });
        let analysis = |id: &str| SmartEmailAnalysis {
            message_id: id.into(),
            status: ConversationStatus::RequiresReply,
            ..SmartEmailAnalysis::default()
        };
        let analyses = ["pregunta", "vieja", "estafa"].map(|id| (id.to_string(), analysis(id)));
        state.smart.analyses = Arc::new([("a".to_string(), Arc::new(analyses.into()))].into());
        let waiting = |subject: &str, person: &str, sent_at| Waiting {
            account_id: "a".into(),
            subject: subject.into(),
            people: vec![format!("{person}@ejemplo.invalid")],
            sent_at,
            ..Waiting::default()
        };
        state.later.waiting = vec![waiting("Presupuesto", "normal", at(-48)), waiting("De hoy", "x", at(7))];
        state.briefing = BriefingUi {
            open: true,
            day: Some(today()),
            events: vec![
                event("Pasada", 6, 7),
                event("Equipo", 9, 10),
                event("Cliente", 13, 14),
                CalendarEvent { cancelled: true, ..event("Cancelada", 10, 12) },
            ],
            tasks: vec![
                TaskItem { title: "Hoy".into(), due: Some(today()), ..TaskItem::default() },
                TaskItem { title: "Vencida".into(), due: today().pred_opt(), ..TaskItem::default() },
                TaskItem { title: "Mañana".into(), due: today().succ_opt(), ..TaskItem::default() },
            ],
            alerts: vec![("a".into(), "estafa".into(), Level::Danger), ("a".into(), "borrado".into(), Level::Danger)],
            ..BriefingUi::default()
        };
        state
    }

    fn ids(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(|entry| entry.message.id.clone()).collect()
    }

    #[test]
    fn each_mail_appears_once_and_only_where_it_belongs() {
        let state = busy_state();
        let briefing = build(&state, at(8), today());
        // La estafa pide respuesta, pero no se anima a darla.
        assert_eq!(ids(&briefing.replies), ["pregunta"]);
        assert_eq!(briefing.alerts.len(), 1);
        assert_eq!(briefing.alerts[0].0.message.id, "estafa");
        assert_eq!(ids(&briefing.bulk), ["boletin"]);
        assert_eq!(briefing.waiting.len(), 1);
        assert_eq!(briefing.waiting[0].who, "Ana");
    }

    #[test]
    fn the_agenda_shows_what_is_left_of_the_day() {
        let state = busy_state();
        let briefing = build(&state, at(8), today());
        let titles: Vec<&str> = briefing.events.iter().map(|event| event.title.as_str()).collect();
        assert_eq!(titles, ["Equipo", "Cliente"]);
        assert_eq!(briefing.past_events, 1);
        assert_eq!(briefing.free, Some((at(14), at(18))));
        let tasks: Vec<&str> = briefing.tasks.iter().map(|task| task.title.as_str()).collect();
        assert_eq!(tasks, ["Vencida", "Hoy"]);
        // Si falta la agenda de una cuenta, no se promete ningun hueco.
        let mut partial = busy_state();
        partial.briefing.failed = vec!["Trabajo".into()];
        let partial = build(&partial, at(8), today());
        assert!(!partial.complete && partial.free.is_none() && partial.events.len() == 2);
        // La agenda de hoy no vale para mañana.
        let tomorrow = build(&state, at(32), today().succ_opt().unwrap());
        assert!(tomorrow.events.is_empty() && tomorrow.tasks.is_empty());
    }

    #[test]
    fn gaps_count_from_now_and_need_an_hour() {
        let gap = |busy: &[(i64, i64)], from: i64| {
            let busy = busy.iter().map(|(a, b)| (a * 3600, b * 3600)).collect();
            free_gap(busy, from * 3600, 18 * 3600).map(|(a, b)| (a / 3600, b / 3600))
        };
        assert_eq!(gap(&[(10, 11)], 9), Some((11, 18)));
        // Dos citas solapadas: la corta no libera el rato de la larga.
        assert_eq!(gap(&[(9, 17), (10, 11)], 9), Some((17, 18)));
        assert_eq!(gap(&[(9, 18)], 9), None);
        assert_eq!(gap(&[(20, 21)], 19), None);
    }

    #[test]
    fn it_comes_out_once_a_day_from_the_chosen_hour() {
        let when = |hour| today().and_hms_opt(hour, 0, 0).unwrap();
        let tomorrow = when(9) + chrono::Duration::days(1);
        let mut settings = UserSettings { briefing_hour: 7, ..UserSettings::default() };
        assert!(!due(&settings, when(6)) && due(&settings, when(7)));
        settings.briefing_shown = today().to_string();
        assert!(!due(&settings, when(9)) && due(&settings, tomorrow));
        settings.briefing_daily = false;
        assert!(!due(&settings, tomorrow));
    }

    #[test]
    fn the_greeting_follows_the_clock() {
        let when = |hour| greeting(today().and_hms_opt(hour, 0, 0).unwrap());
        assert_eq!(when(8), "Buenos días. Jueves, 17 de diciembre");
        assert!(when(15).starts_with("Buenas tardes") && when(23).starts_with("Buenas noches"));
    }
}
