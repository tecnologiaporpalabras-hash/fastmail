use std::collections::{HashMap, HashSet};

use crate::model::{Draft, DraftOrigin, FolderRole, MailAction, MailMessage};
use crate::services::threading::message_ids;

use super::AppState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessageActivity {
    pub answered: bool,
    pub forwarded: bool,
    pub draft: bool,
    pub has_draft: bool,
}

fn message_key(message: &MailMessage) -> Option<String> {
    if let Some(header_id) = message_ids(&message.message_id).next() {
        Some(format!("message-id:{header_id}"))
    } else {
        (!message.id.is_empty()).then(|| format!("row:{}", message.id))
    }
}

pub fn draft_origin(message: &MailMessage, action: MailAction) -> Option<DraftOrigin> {
    Some(DraftOrigin {
        message_key: message_key(message)?,
        action,
    })
}

/// Los borradores anteriores al registro de acciones todavía pueden enlazar una respuesta.
pub fn linked_draft(draft: &Draft) -> Option<(&str, DraftOrigin)> {
    let account = if draft.source_account_id.is_empty() {
        draft.from_account_id.as_str()
    } else {
        draft.source_account_id.as_str()
    };
    if account.is_empty() || !draft.is_dirty() {
        return None;
    }
    let origin = draft.origin.clone().or_else(|| {
        let id = message_ids(&draft.in_reply_to).next()?;
        Some(DraftOrigin {
            message_key: format!("message-id:{id}"),
            action: MailAction::Reply,
        })
    })?;
    Some((account, origin))
}

/// Padre directo en las cabeceras descargadas de Enviados o Borradores de la cuenta.
pub struct ActivityIndex<'a> {
    roles: HashMap<&'a str, FolderRole>,
    replies: HashSet<&'a str>,
    draft_parents: HashSet<&'a str>,
    /// Conversaciones con un borrador guardado. Graph no rellena `In-Reply-To` en los borradores
    /// hasta enviarlos, asi que en Microsoft el enlace es la conversacion.
    draft_conversations: HashSet<&'a str>,
    local_draft: Option<DraftOrigin>,
    sent_actions: Option<&'a HashMap<String, u8>>,
}

impl<'a> ActivityIndex<'a> {
    pub fn new(state: &'a AppState, account_id: &str) -> Self {
        let mut index = Self {
            roles: HashMap::new(),
            replies: HashSet::new(),
            draft_parents: HashSet::new(),
            draft_conversations: HashSet::new(),
            local_draft: linked_draft(&state.compose.draft)
                .filter(|(source, _)| *source == account_id)
                .map(|(_, origin)| origin),
            sent_actions: state.sent_activity.get(account_id).map(AsRef::as_ref),
        };
        if let Some(mail) = state.mail.get(account_id) {
            index.roles.extend(
                mail.folders
                    .iter()
                    .map(|folder| (folder.id.as_str(), folder.role)),
            );
            for message in &mail.messages {
                let role = index.roles.get(message.folder_id.as_str());
                let is_draft = message.is_draft || role == Some(&FolderRole::Drafts);
                if is_draft && !message.conversation_id.is_empty() {
                    index.draft_conversations.insert(message.conversation_id.as_str());
                }
                if message.in_reply_to.is_empty() {
                    continue;
                }
                if is_draft {
                    index
                        .draft_parents
                        .extend(message_ids(&message.in_reply_to));
                } else if role == Some(&FolderRole::Sent) && !message.auto_submitted {
                    index.replies.extend(message_ids(&message.in_reply_to));
                }
            }
        }
        index
    }

    pub fn for_message(&self, message: &MailMessage) -> MessageActivity {
        let draft = message.is_draft
            || self.roles.get(message.display_folder()) == Some(&FolderRole::Drafts);
        let key = (self.sent_actions.is_some() || self.local_draft.is_some())
            .then(|| message_key(message))
            .flatten();
        let related = message_ids(&message.message_id).next();
        let saved = key
            .as_ref()
            .and_then(|key| self.sent_actions?.get(key))
            .copied()
            .unwrap_or_default();
        MessageActivity {
            answered: message.answered
                || saved & MailAction::Reply.bit() != 0
                || related.is_some_and(|id| self.replies.contains(id)),
            forwarded: message.forwarded || saved & MailAction::Forward.bit() != 0,
            draft,
            has_draft: !draft
                && (self
                    .local_draft
                    .as_ref()
                    .is_some_and(|origin| key.as_ref() == Some(&origin.message_key))
                    || related.is_some_and(|id| self.draft_parents.contains(id))
                    || (!message.conversation_id.is_empty()
                        && self.draft_conversations.contains(message.conversation_id.as_str()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MailFolder;
    use crate::store::AccountMail;
    use std::sync::Arc;

    #[test]
    fn recognizes_both_actions_and_a_draft_only_in_the_original_account() {
        let message = MailMessage {
            message_id: "<same@example.test>".into(),
            ..Default::default()
        };
        let origin = draft_origin(&message, MailAction::Forward).unwrap();
        let mut state = AppState::default();
        state.compose.draft = Draft {
            source_account_id: "source".into(),
            from_account_id: "sender".into(),
            subject: "Fwd: Invoice".into(),
            origin: Some(origin.clone()),
            ..Default::default()
        };
        state.sent_activity.insert(
            "source".into(),
            Arc::new(HashMap::from([(
                origin.message_key,
                MailAction::Reply.bit() | MailAction::Forward.bit(),
            )])),
        );
        let expected = MessageActivity {
            answered: true,
            forwarded: true,
            has_draft: true,
            draft: false,
        };
        assert_eq!(
            ActivityIndex::new(&state, "source").for_message(&message),
            expected
        );
        assert_eq!(
            ActivityIndex::new(&state, "sender").for_message(&message),
            MessageActivity::default()
        );
        state.compose.draft = Draft::default();
        assert!(
            !ActivityIndex::new(&state, "source")
                .for_message(&message)
                .has_draft
        );
    }

    #[test]
    fn cached_sent_and_drafts_match_only_the_direct_parent() {
        let parent = MailMessage {
            message_id: "<parent@example.test>".into(),
            ..Default::default()
        };
        let other = MailMessage {
            message_id: "<older@example.test>".into(),
            ..Default::default()
        };
        let sent = MailMessage {
            folder_id: "sent".into(),
            in_reply_to: parent.message_id.clone(),
            references: other.message_id.clone(),
            ..Default::default()
        };
        let draft = MailMessage {
            folder_id: "drafts".into(),
            ..sent.clone()
        };
        let mut state = AppState::default();
        state.mail.insert(
            "account".into(),
            AccountMail {
                folders: vec![
                    MailFolder {
                        id: "sent".into(),
                        role: FolderRole::Sent,
                        ..Default::default()
                    },
                    MailFolder {
                        id: "drafts".into(),
                        role: FolderRole::Drafts,
                        ..Default::default()
                    },
                ],
                messages: vec![sent, draft.clone()],
                ..Default::default()
            },
        );
        let index = ActivityIndex::new(&state, "account");
        assert!(index.for_message(&parent).answered && index.for_message(&parent).has_draft);
        assert_eq!(index.for_message(&other), MessageActivity::default());
        assert!(index.for_message(&draft).draft);
    }

    #[test]
    fn a_microsoft_draft_without_headers_is_found_by_conversation() {
        let received = MailMessage { id: "in".into(), folder_id: "inbox".into(), conversation_id: "c1".into(), ..Default::default() };
        let unrelated = MailMessage { id: "x".into(), folder_id: "inbox".into(), conversation_id: "c2".into(), ..Default::default() };
        let draft = MailMessage { id: "d".into(), folder_id: "drafts".into(), conversation_id: "c1".into(), is_draft: true, ..Default::default() };
        let mut state = AppState::default();
        state.mail.insert(
            "account".into(),
            AccountMail {
                folders: vec![MailFolder { id: "drafts".into(), role: FolderRole::Drafts, ..Default::default() }],
                messages: vec![received.clone(), unrelated.clone(), draft.clone()],
                ..Default::default()
            },
        );
        let index = ActivityIndex::new(&state, "account");
        assert!(index.for_message(&received).has_draft);
        assert!(!index.for_message(&unrelated).has_draft);
        // El propio borrador lleva su marca de borrador, no la de «tiene borrador».
        let own = index.for_message(&draft);
        assert!(own.draft && !own.has_draft);
    }
}
