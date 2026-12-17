use crate::connectors::{self, QueuedMoveError};
use crate::model::{AccountProvider, MailAccount, MailFolder, MailMessage};
use crate::storage::mail_db::moves::{self as db, MoveStatus, PendingMove};
use crate::{services, storage};

use super::{
    AccountMail, AppState, BodyState, CACHE_WRITE, Severity, body_key, mutate, read,
    sync_with_new_settings,
};

/// Solo datos que identifican el buzón. Cambiar el alias o el color no invalida una orden.
pub(super) fn mailbox(account: &MailAccount) -> String {
    let address = account.from_address().trim().to_lowercase();
    match account.provider {
        AccountProvider::ImapSmtp => format!(
            "imap\0{}\0{}\0{}\0{address}",
            account.imap_host.trim().to_ascii_lowercase(),
            account.imap_port,
            account.login_name()
        ),
        AccountProvider::Microsoft365 => format!(
            "graph\0{}\0{}\0{address}",
            account.microsoft_tenant.trim().to_ascii_lowercase(),
            account.shared_mailbox
        ),
        AccountProvider::Gmail => format!("gmail\0{address}"),
    }
}

impl AccountMail {
    pub fn project_moves(&mut self, account: &MailAccount) {
        let identity = mailbox(account);
        self.messages.retain(|message| {
            !message.offline_move_placeholder
                || self
                    .pending_moves
                    .iter()
                    .any(|item| item.mailbox == identity && item.message.id == message.id)
        });
        for message in &mut self.messages {
            message.pending_folder_id = None;
        }
        let mut inserted = false;
        for item in self
            .pending_moves
            .iter()
            .filter(|item| item.mailbox == identity)
        {
            if !self
                .folders
                .iter()
                .any(|folder| folder.id == item.destination.id)
            {
                continue;
            }
            if let Some(message) = self
                .messages
                .iter_mut()
                .find(|message| message.id == item.message.id)
            {
                message.pending_folder_id = Some(item.destination.id.clone());
            } else {
                let mut message = item.message.clone();
                message.pending_folder_id = Some(item.destination.id.clone());
                // El encabezado viene de la cola y no cuenta como una página del servidor.
                message.found_by_search = true;
                message.offline_move_placeholder = true;
                self.messages.push(message);
                inserted = true;
            }
        }
        if inserted {
            services::sort_newest_first(&mut self.messages);
        }
    }

    pub fn displayed_unread(&self, folder: &MailFolder) -> u32 {
        if self.pending_moves.is_empty() {
            return folder.unread;
        }
        let mut count = i64::from(folder.unread);
        for message in self
            .messages
            .iter()
            .filter(|message| message.unread && message.pending_folder_id.is_some())
        {
            if message.folder_id == folder.id {
                count -= 1;
            }
            if message.display_folder() == folder.id {
                count += 1;
            }
        }
        count.clamp(0, i64::from(u32::MAX)) as u32
    }
}

pub fn load(account: &MailAccount, mail: &mut AccountMail) {
    match db::pending(&account.id) {
        Ok(items) => {
            mail.pending_moves = items;
            if mail.folders.is_empty() {
                for item in &mail.pending_moves {
                    if !mail
                        .folders
                        .iter()
                        .any(|folder| folder.id == item.destination.id)
                    {
                        mail.folders.push(item.destination.clone());
                    }
                }
            }
            mail.project_moves(account);
        }
        Err(error) => storage::log_fault("pending-moves", &error),
    }
}

fn refresh(account: &str) -> Result<(), String> {
    let items = db::pending(account)?;
    mutate(|state| update_projection(state, account, items));
    Ok(())
}

fn update_projection(state: &mut AppState, account_id: &str, items: Vec<PendingMove>) {
    let Some(account) = state
        .settings
        .accounts
        .iter()
        .find(|account| account.id == account_id)
    else {
        return;
    };
    let Some(mail) = state.mail.get_mut(account_id) else {
        return;
    };
    let indexed: std::collections::HashSet<_> =
        items.iter().map(|item| item.message.id.as_str()).collect();
    if state.selected_account_id == account_id {
        state
            .checked_message_ids
            .retain(|id| !indexed.contains(id.as_str()));
    }
    mail.pending_moves = items;
    mail.project_moves(account);
}

pub fn stage(account: &MailAccount, ids: &[String], target: &MailFolder) {
    let result = {
        let _writer = CACHE_WRITE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        stage_locked(account, ids, target)
    };
    match result {
        Ok(0) => super::set_notice(
            Severity::Warning,
            "Los movimientos en curso o por revisar se gestionan desde Enviar y recibir.",
        ),
        Ok(count) => {
            super::set_notice(
                Severity::Success,
                format!("{count} cambio(s) guardado(s) en la cola de movimientos."),
            );
            super::load_selected_body();
            if !read(|state| state.offline) {
                sync_with_new_settings(&account.id);
            }
        }
        Err(error) => super::set_notice(
            Severity::Error,
            format!("No se pudo guardar el movimiento pendiente: {error}"),
        ),
    }
}

/// Para las reglas: sin avisos ni sincronizacion (la regla decide). Devuelve cuantos se ponen en cola.
pub(super) fn stage_quiet(account: &MailAccount, ids: &[String], target: &MailFolder) -> Result<usize, String> {
    let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    stage_locked(account, ids, target)
}

fn stage_locked(
    account: &MailAccount,
    ids: &[String],
    target: &MailFolder,
) -> Result<usize, String> {
    let identity = mailbox(account);
    let prepared = read(|state| {
        let current = state
            .settings
            .accounts
            .iter()
            .find(|current| current.id == account.id)?;
        let mail = state.mail.get(&account.id)?;
        if mailbox(current) != identity || !mail.folders.iter().any(|folder| folder.id == target.id)
        {
            return None;
        }
        let messages: Vec<_> = mail
            .messages
            .iter()
            .filter(|message| ids.contains(&message.id) && message.display_folder() != target.id)
            .cloned()
            .collect();
        let next = if state.selected_account_id == account.id {
            state.next_row_after(ids)
        } else {
            None
        };
        Some((messages, next))
    });
    let Some((messages, next)) = prepared else {
        return Err("La cuenta o la carpeta ya no están disponibles.".into());
    };
    let count = db::stage(&account.id, &identity, &messages, target)?;
    let items = db::pending(&account.id)?;
    mutate(|state| {
        update_projection(state, &account.id, items);
        if state.selected_account_id == account.id
            && let Some(id) = state.selected_message_id.as_ref()
            && ids.contains(id)
            && state
                .find_message(&account.id, id)
                .is_some_and(|message| message.display_folder() != state.selected_folder_id)
        {
            state.open_after_removal(next);
        }
    });
    super::load_selected_body();
    Ok(count)
}

pub fn cancel(account: &str, sequence: i64) {
    let result = {
        let _writer = CACHE_WRITE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        db::cancel(account, sequence).and_then(|canceled| {
            refresh(account)?;
            Ok(canceled)
        })
    };
    match result {
        Ok(true) => {
            super::set_notice(Severity::Info, "Movimiento retirado de la cola.");
            sync_with_new_settings(account);
        }
        Ok(false) => super::set_notice(
            Severity::Warning,
            "El movimiento ya está en curso o se ha resuelto.",
        ),
        Err(error) => super::set_notice(
            Severity::Error,
            format!("No se pudo quitar el movimiento: {error}"),
        ),
    }
}

fn auto_permission(state: &AppState, account: &MailAccount, message_id: &str) -> Option<bool> {
    if !state.settings.smart_inbox.enabled {
        return Some(false);
    }
    if !state.smart.preferences_loaded {
        return None;
    }
    let active_rule = state.smart.preferences.iter().any(|preference| {
        preference.account_id == account.id
            && preference
                .auto_archive
                .as_ref()
                .is_some_and(|rule| rule.mailbox == mailbox(account))
    });
    if !active_rule {
        return Some(false);
    }
    if !state.smart.feedback.contains_key(&account.id) {
        return None;
    }
    let mail = state.mail.get(&account.id)?;
    let inbox = services::folder_with_role(&mail.folders, crate::model::FolderRole::Inbox)?;
    Some(
        state
            .find_message(&account.id, message_id)
            .is_some_and(|message| {
                message.folder_id == inbox.id
                    && super::interest::archive_after(state, account, message).is_some()
            }),
    )
}

pub(super) fn stage_automatic(account_id: &str) -> Result<(), String> {
    use crate::intelligence::smart_inbox::interest::stable_key;
    use crate::model::FolderRole;

    let count = {
        let _writer = CACHE_WRITE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let prepared = read(|state| {
            if state.offline
                || !state.smart.preferences_loaded
                || !state.smart.feedback.contains_key(account_id)
            {
                return None;
            }
            if !state
                .smart
                .preferences
                .iter()
                .any(|pref| pref.account_id == account_id && pref.auto_archive.is_some())
            {
                return None;
            }
            let account = state
                .settings
                .accounts
                .iter()
                .find(|account| account.id == account_id)?
                .clone();
            let mail = state.mail.get(account_id).filter(|mail| mail.synced_once)?;
            let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
            let archive = services::folder_with_role(&mail.folders, FolderRole::Archive)?.clone();
            let messages = mail
                .messages
                .iter()
                .filter(|message| {
                    message.display_folder() == inbox.id && message.folder_id == inbox.id
                })
                .filter_map(|message| {
                    let after = super::interest::archive_after(state, &account, message)?;
                    Some((
                        stable_key(account.provider, message)?,
                        message.clone(),
                        after,
                    ))
                })
                .collect::<Vec<_>>();
            Some((account, archive, messages))
        });
        let Some((account, archive, messages)) = prepared else {
            return Ok(());
        };
        if messages.is_empty() {
            return Ok(());
        }
        let count = db::stage_automatic(account_id, &mailbox(&account), &messages, &archive)?;
        if count != 0 {
            refresh(account_id)?;
        }
        count
    };
    if count != 0 {
        sync_with_new_settings(account_id);
    }
    Ok(())
}

pub(super) fn prune_unapproved() {
    let _writer = CACHE_WRITE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let accounts = read(|state| state.settings.accounts.clone());
    for account in accounts {
        let result = (|| {
            let mut changed = false;
            for item in db::pending(&account.id)?
                .into_iter()
                .filter(|item| item.automatic && item.status == MoveStatus::Queued)
            {
                if read(|state| auto_permission(state, &account, &item.message.id)) == Some(false) {
                    changed |= db::cancel_automatic(&account.id, item.sequence)?;
                }
            }
            if changed {
                refresh(&account.id)?;
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            storage::log_fault("autoarchive", &error);
        }
    }
}

pub fn replay(account: &MailAccount) -> Result<Vec<MailFolder>, String> {
    let identity = mailbox(account);
    let mut destinations: Vec<MailFolder> = Vec::new();
    for mut item in db::pending(&account.id)? {
        if item.status != MoveStatus::Queued {
            continue;
        }
        let can_send = read(|state| {
            !state.offline
                && state
                    .settings
                    .accounts
                    .iter()
                    .any(|current| current.id == account.id && mailbox(current) == identity)
        });
        if !can_send {
            break;
        }
        {
            let _writer = CACHE_WRITE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if item.automatic {
                match read(|state| auto_permission(state, account, &item.message.id)) {
                    Some(true) => {}
                    Some(false) => {
                        if db::cancel_automatic(&account.id, item.sequence)? {
                            refresh(&account.id)?;
                        }
                        continue;
                    }
                    None => continue,
                }
            }
            if storage::mail_db::pending_reads(&account.id)?
                .iter()
                .any(|change| change.message.id == item.message.id)
            {
                continue;
            }
            if !db::claim(&account.id, &item)? {
                continue;
            }
            refresh(&account.id)?;
        }
        let target = read(|state| {
            let mail = state.mail.get(&account.id)?;
            if let Some(cached) = state.find_message(&account.id, &item.message.id) {
                item.message.unread = cached.unread;
            }
            mail.folders
                .iter()
                .find(|folder| folder.id == item.destination.id)
                .cloned()
        });
        let outcome = match target {
            _ if read(|state| state.offline) => {
                Err(QueuedMoveError::Retry("Se retomará al reconectar.".into()))
            }
            Some(target) if item.mailbox == identity => {
                connectors::apply_queued_move(account, &item.message, &target)
            }
            Some(_) => Err(QueuedMoveError::Review(
                "La configuración del buzón cambió desde que se guardó este movimiento.".into(),
            )),
            None => Err(QueuedMoveError::Review(
                "La carpeta de destino ya no existe en este buzón.".into(),
            )),
        };
        let _writer = CACHE_WRITE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match outcome {
            Ok(replacement) => {
                db::complete(&account.id, &item, replacement.as_ref())?;
                let pending = db::pending(&account.id)?;
                mutate(|state| apply_confirmation(state, &account.id, &item, replacement, pending));
                if !destinations
                    .iter()
                    .any(|folder| folder.id == item.destination.id)
                {
                    destinations.push(item.destination);
                }
            }
            Err(error) => {
                let (review, detail) = match error {
                    QueuedMoveError::Retry(detail) => (false, detail),
                    QueuedMoveError::Review(detail) => (true, detail),
                };
                db::fail(&account.id, &item, review, &detail)?;
                refresh(&account.id)?;
                if !review {
                    // Si se perdió la conexión, no se abre una más por cada correo pendiente.
                    break;
                }
            }
        }
    }
    Ok(destinations)
}

fn apply_confirmation(
    state: &mut AppState,
    account_id: &str,
    item: &PendingMove,
    replacement: Option<MailMessage>,
    pending: Vec<PendingMove>,
) {
    let Some(mail) = state.mail.get_mut(account_id) else {
        return;
    };
    let original = &item.message;
    mail.messages.retain(|message| message.id != original.id);
    if let Some(folder) = mail
        .folders
        .iter_mut()
        .find(|folder| folder.id == original.folder_id)
    {
        folder.total = folder.total.saturating_sub(1);
        folder.unread = folder.unread.saturating_sub(u32::from(original.unread));
    }
    let old_key = body_key(account_id, &original.id);
    let old_body = state.bodies.remove(&old_key);
    let old_check = state.scam.remove(&old_key);
    if let Some(new) = replacement.as_ref() {
        if let Some(cached) = mail
            .messages
            .iter_mut()
            .find(|message| message.id == new.id)
        {
            *cached = new.clone();
        } else {
            if let Some(folder) = mail
                .folders
                .iter_mut()
                .find(|folder| folder.id == new.folder_id)
            {
                folder.total = folder.total.saturating_add(1);
                folder.unread = folder.unread.saturating_add(u32::from(new.unread));
            }
            mail.messages.push(new.clone());
            services::sort_newest_first(&mut mail.messages);
        }
        if let Some(body @ BodyState::Loaded(_)) = old_body {
            state
                .bodies
                .entry(body_key(account_id, &new.id))
                .or_insert(body);
            match old_check {
                Some(check @ super::scam::Check::Done(_)) => {
                    state.scam.entry(body_key(account_id, &new.id)).or_insert(check);
                }
                // Se estaba comprobando con el ID anterior: se repite con el nuevo.
                _ => {
                    if super::scam::prepare(state, account_id, &new.id) {
                        super::scam::start(account_id, &new.id);
                    }
                }
            }
        }
    }
    if state.selected_account_id == account_id
        && state.selected_message_id.as_deref() == Some(&original.id)
    {
        state.selected_message_id = replacement.map(|message| message.id);
    }
    update_projection(state, account_id, pending);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_move_changes_the_visible_folder_and_unread_counts_until_canceled() {
        let account = MailAccount::default();
        let inbox = MailFolder {
            id: "inbox".into(),
            unread: 2,
            ..MailFolder::default()
        };
        let archive = MailFolder {
            id: "archive".into(),
            unread: 1,
            ..MailFolder::default()
        };
        let message = MailMessage {
            id: "m1".into(),
            folder_id: "inbox".into(),
            unread: true,
            ..MailMessage::default()
        };
        let item = PendingMove {
            sequence: 1,
            mailbox: mailbox(&account),
            message: message.clone(),
            destination: archive.clone(),
            status: MoveStatus::Queued,
            detail: String::new(),
            automatic: false,
        };
        let mut mail = AccountMail {
            folders: vec![inbox.clone(), archive.clone()],
            messages: vec![message],
            pending_moves: vec![item],
            ..AccountMail::default()
        };
        mail.project_moves(&account);
        assert_eq!(mail.messages[0].folder_id, "inbox");
        assert_eq!(mail.messages[0].display_folder(), "archive");
        assert_eq!(mail.displayed_unread(&inbox), 1);
        assert_eq!(mail.displayed_unread(&archive), 2);
        mail.pending_moves.clear();
        mail.project_moves(&account);
        assert_eq!(mail.messages[0].display_folder(), "inbox");
        assert_eq!(mail.displayed_unread(&inbox), 2);
        assert_eq!(mail.displayed_unread(&archive), 1);
    }
}
