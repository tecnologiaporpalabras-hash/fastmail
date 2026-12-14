//! Reglas del correo y bloqueo de remitentes, como las reglas de bandeja de entrada de Outlook.
//!
//! Se aplican en el equipo a lo que llega a la bandeja de entrada tras cada sincronizacion, igual
//! en Outlook, Gmail e IMAP. Los movimientos van por la misma cola que los hechos a mano.

use std::collections::BTreeMap;

use super::{AppState, Notice, Severity, moves, mutate, read, save_settings_after, set_account_messages_read, set_notice, sync_with_new_settings};
use crate::model::{FolderRole, MailFolder, MailMessage, MailRule, RuleAction, recipient_address};
use crate::quick_add::fold;
use crate::{services, storage};

/// Lo que se esta escribiendo en el formulario de Configuración › Reglas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuleForm {
    pub account_id: String,
    pub from: String,
    pub subject: String,
    /// Indice en `ACTIONS`.
    pub action: usize,
    pub folder: String,
    pub mark_read: bool,
}

pub const ACTIONS: [&str; 5] = [
    "Mover a Correo no deseado",
    "Mover a la Papelera",
    "Archivar",
    "Mover a otra carpeta",
    "Dejarlo en la bandeja",
];

fn action_from(index: usize, folder: &str) -> RuleAction {
    match index {
        0 => RuleAction::Junk,
        1 => RuleAction::Trash,
        2 => RuleAction::Archive,
        3 => RuleAction::Folder(folder.trim().to_string()),
        _ => RuleAction::Keep,
    }
}

// ---------- Condiciones ----------

fn senders(rule: &MailRule) -> Vec<String> {
    rule.from.split([',', ';', ' ']).map(|item| item.trim().to_lowercase()).filter(|item| !item.is_empty()).collect()
}

/// Remitente (direccion exacta o `@dominio`, tambien sus subdominios) y asunto: se cumplen todos
/// los que esten escritos. Una regla sin ninguno no se aplica a nada.
pub fn matches(rule: &MailRule, message: &MailMessage) -> bool {
    let from = senders(rule);
    let subject = fold(rule.subject.trim());
    if from.is_empty() && subject.is_empty() {
        return false;
    }
    let sender = recipient_address(&message.sender).to_lowercase();
    let domain = sender.rsplit_once('@').map(|(_, domain)| domain).unwrap_or("");
    let sender_ok = from.is_empty()
        || from.iter().any(|item| match item.strip_prefix('@') {
            Some(wanted) => domain == wanted || domain.ends_with(&format!(".{wanted}")),
            None => sender == *item,
        });
    sender_ok && (subject.is_empty() || fold(&message.subject).contains(&subject))
}

/// Carpeta de destino en esa cuenta. `Some(None)`: no se mueve.
fn destination(rule: &MailRule, folders: &[MailFolder]) -> Option<Option<MailFolder>> {
    let role = |role| services::folder_with_role(folders, role).cloned().map(Some);
    match &rule.action {
        RuleAction::Keep => Some(None),
        RuleAction::Junk => role(FolderRole::Junk),
        RuleAction::Trash => role(FolderRole::Trash),
        RuleAction::Archive => role(FolderRole::Archive),
        RuleAction::Folder(name) => {
            let name = fold(name);
            folders.iter().find(|folder| fold(&folder.name) == name).cloned().map(Some)
        }
    }
}

pub fn describe(rule: &MailRule) -> String {
    let mut when = Vec::new();
    if !rule.from.trim().is_empty() {
        when.push(format!("de {}", rule.from.trim()));
    }
    if !rule.subject.trim().is_empty() {
        when.push(format!("con «{}» en el asunto", rule.subject.trim()));
    }
    let action = match &rule.action {
        RuleAction::Junk => "a Correo no deseado".to_string(),
        RuleAction::Trash => "a la Papelera".to_string(),
        RuleAction::Archive => "a Archivo".to_string(),
        RuleAction::Folder(name) => format!("a la carpeta {name}"),
        RuleAction::Keep => "se queda en la bandeja".to_string(),
    };
    let read = if rule.mark_read { ", marcado como leído" } else { "" };
    format!("Correo {} → {action}{read}", when.join(" y "))
}

// ---------- Aplicar ----------

struct Plan {
    moves: Vec<(MailFolder, Vec<String>)>,
    read: Vec<String>,
    missing: Vec<String>,
}

/// Que hacer con la bandeja de entrada de la cuenta. `only`: una regla concreta, tambien con el
/// correo que ya estaba (Aplicar ahora); si no, todas las activas y solo con el que llega despues.
fn plan(state: &AppState, account_id: &str, only: Option<&str>) -> Option<Plan> {
    let mail = state.mail.get(account_id).filter(|mail| mail.synced_once)?;
    let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
    let rules: Vec<&MailRule> = state
        .settings
        .rules
        .iter()
        .filter(|rule| only.map_or(rule.enabled, |id| rule.id == id))
        .filter(|rule| rule.account_id.is_empty() || rule.account_id == account_id)
        .collect();
    if rules.is_empty() {
        return None;
    }
    let mut moves = BTreeMap::<String, (MailFolder, Vec<String>)>::new();
    let mut read = Vec::new();
    let mut missing = Vec::new();
    let viewing = (state.selected_account_id == account_id).then_some(state.selected_message_id.as_deref()).flatten();
    for message in mail.messages.iter().filter(|message| message.folder_id == inbox.id && message.pending_folder_id.is_none()) {
        let Some(rule) = rules.iter().find(|rule| (only.is_some() || message.date_epoch > rule.created) && matches(rule, message)) else {
            continue;
        };
        if rule.mark_read && message.unread {
            read.push(message.id.clone());
        }
        match destination(rule, &mail.folders) {
            Some(Some(folder)) if folder.id != inbox.id => {
                // El que se esta leyendo no se quita de delante solo; con Aplicar ahora, si.
                if only.is_none() && viewing == Some(message.id.as_str()) {
                    continue;
                }
                moves.entry(folder.id.clone()).or_insert_with(|| (folder, Vec::new())).1.push(message.id.clone());
            }
            Some(_) => {}
            None => missing.push(describe(rule)),
        }
    }
    missing.dedup();
    Some(Plan { moves: moves.into_values().collect(), read, missing })
}

/// Devuelve cuantos correos se mueven.
fn run(account_id: &str, only: Option<&str>) -> usize {
    let prepared = read(|state| {
        if state.offline && only.is_none() {
            return None;
        }
        let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
        Some((account, plan(state, account_id, only)?))
    });
    let Some((account, plan)) = prepared else { return 0 };
    if !plan.read.is_empty() {
        set_account_messages_read(account_id, plan.read, true);
    }
    for rule in &plan.missing {
        storage::log_fault("reglas", &format!("{}: la carpeta de destino no existe en {}", rule, account.label()));
    }
    let mut moved = 0;
    for (folder, ids) in plan.moves {
        match moves::stage_quiet(&account, &ids, &folder) {
            Ok(count) => moved += count,
            Err(error) => storage::log_fault("reglas", &error),
        }
    }
    if moved > 0 && !read(|state| state.offline) {
        sync_with_new_settings(account_id);
    }
    moved
}

/// Tras sincronizar una cuenta.
pub fn after_sync(account_id: &str) {
    run(account_id, None);
}

// ---------- Bloquear remitente ----------

fn new_id() -> String {
    format!("regla-{}", chrono::Utc::now().timestamp_millis())
}

/// Su correo, el que ya esta y el que llegue, va a Correo no deseado y se marca como leido.
pub fn block_sender(account_id: &str, message_id: &str) {
    let found = read(|state| {
        let account = state.settings.accounts.iter().find(|account| account.id == account_id)?;
        let message = state.find_message(account_id, message_id)?;
        let address = recipient_address(&message.sender).to_lowercase();
        let own = address.eq_ignore_ascii_case(account.from_address());
        let junk = state.mail.get(account_id).and_then(|mail| services::folder_with_role(&mail.folders, FolderRole::Junk)).is_some();
        Some((address, own, junk, account.label()))
    });
    let Some((address, own, junk, label)) = found else { return };
    if !address.contains('@') || own {
        set_notice(Severity::Warning, "Ese remitente no se puede bloquear.");
        return;
    }
    if !junk {
        set_notice(Severity::Warning, format!("{label} no tiene carpeta de correo no deseado: crea una regla que lo mueva a otra carpeta."));
        return;
    }
    let id = new_id();
    let exists = mutate(|state| state.settings.rules.iter().any(|rule| {
        rule.enabled && rule.action == RuleAction::Junk && senders(rule) == vec![address.clone()] && rule.account_id == account_id
    }));
    if !exists {
        save_settings_after(|state| {
            state.settings.rules.push(MailRule {
                id: id.clone(),
                account_id: account_id.to_string(),
                from: address.clone(),
                action: RuleAction::Junk,
                mark_read: true,
                enabled: true,
                created: chrono::Utc::now().timestamp(),
                ..MailRule::default()
            });
        });
    }
    let moved = if exists { 0 } else { run(account_id, Some(&id)) };
    let extra = if moved > 1 { format!(" ({moved} correos movidos)") } else { String::new() };
    set_notice(Severity::Success, format!(
        "{address} bloqueado: su correo irá a Correo no deseado{extra}. Puedes quitarlo en Configuración › Reglas."));
}

// ---------- Formulario y lista ----------

pub fn update_form(change: impl FnOnce(&mut RuleForm)) {
    mutate(|state| {
        let before = state.rule_form.clone();
        change(&mut state.rule_form);
        if state.rule_form != before {
            state.rule_notice = None;
        }
    });
}

/// Abre Configuración con el formulario lleno con el remitente de ese correo.
pub fn rule_from_message(account_id: &str, message_id: &str) {
    let sender = read(|state| state.find_message(account_id, message_id).map(|message| recipient_address(&message.sender).to_lowercase()));
    let Some(sender) = sender else { return };
    mutate(|state| {
        state.rule_form = RuleForm { account_id: account_id.to_string(), from: sender, action: 3, ..RuleForm::default() };
        state.rule_notice = Some(Notice::new(Severity::Info, "Revisa la regla y pulsa Añadir regla."));
        state.settings_notice = Some(Notice::new(Severity::Info, "Completa la regla en la tarjeta Reglas, más abajo."));
    });
    super::set_page(crate::model::AppPage::Settings);
}

pub fn add_from_form() {
    let form = read(|state| state.rule_form.clone());
    if form.from.trim().is_empty() && form.subject.trim().is_empty() {
        mutate(|state| state.rule_notice = Some(Notice::new(Severity::Warning, "Escribe un remitente o un texto del asunto.")));
        return;
    }
    if form.action == 3 && form.folder.trim().is_empty() {
        mutate(|state| state.rule_notice = Some(Notice::new(Severity::Warning, "Escribe el nombre de la carpeta de destino.")));
        return;
    }
    let rule = MailRule {
        id: new_id(),
        account_id: form.account_id.clone(),
        from: form.from.trim().to_string(),
        subject: form.subject.trim().to_string(),
        action: action_from(form.action, &form.folder),
        mark_read: form.mark_read,
        enabled: true,
        created: chrono::Utc::now().timestamp(),
    };
    let text = describe(&rule);
    save_settings_after(|state| {
        state.settings.rules.push(rule);
        state.rule_form = RuleForm::default();
        state.rule_notice = Some(Notice::new(Severity::Success, format!(
            "Regla añadida: {text}. Se aplica al correo nuevo; usa Aplicar ahora para el que ya está.")));
    });
}

pub fn set_enabled(index: usize, enabled: bool) {
    if read(|state| state.settings.rules.get(index).is_none_or(|rule| rule.enabled == enabled)) {
        return;
    }
    save_settings_after(|state| {
        if let Some(rule) = state.settings.rules.get_mut(index) {
            rule.enabled = enabled;
            // Al reactivarla no recoge de golpe lo que llego mientras estaba apagada.
            if enabled {
                rule.created = chrono::Utc::now().timestamp();
            }
        }
    });
}

pub fn delete(index: usize) {
    save_settings_after(|state| {
        if index < state.settings.rules.len() {
            state.settings.rules.remove(index);
        }
        state.rule_notice = None;
    });
}

/// Aplica la regla al correo que ya hay en la bandeja de entrada de sus cuentas.
pub fn apply_now(index: usize) {
    let target = read(|state| {
        let rule = state.settings.rules.get(index)?;
        let accounts: Vec<String> = state
            .settings
            .accounts
            .iter()
            .filter(|account| rule.account_id.is_empty() || rule.account_id == account.id)
            .map(|account| account.id.clone())
            .collect();
        Some((rule.id.clone(), accounts))
    });
    let Some((id, accounts)) = target else { return };
    let moved: usize = accounts.iter().map(|account| run(account, Some(&id))).sum();
    let text = match moved {
        0 => "La regla no ha movido ningún correo de las bandejas de entrada.".to_string(),
        1 => "La regla ha movido 1 correo.".to_string(),
        n => format!("La regla ha movido {n} correos."),
    };
    mutate(|state| state.rule_notice = Some(Notice::new(Severity::Success, text)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(sender: &str, subject: &str) -> MailMessage {
        MailMessage { sender: sender.into(), subject: subject.into(), ..MailMessage::default() }
    }

    #[test]
    fn senders_match_by_address_or_domain_and_subject_ignores_accents() {
        let rule = MailRule { from: "boletin@tienda.es, @spam.com".into(), ..MailRule::default() };
        assert!(matches(&rule, &message("Tienda <Boletin@tienda.es>", "Ofertas")));
        assert!(matches(&rule, &message("x@mail.spam.com", "")));
        assert!(!matches(&rule, &message("otro@tienda.es", "Ofertas")));
        assert!(!matches(&rule, &message("x@nospam.com", "")));

        let both = MailRule { from: "@proveedor.es".into(), subject: "factura".into(), ..MailRule::default() };
        assert!(matches(&both, &message("ana@proveedor.es", "Envío de FACTURA nº 3")));
        assert!(!matches(&both, &message("ana@proveedor.es", "Pedido")));
        let accent = MailRule { subject: "Licitación".into(), ..MailRule::default() };
        assert!(matches(&accent, &message("a@b.es", "nueva licitacion abierta")));
        assert!(!matches(&MailRule::default(), &message("a@b.es", "lo que sea")));
    }

    #[test]
    fn only_new_mail_and_the_first_rule_that_matches() {
        use crate::model::MailAccount;
        let folders = vec![
            MailFolder { id: "in".into(), role: FolderRole::Inbox, ..MailFolder::default() },
            MailFolder { id: "junk".into(), role: FolderRole::Junk, ..MailFolder::default() },
            MailFolder { id: "p".into(), name: "Proveedores".into(), ..MailFolder::default() },
        ];
        let mail = |id: &str, sender: &str, date: i64| MailMessage {
            id: id.into(), folder_id: "in".into(), sender: sender.into(), date_epoch: date, unread: true, ..MailMessage::default()
        };
        let mut state = AppState::default();
        state.settings.accounts.push(MailAccount { id: "a".into(), ..MailAccount::default() });
        state.mail.insert("a".into(), super::super::AccountMail {
            folders,
            messages: vec![mail("old", "x@spam.com", 50), mail("new", "x@spam.com", 150), mail("prov", "ana@proveedor.es", 150)],
            synced_once: true,
            ..Default::default()
        });
        state.settings.rules = vec![
            MailRule { id: "1".into(), from: "@spam.com".into(), action: RuleAction::Junk, mark_read: true, enabled: true, created: 100, ..MailRule::default() },
            MailRule { id: "2".into(), from: "@proveedor.es".into(), action: RuleAction::Folder("proveedores".into()), enabled: true, created: 100, ..MailRule::default() },
            MailRule { id: "3".into(), from: "@spam.com".into(), action: RuleAction::Trash, enabled: true, created: 0, ..MailRule::default() },
        ];
        let plan = plan(&state, "a", None).unwrap();
        // «old» llego antes de la regla 1, pero la 3 (sin papelera en la cuenta) lo coge: queda pendiente.
        assert_eq!(plan.moves.len(), 2);
        assert!(plan.moves.iter().any(|(folder, ids)| folder.id == "junk" && ids == &vec!["new".to_string()]));
        assert!(plan.moves.iter().any(|(folder, ids)| folder.id == "p" && ids == &vec!["prov".to_string()]));
        assert_eq!(plan.read, vec!["new".to_string()]);
        assert_eq!(plan.missing.len(), 1);

        // Aplicar ahora la 1 tambien recoge lo que ya estaba.
        let now = super::plan(&state, "a", Some("1")).unwrap();
        assert_eq!(now.moves[0].1, vec!["old".to_string(), "new".to_string()]);
    }
}
