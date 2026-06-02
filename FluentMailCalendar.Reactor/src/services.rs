use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::model::{
    MailAccount, MailFolder, MailMessage, MailPageSnapshot, StartupMetrics, SyncStatus, UiState,
};
use crate::sample_data;

pub fn message_collection_key(messages: &[MailMessage]) -> (usize, String, String) {
    (
        messages.len(),
        messages
            .first()
            .map(|message| message.id.clone())
            .unwrap_or_default(),
        messages
            .last()
            .map(|message| message.id.clone())
            .unwrap_or_default(),
    )
}

pub fn folders_for_messages(messages: &[MailMessage]) -> Vec<MailFolder> {
    let folder_names = [
        "Bandeja de entrada",
        "Favoritos",
        "Enviados",
        "Borradores",
        "Archivo",
    ];
    let mut unread_counts = [0_u32; 5];

    for message in messages.iter().filter(|message| message.unread) {
        if let Some(index) = folder_names
            .iter()
            .position(|folder_name| *folder_name == message.folder)
        {
            unread_counts[index] += 1;
        }
    }

    folder_names
        .iter()
        .enumerate()
        .map(|(index, name)| MailFolder {
            name: (*name).to_string(),
            unread: unread_counts[index],
        })
        .collect()
}

pub fn page_from_messages(
    source: &[MailMessage],
    folder: &str,
    query: &str,
    visible_count: usize,
    selected_index: i32,
) -> MailPageSnapshot {
    let start = Instant::now();
    let query_normalized = query.trim().to_lowercase();
    let state = mail_ui_state(&query_normalized);

    let matches_query = |message: &MailMessage| {
        // Cachés antiguas tienen folder == "" → se tratan como Bandeja de entrada
        let effective_folder = if message.folder.is_empty() {
            "Bandeja de entrada"
        } else {
            message.folder.as_str()
        };
        effective_folder == folder
            && (query_normalized.is_empty()
                || message.subject.to_lowercase().contains(&query_normalized)
                || message.sender.to_lowercase().contains(&query_normalized)
                || message.search_index.contains(&query_normalized))
    };

    let mut total_matches = 0;
    let mut messages = Vec::with_capacity(visible_count.min(source.len()));
    for message in source.iter().filter(|message| matches_query(message)) {
        total_matches += 1;
        if messages.len() < visible_count {
            messages.push(message.clone());
        }
    }

    let selected_message = messages
        .get(selected_index.max(0) as usize)
        .or_else(|| messages.first())
        .cloned();

    MailPageSnapshot {
        visible_count: messages.len(),
        has_more: visible_count < total_matches,
        selected_message,
        total_matches,
        messages,
        state: if total_matches == 0
            && !matches!(state, UiState::Loading | UiState::Error | UiState::Offline)
        {
            UiState::Empty
        } else {
            state
        },
        query_elapsed_micros: start.elapsed().as_micros(),
    }
}

// Returns (display_label, iso_date_key) for each day of the current Mon–Sun week.
// iso_date_key format: "YYYY-MM-DD", used to match Graph event start times.
pub fn current_week() -> [(String, String); 7] {
    let monday = current_week_monday_days();
    let abbr = ["Lun", "Mar", "Mié", "Jue", "Vie", "Sáb", "Dom"];
    std::array::from_fn(|i| {
        let (y, m, d) = epoch_days_to_ymd((monday + i as i64).max(0) as u64);
        let label = format!("{} {}/{}", abbr[i], d, m);
        let key = format!("{y:04}-{m:02}-{d:02}");
        (label, key)
    })
}

fn current_week_monday_days() -> i64 {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86400) as i64)
        .unwrap_or(0);
    // Jan 1 1970 was a Thursday; +3 shifts so Monday=0 in the remainder
    let dow = (days + 3).rem_euclid(7);
    days - dow
}

// Converts days since Unix epoch to (year, month, day) in the Gregorian calendar.
fn epoch_days_to_ymd(days: u64) -> (u32, u32, u32) {
    let jd = days + 2440588;
    let l = jd + 68569;
    let n = 4 * l / 146097;
    let l = l - (146097 * n + 3) / 4;
    let i = 4000 * (l + 1) / 1461001;
    let l = l - 1461 * i / 4 + 31;
    let j = 80 * l / 2447;
    let day = l - 2447 * j / 80;
    let l = j / 11;
    let month = j + 2 - 12 * l;
    let year = 100 * (n - 49) + i + l;
    (year as u32, month as u32, day as u32)
}

#[derive(Clone)]
pub struct LocalSyncStatusService;

impl LocalSyncStatusService {
    pub fn status() -> SyncStatus {
        SyncStatus {
            provider: "Sincronizacion local".to_string(),
            last_sync: "Pendiente de sincronizacion real".to_string(),
            pending_changes: 0,
            is_online: true,
            delta_token_hint: "sin-delta-guardado".to_string(),
        }
    }
}

pub fn startup_metrics(elapsed_ms: u128, cached_messages: usize) -> StartupMetrics {
    StartupMetrics {
        elapsed_ms,
        cached_messages,
        page_size: sample_data::PAGE_SIZE,
    }
}

pub fn upsert_mail_account(
    mut accounts: Vec<MailAccount>,
    account: MailAccount,
) -> Vec<MailAccount> {
    if let Some(existing_index) = accounts.iter().position(|item| item.id == account.id) {
        accounts[existing_index] = account;
    } else {
        accounts.push(account);
    }

    accounts
}

pub fn remove_mail_account(accounts: &[MailAccount], account_id: &str) -> Vec<MailAccount> {
    accounts
        .iter()
        .filter(|account| account.id != account_id)
        .cloned()
        .collect()
}

fn mail_ui_state(_query: &str) -> UiState {
    UiState::Loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AccountProvider;

    fn account(id: &str, email: &str, provider: AccountProvider) -> MailAccount {
        MailAccount {
            id: id.to_string(),
            email: email.to_string(),
            provider,
            ..MailAccount::default()
        }
    }

    fn message(id: &str, folder: &str, unread: bool, search_index: &str) -> MailMessage {
        MailMessage {
            id: id.to_string(),
            sender: String::new(),
            subject: String::new(),
            preview: String::new(),
            date: String::new(),
            folder: folder.to_string(),
            unread,
            has_attachments: false,
            category: String::new(),
            search_index: search_index.to_string(),
        }
    }

    #[test]
    fn upsert_mail_account_adds_a_new_account() {
        let accounts = vec![account("one", "one@example.com", AccountProvider::ImapSmtp)];
        let updated = upsert_mail_account(
            accounts,
            account("two", "two@example.com", AccountProvider::Microsoft365),
        );

        assert_eq!(updated.len(), 2);
        assert_eq!(updated[1].id, "two");
        assert!(matches!(updated[1].provider, AccountProvider::Microsoft365));
    }

    #[test]
    fn upsert_mail_account_replaces_without_mixing_provider_fields() {
        let accounts = vec![account("one", "old@example.com", AccountProvider::ImapSmtp)];
        let updated = upsert_mail_account(
            accounts,
            account("one", "new@example.com", AccountProvider::Microsoft365),
        );

        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].email, "new@example.com");
        assert!(matches!(updated[0].provider, AccountProvider::Microsoft365));
    }

    #[test]
    fn remove_mail_account_only_removes_the_selected_identity() {
        let accounts = vec![
            account("one", "one@example.com", AccountProvider::ImapSmtp),
            account("two", "two@example.com", AccountProvider::Microsoft365),
        ];
        let updated = remove_mail_account(&accounts, "one");

        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].id, "two");
    }

    #[test]
    fn page_from_messages_counts_all_matches_but_clones_only_visible_page() {
        let messages = vec![
            message("1", "Bandeja de entrada", true, "alpha"),
            message("2", "Bandeja de entrada", true, "alpha beta"),
            message("3", "Bandeja de entrada", false, "alpha gamma"),
            message("4", "Archivo", false, "alpha"),
        ];
        let page = page_from_messages(&messages, "Bandeja de entrada", "alpha", 2, 1);

        assert_eq!(page.total_matches, 3);
        assert_eq!(page.visible_count, 2);
        assert!(page.has_more);
        assert_eq!(
            page.selected_message.as_ref().map(|item| item.id.as_str()),
            Some("2")
        );
    }

    #[test]
    fn folders_for_messages_counts_unread_in_one_pass() {
        let messages = vec![
            message("1", "Bandeja de entrada", true, ""),
            message("2", "Bandeja de entrada", false, ""),
            message("3", "Archivo", true, ""),
        ];
        let folders = folders_for_messages(&messages);

        assert_eq!(folders[0].unread, 1);
        assert_eq!(folders[4].unread, 1);
    }
}
