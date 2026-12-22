use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{Draft, GraphCursor, MailFolder, MailMessage, UserSettings};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

pub mod mail_db;

const CACHE_VERSION: u32 = 2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MailCacheInfo {
    pub message_count: usize,
    pub saved_at_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MailCache {
    pub folders: Vec<MailFolder>,
    pub messages: Vec<MailMessage>,
    pub graph_cursors: HashMap<String, GraphCursor>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountSecrets {
    pub imap_smtp_password: String,
    pub microsoft_refresh_token: String,
    /// Solo si CalDAV no usa la contrasena del correo.
    pub caldav_password: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AccountSecretDisk {
    secret_version: u32,
    updated_at_epoch_secs: u64,
    encrypted_imap_smtp_password: Vec<u8>,
    encrypted_microsoft_refresh_token: Vec<u8>,
    /// Los archivos anteriores a CalDAV no lo traen.
    #[serde(default)]
    encrypted_caldav_password: Vec<u8>,
}

#[derive(serde::Deserialize)]
struct MailCacheSnapshot {
    cache_version: u32,
    saved_at_epoch_secs: u64,
    #[serde(default)]
    folders: Vec<MailFolder>,
    messages: Vec<MailMessage>,
}

enum DraftWriteRequest {
    Save(Draft),
    Clear,
    Flush(mpsc::Sender<()>),
}

static DRAFT_WRITER: OnceLock<mpsc::Sender<DraftWriteRequest>> = OnceLock::new();

/// Carga los ajustes. Si el archivo esta danado se aparta en vez de sobrescribirlo despues,
/// para no perder la lista de cuentas sin aviso.
pub fn load_user_settings() -> UserSettings {
    let path = settings_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return UserSettings::default();
    };

    parse_settings(&text).unwrap_or_else(|_| {
        let _ = fs::rename(&path, path.with_extension("danado.json"));
        UserSettings::default()
    })
}

/// Archivo JSON propio de la carpeta de datos (`later.json`...). Sin archivo o danado: `None`.
pub fn load_json_file<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    let text = fs::read_to_string(data_dir().join(name)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_json_file<T: serde::Serialize>(name: &str, value: &T) -> Result<(), String> {
    write_json(&data_dir().join(name), value)
}

pub fn save_user_settings(settings: &UserSettings) -> Result<(), String> {
    write_json(&settings_path(), settings)
}

pub fn export_user_settings(path: &Path, mut settings: UserSettings) -> Result<(), String> {
    settings.recent_searches.clear();
    write_json(path, &settings)
}
/// Las caches de formatos anteriores no tienen `folder_id` ni `remote_id`: se descartan y se
/// vuelven a descargar en la siguiente sincronizacion.
pub fn load_mail_cache(account_id: &str) -> MailCache {
    match mail_db::load(account_id) {
        Ok(Some(cache)) => return cache,
        Ok(None) => {}
        Err(error) => log_fault("mail-cache", &error),
    }
    let Some(snapshot) = read_cache_snapshot(account_id) else { return MailCache::default() };
    let cache = MailCache { folders: snapshot.folders, messages: snapshot.messages, ..MailCache::default() };
    match mail_db::save(account_id, snapshot.saved_at_epoch_secs, &cache) {
        Ok(()) => {
            if let Err(error) = remove_if_exists(&mail_cache_path(account_id)) {
                log_fault("mail-cache-migration", &error);
            }
        }
        Err(error) => log_fault("mail-cache-migration", &error),
    }
    cache
}

/// Anade una linea a `faults.log`. Nunca incluye credenciales: solo el mensaje del panico.
pub fn log_fault(context: &str, message: &str) {
    use std::io::Write as _;
    let directory = data_dir();
    let _ = fs::create_dir_all(&directory);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("faults.log"))
    {
        let _ = writeln!(file, "[{context}] {message}");
    }
}

/// Editores como el Bloc de notas pueden guardar con BOM, que serde_json rechaza.
fn parse_settings(text: &str) -> serde_json::Result<UserSettings> {
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
}

fn read_cache_snapshot(account_id: &str) -> Option<MailCacheSnapshot> {
    let text = fs::read_to_string(mail_cache_path(account_id)).ok()?;
    serde_json::from_str::<MailCacheSnapshot>(&text)
        .ok()
        .filter(|snapshot| snapshot.cache_version == CACHE_VERSION)
}

pub fn save_mail_cache(account_id: &str, cache: &MailCache) -> Result<(), String> {
    mail_db::save(account_id, unix_timestamp(), cache)
}

pub fn load_mail_cache_info(account_id: &str) -> MailCacheInfo {
    if let Ok(Some(info)) = mail_db::info(account_id) {
        return info;
    }
    read_cache_snapshot(account_id)
        .map(|snapshot| MailCacheInfo {
            message_count: snapshot.messages.len(),
            saved_at_epoch_secs: Some(snapshot.saved_at_epoch_secs),
        })
        .unwrap_or_default()
}

pub fn clear_mail_cache(account_id: &str) -> Result<(), String> {
    remove_if_exists(&mail_cache_path(account_id))?;
    mail_db::clear(Some(account_id))
}

pub fn clear_all_mail_caches() -> Result<(), String> {
    let path = mail_cache_dir();
    if path.exists() {
        fs::remove_dir_all(path).map_err(|error| error.to_string())?;
    }
    mail_db::clear(None)
}

pub fn load_account_secrets(account_id: &str) -> Result<AccountSecrets, String> {
    let Some(disk) = read_account_secret_disk(account_id)? else {
        return Ok(AccountSecrets::default());
    };

    Ok(AccountSecrets {
        imap_smtp_password: decrypt_secret_field(&disk.encrypted_imap_smtp_password)?,
        microsoft_refresh_token: decrypt_secret_field(&disk.encrypted_microsoft_refresh_token)?,
        caldav_password: decrypt_secret_field(&disk.encrypted_caldav_password)?,
    })
}

pub fn save_imap_smtp_password(account_id: &str, password: &str) -> Result<(), String> {
    let mut disk = read_account_secret_disk(account_id)?.unwrap_or_else(empty_account_secret_disk);
    disk.encrypted_imap_smtp_password = encrypt_secret_field(password)?;
    disk.updated_at_epoch_secs = unix_timestamp();
    write_json(&account_secret_path(account_id), &disk)
}

pub fn save_caldav_password(account_id: &str, password: &str) -> Result<(), String> {
    let mut disk = read_account_secret_disk(account_id)?.unwrap_or_else(empty_account_secret_disk);
    disk.encrypted_caldav_password = encrypt_secret_field(password)?;
    disk.updated_at_epoch_secs = unix_timestamp();
    write_json(&account_secret_path(account_id), &disk)
}

pub fn save_microsoft_refresh_token(account_id: &str, refresh_token: &str) -> Result<(), String> {
    if refresh_token.trim().is_empty() {
        return Ok(());
    }

    let mut disk = read_account_secret_disk(account_id)?.unwrap_or_else(empty_account_secret_disk);
    disk.encrypted_microsoft_refresh_token = encrypt_secret_field(refresh_token)?;
    disk.updated_at_epoch_secs = unix_timestamp();
    write_json(&account_secret_path(account_id), &disk)
}

pub fn clear_account_secrets(account_id: &str) -> Result<(), String> {
    remove_if_exists(&account_secret_path(account_id))
}

/// Clave de API del proveedor de IA, cifrada con DPAPI para el usuario de Windows. Nunca va en
/// `settings.json`.
pub fn load_ai_api_key() -> Result<String, String> {
    match fs::read(ai_key_path()) {
        Ok(bytes) => decrypt_secret_field(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn save_ai_api_key(key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return remove_if_exists(&ai_key_path());
    }
    let encrypted = encrypt_secret_field(key)?;
    let path = ai_key_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, encrypted).map_err(|error| error.to_string())?;
    fs::rename(&temporary, &path).map_err(|error| error.to_string())
}

pub fn load_ai_usage() -> crate::intelligence::usage::MonthlyUsage {
    fs::read_to_string(data_dir().join("ai-usage.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_ai_usage(usage: &crate::intelligence::usage::MonthlyUsage) -> Result<(), String> {
    write_json(&data_dir().join("ai-usage.json"), usage)
}

fn ai_key_path() -> PathBuf {
    data_dir().join("secrets").join("ai-provider.bin")
}

pub fn load_draft() -> Draft {
    let Ok(text) = fs::read_to_string(draft_path()) else {
        return Draft::default();
    };

    serde_json::from_str(&text).unwrap_or_default()
}

/// Guarda en segundo plano agrupando pulsaciones seguidas.
pub fn save_draft_deferred(draft: Draft) {
    send_draft_request(DraftWriteRequest::Save(draft));
}

/// Pasa por la misma cola que los guardados: un guardado pendiente no puede resucitar un
/// borrador ya enviado o descartado.
pub fn clear_draft_deferred() {
    send_draft_request(DraftWriteRequest::Clear);
}

/// Espera a que el borrador pendiente llegue a disco (al cerrar la app).
pub fn flush_draft() {
    let (sender, receiver) = mpsc::channel();
    send_draft_request(DraftWriteRequest::Flush(sender));
    let _ = receiver.recv_timeout(Duration::from_secs(2));
}

fn send_draft_request(request: DraftWriteRequest) {
    let sender = DRAFT_WRITER.get_or_init(start_draft_writer);
    let _ = sender.send(request);
}

fn apply_draft_request(request: DraftWriteRequest) {
    match request {
        DraftWriteRequest::Save(draft) if draft.is_dirty() => {
            let _ = write_json(&draft_path(), &draft);
        }
        DraftWriteRequest::Save(_) | DraftWriteRequest::Clear => {
            let _ = remove_if_exists(&draft_path());
        }
        DraftWriteRequest::Flush(done) => {
            let _ = done.send(());
        }
    }
}

fn start_draft_writer() -> mpsc::Sender<DraftWriteRequest> {
    let (sender, receiver) = mpsc::channel::<DraftWriteRequest>();
    thread::Builder::new()
        .name("fluent-mail-draft-writer".to_string())
        .spawn(move || {
            while let Ok(mut request) = receiver.recv() {
                loop {
                    if matches!(request, DraftWriteRequest::Flush(_)) {
                        break;
                    }
                    match receiver.recv_timeout(Duration::from_millis(250)) {
                        // Un Flush debe escribir antes lo pendiente, no sustituirlo.
                        Ok(flush @ DraftWriteRequest::Flush(_)) => {
                            apply_draft_request(request);
                            request = flush;
                        }
                        Ok(newer) => request = newer,
                        Err(_) => break,
                    }
                }
                apply_draft_request(request);
            }
        })
        .expect("No se pudo iniciar el guardado diferido de borradores.");
    sender
}

/// Escritura atomica: un corte a mitad no deja el archivo anterior a medias.
pub fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "No se pudo resolver la carpeta de configuración.".to_string())?;

    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    let temporary = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&temporary, text).map_err(|error| error.to_string())?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        error.to_string()
    })
}

fn remove_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
        _ => Ok(()),
    }
}

/// Carpeta de datos. `FLUENT_MAIL_DATA_DIR` la redirige para pruebas aisladas.
pub fn data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("FLUENT_MAIL_DATA_DIR") {
        return PathBuf::from(custom);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("FluentMailCalendarReactor")
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn draft_path() -> PathBuf {
    data_dir().join("draft.json")
}

fn account_secret_path(account_id: &str) -> PathBuf {
    data_dir()
        .join("secrets")
        .join(format!("{}.json", safe_file_part(account_id)))
}

fn mail_cache_dir() -> PathBuf {
    data_dir().join("mail-cache")
}

fn mail_cache_path(account_id: &str) -> PathBuf {
    mail_cache_dir().join(format!("{}.json", safe_file_part(account_id)))
}

/// Guarda un adjunto en Descargas sin pisar nada y sin salir de esa carpeta.
pub fn save_attachment_to_downloads(name: &str, contents: &[u8]) -> Result<PathBuf, String> {
    let directory = dirs::download_dir().unwrap_or_else(|| data_dir().join("adjuntos"));
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let path = unique_path(&directory, &safe_attachment_name(name));
    fs::write(&path, contents).map_err(|error| error.to_string())?;
    mark_from_internet(&path);
    Ok(path)
}

/// Marca el archivo como llegado de Internet, como hace Outlook: Word o Excel lo abren en vista
/// protegida y Windows avisa antes de ejecutar nada.
fn mark_from_internet(path: &Path) {
    let stream = format!("{}:Zone.Identifier", path.display());
    let _ = fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

/// Carpeta temporal del paquete (`TempState`). Dentro de MSIX, lo escrito en `AppData\Local\Temp`
/// va a una copia privada que la app que abre el archivo no veria; `TempState` es la ruta real.
fn packaged_temp_dir() -> Option<PathBuf> {
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    let mut length = 0u32;
    // SAFETY: la primera llamada solo pide el tamano; la segunda escribe como mucho `length`
    // caracteres en un buffer de ese tamano.
    let name = unsafe {
        GetCurrentPackageFamilyName(&mut length, std::ptr::null_mut());
        if length == 0 {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if GetCurrentPackageFamilyName(&mut length, buffer.as_mut_ptr()) != 0 {
            return None;
        }
        String::from_utf16_lossy(&buffer[..length.saturating_sub(1) as usize])
    };
    Some(dirs::data_local_dir()?.join("Packages").join(name).join("TempState"))
}

fn preview_dir() -> PathBuf {
    packaged_temp_dir().unwrap_or_else(std::env::temp_dir).join("PulseMail-vista-previa")
}

pub fn preview_path(key: &str, name: &str) -> PathBuf {
    let digest = crate::photos::sha256_hex(key.as_bytes());
    preview_dir().join(&digest[..digest.len().min(16)]).join(safe_attachment_name(name))
}

/// Guarda un adjunto en una carpeta temporal para abrirlo, sin dejarlo en Descargas. Cada adjunto
/// va en su propia subcarpeta (`key`), para que dos con el mismo nombre no se pisen.
pub fn save_attachment_for_preview(key: &str, name: &str, contents: &[u8]) -> Result<PathBuf, String> {
    let path = preview_path(key, name);
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    }
    fs::write(&path, contents).map_err(|error| error.to_string())?;
    mark_from_internet(&path);
    Ok(path)
}

/// Copias de lo soltado en el borrador, que debe durar tanto como el borrador.
fn draft_files_dir() -> PathBuf {
    data_dir().join("draft-files")
}

fn new_draft_file(name: &str) -> Result<PathBuf, String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let sequence = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory = draft_files_dir().join(format!("{nanos:x}-{sequence:x}"));
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    Ok(directory.join(safe_attachment_name(name)))
}

pub fn save_draft_file(name: &str, contents: &[u8]) -> Result<PathBuf, String> {
    let path = new_draft_file(name)?;
    fs::write(&path, contents).map_err(|error| error.to_string())?;
    Ok(path)
}

/// Un archivo temporal (la vista previa de un adjunto) se copia junto al borrador, porque las vistas
/// previas se borran al abrir la aplicacion. Los demas se adjuntan desde donde estan.
pub fn keep_for_draft(path: &Path) -> Result<PathBuf, String> {
    if !path.starts_with(preview_dir()) {
        return Ok(path.to_path_buf());
    }
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("adjunto");
    let copy = new_draft_file(name)?;
    fs::copy(path, &copy).map_err(|error| error.to_string())?;
    Ok(copy)
}

/// Borra las copias que ya no usa el borrador guardado.
pub fn clear_unused_draft_files(draft: &Draft) {
    let Ok(entries) = fs::read_dir(draft_files_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let directory = entry.path();
        if !draft.attachments.iter().any(|path| Path::new(path).starts_with(&directory)) {
            let _ = fs::remove_dir_all(directory);
        }
    }
}

/// Borra las vistas previas de sesiones anteriores.
pub fn clear_attachment_previews() {
    let _ = fs::remove_dir_all(preview_dir());
}

/// Tipos que ejecutan codigo al abrirlos: desde un correo solo se pueden guardar.
pub fn is_risky_attachment(name: &str) -> bool {
    const RISKY: &[&str] = &[
        "exe", "com", "scr", "pif", "bat", "cmd", "msi", "msix", "msixbundle", "appx", "appxbundle", "ps1", "psm1",
        "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "jar", "lnk", "url", "reg", "cpl", "msc", "inf", "dll",
        "sys", "iso", "img", "vhd", "vhdx", "application", "appref-ms", "settingcontent-ms", "chm", "scf",
    ];
    Path::new(name.trim().trim_end_matches(['.', ' ']))
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| RISKY.contains(&extension.to_ascii_lowercase().as_str()))
}

/// El nombre viene del remitente: se eliminan rutas y caracteres no validos en Windows.
pub fn safe_attachment_name(name: &str) -> String {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = leaf
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']);
    let stem = cleaned.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.ends_with(|ch: char| ch.is_ascii_digit()));
    if cleaned.is_empty() || reserved {
        format!("adjunto-{}", cleaned.trim_matches('.'))
            .trim_end_matches('-')
            .to_string()
    } else {
        cleaned.to_string()
    }
}

fn unique_path(directory: &Path, name: &str) -> PathBuf {
    let candidate = directory.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|value| value.to_str()).unwrap_or(name);
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    (1..)
        .map(|index| directory.join(format!("{stem} ({index}){extension}")))
        .find(|candidate| !candidate.exists())
        .expect("rango infinito")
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

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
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
        encrypted_caldav_password: Vec::new(),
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

    /// Prepara una carpeta de datos con dos cuentas y correos ficticios, para probar la interfaz sin
    /// tocar datos reales: `FLUENT_MAIL_DATA_DIR=<carpeta> cargo test -- --ignored write_demo_data`.
    #[test]
    #[ignore]
    fn write_demo_data() {
        use crate::model::{AccountProvider, FolderRole, MailAccount, MessageBody};
        assert!(std::env::var_os("FLUENT_MAIL_DATA_DIR").is_some(), "Falta FLUENT_MAIL_DATA_DIR");
        let account = |id: &str, alias: &str, email: &str| MailAccount {
            id: id.to_string(),
            alias: alias.to_string(),
            display_name: "Cuenta de prueba".to_string(),
            email: email.to_string(),
            provider: AccountProvider::ImapSmtp,
            imap_host: "imap.ejemplo.invalid".to_string(),
            smtp_host: "smtp.ejemplo.invalid".to_string(),
            ..MailAccount::default()
        };
        // Con `PULSE_DEMO_CALDAV`, la primera cuenta usa ese servidor CalDAV de pruebas.
        let mut first = account("demo", "Personal", "yo@ejemplo.invalid");
        if let Ok(server) = std::env::var("PULSE_DEMO_CALDAV") {
            first.calendar_source = crate::model::ServiceSource::CalDav;
            first.caldav_url = server;
            save_caldav_password("demo", "prueba").unwrap();
        }
        let settings = UserSettings {
            accounts: vec![first, account("demo2", "Trabajo", "yo@empresa.invalid")],
            background_sync: false,
            notify_mail: false,
            notify_reminders: false,
            html_view: true,
            ..UserSettings::default()
        };
        save_user_settings(&settings).unwrap();
        let now = unix_timestamp() as i64;
        const PEOPLE: [(&str, &str); 6] = [
            ("Lucía Ferrer", "lucia.ferrer"), ("Equipo de Pruebas", "equipo"), ("Tienda de Muestra", "pedidos"),
            ("Andrés Molina Castellanos de la Vega", "andres.molina"), ("Boletín Semanal", "boletin"), ("Marta Gil", "marta"),
        ];
        const SUBJECTS: [&str; 6] = [
            "Reunión del jueves", "Resumen semanal", "Tu pedido va de camino con un asunto bastante largo para ver el recorte",
            "Presupuesto revisado", "Novedades de diciembre", "¿Comemos mañana?",
        ];
        for account in ["demo", "demo2"] {
            let folder = |id: &str, name: &str, role: FolderRole, unread: u32, total: u32| MailFolder {
                id: id.to_string(), name: name.to_string(), role, unread, total,
            };
            let count = 70_usize;
            let mut messages: Vec<MailMessage> = (0..count).map(|index| {
                let (name, user) = PEOPLE[index % PEOPLE.len()];
                MailMessage {
                    id: format!("{account}-{index}"),
                    remote_id: format!("{index}"),
                    folder_id: "INBOX".to_string(),
                    sender: format!("{name} <{user}@ejemplo.invalid>"),
                    to: "Cuenta de prueba <yo@ejemplo.invalid>".to_string(),
                    subject: format!("{} ({index})", SUBJECTS[index % SUBJECTS.len()]),
                    preview: format!("Correo ficticio número {index} para probar la lista, el lector y los recortes de texto."),
                    date_epoch: now - 600 - index as i64 * 9_000,
                    unread: index % 4 == 0,
                    has_attachments: index % 5 == 2,
                    flagged: index % 9 == 4,
                    bulk: index % 6 == 4,
                    ..MailMessage::default()
                }
            }).collect();
            // Dos con aviso de estafa: grave y leve.
            messages[0].sender = "Lucía Ferrer <lucia.ferrer@ejemp1o.invalid>".into();
            messages[0].subject = "Urgente: nueva cuenta para el pago".into();
            messages[1].sender = "Correos <envios@paquete-retenido.invalid>".into();
            let unread = messages.iter().filter(|message| message.unread).count() as u32;
            save_mail_cache(account, &MailCache {
                folders: vec![
                    folder("INBOX", "Bandeja de entrada", FolderRole::Inbox, unread, count as u32),
                    folder("Drafts", "Borradores", FolderRole::Drafts, 0, 0),
                    folder("Sent", "Elementos enviados", FolderRole::Sent, 0, 0),
                    folder("Archive", "Archivo", FolderRole::Archive, 0, 0),
                    folder("Trash", "Elementos eliminados", FolderRole::Trash, 0, 0),
                    folder("Junk", "Correo no deseado", FolderRole::Junk, 0, 0),
                    folder("Proyectos", "Proyectos", FolderRole::Other, 0, 0),
                ],
                messages: messages.clone(),
                ..MailCache::default()
            }).unwrap();
            for (index, message) in messages.iter().enumerate() {
                let body = MessageBody {
                    text: format!("Cuerpo del correo {index}"),
                    html: Some(format!(
                        "<h2>Correo {index}</h2><p>Hola:</p><p>Este es el cuerpo del correo <b>{index}</b> de {account}.</p>{}",
                        "<p>Texto de relleno para que el mensaje tenga varios párrafos y se pueda desplazar.</p>".repeat(1 + index % 12),
                    )),
                    ..MessageBody::default()
                };
                let body = if index == 0 {
                    let text = "Es urgente: hemos cambiado de cuenta. Haz el pago en DE89 3704 0044 0532 0130 00.";
                    MessageBody {
                        text: text.into(),
                        html: Some(format!("<p>{text}</p><p><a href=\"https://malo.invalid/x\">https://ejemplo.invalid</a></p>")),
                        ..body
                    }
                } else if index == 5 {
                    let day = chrono::Local::now().date_naive() + chrono::Duration::days(1);
                    let source = format!(
                        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:comida-ficticia\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:{0}T130000Z\r\nDTEND:{0}T143000Z\r\nSUMMARY:Comida de equipo\r\nLOCATION:Bar de Muestra\r\nORGANIZER;CN=Marta Gil:mailto:marta@ejemplo.invalid\r\nATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:yo@ejemplo.invalid\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                        day.format("%Y%m%d")
                    );
                    MessageBody { invitation: crate::connectors::ical::edit::invitation(&source), invitation_checked: true, ..body }
                } else {
                    body
                };
                assert!(mail_db::save_body(account, &message.id, &body).unwrap());
            }
        }
    }

    #[test]
    fn risky_attachments_are_recognised_by_extension() {
        for name in ["factura.pdf.exe", "Instalar.MSI", "script.js", "acceso.lnk", "x.ps1 ", "y.bat."] {
            assert!(is_risky_attachment(name), "{name}");
        }
        for name in ["factura.pdf", "foto.JPG", "datos.xlsx", "sin-extension", "notas.txt"] {
            assert!(!is_risky_attachment(name), "{name}");
        }
    }

    #[test]
    fn previews_are_saved_apart_and_marked_as_downloaded() {
        let contents = b"%PDF-1.7 prueba";
        let first = save_attachment_for_preview("cuenta\u{1}msg\u{1}1", r"..\factura.pdf", contents).unwrap();
        let second = save_attachment_for_preview("cuenta\u{1}msg\u{1}2", "factura.pdf", b"otro").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.file_name().unwrap(), "factura.pdf");
        assert!(first.starts_with(preview_dir()));
        assert_eq!(fs::read(&first).unwrap(), contents);
        let zone = fs::read_to_string(format!("{}:Zone.Identifier", first.display())).unwrap();
        assert!(zone.contains("ZoneId=3"));
        let _ = fs::remove_dir_all(first.parent().unwrap());
        let _ = fs::remove_dir_all(second.parent().unwrap());
    }

    #[test]
    fn dpapi_roundtrip_keeps_secret_value() {
        let secret = "imap-password-or-refresh-token";
        let protected = protect_bytes(secret.as_bytes()).expect("protect secret");

        assert_ne!(protected, secret.as_bytes());

        let unprotected = unprotect_bytes(&protected).expect("unprotect secret");
        assert_eq!(unprotected, secret.as_bytes());
    }

    #[test]
    fn attachment_names_cannot_escape_downloads() {
        assert_eq!(safe_attachment_name("..\\..\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(safe_attachment_name("/etc/passwd"), "passwd");
        assert_eq!(safe_attachment_name("fac:tura?.pdf"), "fac_tura_.pdf");
        assert_eq!(safe_attachment_name("NUL.txt"), "adjunto-NUL.txt");
        assert_eq!(safe_attachment_name("..."), "adjunto");
        assert_eq!(safe_attachment_name("informe final.pdf"), "informe final.pdf");
    }

    #[test]
    fn write_json_is_atomic_and_unique_path_avoids_overwrite() {
        let directory = std::env::temp_dir().join(format!("fluent-mail-test-{}", std::process::id()));
        fs::create_dir_all(&directory).expect("carpeta");
        let path = directory.join("a.json");
        write_json(&path, &vec![1, 2]).expect("primera escritura");
        write_json(&path, &vec![3]).expect("reemplazo");
        assert_eq!(fs::read_to_string(&path).expect("lectura").split_whitespace().count(), 3);
        assert_eq!(unique_path(&directory, "a.json"), directory.join("a (1).json"));
        assert_eq!(fs::read_dir(&directory).expect("listado").count(), 1);
        fs::remove_dir_all(&directory).expect("limpieza");
    }

    #[test]
    fn settings_edited_with_bom_still_load() {
        let settings = parse_settings("\u{feff}{\"background_sync\":false}").expect("con BOM");
        assert!(!settings.background_sync);
        assert!(parse_settings("{ no es json").is_err());
    }

    #[test]
    fn old_cache_format_is_discarded() {
        // Formato v1: sin version actual, los mensajes no sirven para operar en el servidor.
        let old = r#"{"cache_version":1,"saved_at_epoch_secs":1,"messages":[]}"#;
        let snapshot: MailCacheSnapshot = serde_json::from_str(old).expect("parse");
        assert_ne!(snapshot.cache_version, CACHE_VERSION);
    }
}
