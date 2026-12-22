//! Aviso de estafas: comprueba en segundo plano cada correo abierto con las reglas de `crate::scam`.
//!
//! Hasta que termina, sus enlaces esperan. El resultado vive en memoria; en los ajustes solo se
//! guarda que correos ha dado por buenos el usuario.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{AppState, BodyState, body_key, mutate, read, save_settings_after, set_notice, spawn};
use super::Severity;
use crate::model::{FolderRole, MailMessage, MessageBody, recipient_address};
use crate::scam::{self, Known, Level, Report};
use crate::{services, storage};

/// Lo conocido apenas cambia de un correo a otro, y recorrer todo el buzon cuesta.
const KNOWN_LIFETIME: Duration = Duration::from_secs(300);
/// Correos anteriores del remitente en los que se buscan sus cuentas bancarias.
const MAX_PREVIOUS: usize = 60;
/// Una cuenta cuenta como «la de siempre» pasado este tiempo: si no, el segundo correo de una
/// estafa daria por buena la cuenta que trajo el primero.
const SETTLED_SECS: i64 = 14 * 86_400;
const MAX_CLEARED: usize = 500;
/// Correos sin leer que se revisan de una vez para el briefing.
const MAX_SCANNED: usize = 80;
const BLOCKED: &str = "Los enlaces de este correo están desactivados porque parece una estafa. Si te fías, pulsa «Es de confianza».";

#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    Pending,
    Done(Arc<Report>),
}

impl AppState {
    /// Aviso que hay que mostrar sobre ese correo.
    pub fn scam_report(&self, key: &str) -> Option<&Report> {
        match self.scam.get(key)? {
            Check::Done(report) if report.level != Level::None => Some(report),
            _ => None,
        }
    }

    /// El usuario ya ha dicho que ese correo es de confianza.
    pub fn scam_cleared(&self, account_id: &str, message: &MailMessage) -> bool {
        self.settings.scam_cleared.contains(&fingerprint(account_id, message))
    }

    /// Sus enlaces e imagenes remotas estan desactivados.
    pub fn scam_blocks(&self, key: &str) -> bool {
        self.scam_report(key).is_some_and(|report| report.level == Level::Danger)
    }
}

/// Por que no se puede abrir ahora un enlace de ese correo.
pub fn link_refusal(key: &str) -> Option<&'static str> {
    read(|state| match state.scam.get(key) {
        Some(Check::Pending) => Some("Se está comprobando si este correo es una estafa. Vuelve a pulsar el enlace en un momento."),
        Some(Check::Done(_)) if state.scam_blocks(key) => {
            Some(BLOCKED)
        }
        _ => None,
    })
}

/// Identifica el correo aunque cambie de carpeta, y con ella de ID.
fn fingerprint(account_id: &str, message: &MailMessage) -> String {
    let id = if message.message_id.is_empty() { &message.id } else { &message.message_id };
    format!("{account_id}|{}|{id}", recipient_address(&message.sender).to_lowercase())
}

/// Se llama dentro del mismo `mutate` que guarda el cuerpo: asi nunca se ve sin comprobar.
/// Devuelve si hay que lanzar [`start`].
pub(super) fn prepare(state: &mut AppState, account_id: &str, message_id: &str) -> bool {
    let key = body_key(account_id, message_id);
    if state.scam.contains_key(&key) {
        return false;
    }
    let Some(message) = state.find_message(account_id, message_id) else { return false };
    let written_here = message.is_draft
        || matches!(role_of(state, account_id, message), Some(FolderRole::Sent | FolderRole::Drafts));
    if written_here || state.scam_cleared(account_id, message) {
        return false;
    }
    state.scam.insert(key, Check::Pending);
    true
}

fn role_of(state: &AppState, account_id: &str, message: &MailMessage) -> Option<FolderRole> {
    state.mail.get(account_id)?.folders.iter().find(|folder| folder.id == message.display_folder()).map(|folder| folder.role)
}

pub(super) fn start(account_id: &str, message_id: &str) {
    let (account_id, message_id) = (account_id.to_string(), message_id.to_string());
    spawn("scam-check", move || {
        let key = body_key(&account_id, &message_id);
        // Un fallo aqui no puede dejar el correo con los enlaces bloqueados para siempre.
        let report = catch_unwind(AssertUnwindSafe(|| check(&account_id, &message_id, &key))).unwrap_or_else(|_| {
            storage::log_fault("scam-check", "no se pudo comprobar un correo");
            None
        });
        mutate(|state| {
            // El cuerpo se descarto, o el correo cambio de ID, mientras tanto: se repetira al abrirlo.
            match report {
                Some(report) if state.scam.get(&key) == Some(&Check::Pending) => {
                    state.scam.insert(key, Check::Done(Arc::new(report)));
                }
                Some(_) => {}
                None => {
                    state.scam.remove(&key);
                }
            }
        });
    });
}

fn check(account_id: &str, message_id: &str, key: &str) -> Option<Report> {
    let (message, body) = read(|state| {
        let message = state.find_message(account_id, message_id)?.clone();
        match state.bodies.get(key) {
            Some(BodyState::Loaded(body)) => Some((message, body.clone())),
            _ => None,
        }
    })?;
    let settled = if scam::find_ibans(&body.text).is_empty() { HashSet::new() } else { settled_ibans(&message) };
    Some(scam::analyze(&message, &body, &known(), &settled))
}

/// Correos sin leer de la bandeja, desde `since`, que merecen aviso. Los que aun no se han descargado
/// se juzgan solo por su cabecera. Bloquea: llamar desde un hilo.
pub(super) fn scan_unread(since: i64) -> Vec<(String, String, Level)> {
    let recent = read(|state| {
        let mut found: Vec<(String, MailMessage)> = Vec::new();
        for account in &state.settings.accounts {
            let messages = super::digest::inbox_messages(state, &account.id)
                .filter(|message| message.unread && message.date_epoch >= since && !state.scam_cleared(&account.id, message));
            found.extend(messages.map(|message| (account.id.clone(), message.clone())));
        }
        found.sort_by_key(|(_, message)| std::cmp::Reverse(message.date_epoch));
        found.truncate(MAX_SCANNED);
        found
    });
    if recent.is_empty() {
        return Vec::new();
    }
    let known = known();
    recent
        .into_iter()
        .filter_map(|(account, message)| {
            let body = storage::mail_db::load_body(&account, &message.id).ok().flatten().unwrap_or_default();
            let settled = if scam::find_ibans(&body.text).is_empty() { HashSet::new() } else { settled_ibans(&message) };
            let level = scam::analyze(&message, &body, &known, &settled).level;
            (level != Level::None).then_some((account, message.id, level))
        })
        .collect()
}

/// La menor sospecha sobre un correo ya descargado. Bloquea: llamar desde un hilo.
pub(super) fn is_suspicious(message: &MailMessage, body: &MessageBody) -> bool {
    let settled = if scam::find_ibans(&body.text).is_empty() { HashSet::new() } else { settled_ibans(message) };
    scam::analyze(message, body, &known(), &settled).level != Level::None
}

fn known() -> Arc<Known> {
    static KNOWN: Mutex<Option<(Instant, Arc<Known>)>> = Mutex::new(None);
    let mut slot = KNOWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((at, known)) = slot.as_ref()
        && at.elapsed() < KNOWN_LIFETIME
    {
        return known.clone();
    }
    let known = Arc::new(read(known_in));
    *slot = Some((Instant::now(), known.clone()));
    known
}

fn known_in(state: &AppState) -> Known {
    let mut known = Known::default();
    for account in &state.settings.accounts {
        known.add_own(&account.display_name, account.from_address());
    }
    for contact in state.pim.values().flat_map(|pim| pim.contacts.iter()) {
        for email in &contact.emails {
            known.add_trusted(&contact.name, email);
        }
    }
    for mail in state.mail.values() {
        let roles: HashMap<&str, FolderRole> = mail.folders.iter().map(|folder| (folder.id.as_str(), folder.role)).collect();
        for message in &mail.messages {
            match roles.get(message.display_folder()) {
                Some(FolderRole::Sent) => {
                    known.add_recipients(&message.to);
                    known.add_recipients(&message.cc);
                }
                Some(FolderRole::Junk | FolderRole::Trash | FolderRole::Drafts) => {}
                _ => {
                    if message.answered {
                        known.add_recipients(&message.sender);
                    }
                    known.add_received(&message.sender);
                }
            }
        }
    }
    known
}

/// Cuentas bancarias que ya salian en correos anteriores con ese remitente, recibidos o enviados.
fn settled_ibans(message: &MailMessage) -> HashSet<String> {
    let previous = read(|state| previous_messages(state, message));
    let bodies = previous.iter().filter_map(|(account, id)| storage::mail_db::load_body(account, id).ok().flatten());
    bodies.flat_map(|body: MessageBody| scam::find_ibans(&body.text)).collect()
}

fn previous_messages(state: &AppState, message: &MailMessage) -> Vec<(String, String)> {
    let Some(company) = scam::correspondent(recipient_address(&message.sender)) else { return Vec::new() };
    let limit = message.date_epoch - SETTLED_SECS;
    let mut found: Vec<(i64, &str, &str)> = Vec::new();
    for (account_id, mail) in &state.mail {
        let roles: HashMap<&str, FolderRole> = mail.folders.iter().map(|folder| (folder.id.as_str(), folder.role)).collect();
        for other in mail.messages.iter().filter(|other| other.date_epoch <= limit) {
            let same = match roles.get(other.display_folder()) {
                Some(FolderRole::Junk | FolderRole::Trash | FolderRole::Drafts) => false,
                Some(FolderRole::Sent) => crate::model::parse_recipients(&other.to)
                    .iter()
                    .any(|to| scam::correspondent(recipient_address(to)).as_ref() == Some(&company)),
                _ => scam::correspondent(recipient_address(&other.sender)).as_ref() == Some(&company),
            };
            if same {
                found.push((other.date_epoch, account_id, &other.id));
            }
        }
    }
    found.sort_by_key(|(date, ..)| std::cmp::Reverse(*date));
    found.truncate(MAX_PREVIOUS);
    found.into_iter().map(|(_, account, id)| (account.to_string(), id.to_string())).collect()
}

// ---------- Acciones del aviso ----------

/// «Es de confianza»: quita el aviso de este correo, tambien al volver a abrir la app.
pub fn clear(account_id: &str, message_id: &str) {
    let key = body_key(account_id, message_id);
    save_settings_after(|state| {
        let Some(mark) = state.find_message(account_id, message_id).map(|message| fingerprint(account_id, message)) else { return };
        state.scam.remove(&key);
        if state.notice.as_ref().is_some_and(|notice| notice.text == BLOCKED) {
            state.notice = None;
        }
        let cleared = &mut state.settings.scam_cleared;
        if !cleared.contains(&mark) {
            cleared.push(mark);
            let extra = cleared.len().saturating_sub(MAX_CLEARED);
            cleared.drain(..extra);
        }
    });
}

/// Carpeta de no deseado a la que se puede llevar ese correo; `None` si ya esta en ella.
pub fn junk_folder<'a>(state: &'a AppState, account_id: &str, message: &MailMessage) -> Option<&'a str> {
    let folders = &state.mail.get(account_id)?.folders;
    let junk = services::folder_with_role(folders, FolderRole::Junk)?;
    (junk.id != message.display_folder()).then_some(junk.id.as_str())
}

pub fn move_to_junk(account_id: &str, message_id: &str) {
    let folder = read(|state| junk_folder(state, account_id, state.find_message(account_id, message_id)?).map(str::to_string));
    match folder {
        Some(folder) => super::move_row(account_id, message_id, folder),
        None => set_notice(Severity::Warning, "Esta cuenta no tiene carpeta de correo no deseado."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MailAccount, MailFolder};
    use crate::store::AccountMail;

    const DAY: i64 = 86_400;

    fn message(id: &str, folder: &str, sender: &str, date: i64) -> MailMessage {
        MailMessage {
            id: id.into(),
            message_id: format!("<{id}@x>"),
            folder_id: folder.into(),
            sender: sender.into(),
            to: "Ana López <ana@norte.com>".into(),
            date_epoch: date * DAY,
            ..MailMessage::default()
        }
    }

    fn state() -> AppState {
        let mut state = AppState::default();
        state.settings.accounts.push(MailAccount { id: "a".into(), email: "yo@empresa.es".into(), ..MailAccount::default() });
        let folder = |id: &str, role| MailFolder { id: id.into(), role, ..MailFolder::default() };
        state.mail.insert("a".into(), AccountMail {
            folders: vec![folder("in", FolderRole::Inbox), folder("sent", FolderRole::Sent), folder("junk", FolderRole::Junk)],
            messages: vec![
                message("now", "in", "Ana <ana@norte.com>", 100),
                message("recent", "in", "Ana <ana@norte.com>", 95),
                message("old", "in", "Luis <luis@norte.com>", 50),
                message("mine", "sent", "yo@empresa.es", 40),
                message("spam", "junk", "Ana <ana@norte.com>", 30),
                message("other", "in", "Eva <eva@sur.com>", 20),
            ],
            ..AccountMail::default()
        });
        state
    }

    #[test]
    fn only_settled_mail_with_the_same_company_counts() {
        let state = state();
        let now = state.find_message("a", "now").unwrap().clone();
        let ids: Vec<String> = previous_messages(&state, &now).into_iter().map(|(_, id)| id).collect();
        assert_eq!(ids, ["old", "mine"]);
    }

    #[test]
    fn people_i_have_written_to_are_known() {
        let known = known_in(&state());
        let copy = MailMessage { sender: "Ana López <ana@n0rte.com>".into(), ..MailMessage::default() };
        assert_eq!(scam::analyze(&copy, &MessageBody::default(), &known, &HashSet::new()).level, Level::Danger);
    }

    #[test]
    fn a_mail_is_checked_once_and_never_if_it_is_mine_or_cleared() {
        let mut state = state();
        assert!(prepare(&mut state, "a", "now"));
        assert!(!prepare(&mut state, "a", "now"), "ya está en marcha");
        assert!(!prepare(&mut state, "a", "mine"));
        let mark = fingerprint("a", state.find_message("a", "old").unwrap());
        state.settings.scam_cleared.push(mark);
        assert!(!prepare(&mut state, "a", "old"));
    }

    #[test]
    fn only_serious_warnings_block_the_links() {
        let mut state = state();
        let report = |level| Check::Done(Arc::new(Report { level, reasons: vec!["x".into()] }));
        for (level, shown, blocked) in [(Level::None, false, false), (Level::Caution, true, false), (Level::Danger, true, true)] {
            state.scam.insert("k".into(), report(level));
            assert_eq!((state.scam_report("k").is_some(), state.scam_blocks("k")), (shown, blocked));
        }
    }
}
