use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{AccountMail, AppState, mutate, read, save_cache_for, spawn};
use crate::connectors;
use crate::model::{AccountProvider, MailMessage};
use crate::services::{self, threading::header_ids};

static NEXT_LOOKUP: AtomicU64 = AtomicU64::new(1);
static WORKER: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq)]
pub enum ThreadStatus {
    Loading,
    Loaded { partial: bool },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThreadLookup {
    id: u64,
    account_id: String,
    members: HashSet<String>,
    pub status: ThreadStatus,
}

impl ThreadLookup {
    pub fn applies_to(&self, state: &AppState) -> bool {
        state.selected_account_id == self.account_id
            && state
                .selected_message_id
                .as_ref()
                .is_some_and(|id| self.members.contains(id))
    }
}

pub fn can_load(provider: AccountProvider, message: &MailMessage) -> bool {
    match provider {
        AccountProvider::Microsoft365 | AccountProvider::Gmail => {
            !message.remote_id.is_empty() || !message.conversation_id.is_empty()
        }
        AccountProvider::ImapSmtp => {
            header_ids(message).any(connectors::imap::searchable_message_id)
        }
    }
}

pub fn load(force: bool) {
    let prepared = mutate(|state| {
        if state.offline || !state.thread_open {
            return None;
        }
        let account = state.selected_account()?.clone();
        let anchor = state.selected_message()?.clone();
        if !can_load(account.provider, &anchor) {
            return None;
        }
        if state.thread_lookup.as_ref().is_some_and(|lookup| {
            lookup.applies_to(state) && (!force || lookup.status == ThreadStatus::Loading)
        }) {
            return None;
        }
        let mail = state.selected_mail()?;
        let mut folders = mail.folders.clone();
        if !folders.iter().any(|folder| folder.id == anchor.folder_id) {
            folders.push(crate::model::MailFolder {
                id: anchor.folder_id.clone(),
                ..Default::default()
            });
        }
        let related = state.selected_thread();
        let references = if account.provider == AccountProvider::ImapSmtp {
            let mut seen = HashSet::new();
            std::iter::once(&anchor)
                .chain(related.iter().copied())
                .flat_map(header_ids)
                .filter(|id| connectors::imap::searchable_message_id(id) && seen.insert(*id))
                .map(str::to_string)
                .collect()
        } else {
            Vec::new()
        };
        let id = NEXT_LOOKUP.fetch_add(1, Ordering::Relaxed);
        let members = related.iter().map(|message| message.id.clone()).collect();
        state.thread_lookup = Some(ThreadLookup {
            id,
            account_id: account.id.clone(),
            members,
            status: ThreadStatus::Loading,
        });
        Some((id, account, anchor, folders, references))
    });
    let Some((id, account, anchor, folders, references)) = prepared else {
        return;
    };
    spawn("remote-conversation", move || {
        let _worker = WORKER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active = |state: &AppState| {
            !state.offline
                && state
                    .thread_lookup
                    .as_ref()
                    .is_some_and(|lookup| lookup.id == id)
                && state
                    .settings
                    .accounts
                    .iter()
                    .any(|current| current == &account)
        };
        let canceled = || read(|state| !active(state));
        if canceled() {
            mutate(|state| clear_lookup(state, id));
            return;
        }
        let result =
            connectors::fetch_conversation(&account, &folders, &anchor, &references, canceled);
        let changed = mutate(|state| {
            if !active(state) {
                clear_lookup(state, id);
                return false;
            }
            let Some(mail) = state.mail.get_mut(&account.id) else {
                return false;
            };
            let Some(lookup) = state.thread_lookup.as_mut() else {
                return false;
            };
            match result {
                Ok(result) => {
                    lookup.status = ThreadStatus::Loaded {
                        partial: result.partial,
                    };
                    merge_headers(mail, account.provider, &mut lookup.members, result.messages)
                }
                Err(error) => {
                    lookup.status = ThreadStatus::Failed(error);
                    false
                }
            }
        });
        if changed {
            save_cache_for(&account.id);
        }
    });
}

fn clear_lookup(state: &mut AppState, id: u64) {
    if state
        .thread_lookup
        .as_ref()
        .is_some_and(|lookup| lookup.id == id)
    {
        state.thread_lookup = None;
    }
}

fn merge_headers(
    mail: &mut AccountMail,
    provider: AccountProvider,
    members: &mut HashSet<String>,
    messages: Vec<MailMessage>,
) -> bool {
    let key = |message: &MailMessage| {
        if provider == AccountProvider::Gmail && !message.remote_id.is_empty() {
            message.remote_id.clone()
        } else {
            message.id.clone()
        }
    };
    let mut by_key: HashMap<_, _> = messages
        .into_iter()
        .map(|message| (key(&message), message))
        .collect();
    let mut present = HashSet::new();
    let mut changed = false;
    for existing in &mut mail.messages {
        let id = if provider == AccountProvider::Gmail && !existing.remote_id.is_empty() {
            &existing.remote_id
        } else {
            &existing.id
        };
        if let Some(message) = by_key.get(id) {
            present.insert(id.clone());
            members.insert(existing.id.clone());
            if existing.conversation_id.is_empty() && !message.conversation_id.is_empty() {
                existing
                    .conversation_id
                    .clone_from(&message.conversation_id);
                changed = true;
            }
        }
    }
    for id in present {
        by_key.remove(&id);
    }
    if !by_key.is_empty() {
        for message in by_key.into_values() {
            members.insert(message.id.clone());
            mail.insert_server_header(message);
        }
        services::sort_newest_first(&mut mail.messages);
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FolderRole, MailFolder};
    use crate::services::threading::ThreadIndex;

    #[test]
    fn gmail_thread_merges_labels_without_duplicating_or_overwriting_cached_mail() {
        let cached = MailMessage {
            id: "gmail-Label_7-original".into(),
            remote_id: "original".into(),
            folder_id: "Label_7".into(),
            unread: false,
            ..MailMessage::default()
        };
        let old_from_server = MailMessage {
            id: "gmail-INBOX-original".into(),
            remote_id: "original".into(),
            folder_id: "INBOX".into(),
            conversation_id: "t1".into(),
            unread: true,
            ..MailMessage::default()
        };
        let sent = MailMessage {
            id: "gmail-SENT-reply".into(),
            remote_id: "reply".into(),
            folder_id: "SENT".into(),
            conversation_id: "t1".into(),
            date_epoch: 2,
            ..MailMessage::default()
        };
        let mut mail = AccountMail {
            folders: vec![MailFolder {
                id: "SENT".into(),
                role: FolderRole::Sent,
                total: 3,
                ..MailFolder::default()
            }],
            messages: vec![cached.clone()],
            ..AccountMail::default()
        };
        let mut members = HashSet::new();
        assert!(merge_headers(
            &mut mail,
            AccountProvider::Gmail,
            &mut members,
            vec![old_from_server, sent]
        ));
        assert_eq!(mail.messages.len(), 2);
        assert_eq!(mail.messages[1].id, cached.id);
        assert!(!mail.messages[1].unread);
        assert!(!mail.messages[1].found_by_search);
        assert!(mail.messages[0].found_by_search);
        assert_eq!(mail.folders[0].total, 3);
        assert!(members.contains(&cached.id) && members.contains("gmail-SENT-reply"));
        assert_eq!(ThreadIndex::new(&mail.messages).related(1), [0, 1]);
    }
}
