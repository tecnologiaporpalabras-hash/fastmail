use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::intelligence::smart_inbox::ConversationStatus;
use crate::intelligence::{DigestSource, LocalMode, Task, route};
use crate::model::{AppPage, DigestMarks, FolderRole, MailMessage};
use crate::services;

use super::{AppState, mutate, read, save_settings_after, spawn};

const REFRESH_AFTER: Duration = Duration::from_secs(30 * 60);
const SHOW_PER_GROUP: usize = 3;
/// Filas de la lista de un contador antes de «Ver más».
pub const LIST_PAGE: usize = 20;

/// Los cuatro contadores de cada cuenta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Recent,
    Unread,
    Replies,
    Review,
}

impl Metric {
    pub const ALL: [Self; 4] = [Self::Recent, Self::Unread, Self::Replies, Self::Review];

    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "Últimas 24 h",
            Self::Unread => "Sin leer",
            Self::Replies => "Por responder",
            Self::Review => "Por revisar",
        }
    }

    fn marked_until(self, marks: &mut DigestMarks) -> Option<&mut i64> {
        match self {
            Self::Recent => Some(&mut marks.recent_until),
            Self::Unread => None,
            Self::Replies => Some(&mut marks.replies_until),
            Self::Review => Some(&mut marks.review_until),
        }
    }
}

/// Lo que se va a vaciar: un contador de una cuenta o, con `None`, todos los de todas.
pub type ClearScope = Option<(String, Metric)>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DigestState {
    /// Cuenta y contador cuya lista se esta viendo, y cuantas filas.
    pub open: Option<(String, Metric)>,
    pub shown: usize,
    /// Vaciado que marca correos como leidos: espera el si.
    pub confirm: Option<ClearScope>,
    /// Lo que habia antes del ultimo vaciado.
    pub undo: Option<std::collections::BTreeMap<String, DigestMarks>>,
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

impl AccountDigest<'_> {
    pub fn count(&self, metric: Metric) -> usize {
        match metric {
            Metric::Recent => self.recent,
            Metric::Unread => self.unread,
            Metric::Replies => self.replies,
            Metric::Review => self.review,
        }
    }
}

/// Si un correo de la bandeja cuenta en ese contador.
fn counts(
    metric: Metric,
    message: &MailMessage,
    status: Option<ConversationStatus>,
    marks: Option<&DigestMarks>,
    now: i64,
) -> bool {
    if metric == Metric::Unread {
        return message.unread;
    }
    let (until, done) = marks.map_or((0, false), |marks| {
        let until = match metric {
            Metric::Recent => marks.recent_until,
            Metric::Replies => marks.replies_until,
            _ => marks.review_until,
        };
        (until, marks.done.contains(&message.id))
    });
    if done || (until > 0 && message.date_epoch <= until) {
        return false;
    }
    match metric {
        Metric::Recent => message.date_epoch > 0 && (now - 86_400..=now).contains(&message.date_epoch),
        Metric::Replies => status == Some(ConversationStatus::RequiresReply) && !message.answered,
        // Abrirlo ya es revisarlo: si no, el contador solo puede crecer.
        _ => message.unread && matches!(status, Some(ConversationStatus::PendingReview | ConversationStatus::RequiresAction)),
    }
}

/// Los correos que hay detras de un contador, del mas reciente al mas antiguo.
pub fn metric_messages<'a>(state: &'a AppState, account: &str, metric: Metric, now: i64) -> Vec<&'a MailMessage> {
    let marks = state.settings.digest.get(account);
    inbox_messages(state, account)
        .filter(|message| counts(metric, message, state.analysis_for(account, &message.id).map(|item| item.status), marks, now))
        .collect()
}

pub(super) fn inbox_messages<'a>(state: &'a AppState, account: &str) -> impl Iterator<Item = &'a MailMessage> {
    state
        .mail
        .get(account)
        .and_then(|mail| Some((mail, services::folder_with_role(&mail.folders, FolderRole::Inbox)?)))
        .into_iter()
        .flat_map(|(mail, inbox)| mail.messages.iter().filter(|message| message.display_folder() == inbox.id))
}

pub fn account_digest<'a>(state: &'a AppState, account: &str, now: i64) -> AccountDigest<'a> {
    let mut digest = AccountDigest {
        unread: 0,
        recent: 0,
        replies: 0,
        review: 0,
        items: Vec::new(),
    };
    let marks = state.settings.digest.get(account);
    let mut reply_items = Vec::new();
    let mut review_items = Vec::new();
    let mut recent_items = Vec::new();
    for message in inbox_messages(state, account) {
        let status = state.analysis_for(account, &message.id).map(|analysis| analysis.status);
        let counts = |metric| counts(metric, message, status, marks, now);
        digest.unread += usize::from(message.unread);
        let recent = counts(Metric::Recent);
        digest.recent += usize::from(recent);
        if recent && recent_items.len() < SHOW_PER_GROUP * 3 {
            recent_items.push(("Últimas 24 h", message));
        }
        if counts(Metric::Replies) {
            digest.replies += 1;
            if reply_items.len() < SHOW_PER_GROUP {
                reply_items.push((Metric::Replies.label(), message));
            }
        } else if let Some(status) = status.filter(|_| counts(Metric::Review)) {
            digest.review += 1;
            if review_items.len() < SHOW_PER_GROUP {
                review_items.push((status.label(), message));
            }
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
        && state.checked.is_empty()
}

pub(super) fn start() {
    // La primera vez, tras sincronizar (`refresh_if_due` desde `sync_account`).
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

/// Vuelve a pedir el correo de todas las cuentas. Si el texto lo escribe un modelo, se rehace al acabar.
pub fn refresh_now() {
    if read(|state| state.offline) {
        refresh(true);
    } else {
        mutate(|state| state.digest.last_start = None);
    }
    super::sync_all();
}

/// Enseña los correos de un contador; si ya se estaban viendo, vuelve a los destacados.
pub fn toggle_metric(account: &str, metric: Metric) {
    mutate(|state| {
        let wanted = Some((account.to_string(), metric));
        state.digest.open = if state.digest.open == wanted { None } else { wanted };
        state.digest.shown = LIST_PAGE;
    });
}

pub fn show_more() {
    mutate(|state| state.digest.shown += LIST_PAGE);
}

/// Pone un contador a cero. «Sin leer» cambia los correos tambien en el servidor: antes pregunta.
pub fn request_clear(scope: ClearScope) {
    if scope.as_ref().is_none_or(|(_, metric)| *metric == Metric::Unread) {
        mutate(|state| state.digest.confirm = Some(scope));
    } else {
        clear(&scope);
    }
}

pub fn close_clear_dialog(confirmed: bool) {
    if let Some(scope) = mutate(|state| state.digest.confirm.take()).filter(|_| confirmed) {
        clear(&scope);
    }
}

fn clear(scope: &ClearScope) {
    let now = chrono::Utc::now().timestamp();
    let unread = read(|state| {
        accounts_in(state, scope)
            .into_iter()
            .filter(|_| scope.as_ref().is_none_or(|(_, metric)| *metric == Metric::Unread))
            .map(|account| {
                let ids = metric_messages(state, &account, Metric::Unread, now).iter().map(|message| message.id.clone()).collect::<Vec<_>>();
                (account, ids)
            })
            .filter(|(_, ids)| !ids.is_empty())
            .collect::<Vec<_>>()
    });
    if scope.as_ref().is_none_or(|(_, metric)| *metric != Metric::Unread) {
        save_settings_after(|state| {
            let before = state.settings.digest.clone();
            mark_cleared(state, scope, now);
            // Con correos ya marcados como leidos, deshacer solo esto no dejaria nada como estaba.
            state.digest.undo = scope.is_some().then_some(before);
        });
    }
    for (account, ids) in unread {
        super::set_account_messages_read(&account, ids, true);
    }
}

fn accounts_in(state: &AppState, scope: &ClearScope) -> Vec<String> {
    match scope {
        Some((account, _)) => vec![account.clone()],
        None => state.settings.accounts.iter().map(|account| account.id.clone()).collect(),
    }
}

/// La marca es la fecha del correo mas reciente que se tiene, no la hora: uno que haya llegado pero
/// aun no se haya descargado debe contar cuando aparezca.
fn mark_cleared(state: &mut AppState, scope: &ClearScope, now: i64) {
    for account in accounts_in(state, scope) {
        let Some(newest) = inbox_messages(state, &account).map(|message| message.date_epoch.min(now)).max() else { continue };
        let marks = state.settings.digest.entry(account.clone()).or_default();
        for metric in Metric::ALL {
            if scope.as_ref().is_none_or(|(_, chosen)| *chosen == metric)
                && let Some(until) = metric.marked_until(marks)
            {
                *until = newest.max(*until);
            }
        }
        state.digest.generated.remove(&account);
    }
}

pub fn undo_clear() {
    if read(|state| state.digest.undo.is_some()) {
        save_settings_after(|state| {
            if let Some(before) = state.digest.undo.take() {
                state.settings.digest = before;
            }
        });
    }
}

/// Quita un correo del contador que se esta viendo: en «Sin leer» lo marca como leido y en los demas
/// deja de salir en el resumen.
pub fn dismiss(account: &str, message: &str, metric: Metric) {
    if metric == Metric::Unread {
        return super::set_account_messages_read(account, vec![message.to_string()], true);
    }
    save_settings_after(|state| {
        state.digest.undo = Some(state.settings.digest.clone());
        let present: HashSet<String> = inbox_messages(state, account).map(|item| item.id.clone()).collect();
        let marks = state.settings.digest.entry(account.to_string()).or_default();
        marks.done.retain(|id| present.contains(id) && id != message);
        marks.done.push(message.to_string());
    });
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
        && (force || !state.mail.values().any(|mail| mail.syncing))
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
        state.checked.push(("a".into(), "1".into()));
        assert!(!due(&state, true, start + REFRESH_AFTER));
    }

    /// Una cuenta con tres correos sin leer: por responder (100), por revisar (200) e informativo (300).
    fn inbox_state() -> AppState {
        let message = |id: &str, date: i64| MailMessage {
            id: id.into(), folder_id: "in".into(), date_epoch: date, unread: true, ..Default::default()
        };
        let mut state = AppState::default();
        state.settings.accounts.push(MailAccount { id: "a".into(), ..Default::default() });
        state.mail.insert("a".into(), super::super::AccountMail {
            folders: vec![MailFolder { id: "in".into(), role: FolderRole::Inbox, ..Default::default() }],
            messages: vec![message("info", 300), message("review", 200), message("reply", 100)],
            ..Default::default()
        });
        let status = |status| SmartEmailAnalysis { status, ..Default::default() };
        Arc::make_mut(&mut state.smart.analyses).insert("a".into(), Arc::new(HashMap::from([
            ("reply".to_string(), status(ConversationStatus::RequiresReply)),
            ("review".to_string(), status(ConversationStatus::PendingReview)),
            ("info".to_string(), status(ConversationStatus::InformationalOnly)),
        ])));
        state
    }

    fn numbers(state: &AppState) -> [usize; 4] {
        let digest = account_digest(state, "a", 400);
        for metric in Metric::ALL {
            assert_eq!(digest.count(metric), metric_messages(state, "a", metric, 400).len());
        }
        Metric::ALL.map(|metric| digest.count(metric))
    }

    #[test]
    fn counters_go_down_when_mail_is_read_answered_or_cleared() {
        let mut state = inbox_state();
        assert_eq!(numbers(&state), [3, 3, 1, 1]);
        let messages = &mut state.mail.get_mut("a").unwrap().messages;
        messages[1].unread = false;
        messages[2].answered = true;
        assert_eq!(numbers(&state), [3, 2, 0, 0]);

        let mut state = inbox_state();
        mark_cleared(&mut state, &Some(("a".into(), Metric::Review)), 400);
        assert_eq!(numbers(&state), [3, 3, 1, 0]);
        mark_cleared(&mut state, &None, 400);
        // «Sin leer» no se oculta: baja al marcar los correos como leidos.
        assert_eq!(numbers(&state), [0, 3, 0, 0]);
        // Lo que llega despues vuelve a contar, aunque llegara antes de pulsar.
        let late = MailMessage { id: "late".into(), folder_id: "in".into(), date_epoch: 350, unread: true, ..Default::default() };
        state.mail.get_mut("a").unwrap().messages.insert(0, late);
        assert_eq!(numbers(&state), [1, 4, 0, 0]);

        let mut state = inbox_state();
        state.settings.digest.entry("a".into()).or_default().done.push("reply".into());
        assert_eq!(numbers(&state), [2, 3, 0, 1]);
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
