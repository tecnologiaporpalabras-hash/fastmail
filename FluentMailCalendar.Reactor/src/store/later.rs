//! Correo en el tiempo: posponer mensajes, programar envios y recordar los que nadie responde.
//!
//! Todo se guarda en el equipo (`later.json`) y lo atiende un reloj propio, igual en todas las
//! cuentas. Requiere que la app este abierta: lo que vence con ella cerrada sale al abrirla.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use chrono::{Datelike, Duration as Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Weekday};
use serde::{Deserialize, Serialize};

use super::{AppState, Notice, Severity, activity, mutate, read, set_account_messages_read, set_notice, spawn, sync_account};
use crate::model::{Draft, MailMessage, parse_recipients, recipient_address};
use crate::services::subject_without_prefixes;
use crate::{connectors, notify, storage};

/// Cada cuanto se mira si vence algo.
const TICK: Duration = Duration::from_secs(15);
/// Tras un envio programado fallido se reintenta pasado este tiempo.
const RETRY_SECS: i64 = 5 * 60;
/// Dias que se pueden elegir para el recordatorio de respuesta.
pub const REMIND_DAYS: [(u32, &str); 4] = [
    (0, "No recordar"),
    (1, "Si no responden en 1 día"),
    (3, "Si no responden en 3 días"),
    (7, "Si no responden en 1 semana"),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Later {
    pub snoozed: Vec<Snoozed>,
    pub scheduled: Vec<Scheduled>,
    pub waiting: Vec<Waiting>,
}

/// Correo oculto de la lista hasta `until`; entonces vuelve sin leer y avisa.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snoozed {
    pub account_id: String,
    pub message_id: String,
    pub subject: String,
    pub until: i64,
}

/// Correo listo que sale solo a la hora elegida.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scheduled {
    pub id: String,
    pub at: i64,
    pub draft: Draft,
    /// Ultimo error al intentar enviarlo; se reintenta solo.
    pub last_error: String,
    /// Ya se esta enviando: el reloj no lo vuelve a coger.
    #[serde(skip)]
    pub sending: bool,
}

/// Correo enviado del que se espera respuesta.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Waiting {
    pub account_id: String,
    pub subject: String,
    /// Direcciones en minusculas de los destinatarios (Para y CC).
    pub people: Vec<String>,
    pub sent_at: i64,
    pub due: i64,
    /// Ya se aviso de que nadie ha respondido; sigue en la lista hasta que respondan o se quite.
    pub notified: bool,
}

impl Later {
    pub fn is_snoozed(&self, account_id: &str, message_id: &str, now: i64) -> bool {
        self.snoozed.iter().any(|item| item.until > now && item.account_id == account_id && item.message_id == message_id)
    }
}

// ---------- Horas que se ofrecen ----------

fn at(date: NaiveDate, hour: u32) -> NaiveDateTime {
    date.and_time(NaiveTime::from_hms_opt(hour, 0, 0).unwrap_or(NaiveTime::MIN))
}

fn next_weekday(today: NaiveDate, weekday: Weekday) -> NaiveDate {
    let ahead = (7 + weekday.num_days_from_monday() as i64 - today.weekday().num_days_from_monday() as i64 - 1) % 7 + 1;
    today + Days::days(ahead)
}

/// Opciones de Posponer, como en Outlook y Gmail.
pub fn snooze_options(now: NaiveDateTime) -> Vec<(String, NaiveDateTime)> {
    let today = now.date();
    let tomorrow = today + Days::days(1);
    let mut options = vec![("Dentro de 3 horas".to_string(), (now + Days::hours(3)).with_second(0).unwrap_or(now))];
    if now.hour() < 17 {
        options.push(("Esta tarde, a las 18:00".to_string(), at(today, 18)));
    }
    options.push(("Mañana, a las 8:00".to_string(), at(tomorrow, 8)));
    let saturday = next_weekday(today, Weekday::Sat);
    if today.weekday().num_days_from_monday() < 4 {
        options.push(("Este fin de semana, sábado a las 9:00".to_string(), at(saturday, 9)));
    }
    let monday = next_weekday(today, Weekday::Mon);
    if monday != tomorrow {
        options.push(("La próxima semana, lunes a las 8:00".to_string(), at(monday, 8)));
    }
    options
}

/// Opciones de Enviar más tarde.
pub fn send_options(now: NaiveDateTime) -> Vec<(String, NaiveDateTime)> {
    let today = now.date();
    let tomorrow = today + Days::days(1);
    let mut options = vec![("Dentro de 1 hora".to_string(), (now + Days::hours(1)).with_second(0).unwrap_or(now))];
    if now.hour() < 15 {
        options.push(("Esta tarde, a las 16:00".to_string(), at(today, 16)));
    }
    options.push(("Mañana por la mañana, a las 8:00".to_string(), at(tomorrow, 8)));
    options.push(("Mañana por la tarde, a las 13:00".to_string(), at(tomorrow, 13)));
    let monday = next_weekday(today, Weekday::Mon);
    if monday != tomorrow {
        options.push(("El lunes, a las 8:00".to_string(), at(monday, 8)));
    }
    options
}

pub fn local_now() -> NaiveDateTime {
    Local::now().naive_local()
}

pub fn now_epoch() -> i64 {
    Local::now().timestamp()
}

fn epoch(local: NaiveDateTime) -> i64 {
    Local.from_local_datetime(&local).earliest().map_or_else(|| local.and_utc().timestamp(), |time| time.timestamp())
}

const WEEKDAYS: [&str; 7] = ["lun", "mar", "mié", "jue", "vie", "sáb", "dom"];

/// «hoy 18:00», «mañana 8:00» o «lun 14/12 8:00».
pub fn when_label(epoch: i64, now: NaiveDateTime) -> String {
    let Some(time) = Local.timestamp_opt(epoch, 0).single().map(|time| time.naive_local()) else {
        return String::new();
    };
    let clock = format!("{}:{:02}", time.hour(), time.minute());
    let days = (time.date() - now.date()).num_days();
    match days {
        0 => format!("hoy {clock}"),
        1 => format!("mañana {clock}"),
        -1 => format!("ayer {clock}"),
        _ => format!("{} {}/{} {clock}", WEEKDAYS[time.weekday().num_days_from_monday() as usize], time.day(), time.month()),
    }
}

// ---------- Respuestas ----------

fn subject_key(subject: &str) -> String {
    subject_without_prefixes(subject).trim().to_lowercase()
}

/// Alguno de los destinatarios ha escrito despues en la misma conversacion (mismo asunto).
pub fn has_reply(waiting: &Waiting, messages: &[MailMessage]) -> bool {
    let subject = subject_key(&waiting.subject);
    messages.iter().any(|message| {
        message.date_epoch >= waiting.sent_at
            && waiting.people.iter().any(|person| recipient_address(&message.sender).eq_ignore_ascii_case(person))
            && subject_key(&message.subject) == subject
    })
}

pub fn waiting_for(draft: &Draft, sent_at: i64) -> Option<Waiting> {
    if draft.remind_days == 0 {
        return None;
    }
    let people: Vec<String> = parse_recipients(&format!("{},{}", draft.to, draft.cc))
        .iter()
        .map(|person| recipient_address(person).to_lowercase())
        .filter(|address| !address.is_empty())
        .collect();
    (!people.is_empty()).then(|| Waiting {
        account_id: draft.from_account_id.clone(),
        subject: draft.subject.clone(),
        people,
        sent_at,
        due: sent_at + i64::from(draft.remind_days) * 86_400,
        notified: false,
    })
}

// ---------- Guardado ----------

pub fn load() -> Later {
    storage::load_json_file("later.json").unwrap_or_default()
}

fn save() {
    let later = read(|state| state.later.clone());
    if let Err(error) = storage::save_json_file("later.json", &later) {
        storage::log_fault("later", &error);
    }
}

fn change<T>(apply: impl FnOnce(&mut AppState) -> T) -> T {
    let result = mutate(apply);
    save();
    result
}

// ---------- Posponer ----------

pub fn snooze(ids: Vec<String>, label: &str) {
    let Some((_, when)) = snooze_options(local_now()).into_iter().find(|(name, _)| name == label) else { return };
    let until = epoch(when);
    let count = change(|state| {
        let account_id = state.selected_account_id.clone();
        let Some(mail) = state.mail.get(&account_id) else { return 0 };
        let picked: Vec<Snoozed> = mail
            .messages
            .iter()
            .filter(|message| ids.contains(&message.id))
            .map(|message| Snoozed { account_id: account_id.clone(), message_id: message.id.clone(), subject: message.subject.clone(), until })
            .collect();
        // Antes de ocultarlos: despues ya no estan en la lista.
        let next = state.next_row_after(&ids);
        state.later.snoozed.retain(|item| !(item.account_id == account_id && ids.contains(&item.message_id)));
        let count = picked.len();
        state.later.snoozed.extend(picked);
        if state.selected_message_id.as_ref().is_some_and(|id| ids.contains(id)) {
            state.open_after_removal(next);
        }
        count
    });
    super::load_selected_body();
    if count > 0 {
        let what = if count == 1 { "El correo volverá".to_string() } else { format!("Los {count} correos volverán") };
        set_notice(Severity::Success, format!("{what} {}. Están en Filtro › Pospuestos.", when_label(until, local_now())));
    }
}

/// Lo devuelve ya a la lista.
pub fn unsnooze(account_id: &str, message_id: &str) {
    change(|state| {
        state.later.snoozed.retain(|item| !(item.account_id == account_id && item.message_id == message_id));
        state.notice = Some(Notice::new(Severity::Success, "El correo ha vuelto a la bandeja."));
    });
}

fn wake(due: Vec<Snoozed>) {
    for item in &due {
        set_account_messages_read(&item.account_id, vec![item.message_id.clone()], false);
    }
    let Some(first) = due.first() else { return };
    let subject = if first.subject.is_empty() { "(Sin asunto)".to_string() } else { first.subject.clone() };
    let title = if due.len() == 1 { "Vuelve un correo pospuesto".to_string() } else { format!("Vuelven {} correos pospuestos", due.len()) };
    notify::show(notify::Toast {
        title: title.clone(),
        lines: vec![subject],
        tag: format!("pospuesto-{}", first.until),
        group: "correo",
        sound: "ms-winsoundevent:Notification.Reminder",
        ..notify::Toast::default()
    });
    set_notice(Severity::Info, format!("{title}: ya está en la bandeja, sin leer."));
}

// ---------- Enviar mas tarde ----------

/// Guarda el correo del redactor para enviarlo a la hora elegida y cierra el redactor.
pub fn schedule(label: String) {
    let Some((_, when)) = send_options(local_now()).into_iter().find(|(name, _)| *name == label) else { return };
    // Lo que falta se avisa sin dialogo: su boton "Enviar igualmente" lo enviaria ahora.
    let problem = read(|state| {
        if state.compose.sending {
            return Some(String::new());
        }
        if state.sending_account().is_none() {
            return Some("Elige una cuenta disponible en el campo De para poder programarlo.".to_string());
        }
        state.compose.draft.send_problem().map(|problem| format!("{}: {}", problem.title(), problem.text()))
    });
    if let Some(problem) = problem {
        if !problem.is_empty() {
            set_notice(Severity::Warning, problem);
        }
        return;
    }
    let at = epoch(when);
    change(|state| {
        let mut draft = state.compose.draft.clone();
        if let Some(account) = state.sending_account() {
            draft.from_account_id = account.id.clone();
        }
        let id = format!("programado-{}-{}", now_epoch(), state.later.scheduled.len());
        state.later.scheduled.push(Scheduled { id, at, draft, ..Scheduled::default() });
        // Sin borrar sus adjuntos: los necesita el envio programado.
        super::clear_compose(state);
        state.notice = Some(Notice::new(Severity::Success, format!(
            "Se enviará {}. Lo tienes en Más tarde por si quieres cambiarlo.", when_label(at, local_now()))));
    });
}

/// Vuelve a abrir en el redactor un envio programado (deja de estar programado).
pub fn edit_scheduled(id: &str) {
    let taken = change(|state| {
        if state.compose.open && super::has_user_content(state) {
            state.notice = Some(Notice::new(Severity::Warning, "Termina o descarta el correo que estás escribiendo antes de abrir otro."));
            return false;
        }
        let Some(index) = state.later.scheduled.iter().position(|item| item.id == id && !item.sending) else { return false };
        let item = state.later.scheduled.remove(index);
        state.compose.draft = item.draft;
        state.compose.open = true;
        state.compose.generation += 1;
        state.notice = Some(Notice::new(Severity::Info, "Ya no está programado: envíalo o vuelve a programarlo."));
        true
    });
    if taken {
        read(|state| storage::save_draft_deferred(state.compose.draft.clone()));
    }
}

fn send_scheduled(item: Scheduled) {
    let target = read(|state| {
        let account = state.settings.accounts.iter().find(|account| account.id == item.draft.from_account_id)?.clone();
        let folders = state.mail.get(&account.id).map(|mail| mail.folders.clone()).unwrap_or_default();
        Some((account, folders))
    });
    let Some((account, folders)) = target else {
        change(|state| {
            if let Some(entry) = state.later.scheduled.iter_mut().find(|entry| entry.id == item.id) {
                entry.sending = false;
                entry.at = now_epoch() + RETRY_SECS;
                entry.last_error = "la cuenta remitente ya no está configurada".to_string();
            }
        });
        return;
    };
    spawn("scheduled-send", move || {
        let result = connectors::send(&account, &item.draft, &folders);
        let subject = if item.draft.subject.is_empty() { "(Sin asunto)".to_string() } else { item.draft.subject.clone() };
        match result {
            Ok(_) => {
                if let Some((source, origin)) = activity::linked_draft(&item.draft) {
                    if let Err(error) = storage::mail_db::remember_sent_action(source, &origin.message_key, origin.action) {
                        storage::log_fault("message-activity", &error);
                    }
                    let source = source.to_string();
                    mutate(|state| {
                        let actions = state.sent_activity.entry(source).or_default();
                        *std::sync::Arc::make_mut(actions).entry(origin.message_key).or_default() |= origin.action.bit();
                    });
                }
                let waiting = waiting_for(&item.draft, now_epoch());
                change(|state| {
                    state.later.scheduled.retain(|entry| entry.id != item.id);
                    state.later.waiting.extend(waiting);
                    state.notice = Some(Notice::new(Severity::Success, format!("Enviado el correo programado «{subject}».")));
                });
                sync_account(&account.id);
            }
            Err(error) => {
                change(|state| {
                    if let Some(entry) = state.later.scheduled.iter_mut().find(|entry| entry.id == item.id) {
                        entry.sending = false;
                        entry.at = now_epoch() + RETRY_SECS;
                        entry.last_error = error.clone();
                    }
                    state.notice = Some(Notice::new(Severity::Error, format!(
                        "No se pudo enviar el correo programado «{subject}»: {error}. Se reintentará en 5 minutos.")));
                });
            }
        }
    });
}

// ---------- Esperando respuesta ----------

/// Tras enviar desde el redactor, si se pidio recordatorio.
pub fn remember_sent(draft: &Draft) {
    if let Some(waiting) = waiting_for(draft, now_epoch()) {
        change(|state| state.later.waiting.push(waiting));
    }
}

pub fn set_remind_days(days: u32) {
    super::update_draft(|draft| draft.remind_days = days);
}

pub fn dismiss_waiting(sent_at: i64, subject: &str) {
    change(|state| state.later.waiting.retain(|item| !(item.sent_at == sent_at && item.subject == subject)));
}

// ---------- Reloj ----------

static STARTED: AtomicBool = AtomicBool::new(false);

pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = thread::Builder::new().name("mas-tarde".to_string()).spawn(|| loop {
        tick(now_epoch());
        thread::sleep(TICK);
    });
}

fn tick(now: i64) {
    // Posponer
    let woke = mutate(|state| {
        let (due, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut state.later.snoozed).into_iter().partition(|item| item.until <= now);
        state.later.snoozed = keep;
        due
    });
    if !woke.is_empty() {
        save();
        wake(woke);
    }

    // Enviar mas tarde
    let due = mutate(|state| {
        if state.offline {
            return Vec::new();
        }
        state.later.scheduled.iter_mut().filter(|item| item.at <= now && !item.sending).map(|item| {
            item.sending = true;
            item.clone()
        }).collect::<Vec<_>>()
    });
    for item in due {
        send_scheduled(item);
    }

    // Esperando respuesta: lo respondido sale de la lista; lo vencido avisa una vez.
    let (answered, overdue) = mutate(|state| {
        let mut answered = 0;
        let mut overdue = Vec::new();
        let waiting = std::mem::take(&mut state.later.waiting);
        for mut item in waiting {
            let messages = state.mail.get(&item.account_id).map(|mail| mail.messages.as_slice()).unwrap_or_default();
            if has_reply(&item, messages) {
                answered += 1;
                continue;
            }
            if item.due <= now && !item.notified {
                item.notified = true;
                overdue.push(item.clone());
            }
            state.later.waiting.push(item);
        }
        (answered, overdue)
    });
    if answered > 0 || !overdue.is_empty() {
        save();
    }
    for item in overdue {
        let subject = if item.subject.is_empty() { "(Sin asunto)".to_string() } else { item.subject.clone() };
        notify::show(notify::Toast {
            title: "Nadie ha respondido todavía".to_string(),
            lines: vec![subject.clone(), format!("Enviado {}", when_label(item.sent_at, local_now()))],
            tag: format!("sin-respuesta-{}", item.sent_at),
            group: "correo",
            sound: "ms-winsoundevent:Notification.Reminder",
            ..notify::Toast::default()
        });
        set_notice(Severity::Info, format!("Nadie ha respondido a «{subject}». Lo tienes en Más tarde."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32, h: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(h, 0, 0).unwrap()
    }

    #[test]
    fn snooze_options_follow_the_day_of_the_week() {
        // Miercoles 9 de diciembre de 2026 por la manana.
        let labels: Vec<_> = snooze_options(day(2026, 12, 9, 10)).into_iter().map(|(label, when)| (label, when)).collect();
        assert_eq!(labels[1].1, day(2026, 12, 9, 18));
        assert_eq!(labels[2].1, day(2026, 12, 10, 8));
        assert_eq!(labels[3].1, day(2026, 12, 12, 9));
        assert_eq!(labels[4].1, day(2026, 12, 14, 8));
        // Domingo por la noche: ni tarde, ni fin de semana, y el lunes ya es mañana.
        let sunday = snooze_options(day(2026, 12, 13, 21));
        assert_eq!(sunday.len(), 2);
        assert_eq!(sunday[1].1, day(2026, 12, 14, 8));
    }

    #[test]
    fn send_options_skip_the_afternoon_once_it_has_passed() {
        let late = send_options(day(2026, 12, 9, 19));
        assert!(late.iter().all(|(label, _)| !label.starts_with("Esta tarde")));
        assert_eq!(late.last().unwrap().1, day(2026, 12, 14, 8));
    }

    #[test]
    fn a_reply_from_a_recipient_in_the_same_conversation_clears_the_wait() {
        let draft = Draft {
            from_account_id: "a".into(),
            to: "Ana <ana@ejemplo.es>".into(),
            cc: "luis@ejemplo.es".into(),
            subject: "Presupuesto".into(),
            remind_days: 3,
            ..Draft::default()
        };
        let waiting = waiting_for(&draft, 1_000).unwrap();
        assert_eq!(waiting.due, 1_000 + 3 * 86_400);
        assert_eq!(waiting.people, vec!["ana@ejemplo.es", "luis@ejemplo.es"]);
        let other = MailMessage { sender: "pepe@ejemplo.es".into(), subject: "RE: Presupuesto".into(), date_epoch: 2_000, ..MailMessage::default() };
        assert!(!has_reply(&waiting, &[other]));
        let old = MailMessage { sender: "Luis <LUIS@ejemplo.es>".into(), subject: "RE: Presupuesto".into(), date_epoch: 500, ..MailMessage::default() };
        assert!(!has_reply(&waiting, std::slice::from_ref(&old)));
        let reply = MailMessage { date_epoch: 2_000, ..old };
        assert!(has_reply(&waiting, &[reply]));
        assert!(waiting_for(&Draft { remind_days: 0, ..draft }, 1_000).is_none());
    }

    #[test]
    fn snoozed_mail_hides_only_until_its_time() {
        let later = Later {
            snoozed: vec![Snoozed { account_id: "a".into(), message_id: "m".into(), until: 100, ..Snoozed::default() }],
            ..Later::default()
        };
        assert!(later.is_snoozed("a", "m", 99));
        assert!(!later.is_snoozed("a", "m", 100));
        assert!(!later.is_snoozed("b", "m", 99));
    }
}
