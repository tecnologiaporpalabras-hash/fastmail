use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{AppState, Notice, Severity, mutate, read, save_settings_after, smart, spawn};
use crate::intelligence::smart_inbox::{AutoArchive, Preference, PreferenceScope, interest};
use crate::model::{MailAccount, MailMessage, recipient_address};
use crate::{smart_db, storage};
use interest::Interest;

pub type Feedback = Arc<HashMap<String, Interest>>;
pub type Predictions = Arc<HashMap<String, Interest>>;

#[derive(Clone, Debug, PartialEq)]
pub struct ArchivePrompt {
    pub account: MailAccount,
    pub sender: String,
}

impl AppState {
    pub fn manual_interest(
        &self,
        account: &MailAccount,
        message: &MailMessage,
    ) -> Option<Interest> {
        self.smart
            .feedback
            .get(&account.id)?
            .get(&interest::feedback_key(account.provider, message))
            .copied()
    }

    pub fn message_interest(&self, account: &MailAccount, message: &MailMessage) -> Interest {
        let learned = self.learned_interest(account, message);
        self.manual_interest(account, message).unwrap_or_else(|| {
            interest::automatic(self.analysis_for(&account.id, &message.id), learned)
        })
    }

    pub fn learned_interest(
        &self,
        account: &MailAccount,
        message: &MailMessage,
    ) -> Option<Interest> {
        if !super::semantic::enabled_for(&self.settings.smart_inbox, &account.id) {
            return None;
        }
        self.smart
            .predictions
            .get(&account.id)?
            .get(&message.id)
            .copied()
    }
}

pub fn set_default(enabled: bool) {
    if read(|state| state.settings.smart_inbox.start_with_interesting == enabled) {
        return;
    }
    save_settings_after(|state| {
        state.settings.smart_inbox.start_with_interesting = enabled;
        state.smart.view.clear();
    });
}

pub fn mark_message(account: &str, id: &str, value: Option<Interest>) {
    let key = read(|state| {
        let account = state
            .settings
            .accounts
            .iter()
            .find(|item| item.id == account)?;
        let message = state.find_message(&account.id, id)?;
        Some(interest::feedback_key(account.provider, message))
    });
    let Some(key) = key else { return };
    match smart_db::set_interest(account, &key, value).and_then(|_| smart_db::interest(account)) {
        Ok(feedback) => {
            let changed = mutate(|state| apply_feedback(state, account, id, Arc::new(feedback)));
            if changed {
                super::load_selected_body();
            }
            smart::schedule(account);
            if value == Some(Interest::Interesting) {
                spawn("autoarchive-revoke", super::moves::prune_unapproved);
            }
        }
        Err(error) => {
            mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)))
        }
    }
}

fn apply_feedback(state: &mut AppState, account: &str, id: &str, feedback: Feedback) -> bool {
    let interested_view = state.smart_view_active()
        && state
            .settings
            .smart_inbox
            .find(state.current_view_id())
            .is_some_and(|view| view.filter.interest.is_some());
    let position = (interested_view
        && state.selected_account_id == account
        && state.selected_message_id.as_deref() == Some(id))
    .then(|| {
        visible_rows(state)
            .iter()
            .position(|(a, message)| a == account && message == id)
    })
    .flatten();
    state.smart.feedback.insert(account.to_string(), feedback);
    state.smart.predictions.remove(account);
    let Some(position) = position else {
        return false;
    };
    let rows = visible_rows(state);
    if rows
        .iter()
        .any(|(a, message)| a == account && message == id)
    {
        return false;
    }
    if let Some((account, message)) = rows.get(position).or_else(|| rows.last()) {
        state.selected_folder_id = state
            .find_message(account, message)
            .map(|message| message.display_folder().to_string())
            .unwrap_or_default();
        state.selected_account_id = account.clone();
        state.selected_message_id = Some(message.clone());
    } else {
        state.selected_message_id = None;
    }
    true
}

fn visible_rows(state: &AppState) -> Vec<(String, String)> {
    if state.unified_inbox {
        return state
            .unified_page()
            .0
            .into_iter()
            .map(|(account, message)| (account.to_string(), message.id.clone()))
            .collect();
    }
    state
        .current_page()
        .messages
        .into_iter()
        .map(|message| (state.selected_account_id.clone(), message.id))
        .collect()
}

pub(super) fn evaluate(account_id: &str, inbox: &[MailMessage]) -> Result<(), String> {
    const MAX_PER_CLASS: usize = 32;
    const MAX_CANDIDATES: usize = 500;
    let snapshot = read(|state| {
        let account = state
            .settings
            .accounts
            .iter()
            .find(|item| item.id == account_id)?;
        let feedback = state.smart.feedback.get(account_id)?.clone();
        if !super::semantic::enabled_for(&state.settings.smart_inbox, account_id)
            || feedback.len() < 3
        {
            return None;
        }
        let mail = state.mail.get(account_id)?;
        let mut seen = HashSet::new();
        let mut sizes = [0, 0];
        let mut examples = Vec::new();
        for message in &mail.messages {
            let key = interest::feedback_key(account.provider, message);
            let Some(label) = feedback.get(&key).copied() else {
                continue;
            };
            let index = usize::from(label == Interest::Other);
            if sizes[index] == MAX_PER_CLASS || !seen.insert(key) {
                continue;
            }
            examples.push((message.id.clone(), label));
            sizes[index] += 1;
        }
        Some((feedback, examples))
    });
    let Some((feedback, examples)) = snapshot else {
        mutate(|state| {
            state.smart.predictions.remove(account_id);
        });
        return Ok(());
    };
    let candidates = inbox.iter().take(MAX_CANDIDATES);
    let ids = examples
        .iter()
        .map(|(id, _)| id.clone())
        .chain(candidates.clone().map(|message| message.id.clone()))
        .collect::<Vec<_>>();
    let vectors = storage::mail_db::semantic::vectors(account_id, &ids)?;
    let references = examples
        .iter()
        .filter_map(|(id, label)| Some((*label, vectors.get(id)?.as_slice())))
        .collect::<Vec<_>>();
    let predictions = candidates
        .filter_map(|message| {
            let label = interest::suggest(vectors.get(&message.id)?, &references)?;
            Some((message.id.clone(), label))
        })
        .collect();
    mutate(|state| {
        if state
            .smart
            .feedback
            .get(account_id)
            .is_some_and(|latest| Arc::ptr_eq(latest, &feedback))
        {
            state
                .smart
                .predictions
                .insert(account_id.to_string(), Arc::new(predictions));
        }
    });
    Ok(())
}

pub fn request_archive_rule() {
    mutate(|state| {
        let Some(account) = state.selected_account().cloned() else {
            return;
        };
        let Some(message) = state.selected_message() else {
            return;
        };
        let sender = recipient_address(&message.sender).to_lowercase();
        if !sender.contains('@') || sender == account.from_address().to_lowercase() {
            return;
        }
        let domain = sender
            .rsplit_once('@')
            .map(|(_, domain)| domain)
            .unwrap_or_default();
        if state
            .smart
            .preferences
            .iter()
            .any(|pref| pref.vip && pref.applies(&account.id, &sender, domain))
        {
            state.smart.notice = Some(Notice::new(
                Severity::Info,
                "El remitente está protegido como VIP.",
            ));
            return;
        }
        if state.smart.preferences.iter().any(|pref| {
            pref.account_id == account.id
                && pref.value == sender
                && pref
                    .auto_archive
                    .as_ref()
                    .is_some_and(|rule| rule.mailbox == super::moves::mailbox(&account))
        }) {
            state.smart.notice = Some(Notice::new(
                Severity::Info,
                "El autoarchivo ya está activo para este remitente.",
            ));
            return;
        }
        state.smart.archive_prompt = Some(ArchivePrompt { account, sender });
    });
}

pub fn close_archive_rule(confirmed: bool) {
    let prompt = mutate(|state| state.smart.archive_prompt.take());
    let Some(prompt) = prompt.filter(|_| confirmed) else {
        return;
    };
    let identity = super::moves::mailbox(&prompt.account);
    if !read(|state| {
        state.settings.accounts.iter().any(|account| {
            account.id == prompt.account.id && super::moves::mailbox(account) == identity
        })
    }) {
        return;
    }
    let rule = Preference {
        account_id: prompt.account.id,
        scope: PreferenceScope::Sender,
        value: prompt.sender,
        auto_archive: Some(AutoArchive {
            after_epoch: chrono::Utc::now().timestamp(),
            mailbox: identity,
        }),
        ..Default::default()
    };
    match smart_db::upsert_preference(&rule) {
        Ok(()) => smart::reload_preferences(),
        Err(error) => {
            mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)))
        }
    }
}

pub fn disable_archive_rule(id: i64) {
    match smart_db::disable_auto_archive(id) {
        Ok(()) => smart::reload_preferences(),
        Err(error) => {
            mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)))
        }
    }
}

pub(super) fn archive_after(
    state: &AppState,
    account: &MailAccount,
    message: &MailMessage,
) -> Option<i64> {
    let sender = recipient_address(&message.sender).to_lowercase();
    let (_, domain) = sender.rsplit_once('@')?;
    let analysis = state.analysis_for(&account.id, &message.id)?;
    if !state.settings.smart_inbox.enabled
        || state.selected_account_id == account.id
            && state.selected_message_id.as_deref() == Some(&message.id)
        || state.manual_interest(account, message) == Some(Interest::Interesting)
        || interest::protected(analysis)
        || message.date_epoch > chrono::Utc::now().timestamp()
        || state
            .smart
            .preferences
            .iter()
            .any(|pref| pref.vip && pref.applies(&account.id, &sender, domain))
    {
        return None;
    }
    let identity = super::moves::mailbox(account);
    state
        .smart
        .preferences
        .iter()
        .filter(|pref| {
            pref.account_id == account.id
                && pref.scope == PreferenceScope::Sender
                && pref.value == sender
        })
        .filter_map(|pref| pref.auto_archive.as_ref())
        .find(|rule| rule.mailbox == identity && message.date_epoch > rule.after_epoch)
        .map(|rule| rule.after_epoch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::smart_inbox::{Priority, SmartEmailAnalysis};
    use crate::model::{AccountProvider, FolderRole, MailFolder};

    #[test]
    fn marking_an_older_imap_message_advances_to_the_next_visible_row() {
        let account = MailAccount {
            id: "imap".into(),
            provider: AccountProvider::ImapSmtp,
            ..Default::default()
        };
        let mut state = AppState {
            selected_account_id: account.id.clone(),
            selected_folder_id: "INBOX".into(),
            selected_message_id: Some("55".into()),
            visible_count: 70,
            ..Default::default()
        };
        state.settings.accounts.push(account.clone());
        state.smart.view = "interesting".into();
        let messages = (1..=70)
            .map(|id| MailMessage {
                id: id.to_string(),
                folder_id: "INBOX".into(),
                message_id: format!("<imap-{id}@example.test>"),
                date_epoch: 100_000 - (id / 12) * 86_400,
                ..Default::default()
            })
            .collect();
        state.mail.insert(
            account.id.clone(),
            super::super::AccountMail {
                messages,
                folders: vec![MailFolder {
                    id: "INBOX".into(),
                    role: FolderRole::Inbox,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        let message = state.find_message(&account.id, "55").unwrap();
        let key = interest::feedback_key(account.provider, message);
        assert!(apply_feedback(
            &mut state,
            &account.id,
            "55",
            Arc::new(HashMap::from([(key, Interest::Other)]))
        ));
        assert_eq!(state.selected_message_id.as_deref(), Some("56"));
        assert!(
            state
                .current_page()
                .messages
                .iter()
                .all(|message| message.id != "55")
        );
        state.smart.view = "other".into();
        assert_eq!(state.current_page().messages[0].id, "55");
    }

    #[test]
    fn archive_permission_is_scoped_and_respects_user_interest_and_priority() {
        let account = MailAccount {
            id: "a".into(),
            email: "yo@example.test".into(),
            ..Default::default()
        };
        let mut state = AppState::default();
        let date_epoch = chrono::Utc::now().timestamp() - 10;
        let message = MailMessage {
            id: "m".into(),
            sender: "Sport <news@example.test>".into(),
            date_epoch,
            ..Default::default()
        };
        let rule = Preference {
            account_id: account.id.clone(),
            value: "news@example.test".into(),
            auto_archive: Some(AutoArchive {
                after_epoch: date_epoch - 1,
                mailbox: super::super::moves::mailbox(&account),
            }),
            ..Default::default()
        };
        state.smart.preferences = Arc::new(vec![rule]);
        let analysis = SmartEmailAnalysis {
            account_id: account.id.clone(),
            message_id: message.id.clone(),
            ..Default::default()
        };
        state.smart.analyses = Arc::new(HashMap::from([(
            account.id.clone(),
            Arc::new(HashMap::from([(message.id.clone(), analysis.clone())])),
        )]));
        assert_eq!(
            archive_after(&state, &account, &message),
            Some(date_epoch - 1)
        );
        let foreign = MailAccount {
            email: "diferente@example.test".into(),
            ..account.clone()
        };
        assert_eq!(archive_after(&state, &foreign, &message), None);
        let key = interest::feedback_key(account.provider, &message);
        state.smart.feedback.insert(
            account.id.clone(),
            Arc::new(HashMap::from([(key, Interest::Interesting)])),
        );
        assert_eq!(archive_after(&state, &account, &message), None);
        state.smart.feedback.clear();
        let high = SmartEmailAnalysis {
            priority: Priority::High,
            ..analysis
        };
        state.smart.analyses = Arc::new(HashMap::from([(
            account.id.clone(),
            Arc::new(HashMap::from([(message.id.clone(), high)])),
        )]));
        assert_eq!(archive_after(&state, &account, &message), None);
    }
}
