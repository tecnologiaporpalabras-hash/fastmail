use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{Draft, MailMessage, UserSettings};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MailCacheInfo {
    pub account_id: String,
    pub message_count: usize,
    pub saved_at_epoch_secs: Option<u64>,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountSecrets {
    pub imap_smtp_password: String,
    pub microsoft_refresh_token: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountSecretInfo {
    pub account_id: String,
    pub has_imap_smtp_password: bool,
    pub has_microsoft_refresh_token: bool,
    pub updated_at_epoch_secs: Option<u64>,
    pub path: PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AccountSecretDisk {
    secret_version: u32,
    updated_at_epoch_secs: u64,
    encrypted_imap_smtp_password: Vec<u8>,
    encrypted_microsoft_refresh_token: Vec<u8>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MailCacheSnapshot {
    cache_version: u32,
    saved_at_epoch_secs: u64,
    messages: Vec<MailMessage>,
}

enum DraftWriteRequest {
    Save(Draft),
}

static DRAFT_WRITER: OnceLock<mpsc::Sender<DraftWriteRequest>> = OnceLock::new();

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum MailCacheDisk {
    Snapshot(MailCacheSnapshot),
    Legacy(Vec<MailMessage>),
}

pub fn load_user_settings() -> UserSettings {
    let path = settings_path();
    let Ok(text) = fs::read_to_string(path) else {
        return UserSettings::default();
    };

    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_user_settings(settings: &UserSettings) -> Result<(), String> {
    let path = settings_path();
    write_json(path, settings)
}

pub fn load_mail_cache(account_id: &str) -> Vec<MailMessage> {
    let path = mail_cache_path(account_id);
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };

    parse_mail_cache(&text)
        .map(|cache| cache.messages())
        .unwrap_or_default()
}

pub fn save_mail_cache(account_id: &str, messages: &[MailMessage]) -> Result<(), String> {
    let snapshot = MailCacheSnapshot {
        cache_version: 1,
        saved_at_epoch_secs: unix_timestamp(),
        messages: messages.to_vec(),
    };
    write_json(mail_cache_path(account_id), &snapshot)
}

pub fn load_mail_cache_info(account_id: &str) -> MailCacheInfo {
    let path = mail_cache_path(account_id);
    let text = fs::read_to_string(&path).ok();
    let parsed = text.as_deref().and_then(parse_mail_cache);
    let message_count = parsed
        .as_ref()
        .map(MailCacheDisk::message_count)
        .unwrap_or(0);
    let saved_at_epoch_secs = parsed
        .as_ref()
        .and_then(MailCacheDisk::saved_at_epoch_secs)
        .or_else(|| file_modified_epoch_secs(&path));

    MailCacheInfo {
        account_id: account_id.to_string(),
        message_count,
        saved_at_epoch_secs,
        path,
    }
}

pub fn clear_mail_cache(account_id: &str) -> Result<(), String> {
    let path = mail_cache_path(account_id);
    if path.exists() {
        fs::remove_file(path).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}

pub fn clear_all_mail_caches() -> Result<(), String> {
    let path = mail_cache_dir();
    if path.exists() {
        fs::remove_dir_all(path).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}

pub fn load_account_secrets(account_id: &str) -> Result<AccountSecrets, String> {
    let Some(disk) = read_account_secret_disk(account_id)? else {
        return Ok(AccountSecrets::default());
    };

    Ok(AccountSecrets {
        imap_smtp_password: decrypt_secret_field(&disk.encrypted_imap_smtp_password)?,
        microsoft_refresh_token: decrypt_secret_field(&disk.encrypted_microsoft_refresh_token)?,
    })
}

pub fn account_secret_info(account_id: &str) -> AccountSecretInfo {
    let path = account_secret_path(account_id);
    let disk = read_account_secret_disk(account_id).ok().flatten();

    AccountSecretInfo {
        account_id: account_id.to_string(),
        has_imap_smtp_password: disk
            .as_ref()
            .is_some_and(|secret| !secret.encrypted_imap_smtp_password.is_empty()),
        has_microsoft_refresh_token: disk
            .as_ref()
            .is_some_and(|secret| !secret.encrypted_microsoft_refresh_token.is_empty()),
        updated_at_epoch_secs: disk
            .as_ref()
            .map(|secret| secret.updated_at_epoch_secs)
            .or_else(|| file_modified_epoch_secs(&path)),
        path,
    }
}

pub fn has_account_secret(account_id: &str) -> bool {
    let info = account_secret_info(account_id);
    info.has_imap_smtp_password || info.has_microsoft_refresh_token
}

pub fn save_imap_smtp_password(account_id: &str, password: &str) -> Result<(), String> {
    let mut disk = read_account_secret_disk(account_id)?.unwrap_or_else(empty_account_secret_disk);
    disk.encrypted_imap_smtp_password = encrypt_secret_field(password)?;
    disk.updated_at_epoch_secs = unix_timestamp();
    write_json(account_secret_path(account_id), &disk)
}

pub fn save_microsoft_refresh_token(account_id: &str, refresh_token: &str) -> Result<(), String> {
    if refresh_token.trim().is_empty() {
        return Ok(());
    }

    let mut disk = read_account_secret_disk(account_id)?.unwrap_or_else(empty_account_secret_disk);
    disk.encrypted_microsoft_refresh_token = encrypt_secret_field(refresh_token)?;
    disk.updated_at_epoch_secs = unix_timestamp();
    write_json(account_secret_path(account_id), &disk)
}

pub fn clear_account_secrets(account_id: &str) -> Result<(), String> {
    let path = account_secret_path(account_id);
    if path.exists() {
        fs::remove_file(path).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}

pub fn load_draft() -> Draft {
    let Ok(text) = fs::read_to_string(draft_path()) else {
        return Draft::default();
    };

    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_draft(draft: &Draft) -> Result<(), String> {
    if draft.is_dirty() {
        write_json(draft_path(), draft)
    } else {
        delete_draft()
    }
}

pub fn save_draft_deferred(draft: Draft) {
    let sender = DRAFT_WRITER.get_or_init(start_draft_writer);
    if sender.send(DraftWriteRequest::Save(draft.clone())).is_err() {
        let _ = save_draft(&draft);
    }
}

pub fn delete_draft() -> Result<(), String> {
    let path = draft_path();
    if path.exists() {
        fs::remove_file(path).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}

fn start_draft_writer() -> mpsc::Sender<DraftWriteRequest> {
    let (sender, receiver) = mpsc::channel::<DraftWriteRequest>();
    thread::Builder::new()
        .name("fluent-mail-draft-writer".to_string())
        .spawn(move || {
            while let Ok(mut request) = receiver.recv() {
                while let Ok(newer_request) = receiver.recv_timeout(Duration::from_millis(250)) {
                    request = newer_request;
                }

                match request {
                    DraftWriteRequest::Save(draft) => {
                        let _ = save_draft(&draft);
                    }
                }
            }
        })
        .expect("No se pudo iniciar el guardado diferido de borradores.");
    sender
}

fn write_json<T: serde::Serialize>(path: PathBuf, value: &T) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "No se pudo resolver la carpeta de configuracion.".to_string())?;

    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    fs::write(path, text).map_err(|error| error.to_string())
}

pub fn settings_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FluentMailCalendarReactor")
        .join("settings.json")
}

pub fn draft_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FluentMailCalendarReactor")
        .join("draft.json")
}

fn account_secret_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FluentMailCalendarReactor")
        .join("secrets")
}

fn account_secret_path(account_id: &str) -> PathBuf {
    account_secret_dir().join(format!("{}.json", safe_file_part(account_id)))
}

fn mail_cache_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FluentMailCalendarReactor")
        .join("mail-cache")
}

fn mail_cache_path(account_id: &str) -> PathBuf {
    mail_cache_dir().join(format!("{}.json", safe_file_part(account_id)))
}

fn safe_file_part(value: &str) -> String {
    let sanitized = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();

    if sanitized.trim_matches('_').is_empty() {
        "default".to_string()
    } else {
        sanitized
    }
}

impl MailCacheDisk {
    fn messages(self) -> Vec<MailMessage> {
        match self {
            Self::Snapshot(snapshot) => snapshot.messages,
            Self::Legacy(messages) => messages,
        }
    }

    fn message_count(&self) -> usize {
        match self {
            Self::Snapshot(snapshot) => snapshot.messages.len(),
            Self::Legacy(messages) => messages.len(),
        }
    }

    fn saved_at_epoch_secs(&self) -> Option<u64> {
        match self {
            Self::Snapshot(snapshot) => Some(snapshot.saved_at_epoch_secs),
            Self::Legacy(_) => None,
        }
    }
}

fn parse_mail_cache(text: &str) -> Option<MailCacheDisk> {
    serde_json::from_str(text).ok()
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

fn file_modified_epoch_secs(path: &PathBuf) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn read_account_secret_disk(account_id: &str) -> Result<Option<AccountSecretDisk>, String> {
    let path = account_secret_path(account_id);
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(None);
    };

    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn empty_account_secret_disk() -> AccountSecretDisk {
    AccountSecretDisk {
        secret_version: 1,
        updated_at_epoch_secs: unix_timestamp(),
        encrypted_imap_smtp_password: Vec::new(),
        encrypted_microsoft_refresh_token: Vec::new(),
    }
}

fn encrypt_secret_field(value: &str) -> Result<Vec<u8>, String> {
    if value.is_empty() {
        return Ok(Vec::new());
    }

    protect_bytes(value.as_bytes())
}

fn decrypt_secret_field(value: &[u8]) -> Result<String, String> {
    if value.is_empty() {
        return Ok(String::new());
    }

    let bytes = unprotect_bytes(value)?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

fn protect_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    // DPAPI CurrentUser scope binds the blob to the current Windows sign-in.
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };

    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }

    let protected = unsafe {
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let protected = slice.to_vec();
        LocalFree(output.pbData.cast());
        protected
    };

    Ok(protected)
}

fn unprotect_bytes(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };

    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }

    let unprotected = unsafe {
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let unprotected = slice.to_vec();
        LocalFree(output.pbData.cast());
        unprotected
    };

    Ok(unprotected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip_keeps_secret_value() {
        let secret = "imap-password-or-refresh-token";
        let protected = protect_bytes(secret.as_bytes()).expect("protect secret");

        assert_ne!(protected, secret.as_bytes());

        let unprotected = unprotect_bytes(&protected).expect("unprotect secret");
        assert_eq!(unprotected, secret.as_bytes());
    }
}
