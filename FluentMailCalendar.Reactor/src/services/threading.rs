use std::collections::{HashMap, HashSet};

use crate::model::{AccountProvider, MailMessage};

/// Une las referencias de un buzón aunque el primer mensaje del hilo aún no esté descargado.
pub struct ThreadIndex {
    groups: HashMap<usize, Vec<usize>>,
    roots: Vec<usize>,
}

impl ThreadIndex {
    pub fn new(messages: &[MailMessage]) -> Self {
        let mut keys = HashMap::new();
        let mut parents: Vec<usize> = (0..messages.len()).collect();
        for (index, message) in messages.iter().enumerate() {
            if !message.conversation_id.is_empty() {
                join(
                    &mut parents,
                    &mut keys,
                    (true, message.conversation_id.as_str()),
                    index,
                );
            }
            for id in header_ids(message) {
                join(&mut parents, &mut keys, (false, id), index);
            }
        }
        let roots: Vec<_> = (0..messages.len())
            .map(|index| root(&mut parents, index))
            .collect();
        let mut groups = HashMap::<_, Vec<_>>::new();
        for (index, &root) in roots.iter().enumerate() {
            groups.entry(root).or_default().push(index);
        }
        Self { groups, roots }
    }

    pub fn related(&self, index: usize) -> &[usize] {
        self.roots
            .get(index)
            .and_then(|root| self.groups.get(root))
            .map_or(&[], Vec::as_slice)
    }
}

pub fn message_ids(header: &str) -> impl Iterator<Item = &str> {
    header
        .split(|c: char| c.is_ascii_whitespace() || c == '<' || c == '>')
        .filter(|id| {
            id.split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty())
        })
}

pub fn header_ids(message: &MailMessage) -> impl Iterator<Item = &str> {
    [
        &message.message_id,
        &message.in_reply_to,
        &message.references,
    ]
    .into_iter()
    .flat_map(|header| message_ids(header))
}

pub fn unique_messages<'a>(
    selected: &'a MailMessage,
    messages: impl Iterator<Item = &'a MailMessage>,
    provider: Option<AccountProvider>,
) -> Vec<&'a MailMessage> {
    let mut messages: Vec<_> = messages.collect();
    // Conserva la fila abierta y prefiere las cabeceras de una página a las de búsquedas.
    messages.sort_by_key(|message| (message.id != selected.id, message.found_by_search));
    let mut remote = HashSet::new();
    let mut headers = HashSet::new();
    messages.retain(|message| {
        if provider == Some(AccountProvider::Gmail)
            && !message.remote_id.is_empty()
            && !remote.insert(message.remote_id.as_str())
        {
            return false;
        }
        message_ids(&message.message_id)
            .next()
            .is_none_or(|id| headers.insert(id))
    });
    messages.sort_by_key(|message| (message.date_epoch, message.id.as_str()));
    messages
}

fn join<'a>(
    parents: &mut [usize],
    keys: &mut HashMap<(bool, &'a str), usize>,
    key: (bool, &'a str),
    index: usize,
) {
    if let Some(first) = keys.insert(key, index) {
        let target = root(parents, first);
        let source = root(parents, index);
        parents[source] = target;
    }
}

fn root(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_references_and_provider_threads_without_using_subject() {
        let messages = [
            MailMessage {
                message_id: "<a@x>".into(),
                references: "<not-loaded@x>".into(),
                ..Default::default()
            },
            MailMessage {
                in_reply_to: "<a@x>".into(),
                conversation_id: "c".into(),
                ..Default::default()
            },
            MailMessage {
                conversation_id: "c".into(),
                ..Default::default()
            },
            MailMessage {
                references: "<not-loaded@x>".into(),
                ..Default::default()
            },
            MailMessage::default(),
        ];
        let index = ThreadIndex::new(&messages);
        assert_eq!(index.related(0), [0, 1, 2, 3]);
        assert_eq!(index.related(4), [4]);
    }
}
