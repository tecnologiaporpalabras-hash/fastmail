use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use super::{SearchTab, mutate, read, spawn};
use crate::connectors;
use crate::services::mail_search::MailSearch;
use crate::storage::mail_db::{self, SearchHit};

static SEARCH: OnceLock<mpsc::Sender<String>> = OnceLock::new();
const LIMIT: u32 = 150;
pub const SERVER_LIMIT: usize = 25;
static NEXT_SERVER_SEARCH: AtomicU64 = AtomicU64::new(1);
static SERVER_WORKER: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedSearch {
    pub query: String,
    pub result: Result<Arc<Vec<SearchHit>>, String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerSearch {
    pub id: u64,
    pub query: String,
    pub files_only: bool,
    pub pending: bool,
    pub hits: Arc<Vec<SearchHit>>,
    pub errors: Vec<String>,
    pub has_more: bool,
    /// Cuentas que aun no han contestado.
    pub waiting: Vec<String>,
}

pub fn start_server_search() {
    let prepared = mutate(|state| {
        let files_only = state.search_tab == SearchTab::Files;
        if state.offline || state.query.trim().is_empty() || state.search_tab == SearchTab::Contacts
        {
            return None;
        }
        if state.server_search.as_ref().is_some_and(|search| {
            search.pending && search.query == state.query && search.files_only == files_only
        }) {
            return None;
        }
        let mut search = ServerSearch {
            id: NEXT_SERVER_SEARCH.fetch_add(1, Ordering::Relaxed),
            query: state.query.clone(),
            files_only,
            ..ServerSearch::default()
        };
        let query = match MailSearch::remote(&search.query, files_only) {
            Ok(query) => query,
            Err(error) => {
                search.errors.push(error);
                state.server_search = Some(search);
                return None;
            }
        };
        let targets: Vec<_> = state
            .settings
            .accounts
            .iter()
            .filter(|account| query.matches_account(account))
            .map(|account| {
                let folders = state
                    .mail
                    .get(&account.id)
                    .map(|mail| mail.folders.clone())
                    .unwrap_or_default();
                (account.clone(), folders)
            })
            .collect();
        if targets.is_empty() {
            search
                .errors
                .push("Ninguna de tus cuentas coincide con esta búsqueda.".into());
            state.server_search = Some(search);
            return None;
        }
        let id = search.id;
        search.pending = true;
        search.waiting = targets.iter().map(|(account, _)| account.label()).collect();
        state.server_search = Some(search);
        Some((id, query, targets))
    });
    let Some((id, query, targets)) = prepared else {
        return;
    };
    spawn("remote-search", move || {
        let _worker = SERVER_WORKER
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Cada cuenta en su hilo: el total tarda lo que la cuenta mas lenta, no la suma de todas.
        std::thread::scope(|scope| for (account, folders) in targets {
            let query = &query;
            scope.spawn(move || {
            let canceled = || {
                read(|state| {
                    state.offline
                        || state
                            .server_search
                            .as_ref()
                            .is_none_or(|search| search.id != id)
                })
            };
            if canceled() {
                return;
            }
            if !read(|state| {
                state
                    .settings
                    .accounts
                    .iter()
                    .any(|current| current == &account)
            }) {
                return;
            }
            let result =
                connectors::search_messages(&account, &folders, query, SERVER_LIMIT, canceled);
            mutate(|state| {
                if state.offline
                    || !state
                        .settings
                        .accounts
                        .iter()
                        .any(|current| current == &account)
                {
                    return;
                }
                let Some(search) = state
                    .server_search
                    .as_mut()
                    .filter(|search| search.id == id)
                else {
                    return;
                };
                search.waiting.retain(|label| *label != account.label());
                match result {
                    Ok(page) => {
                        let hits = Arc::make_mut(&mut search.hits);
                        hits.extend(page.messages.into_iter().map(|message| SearchHit {
                            account_id: account.id.clone(),
                            has_files: message.has_attachments,
                            message,
                        }));
                        hits.sort_by(|left, right| {
                            right
                                .message
                                .date_epoch
                                .cmp(&left.message.date_epoch)
                                .then_with(|| left.account_id.cmp(&right.account_id))
                                .then_with(|| left.message.id.cmp(&right.message.id))
                        });
                        hits.dedup_by(|left, right| {
                            left.account_id == right.account_id
                                && left.message.id == right.message.id
                        });
                        search.has_more |= page.has_more;
                        if page.skipped_folders != 0 {
                            search.errors.push(format!(
                                "{} · {} carpeta(s) no respondieron a la búsqueda.",
                                account.label(),
                                page.skipped_folders
                            ));
                        }
                    }
                    Err(error) => search.errors.push(format!("{} · {error}", account.label())),
                }
            });
            });
        });
        mutate(|state| {
            if let Some(search) = state
                .server_search
                .as_mut()
                .filter(|search| search.id == id)
            {
                search.pending = false;
            }
        });
    });
}

/// Lo que ve la lista tras pulsar Intro: lo encontrado en el correo descargado (todas las carpetas
/// y cuentas) y lo que devolvio el servidor, sin repetir y del mas nuevo al mas viejo. Si un correo
/// ya esta en memoria se usa esa copia, que lleva al dia leido, marcado y carpeta.
pub fn everywhere_results(state: &super::AppState) -> Vec<(&str, &crate::model::MailMessage)> {
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    let indexed = state
        .indexed_search
        .as_ref()
        .filter(|search| search.query == state.query)
        .and_then(|search| search.result.as_ref().ok())
        .map(|hits| hits.iter())
        .into_iter()
        .flatten();
    let remote = state
        .server_search
        .as_ref()
        .filter(|search| search.query == state.query && !search.files_only)
        .map(|search| search.hits.iter())
        .into_iter()
        .flatten();
    for hit in indexed.chain(remote) {
        let Some(account) = state
            .settings
            .accounts
            .iter()
            .find(|account| account.id == hit.account_id)
        else {
            continue;
        };
        let message = state
            .find_message(&account.id, &hit.message.id)
            .unwrap_or(&hit.message);
        // Gmail da a un mismo correo un id por etiqueta: se reconoce por el id del servidor.
        let identity = if !message.remote_id.is_empty() {
            message.remote_id.as_str()
        } else {
            message.id.as_str()
        };
        if seen.insert((account.id.as_str(), identity)) {
            rows.push((account.id.as_str(), message));
        }
    }
    rows.sort_by(|left, right| right.1.date_epoch.cmp(&left.1.date_epoch));
    rows
}

/// Estado de la busqueda en los servidores, para la cabecera de los resultados.
pub fn server_status(state: &super::AppState) -> Option<String> {
    if state.offline {
        return Some("Sin conexión: solo se muestra el correo descargado.".into());
    }
    let search = state
        .server_search
        .as_ref()
        .filter(|search| search.query == state.query)?;
    if search.pending {
        return Some(if search.waiting.is_empty() {
            "Buscando también en el servidor…".into()
        } else {
            format!("Buscando también en el servidor: {}…", search.waiting.join(", "))
        });
    }
    let mut parts = search.errors.clone();
    if search.has_more {
        parts.push(
            "Hay más resultados en el servidor: acota con más palabras, de:, cuenta: o desde:."
                .into(),
        );
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Al abrir un resultado que no estaba en memoria (de otra carpeta o solo en el servidor), se trae
/// para poder leerlo; si viene del servidor se guarda tambien en la cache.
pub fn bring_result(account_id: &str, message_id: &str) {
    let from_server = mutate(|state| {
        if !state.search_everywhere || state.find_message(account_id, message_id).is_some() {
            return None;
        }
        let indexed = state
            .indexed_search
            .as_ref()
            .and_then(|search| search.result.as_ref().ok())
            .and_then(|hits| {
                hits.iter()
                    .find(|hit| hit.account_id == account_id && hit.message.id == message_id)
            })
            .map(|hit| (hit.message.clone(), false));
        let found = indexed.or_else(|| {
            state
                .server_search
                .as_ref()
                .and_then(|search| {
                    search
                        .hits
                        .iter()
                        .find(|hit| hit.account_id == account_id && hit.message.id == message_id)
                })
                .map(|hit| (hit.message.clone(), true))
        });
        let (message, server) = found?;
        super::remember_server_message(state, account_id, message);
        Some(server && !state.offline)
    });
    if from_server == Some(true) {
        let account_id = account_id.to_string();
        spawn("cache-search-message", move || {
            super::save_cache_for(&account_id)
        });
    }
}
pub fn schedule(query: String) {
    if query.trim().is_empty() {
        return;
    }
    let sender = SEARCH.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<String>();
        spawn("mail-search", move || {
            while let Ok(mut query) = receiver.recv() {
                while let Ok(next) = receiver.recv_timeout(Duration::from_millis(100)) {
                    query = next;
                }
                if read(|state| state.query != query) {
                    continue;
                }
                let result = run(&query).map(Arc::new);
                mutate(|state| {
                    if state.query == query {
                        state.indexed_search = Some(IndexedSearch { query, result });
                    }
                });
            }
        });
        sender
    });
    let _ = sender.send(query);
}

fn run(raw: &str) -> Result<Vec<SearchHit>, String> {
    let query = MailSearch::parse(raw)?;
    let accounts = read(|state| {
        state
            .settings
            .accounts
            .iter()
            .filter(|account| query.matches_account(account))
            .map(|account| account.id.clone())
            .collect::<Vec<_>>()
    });
    mail_db::search(&query, &accounts, LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MailAccount, MailMessage};
    use crate::store::{AccountMail, AppState};

    fn message(id: &str, date: i64, unread: bool) -> MailMessage {
        MailMessage {
            id: id.into(),
            folder_id: "inbox".into(),
            date_epoch: date,
            unread,
            ..MailMessage::default()
        }
    }

    fn hit(account: &str, message: MailMessage) -> SearchHit {
        SearchHit {
            account_id: account.into(),
            message,
            has_files: false,
        }
    }

    #[test]
    fn results_from_everywhere_join_index_and_server_without_repeats() {
        let mut state = AppState {
            query: "factura".into(),
            search_everywhere: true,
            ..AppState::default()
        };
        state.settings.accounts = vec![
            MailAccount {
                id: "a".into(),
                ..MailAccount::default()
            },
            MailAccount {
                id: "b".into(),
                ..MailAccount::default()
            },
        ];
        // En memoria ya se leyo: manda esa copia y no la del indice.
        state.mail.insert(
            "a".into(),
            AccountMail {
                messages: vec![message("1", 100, false)],
                ..AccountMail::default()
            },
        );
        state.indexed_search = Some(IndexedSearch {
            query: "factura".into(),
            result: Ok(Arc::new(vec![
                hit("a", message("1", 100, true)),
                hit("b", message("2", 300, true)),
            ])),
        });
        state.server_search = Some(ServerSearch {
            query: "factura".into(),
            hits: Arc::new(vec![
                hit("a", message("1", 100, true)),
                hit("a", message("3", 200, true)),
                hit("x", message("4", 400, true)),
            ]),
            ..ServerSearch::default()
        });
        let rows: Vec<_> = everywhere_results(&state)
            .into_iter()
            .map(|(account, message)| (account, message.id.as_str(), message.unread))
            .collect();
        // Sin repetir el 1, sin la cuenta que ya no existe y del mas nuevo al mas viejo.
        assert_eq!(
            rows,
            vec![("b", "2", true), ("a", "3", true), ("a", "1", false)]
        );

        // Una busqueda vieja no se mezcla con la nueva.
        state.query = "otra".into();
        assert!(everywhere_results(&state).is_empty());
    }
}
