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
        for (account, folders) in targets {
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
                continue;
            }
            let result =
                connectors::search_messages(&account, &folders, &query, SERVER_LIMIT, canceled);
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
        }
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
