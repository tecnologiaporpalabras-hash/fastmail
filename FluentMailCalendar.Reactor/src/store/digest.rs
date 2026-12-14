use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::intelligence::smart_inbox::ConversationStatus;
use crate::intelligence::{DigestSource, LocalMode, Task, route};
use crate::model::{AppPage, FolderRole, MailMessage};
use crate::services;

use super::{AppState, mutate, read, save_settings_after, spawn};

const REFRESH_AFTER: Duration = Duration::from_secs(30 * 60);
const SHOW_PER_GROUP: usize = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DigestState {
    pub updated: Option<i64>,
    pub running: bool,
    pub generated: HashMap<String, Result<GeneratedDigest, String>>,
    pub expanded_accounts: HashSet<String>,
    last_start: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedDigest {
    pub text: String,
    pub source: String,
}

pub struct AccountDigest<'a> {
    pub unread: usize,
    pub recent: usize,
    pub replies: usize,
    pub review: usize,
    pub items: Vec<(&'static str, &'a MailMessage)>,
}

pub fn account_digest<'a>(state: &'a AppState, account: &str, now: i64) -> AccountDigest<'a> {
    let mut digest = AccountDigest {
        unread: 0,
        recent: 0,
        replies: 0,
        review: 0,
        items: Vec::new(),
    };
    let Some(mail) = state.mail.get(account) else {
        return digest;
    };
    let Some(inbox) = services::folder_with_role(&mail.folders, FolderRole::Inbox) else {
        return digest;
    };
    let mut reply_items = Vec::new();
    let mut review_items = Vec::new();
    let mut recent_items = Vec::new();
    for message in mail
        .messages
        .iter()
        .filter(|message| message.display_folder() == inbox.id)
    {
        digest.unread += usize::from(message.unread);
        let recent = message.date_epoch > 0 && (now - 86_400..=now).contains(&message.date_epoch);
        digest.recent += usize::from(recent);
        if recent && recent_items.len() < SHOW_PER_GROUP * 3 {
            recent_items.push(("Últimas 24 h", message));
        }
        match state
            .analysis_for(account, &message.id)
            .map(|analysis| analysis.status)
        {
            Some(ConversationStatus::RequiresReply) => {
                digest.replies += 1;
                if reply_items.len() < SHOW_PER_GROUP {
                    reply_items.push(("Por responder", message));
                }
            }
            Some(
                status @ (ConversationStatus::PendingReview | ConversationStatus::RequiresAction),
            ) => {
                digest.review += 1;
                if review_items.len() < SHOW_PER_GROUP {
                    review_items.push((status.label(), message));
                }
            }
            _ => {}
        }
    }
    digest.items.extend(reply_items);
    digest.items.extend(review_items);
    let highlighted: HashSet<_> = digest
        .items
        .iter()
        .map(|(_, message)| message.id.as_str())
        .collect();
    digest.items.extend(
        recent_items
            .into_iter()
            .filter(|(_, message)| !highlighted.contains(message.id.as_str()))
            .take(SHOW_PER_GROUP),
    );
    digest
}

fn available(state: &AppState) -> bool {
    state.page == AppPage::Mail
        && state.selected_message().is_none()
        && state.external_mail.is_none()
        && !state.compose.open
        && state.checked_message_ids.is_empty()
}

pub(super) fn start() {
    refresh_if_due();
    spawn("inbox-digest-clock", || {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            refresh_if_due();
        }
    });
}

pub fn set_source(index: i32) {
    let Some(source) = usize::try_from(index)
        .ok()
        .and_then(|index| DigestSource::ALL.get(index))
        .copied()
    else {
        return;
    };
    if read(|state| state.settings.ai.digest_source == source) {
        return;
    }
    save_settings_after(|state| {
        state.settings.ai.digest_source = source;
        state.digest.generated.clear();
        state.digest.last_start = None;
    });
    refresh(true);
}

pub fn refresh_now() {
    refresh(true);
}

pub fn toggle_account_messages(account: &str) {
    mutate(|state| {
        if !state.digest.expanded_accounts.remove(account) {
            state.digest.expanded_accounts.insert(account.to_string());
        }
    });
}

pub(super) fn refresh_if_due() {
    refresh(false);
}

fn due(state: &AppState, force: bool, now: Instant) -> bool {
    available(state)
        && !state.digest.running
        && !state.settings.accounts.is_empty()
        && (force
            || state
                .digest
                .last_start
                .is_none_or(|last| now.duration_since(last) >= REFRESH_AFTER))
}

fn refresh(force: bool) {
    let prepared = mutate(|state| {
        let now = Instant::now();
        if !due(state, force, now) {
            return None;
        }
        let source = state.settings.ai.digest_source;
        let generative = source != DigestSource::SmartInbox && state.settings.ai.enabled;
        if generative && state.ai.request_running {
            return None;
        }
        state.digest.last_start = Some(now);
        state.digest.updated = Some(chrono::Utc::now().timestamp());
        if !generative {
            state.digest.generated.clear();
            return None;
        }
        let epoch = chrono::Utc::now().timestamp();
        if !state
            .settings
            .accounts
            .iter()
            .any(|account| !account_digest(state, &account.id, epoch).items.is_empty())
        {
            state.digest.last_start = None;
            return None;
        }
        state.digest.running = true;
        state.ai.request_running = true;
        Some(state.settings.ai.clone())
    });
    let Some(settings) = prepared else { return };
    spawn("inbox-digest", move || {
        let accounts = read(|state| {
            state
                .settings
                .accounts
                .iter()
                .map(|account| account.id.clone())
                .collect::<Vec<_>>()
        });
        for account in accounts {
            let items = read(|state| {
                if !available(state) || state.settings.ai != settings {
                    return None;
                }
                let digest = account_digest(state, &account, chrono::Utc::now().timestamp());
                let mut seen = HashSet::new();
                Some(
                    digest
                        .items
                        .into_iter()
                        .filter(|(_, message)| seen.insert(message.id.as_str()))
                        .map(|(label, message)| {
                            (
                                label.to_string(),
                                services::one_line(&message.subject, 140),
                                services::one_line(&message.preview, 260),
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            });
            let Some(items) = items else { break };
            if items.is_empty() {
                mutate(|state| {
                    state.digest.generated.remove(&account);
                });
                continue;
            }
            let force_local = settings.digest_source == DigestSource::LocalModel;
            let mut routing = settings.clone();
            if force_local {
                routing.local_mode = LocalMode::Always;
            }
            let model = route(&routing, Task::Insight, &account);
            let result = super::ai::summarize_inbox(&account, &settings, &items).map(|text| {
                GeneratedDigest {
                    text,
                    source: if model.local {
                        "Modelo local"
                    } else {
                        model.provider.label()
                    }
                    .into(),
                }
            });
            mutate(|state| {
                if state.settings.ai == settings {
                    state.digest.generated.insert(account, result);
                }
            });
        }
        mutate(|state| {
            state.digest.running = false;
            state.ai.request_running = false;
            if state.settings.ai != settings {
                state.digest.last_start = None;
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::smart_inbox::SmartEmailAnalysis;
    use crate::model::{MailAccount, MailFolder};
    use std::sync::Arc;

    #[test]
    fn refresh_waits_thirty_minutes_and_respects_the_mail_selection() {
        let mut state = AppState {
            page: AppPage::Mail,
            ..Default::default()
        };
        state.settings.accounts.push(MailAccount {
            id: "imap".into(),
            ..Default::default()
        });
        let start = Instant::now();
        assert!(due(&state, false, start));
        state.digest.last_start = Some(start);
        assert!(!due(&state, false, start + Duration::from_secs(1799)));
        assert!(due(&state, false, start + REFRESH_AFTER));
        state.checked_message_ids.push("1".into());
        assert!(!due(&state, true, start + REFRESH_AFTER));
    }

    #[test]
    fn counts_are_scoped_to_the_inbox_and_account() {
        let inbox = MailFolder {
            id: "in".into(),
            role: FolderRole::Inbox,
            ..Default::default()
        };
        let message = MailMessage {
            id: "m".into(),
            folder_id: "in".into(),
            date_epoch: 100_000,
            unread: true,
            ..Default::default()
        };
        let mut state = AppState::default();
        state.mail.insert(
            "a".into(),
            super::super::AccountMail {
                folders: vec![inbox],
                messages: vec![
                    message.clone(),
                    MailMessage {
                        id: "archive".into(),
                        folder_id: "archive".into(),
                        ..message
                    },
                ],
                ..Default::default()
            },
        );
        Arc::make_mut(&mut state.smart.analyses).insert(
            "a".into(),
            Arc::new(HashMap::from([(
                "m".into(),
                SmartEmailAnalysis {
                    status: ConversationStatus::PendingReview,
                    ..Default::default()
                },
            )])),
        );
        let first = account_digest(&state, "a", 100_001);
        assert_eq!(
            (first.recent, first.unread, first.review, first.items.len()),
            (1, 1, 1, 1)
        );
        let other = account_digest(&state, "b", 100_001);
        assert_eq!((other.recent, other.unread, other.items.len()), (0, 0, 0));
    }
}
