//! Respuestas automaticas (fuera de la oficina), como las de Outlook.
//!
//! Se envian desde este equipo al correo que llega a la bandeja de entrada mientras estan
//! activadas: una vez por remitente en cada periodo, nunca a listas de correo, envios masivos,
//! avisos de sistema u otras respuestas automaticas (RFC 3834), y marcadas como automaticas para
//! que el otro lado tampoco conteste. Solo funcionan con Pulse Mail abierto.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};

use super::{AppState, Notice, Severity, mutate, read, save_settings_after, spawn};
use crate::model::{AutoReply, Draft, FolderRole, MailAccount, MailMessage, recipient_address};
use crate::{connectors, services, storage};

/// Como mucho tantas respuestas en cada sincronizacion: si algo va mal, que no sea una avalancha.
const MAX_PER_SYNC: usize = 10;
/// No se contesta al correo con mas de estos dias, aunque se descargue ahora por primera vez.
const MAX_AGE_SECS: i64 = 2 * 24 * 3600;
pub const DEFAULT_SUBJECT: &str = "Respuesta automática";
const FILE: &str = "auto_replies.json";

/// A quien se ha contestado ya en cada cuenta, en el periodo que empezo en `since`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Replied {
    pub since: i64,
    pub people: BTreeSet<String>,
}

pub type RepliedByAccount = BTreeMap<String, Replied>;

// ---------- Cuando se contesta ----------

fn local_date(epoch: i64) -> Option<NaiveDate> {
    Local.timestamp_opt(epoch, 0).single().map(|time| time.date_naive())
}

/// Fecha escrita como `dd/mm/aaaa` (o `aaaa-mm-dd`). Vacia: sin limite.
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%d/%m/%Y")
        .or_else(|_| NaiveDate::parse_from_str(text, "%Y-%m-%d"))
        .or_else(|_| NaiveDate::parse_from_str(text, "%d-%m-%Y"))
        .ok()
}

/// Fecha del periodo: `Some(None)` si esta vacia (sin limite), `None` si no se entiende.
fn limit(text: &str) -> Option<Option<NaiveDate>> {
    if text.trim().is_empty() { Some(None) } else { parse_date(text).map(Some) }
}

/// Si las respuestas estan en marcha hoy (activadas y dentro del periodo, si lo hay). Con una
/// fecha que no se entiende no se envian: mejor no contestar que contestar fuera de plazo.
pub fn active(rule: &AutoReply, now: i64) -> bool {
    let (Some(today), Some(start), Some(end)) = (local_date(now), limit(&rule.start), limit(&rule.end)) else {
        return false;
    };
    rule.enabled
        && !rule.message.trim().is_empty()
        && start.is_none_or(|start| today >= start)
        && end.is_none_or(|end| today <= end)
}

fn automatic_subject(subject: &str) -> bool {
    let subject = crate::quick_add::fold(subject);
    [
        "respuesta automatica", "automatic reply", "auto reply", "autoreply", "auto:", "out of office",
        "fuera de la oficina", "ausencia", "abwesend", "reponse automatique", "risposta automatica",
        "undeliverable", "no se puede entregar", "no entregado", "delivery status", "mail delivery",
        "returned mail", "failure notice",
    ]
    .iter()
    .any(|start| subject.starts_with(start))
}

fn automatic_sender(address: &str) -> bool {
    let local = address.split('@').next().unwrap_or("");
    ["noreply", "no-reply", "no_reply", "donotreply", "do-not-reply", "mailer-daemon", "postmaster", "bounce", "notification"]
        .iter()
        .any(|word| local.contains(word))
}

/// A quien hay que contestar este correo, o `None` si no se contesta.
pub fn reply_to(rule: &AutoReply, own: &str, message: &MailMessage, replied: &Replied, now: i64) -> Option<String> {
    if !active(rule, now) || message.is_draft {
        return None;
    }
    let start_of_period = parse_date(&rule.start)
        .and_then(|day| Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).single())
        .map_or(rule.enabled_at, |start| start.timestamp().max(rule.enabled_at));
    if message.date_epoch < start_of_period || message.date_epoch < now - MAX_AGE_SECS {
        return None;
    }
    // Listas, envios masivos y respuestas o avisos automaticos (RFC 3834, apartado 2).
    if message.auto_submitted || message.bulk || !message.list_id.is_empty() || message.list_unsubscribe || automatic_subject(&message.subject) {
        return None;
    }
    let address = recipient_address(if message.reply_to.trim().is_empty() { &message.sender } else { &message.reply_to })
        .trim()
        .to_lowercase();
    if !address.contains('@') || address.eq_ignore_ascii_case(own) || automatic_sender(&address) || replied.people.contains(&address) {
        return None;
    }
    if rule.only_my_domain {
        let domain = |text: &str| text.rsplit_once('@').map(|(_, domain)| domain.to_lowercase()).unwrap_or_default();
        if domain(&address) != domain(own) {
            return None;
        }
    }
    Some(address)
}

fn subject_for(rule: &AutoReply, original: &str) -> String {
    let prefix = if rule.subject.trim().is_empty() { DEFAULT_SUBJECT } else { rule.subject.trim() };
    let original = original.trim();
    if original.is_empty() { prefix.to_string() } else { format!("{prefix}: {original}") }
}

fn draft_for(account: &MailAccount, rule: &AutoReply, message: &MailMessage, to: &str) -> Draft {
    Draft {
        from_account_id: account.id.clone(),
        to: to.to_string(),
        subject: subject_for(rule, &message.subject),
        body: rule.message.trim().to_string(),
        in_reply_to: message.message_id.clone(),
        references: format!("{} {}", message.references.trim(), message.message_id.trim()).trim().to_string(),
        auto_reply: true,
        ..Draft::default()
    }
}

// ---------- Tras sincronizar ----------

fn load() -> RepliedByAccount {
    storage::load_json_file(FILE).unwrap_or_default()
}

fn save(replied: &RepliedByAccount) {
    if let Err(error) = storage::save_json_file(FILE, replied) {
        storage::log_fault("respuestas-automaticas", &error);
    }
}

fn pending(state: &AppState, account_id: &str, replied: &Replied, now: i64) -> Option<(MailAccount, Vec<Draft>)> {
    let rule = state.settings.auto_replies.get(account_id).filter(|rule| active(rule, now))?;
    let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
    let mail = state.mail.get(account_id).filter(|mail| mail.synced_once)?;
    let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
    let mut seen = replied.clone();
    let mut drafts = Vec::new();
    for message in mail.messages.iter().filter(|message| message.folder_id == inbox.id && message.pending_folder_id.is_none()) {
        if drafts.len() >= MAX_PER_SYNC {
            break;
        }
        if let Some(to) = reply_to(rule, account.from_address(), message, &seen, now) {
            seen.people.insert(to.clone());
            drafts.push(draft_for(&account, rule, message, &to));
        }
    }
    Some((account, drafts))
}

/// Contesta lo nuevo de la bandeja de entrada de la cuenta.
pub fn after_sync(account_id: &str) {
    let now = chrono::Utc::now().timestamp();
    let Some(since) = read(|state| {
        (!state.offline).then_some(())?;
        state.settings.auto_replies.get(account_id).filter(|rule| active(rule, now)).map(|rule| rule.enabled_at)
    }) else {
        return;
    };
    let mut all = load();
    let replied = all.entry(account_id.to_string()).or_default();
    // Cada vez que se activan empieza un periodo nuevo: se vuelve a contestar a todos una vez.
    if replied.since != since {
        *replied = Replied { since, people: BTreeSet::new() };
    }
    let Some((account, drafts)) = read(|state| pending(state, account_id, replied, now)) else { return };
    if drafts.is_empty() {
        return;
    }
    // Se apunta antes de enviar: si otra sincronizacion llega mientras, no contesta dos veces.
    replied.people.extend(drafts.iter().map(|draft| draft.to.clone()));
    save(&all);
    let folders = read(|state| state.mail.get(account_id).map(|mail| mail.folders.clone()).unwrap_or_default());
    let account_id = account_id.to_string();
    spawn("respuestas-automaticas", move || {
        let mut failed = Vec::new();
        for draft in &drafts {
            if let Err(error) = connectors::send(&account, draft, &folders) {
                storage::log_fault("respuestas-automaticas", &format!("{}: {error}", draft.to));
                failed.push(draft.to.clone());
            }
        }
        if !failed.is_empty() {
            // Se volvera a intentar en la proxima sincronizacion.
            let mut all = load();
            if let Some(replied) = all.get_mut(&account_id) {
                for person in &failed {
                    replied.people.remove(person);
                }
            }
            save(&all);
            mutate(|state| {
                state.notice = Some(Notice::new(Severity::Warning, format!(
                    "No se pudo enviar la respuesta automática a {}. Se volverá a intentar.", failed.join(", "))));
            });
        }
    });
}

// ---------- Configuracion ----------

/// Cuenta cuya respuesta se esta editando en Configuración.
pub fn editing(state: &AppState) -> Option<&MailAccount> {
    state
        .settings
        .accounts
        .iter()
        .find(|account| account.id == state.auto_reply_account)
        .or_else(|| state.settings.accounts.first())
}

pub fn select_account(index: usize) {
    mutate(|state| {
        if let Some(account) = state.settings.accounts.get(index)
            && state.auto_reply_account != account.id
        {
            state.auto_reply_account = account.id.clone();
        }
    });
}

/// Cambia la respuesta de la cuenta que se esta editando.
pub fn update(change: impl FnOnce(&mut AutoReply)) {
    let Some(id) = read(|state| editing(state).map(|account| account.id.clone())) else { return };
    let current = read(|state| state.settings.auto_replies.get(&id).cloned().unwrap_or_default());
    let mut next = current.clone();
    change(&mut next);
    if next == current {
        return;
    }
    mutate(|state| state.auto_reply_notice = None);
    if next.enabled && !current.enabled {
        next.enabled_at = chrono::Utc::now().timestamp();
    }
    save_settings_after(move |state| {
        state.settings.auto_replies.insert(id, next);
    });
}

pub fn set_enabled(enabled: bool) {
    if enabled && read(|state| editing(state).is_some_and(|account| {
        state.settings.auto_replies.get(&account.id).is_none_or(|rule| rule.message.trim().is_empty())
    })) {
        mutate(|state| {
            state.auto_reply_notice = Some(Notice::new(Severity::Warning, "Escribe primero el mensaje que se enviará."));
            state.auto_reply_refused += 1;
        });
        return;
    }
    mutate(|state| state.auto_reply_notice = None);
    update(|rule| rule.enabled = enabled);
}

/// Desactiva todas (desde el aviso de la bandeja de entrada).
pub fn disable_all() {
    save_settings_after(|state| {
        for rule in state.settings.auto_replies.values_mut() {
            rule.enabled = false;
        }
    });
}

/// Cuentas con respuestas automaticas en marcha ahora, para el aviso de la bandeja.
pub fn active_accounts(state: &AppState) -> Vec<String> {
    let now = chrono::Utc::now().timestamp();
    state
        .settings
        .accounts
        .iter()
        .filter(|account| state.settings.auto_replies.get(&account.id).is_some_and(|rule| active(rule, now)))
        .map(|account| account.label())
        .collect()
}

/// Texto que explica el periodo escrito, o lo que falla en el.
pub fn period_hint(rule: &AutoReply) -> String {
    let start = (!rule.start.trim().is_empty()).then(|| parse_date(&rule.start));
    let end = (!rule.end.trim().is_empty()).then(|| parse_date(&rule.end));
    match (start, end) {
        (Some(None), _) | (_, Some(None)) => "Escribe las fechas como 24/12/2026.".to_string(),
        (Some(Some(start)), Some(Some(end))) if end < start => "La fecha final es anterior a la inicial.".to_string(),
        (None, None) => "Sin fechas: se envían mientras estén activadas.".to_string(),
        (Some(Some(start)), None) => format!("Desde el {}.", start.format("%d/%m/%Y")),
        (None, Some(Some(end))) => format!("Hasta el {} incluido.", end.format("%d/%m/%Y")),
        (Some(Some(start)), Some(Some(end))) => format!("Del {} al {}, ambos incluidos.", start.format("%d/%m/%Y"), end.format("%d/%m/%Y")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn rule() -> AutoReply {
        AutoReply { enabled: true, message: "Estoy fuera hasta el lunes.".into(), enabled_at: NOW - 3600, ..AutoReply::default() }
    }

    fn message(sender: &str, subject: &str) -> MailMessage {
        MailMessage { sender: sender.into(), subject: subject.into(), date_epoch: NOW - 60, message_id: "<a@b>".into(), ..MailMessage::default() }
    }

    #[test]
    fn replies_once_to_people_and_never_to_lists_robots_or_other_auto_replies() {
        let none = Replied::default();
        let own = "yo@empresa.es";
        assert_eq!(reply_to(&rule(), own, &message("Ana <Ana@Cliente.es>", "Pedido"), &none, NOW).as_deref(), Some("ana@cliente.es"));
        let done = Replied { since: 0, people: ["ana@cliente.es".to_string()].into() };
        assert_eq!(reply_to(&rule(), own, &message("ana@cliente.es", "Otro"), &done, NOW), None);
        assert_eq!(reply_to(&rule(), own, &message("yo@empresa.es", "Nota"), &none, NOW), None);
        assert_eq!(reply_to(&rule(), own, &message("no-reply@tienda.es", "Factura"), &none, NOW), None);
        assert_eq!(reply_to(&rule(), own, &message("bob@x.es", "Respuesta automática: Pedido"), &none, NOW), None);
        assert_eq!(reply_to(&rule(), own, &message("bob@x.es", "Automatic reply: hola"), &none, NOW), None);
        let mut list = message("bob@x.es", "Boletín");
        list.list_id = "<news.x.es>".into();
        assert_eq!(reply_to(&rule(), own, &list, &none, NOW), None);
        let mut auto = message("bob@x.es", "Aviso");
        auto.auto_submitted = true;
        assert_eq!(reply_to(&rule(), own, &auto, &none, NOW), None);
        // Se contesta a Reply-To si lo hay.
        let mut reply = message("bob@x.es", "Hola");
        reply.reply_to = "Equipo <equipo@x.es>".into();
        assert_eq!(reply_to(&rule(), own, &reply, &none, NOW).as_deref(), Some("equipo@x.es"));
    }

    #[test]
    fn only_new_mail_inside_the_period_and_optionally_from_my_domain() {
        let none = Replied::default();
        let own = "yo@empresa.es";
        let mut old = message("ana@cliente.es", "Pedido");
        old.date_epoch = NOW - 7200;
        assert_eq!(reply_to(&rule(), own, &old, &none, NOW), None, "anterior a la activacion");
        let off = AutoReply { enabled: false, ..rule() };
        assert_eq!(reply_to(&off, own, &message("ana@cliente.es", "x"), &none, NOW), None);
        let empty = AutoReply { message: "  ".into(), ..rule() };
        assert!(!active(&empty, NOW));

        let today = local_date(NOW).unwrap();
        let later = AutoReply { start: (today + chrono::Days::new(1)).format("%d/%m/%Y").to_string(), ..rule() };
        assert!(!active(&later, NOW));
        let ended = AutoReply { end: (today - chrono::Days::new(1)).format("%d/%m/%Y").to_string(), ..rule() };
        assert!(!active(&ended, NOW));
        let now_period = AutoReply { start: today.format("%d/%m/%Y").to_string(), end: today.format("%Y-%m-%d").to_string(), ..rule() };
        assert!(active(&now_period, NOW));
        let typo = AutoReply { start: "31/02/2026".into(), ..rule() };
        assert!(!active(&typo, NOW), "una fecha que no se entiende no envia nada");

        let internal = AutoReply { only_my_domain: true, ..rule() };
        assert_eq!(reply_to(&internal, own, &message("ana@cliente.es", "x"), &none, NOW), None);
        assert_eq!(reply_to(&internal, own, &message("luis@empresa.es", "x"), &none, NOW).as_deref(), Some("luis@empresa.es"));
    }

    #[test]
    fn the_reply_keeps_the_thread_and_says_it_is_automatic() {
        let account = MailAccount { id: "a".into(), ..MailAccount::default() };
        let mut original = message("ana@cliente.es", "Pedido 12");
        original.references = "<z@b>".into();
        let draft = draft_for(&account, &rule(), &original, "ana@cliente.es");
        assert_eq!(draft.subject, "Respuesta automática: Pedido 12");
        assert_eq!(draft.in_reply_to, "<a@b>");
        assert_eq!(draft.references, "<z@b> <a@b>");
        assert!(draft.auto_reply);
        assert_eq!(subject_for(&AutoReply { subject: "Fuera de la oficina".into(), ..rule() }, ""), "Fuera de la oficina");
        assert_eq!(period_hint(&AutoReply { start: "31/02/2026".into(), ..rule() }), "Escribe las fechas como 24/12/2026.");
    }
}
