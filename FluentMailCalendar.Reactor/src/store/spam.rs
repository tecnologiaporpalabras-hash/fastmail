//! Filtro de correo no deseado que aprende de ti. Es un clasificador bayesiano sencillo sobre el
//! remitente, el asunto y el resumen de cada correo, guardado solo en este equipo.
//!
//! Aprende cada vez que llevas un correo a No deseado (o lo sacas de ahi), y al empezar, de lo que
//! ya hay en No deseado y del correo de la gente a la que escribes. Tras sincronizar, lleva a No
//! deseado el correo nuevo que se parece mucho a lo que has marcado, nunca el de alguien a quien
//! has escrito.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{AppState, Severity, body_key, moves, mutate, read, save_settings_after, set_notice, spawn, sync_with_new_settings};
use crate::model::{FolderRole, MailFolder, MailMessage, parse_recipients, recipient_address};
use crate::{services, storage};

const FILE: &str = "spam-filter.json";
/// Ejemplos de cada clase antes de mover nada solo.
const MIN_EXAMPLES: u32 = 10;
/// Probabilidad a partir de la que un correo se lleva a No deseado.
const THRESHOLD: f64 = 0.99;
/// Palabras que mas pesan en cada decision.
const DECISIVE: usize = 15;
const MAX_TOKENS: usize = 40_000;
const MAX_REMEMBERED: usize = 5_000;
/// Solo se filtra el correo reciente: el antiguo ya lo ha visto el usuario.
const RECENT: i64 = 3 * 86_400;
const BOOTSTRAP_EXAMPLES: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    spam: HashMap<String, u32>,
    ham: HashMap<String, u32>,
    pub spam_examples: u32,
    pub ham_examples: u32,
    /// Correos ya aprendidos y como: no cuentan dos veces y, si cambias de idea, se corrige.
    learned: Vec<(String, bool)>,
    /// Cuentas de las que ya se aprendio lo que habia al empezar.
    bootstrapped: Vec<String>,
    /// Correos que llevo el filtro a No deseado, para explicarlo en el lector.
    filtered: Vec<String>,
}

impl Model {
    fn add(&mut self, tokens: &HashSet<String>, spam: bool, delta: i64) {
        let counts = if spam { &mut self.spam } else { &mut self.ham };
        for token in tokens {
            let count = counts.entry(token.clone()).or_default();
            *count = (i64::from(*count) + delta).max(0) as u32;
            if *count == 0 {
                counts.remove(token);
            }
        }
        let examples = if spam { &mut self.spam_examples } else { &mut self.ham_examples };
        *examples = (i64::from(*examples) + delta).max(0) as u32;
    }

    /// Aprende un correo. Si ya estaba aprendido al reves, deshace eso primero.
    fn learn(&mut self, key: &str, tokens: &HashSet<String>, spam: bool) {
        if let Some(index) = self.learned.iter().position(|(known, _)| known == key) {
            let (_, was) = self.learned.remove(index);
            if was == spam {
                self.learned.push((key.to_string(), spam));
                return;
            }
            self.add(tokens, was, -1);
        }
        self.add(tokens, spam, 1);
        self.learned.push((key.to_string(), spam));
        if self.learned.len() > MAX_REMEMBERED {
            self.learned.drain(..self.learned.len() - MAX_REMEMBERED);
        }
        if !spam {
            self.filtered.retain(|filtered| filtered != key);
        }
        self.prune();
    }

    /// Con demasiadas palabras se olvidan las que solo se han visto una vez.
    fn prune(&mut self) {
        if self.spam.len() + self.ham.len() > MAX_TOKENS {
            self.spam.retain(|_, count| *count > 1);
            self.ham.retain(|_, count| *count > 1);
        }
    }

    pub fn ready(&self) -> bool {
        self.spam_examples >= MIN_EXAMPLES && self.ham_examples >= MIN_EXAMPLES
    }

    /// Probabilidad de que sea no deseado, de 0 a 1.
    pub fn score(&self, tokens: &HashSet<String>) -> f64 {
        let spam_total = f64::from(self.spam_examples.max(1));
        let ham_total = f64::from(self.ham_examples.max(1));
        let mut probabilities: Vec<f64> = tokens
            .iter()
            .filter_map(|token| {
                let spam = f64::from(self.spam.get(token).copied().unwrap_or(0));
                let ham = f64::from(self.ham.get(token).copied().unwrap_or(0));
                let seen = spam + ham;
                if seen == 0.0 {
                    return None;
                }
                let spam_rate = spam / spam_total;
                let ham_rate = ham / ham_total;
                let raw = spam_rate / (spam_rate + ham_rate);
                // Robinson: una palabra vista pocas veces se acerca a 0,5 (no dice nada).
                let probability = ((0.5 + seen * raw) / (1.0 + seen)).clamp(0.01, 0.99);
                ((probability - 0.5).abs() > 0.1).then_some(probability)
            })
            .collect();
        if probabilities.is_empty() {
            return 0.5;
        }
        probabilities.sort_by(|a, b| (b - 0.5).abs().total_cmp(&(a - 0.5).abs()));
        probabilities.truncate(DECISIVE);
        let spam_log: f64 = probabilities.iter().map(|probability| probability.ln()).sum();
        let ham_log: f64 = probabilities.iter().map(|probability| (1.0 - probability).ln()).sum();
        1.0 / (1.0 + (ham_log - spam_log).exp())
    }
}

/// Palabras de un correo: remitente, dominio, asunto, resumen y si es un envio masivo.
pub fn tokens(message: &MailMessage) -> HashSet<String> {
    let mut tokens = HashSet::new();
    let address = recipient_address(&message.sender).to_lowercase();
    if address.contains('@') {
        if let Some((_, domain)) = address.rsplit_once('@') {
            tokens.insert(format!("dominio:{domain}"));
        }
        tokens.insert(format!("de:{address}"));
    }
    let mut words = |prefix: &str, text: &str| {
        for word in text.split(|c: char| !c.is_alphanumeric() && c != '€' && c != '$') {
            let word = word.to_lowercase();
            if (3..=24).contains(&word.chars().count()) && !word.chars().all(|c| c.is_ascii_digit()) {
                tokens.insert(format!("{prefix}{word}"));
            }
        }
    };
    words("asunto:", &message.subject);
    words("", &message.subject);
    words("", &message.preview);
    words("nombre:", message.sender.split('<').next().unwrap_or_default());
    if message.bulk || message.list_unsubscribe || !message.list_id.is_empty() {
        tokens.insert("señal:masivo".into());
    }
    if message.has_attachments {
        tokens.insert("señal:adjunto".into());
    }
    if message.subject.chars().filter(|c| c.is_alphabetic()).count() > 8
        && message.subject.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_uppercase())
    {
        tokens.insert("señal:mayusculas".into());
    }
    tokens
}

static MODEL: Mutex<Option<Model>> = Mutex::new(None);

fn path() -> PathBuf {
    storage::data_dir().join(FILE)
}

fn with_model<T>(change: impl FnOnce(&mut Model) -> T) -> T {
    let mut slot = MODEL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let model = slot.get_or_insert_with(|| {
        std::fs::read_to_string(path()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    });
    change(model)
}

fn save() {
    spawn("spam-save", || {
        let model = with_model(|model| model.clone());
        if let Err(error) = storage::write_json(&path(), &model) {
            storage::log_fault("filtro de no deseado", &error);
        }
    });
}

/// Lo aprendido, para Configuracion: ejemplos de no deseado y de correo bueno.
pub fn examples() -> (u32, u32) {
    with_model(|model| (model.spam_examples, model.ham_examples))
}

pub fn was_filtered(account_id: &str, message_id: &str) -> bool {
    let key = body_key(account_id, message_id);
    with_model(|model| model.filtered.contains(&key))
}

/// Aprende de unos correos de una cuenta: no deseados o buenos.
pub fn learn(account_id: &str, ids: &[String], spam: bool) {
    let messages: Vec<MailMessage> = read(|state| {
        let Some(mail) = state.mail.get(account_id) else { return Vec::new() };
        mail.messages.iter().filter(|message| ids.contains(&message.id)).cloned().collect()
    });
    if messages.is_empty() {
        return;
    }
    with_model(|model| {
        for message in &messages {
            model.learn(&body_key(account_id, &message.id), &tokens(message), spam);
        }
    });
    save();
}

/// Al mover correos a mano: a No deseado es no deseado; de No deseado a la bandeja, bueno.
pub(super) fn on_move(state: &AppState, account_id: &str, ids: &[String], target: &MailFolder) -> Option<bool> {
    if !state.settings.smart_inbox.spam_filter {
        return None;
    }
    let mail = state.mail.get(account_id)?;
    let junk = services::folder_with_role(&mail.folders, FolderRole::Junk)?;
    if target.id == junk.id {
        return Some(true);
    }
    let from_junk = mail.messages.iter().any(|message| ids.contains(&message.id) && message.display_folder() == junk.id);
    (from_junk && target.role == FolderRole::Inbox).then_some(false)
}

/// «No es correo no deseado»: lo aprende como bueno y lo devuelve a la bandeja de entrada.
pub fn not_spam(account_id: &str, message_id: &str) {
    let inbox = read(|state| {
        services::folder_with_role(&state.mail.get(account_id)?.folders, FolderRole::Inbox).map(|folder| folder.id.clone())
    });
    learn(account_id, &[message_id.to_string()], false);
    match inbox {
        Some(inbox) => super::move_row(account_id, message_id, inbox),
        None => set_notice(Severity::Warning, "Esta cuenta no tiene bandeja de entrada."),
    }
}

/// «Es correo no deseado»: lo aprende y lo lleva a No deseado.
pub fn is_spam(account_id: &str, message_id: &str) {
    learn(account_id, &[message_id.to_string()], true);
    super::scam::move_to_junk(account_id, message_id);
}

pub fn set_enabled(enabled: bool) {
    save_settings_after(|state| state.settings.smart_inbox.spam_filter = enabled);
}

pub fn forget() {
    with_model(|model| *model = Model::default());
    save();
    set_notice(Severity::Success, "El filtro de correo no deseado ha olvidado lo aprendido.");
}

/// Direcciones a las que el usuario ha escrito y sus contactos: su correo nunca se filtra.
fn correspondents(state: &AppState) -> HashSet<String> {
    let mut known = HashSet::new();
    for account in &state.settings.accounts {
        known.insert(account.from_address().to_lowercase());
        let Some(mail) = state.mail.get(&account.id) else { continue };
        if let Some(sent) = services::folder_with_role(&mail.folders, FolderRole::Sent) {
            for message in mail.messages.iter().filter(|message| message.folder_id == sent.id) {
                for recipient in parse_recipients(&message.to).iter().chain(parse_recipients(&message.cc).iter()) {
                    known.insert(recipient_address(recipient).to_lowercase());
                }
            }
        }
    }
    for pim in state.pim.values() {
        for contact in pim.contacts.iter() {
            for email in &contact.emails {
                known.insert(email.to_lowercase());
            }
        }
    }
    known
}

struct Plan {
    account: crate::model::MailAccount,
    junk: MailFolder,
    bootstrap: Vec<(String, HashSet<String>, bool)>,
    candidates: Vec<(String, HashSet<String>)>,
}

fn plan(state: &AppState, account_id: &str, now: i64) -> Option<Plan> {
    if !state.settings.smart_inbox.enabled || !state.settings.smart_inbox.spam_filter {
        return None;
    }
    let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
    let mail = state.mail.get(account_id).filter(|mail| mail.synced_once)?;
    let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
    let junk = services::folder_with_role(&mail.folders, FolderRole::Junk)?.clone();
    let known = correspondents(state);
    let is_known = |message: &MailMessage| known.contains(&recipient_address(&message.sender).to_lowercase());
    let bootstrapped = with_model(|model| model.bootstrapped.iter().any(|id| id == account_id));
    let mut bootstrap = Vec::new();
    if !bootstrapped {
        bootstrap.extend(
            mail.messages.iter().filter(|message| message.folder_id == junk.id).take(BOOTSTRAP_EXAMPLES)
                .map(|message| (body_key(account_id, &message.id), tokens(message), true)),
        );
        bootstrap.extend(
            mail.messages.iter().filter(|message| message.folder_id == inbox.id && is_known(message)).take(BOOTSTRAP_EXAMPLES)
                .map(|message| (body_key(account_id, &message.id), tokens(message), false)),
        );
    }
    let viewing = (state.selected_account_id == account_id).then_some(state.selected_message_id.as_deref()).flatten();
    let candidates = mail
        .messages
        .iter()
        .filter(|message| {
            message.folder_id == inbox.id
                && message.unread
                && !message.flagged
                && message.pending_folder_id.is_none()
                && message.date_epoch >= now - RECENT
                && viewing != Some(message.id.as_str())
                && !is_known(message)
                && state.manual_interest(&account, message).is_none()
        })
        .map(|message| (message.id.clone(), tokens(message)))
        .collect();
    Some(Plan { account, junk, bootstrap, candidates })
}

/// Tras sincronizar una cuenta: aprende lo que habia si es la primera vez y filtra el correo nuevo.
pub fn after_sync(account_id: &str) {
    if read(|state| state.offline) {
        return;
    }
    let Some(plan) = read(|state| plan(state, account_id, chrono::Utc::now().timestamp())) else { return };
    let decided: Vec<String> = with_model(|model| {
        if !model.bootstrapped.iter().any(|id| id == account_id) {
            for (key, tokens, spam) in &plan.bootstrap {
                model.learn(key, tokens, *spam);
            }
            model.bootstrapped.push(account_id.to_string());
        }
        if !model.ready() {
            return Vec::new();
        }
        plan.candidates
            .iter()
            .filter(|(id, tokens)| {
                // Lo que el usuario ya decidio (lo saco de No deseado, por ejemplo) no se vuelve a mover.
                let key = body_key(account_id, id);
                !model.learned.iter().any(|(known, _)| *known == key) && model.score(tokens) >= THRESHOLD
            })
            .map(|(id, _)| id.clone())
            .collect()
    });
    if !plan.bootstrap.is_empty() || !decided.is_empty() {
        save();
    }
    if decided.is_empty() {
        return;
    }
    match moves::stage_quiet(&plan.account, &decided, &plan.junk) {
        Ok(moved) if moved > 0 => {
            with_model(|model| {
                model.filtered.extend(decided.iter().map(|id| body_key(account_id, id)));
                let excess = model.filtered.len().saturating_sub(MAX_REMEMBERED);
                model.filtered.drain(..excess);
            });
            save();
            let label = plan.account.label();
            mutate(|state| {
                state.notice = Some(super::Notice::new(
                    Severity::Info,
                    if moved == 1 {
                        format!("El filtro ha llevado 1 correo de {label} a No deseado. Si no lo era, ábrelo allí y pulsa «No es correo no deseado».")
                    } else {
                        format!("El filtro ha llevado {moved} correos de {label} a No deseado. Si alguno no lo era, ábrelo allí y pulsa «No es correo no deseado».")
                    },
                ));
            });
            sync_with_new_settings(account_id);
        }
        Ok(_) => {}
        Err(error) => storage::log_fault("filtro de no deseado", &error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(sender: &str, subject: &str, preview: &str) -> MailMessage {
        MailMessage { sender: sender.into(), subject: subject.into(), preview: preview.into(), ..MailMessage::default() }
    }

    fn trained() -> Model {
        let mut model = Model::default();
        for index in 0..12 {
            let spam = message(
                &format!("Ofertas <promo{index}@ganga{index}.biz>"),
                "GANA DINERO RAPIDO con este premio",
                "Haz clic ahora para reclamar tu premio gratis, oferta limitada",
            );
            model.learn(&format!("s{index}"), &tokens(&spam), true);
            let ham = message(
                "Ana López <ana@norte.com>",
                &format!("Reunión del proyecto {index}"),
                "Te paso el acta de la reunión y los próximos pasos del proyecto",
            );
            model.learn(&format!("h{index}"), &tokens(&ham), false);
        }
        model
    }

    #[test]
    fn learns_spam_and_good_mail() {
        let model = trained();
        assert!(model.ready());
        let spam = message("Premios <x@otra.biz>", "Reclama tu premio gratis", "Oferta limitada: haz clic ahora para ganar dinero");
        let ham = message("Luis <luis@norte.com>", "Acta de la reunión", "Los próximos pasos del proyecto están en el acta");
        assert!(model.score(&tokens(&spam)) >= THRESHOLD, "{}", model.score(&tokens(&spam)));
        assert!(model.score(&tokens(&ham)) < 0.1, "{}", model.score(&tokens(&ham)));
        assert_eq!(model.score(&tokens(&message("", "zzz qqq", ""))), 0.5);
    }

    #[test]
    fn changing_your_mind_undoes_the_first_lesson() {
        let mut model = Model::default();
        let mail = message("Ana <ana@norte.com>", "Factura de diciembre", "Adjunto la factura");
        model.learn("a", &tokens(&mail), true);
        model.learn("a", &tokens(&mail), true);
        assert_eq!((model.spam_examples, model.ham_examples), (1, 0), "no cuenta dos veces");
        model.learn("a", &tokens(&mail), false);
        assert_eq!((model.spam_examples, model.ham_examples), (0, 1));
        assert!(model.spam.is_empty());
    }

    #[test]
    fn nothing_moves_until_it_has_examples_of_both() {
        let mut model = trained();
        assert!(model.ready());
        model.ham_examples = MIN_EXAMPLES - 1;
        assert!(!model.ready());
    }
}
