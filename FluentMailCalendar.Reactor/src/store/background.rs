use std::collections::HashMap;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use super::{read, spawn, sync_account, sync_with_new_settings};
use crate::connectors::imap;
use crate::model::{AccountProvider, MailAccount};

const TICK: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_secs(300);
const IDLE_TIMEOUT: Duration = Duration::from_secs(110);

struct Watch {
    account: MailAccount,
    status: Arc<Mutex<Status>>,
}

struct Status {
    socket: Option<TcpStream>,
    active: bool,
    last_seen: Instant,
    retry_at: Option<Instant>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        status.active = false;
        if let Some(socket) = status.socket.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

pub fn start() {
    spawn("background-sync", || {
        let mut watched = HashMap::<String, Watch>::new();
        let mut last_tick = SystemTime::now();
        let mut last_poll = Instant::now();
        let mut resumed_at = None;
        loop {
            let accounts = read(|state| {
                if state.settings.background_sync && !state.offline {
                    state.settings.accounts.clone()
                } else {
                    Vec::new()
                }
            });
            let now = SystemTime::now();
            let resumed = now
                .duration_since(last_tick)
                .is_ok_and(|gap| gap > TICK * 3);
            last_tick = now;
            if resumed {
                watched.clear();
                resumed_at = Some(Instant::now());
            }
            watched.retain(|_, watch| {
                if !accounts.contains(&watch.account) {
                    return false;
                }
                let status = watch
                    .status
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if status.active {
                    status.last_seen.elapsed() < IDLE_TIMEOUT
                } else {
                    status.retry_at.is_none_or(|retry| Instant::now() < retry)
                }
            });
            for account in accounts
                .iter()
                .filter(|account| account.provider == AccountProvider::ImapSmtp)
            {
                watched
                    .entry(account.id.clone())
                    .or_insert_with(|| watch(account.clone()));
            }
            if resumed || last_poll.elapsed() >= POLL {
                last_poll = Instant::now();
                for account in &accounts {
                    sync_account(&account.id);
                }
            } else if resumed_at.is_some_and(|at: Instant| at.elapsed() < POLL) {
                // Al despertar el equipo la red tarda unos segundos: no se espera al siguiente sondeo.
                for account in &accounts {
                    if read(|state| state.mail.get(&account.id).and_then(|mail| mail.error.as_deref()).is_some_and(is_unresolved_host)) {
                        sync_account(&account.id);
                    }
                }
            }
            thread::sleep(TICK);
        }
    });
}

/// Windows aun no puede resolver nombres (WSAHOST_NOT_FOUND o WSATRY_AGAIN): casi siempre, sin red.
fn is_unresolved_host(error: &str) -> bool {
    error.contains("os error 11001") || error.contains("os error 11002")
}

fn watch(account: MailAccount) -> Watch {
    let status = Arc::new(Mutex::new(Status {
        socket: None,
        active: true,
        last_seen: Instant::now(),
        retry_at: None,
    }));
    let state = status.clone();
    let watched = account.clone();
    spawn("imap-idle", move || {
        let result = imap::watch_inbox(
            &watched,
            |socket| {
                let mut status = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if !status.active {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                status.socket = Some(socket.try_clone()?);
                Ok(())
            },
            || {
                state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .active
            },
            |changed| {
                state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .last_seen = Instant::now();
                if changed && read(|state| state.settings.background_sync && !state.offline) {
                    sync_with_new_settings(&watched.id);
                }
            },
        );
        let mut status = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        status.active = false;
        status.socket = None;
        status.retry_at = result.is_err().then(|| Instant::now() + POLL);
    });
    Watch { account, status }
}

#[cfg(test)]
mod tests {
    use super::is_unresolved_host;

    #[test]
    fn only_name_resolution_failures_are_retried_after_resuming() {
        assert!(is_unresolved_host("io: Host desconocido. (os error 11001) — Comprueba tu conexión a Internet."));
        assert!(!is_unresolved_host("La sesión de Microsoft ha caducado: invalid_grant"));
    }
}
