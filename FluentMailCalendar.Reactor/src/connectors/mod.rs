//! Fachada comun: la interfaz pide operaciones de correo sin saber que protocolo hay detras.

pub mod caldav;
pub mod events;
pub mod gmail;
pub mod graph;
pub mod ical;
pub mod imap;
pub mod local_tasks;
pub mod oauth;
pub mod smtp;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::model::{
    AccountProvider, CalendarEvent, CalendarInfo, ContactCard, Draft, EventChange, EventResponse, EventScope, FolderRole, Invitation, MailAccount, MailFolder, MailMessage, NewEvent, TaskItem, TaskList,
    MessageBody, ServiceSource,
};
use crate::presets;
use crate::services;
use crate::services::mail_search::MailSearch;
use crate::storage;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessagePage {
    pub messages: Vec<MailMessage>,
    pub total: u32,
}

/// Lo que ha cambiado en el servidor en correos que la sincronizacion normal, que solo mira los mas
/// recientes, no vuelve a pedir.
#[derive(Debug, Default, PartialEq)]
pub struct OlderChanges {
    /// Id y si sigue sin leer.
    pub unread: Vec<(String, bool)>,
    /// Ya no estan en la carpeta.
    pub gone: Vec<String>,
}

#[derive(Default)]
pub struct ServerSearchPage {
    pub messages: Vec<MailMessage>,
    pub has_more: bool,
    pub skipped_folders: usize,
}

#[derive(Default)]
pub struct Conversation {
    pub messages: Vec<MailMessage>,
    pub partial: bool,
}

pub fn fetch_conversation(
    account: &MailAccount,
    folders: &[MailFolder],
    anchor: &MailMessage,
    references: &[String],
    canceled: impl Fn() -> bool,
) -> Result<Conversation, String> {
    let result = match account.provider {
        AccountProvider::Microsoft365 => graph::fetch_conversation(account, folders, anchor, canceled),
        AccountProvider::Gmail => gmail::fetch_conversation(account, folders, anchor),
        AccountProvider::ImapSmtp => imap::fetch_conversation(account, folders, anchor, references, canceled),
    };
    explain(account, result)
}

pub fn search_messages(
    account: &MailAccount,
    folders: &[MailFolder],
    query: &MailSearch,
    limit: usize,
    canceled: impl Fn() -> bool,
) -> Result<ServerSearchPage, String> {
    let result = match account.provider {
        AccountProvider::Microsoft365 => graph::search_messages(account, folders, query, limit),
        AccountProvider::Gmail => gmail::search_messages(account, folders, query, limit),
        AccountProvider::ImapSmtp => imap::search_messages(account, folders, query, limit, canceled),
    };
    explain(account, result)
}

/// Secretos de esta sesion: conservan las credenciales de cuentas que no las recuerdan en disco.
static SESSION_SECRETS: OnceLock<Mutex<HashMap<String, storage::AccountSecrets>>> = OnceLock::new();

fn session_secrets() -> std::sync::MutexGuard<'static, HashMap<String, storage::AccountSecrets>> {
    SESSION_SECRETS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn remember_session_password(account_id: &str, password: &str) {
    session_secrets()
        .entry(account_id.to_string())
        .or_default()
        .imap_smtp_password = password.to_string();
}

pub fn password_for(account: &MailAccount) -> Result<String, String> {
    if let Some(secrets) = session_secrets().get(&account.id)
        && !secrets.imap_smtp_password.is_empty()
    {
        return Ok(secrets.imap_smtp_password.clone());
    }
    let stored = storage::load_account_secrets(&account.id)?.imap_smtp_password;
    if stored.is_empty() {
        Err(format!(
            "Falta la contraseña de {}. Escríbela en Configuración › Cuentas.",
            account.label()
        ))
    } else {
        Ok(stored)
    }
}

pub fn remember_session_caldav_password(account_id: &str, password: &str) {
    session_secrets().entry(account_id.to_string()).or_default().caldav_password = password.to_string();
}

/// Contrasena propia de CalDAV, si se ha escrito una.
pub fn own_caldav_password(account: &MailAccount) -> Result<Option<String>, String> {
    if let Some(secrets) = session_secrets().get(&account.id)
        && !secrets.caldav_password.is_empty()
    {
        return Ok(Some(secrets.caldav_password.clone()));
    }
    Ok(Some(storage::load_account_secrets(&account.id)?.caldav_password).filter(|password| !password.is_empty()))
}

/// La de CalDAV o, en las cuentas que entran con contrasena, la del correo.
pub fn caldav_password_for(account: &MailAccount) -> Result<String, String> {
    match own_caldav_password(account)? {
        Some(password) => Ok(password),
        None if account.provider == AccountProvider::ImapSmtp => password_for(account),
        None => Err(format!("Falta la contraseña de CalDAV de {}. Escríbela en Configuración › Cuentas.", account.label())),
    }
}

pub fn refresh_token_for(account: &MailAccount) -> Result<String, String> {
    if let Some(secrets) = session_secrets().get(&account.id)
        && !secrets.microsoft_refresh_token.is_empty()
    {
        return Ok(secrets.microsoft_refresh_token.clone());
    }
    let stored = storage::load_account_secrets(&account.id)?.microsoft_refresh_token;
    if stored.is_empty() {
        Err(format!(
            "{} no ha iniciado sesión. Pulsa Iniciar sesión en Configuración › Cuentas.",
            account.label()
        ))
    } else {
        Ok(stored)
    }
}

/// Microsoft rota el refresh token: el nuevo debe sustituir al anterior. Google no devuelve ninguno
/// al renovar, y entonces se conserva el que hay.
pub fn store_refresh_token(account: &MailAccount, refresh_token: &str) -> Result<(), String> {
    if refresh_token.trim().is_empty() {
        return Ok(());
    }
    session_secrets()
        .entry(account.id.clone())
        .or_default()
        .microsoft_refresh_token = refresh_token.to_string();
    if account.remember_credentials {
        storage::save_microsoft_refresh_token(&account.id, refresh_token)?;
    }
    Ok(())
}

pub fn has_credentials(account: &MailAccount) -> bool {
    match account.provider {
        AccountProvider::ImapSmtp => password_for(account).is_ok(),
        AccountProvider::Microsoft365 | AccountProvider::Gmail => refresh_token_for(account).is_ok(),
    }
}

/// Olvida conexiones y tokens en memoria tras editar o borrar una cuenta.
pub fn forget_connections(account_id: &str) {
    imap::forget(account_id);
    oauth::forget(account_id);
    caldav::forget(account_id);
}

pub fn forget_session_secrets(account_id: &str) {
    session_secrets().remove(account_id);
}

fn explain<T>(account: &MailAccount, result: Result<T, String>) -> Result<T, String> {
    result.map_err(|error| presets::with_hint(account, error))
}

pub fn list_folders(account: &MailAccount) -> Result<Vec<MailFolder>, String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::list_folders(account),
        AccountProvider::Microsoft365 => graph::list_folders(account),
        AccountProvider::Gmail => gmail::list_folders(account),
    };
    explain(account, result).map(sort_folders)
}

fn sort_folders(mut folders: Vec<MailFolder>) -> Vec<MailFolder> {
    folders.sort_by(|a, b| {
        a.role
            .sort_rank()
            .cmp(&b.role.sort_rank())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    folders
}

pub fn fetch_messages(
    account: &MailAccount,
    folder: &MailFolder,
    offset: u32,
    limit: u32,
) -> Result<MessagePage, String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::fetch_page(account, &folder.id, offset, limit),
        AccountProvider::Microsoft365 => graph::fetch_page(account, folder, offset, limit),
        AccountProvider::Gmail => gmail::fetch_page(account, folder, offset, limit),
    };
    explain(account, result)
}

pub fn refresh_imap(
    account: &MailAccount,
    folder: &MailFolder,
    limit: u32,
    cached: &[MailMessage],
) -> Result<MessagePage, String> {
    explain(account, imap::refresh_page(account, &folder.id, limit, cached))
}

/// Pone al dia los correos antiguos ya descargados de una carpeta. `older` son los que la primera
/// pagina no trae.
pub fn refresh_older(account: &MailAccount, folder: &MailFolder, older: &[MailMessage]) -> Result<OlderChanges, String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::refresh_older(account, &folder.id, older),
        AccountProvider::Microsoft365 => graph::refresh_older(account, folder, older),
        AccountProvider::Gmail => gmail::refresh_older(account, folder, older),
    };
    explain(account, result)
}

pub fn fetch_body(account: &MailAccount, message: &MailMessage) -> Result<MessageBody, String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::fetch_body(account, message),
        AccountProvider::Microsoft365 => graph::fetch_body(account, message),
        AccountProvider::Gmail => gmail::fetch_body(account, message),
    };
    explain(account, result)
}

pub fn fetch_raw(account: &MailAccount, message: &MailMessage) -> Result<Vec<u8>, String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::fetch_raw(account, message),
        AccountProvider::Microsoft365 => graph::fetch_raw(account, message),
        AccountProvider::Gmail => gmail::fetch_raw(account, message),
    };
    explain(account, result)
}

pub fn read_eml(raw: &[u8]) -> Result<(MailMessage, MessageBody), String> {
    let headers = mail_parser::MessageParser::default().parse_headers(raw)
        .ok_or("El archivo no contiene un mensaje de correo válido.")?;
    if headers.headers().is_empty() {
        return Err("El archivo no contiene cabeceras de correo.".into());
    }
    let message = imap::message_from_headers(String::new(), "", "", raw, false);
    let mut body = imap::parse_body(raw);
    body.html = None;
    body.has_remote_images = false;
    Ok((message, body))
}

pub fn download_attachment(
    account: &MailAccount,
    message: &MailMessage,
    attachment_id: &str,
) -> Result<Vec<u8>, String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::download_attachment(account, message, attachment_id),
        AccountProvider::Microsoft365 => graph::download_attachment(account, message, attachment_id),
        AccountProvider::Gmail => gmail::download_attachment(account, message, attachment_id),
    };
    explain(account, result)
}

pub fn set_read(account: &MailAccount, message: &MailMessage, read: bool) -> Result<(), String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::set_read(account, message, read),
        AccountProvider::Microsoft365 => graph::set_read(account, message, read),
        AccountProvider::Gmail => gmail::set_read(account, message, read),
    };
    explain(account, result)
}

/// Pone o quita la marca de seguimiento en el servidor.
pub fn set_flagged(account: &MailAccount, message: &MailMessage, flagged: bool) -> Result<(), String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::set_flagged(account, message, flagged),
        AccountProvider::Microsoft365 => graph::set_flagged(account, message, flagged),
        AccountProvider::Gmail => gmail::set_flagged(account, message, flagged),
    };
    explain(account, result)
}

pub fn move_message(
    account: &MailAccount,
    message: &MailMessage,
    target: &MailFolder,
) -> Result<(), String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::move_message(account, message, &target.id),
        AccountProvider::Microsoft365 => graph::move_message(account, message, &target.id),
        AccountProvider::Gmail => gmail::move_message(account, message, &target.id),
    };
    explain(account, result)
}

#[derive(Debug)]
pub enum QueuedMoveError {
    Retry(String),
    Review(String),
}

pub fn apply_queued_move(
    account: &MailAccount,
    message: &MailMessage,
    target: &MailFolder,
) -> Result<Option<MailMessage>, QueuedMoveError> {
    match account.provider {
        AccountProvider::Microsoft365 => graph::apply_queued_move(account, message, target),
        AccountProvider::Gmail => gmail::apply_queued_move(account, message, target),
        AccountProvider::ImapSmtp => imap::apply_queued_move(account, message, target),
    }
}

fn relocated_message(message: &MailMessage, folder: &str, id: String, remote_id: String) -> MailMessage {
    MailMessage {
        id,
        remote_id,
        folder_id: folder.to_string(),
        pending_folder_id: None,
        offline_move_placeholder: false,
        // El mensaje confirmado podría estar fuera de las páginas descargadas de su destino.
        found_by_search: true,
        ..message.clone()
    }
}

pub fn delete_permanently(account: &MailAccount, message: &MailMessage) -> Result<(), String> {
    let result = match account.provider {
        AccountProvider::ImapSmtp => imap::delete_permanently(account, message),
        AccountProvider::Microsoft365 => graph::delete_permanently(account, message),
        // Exigiria el acceso total a la cuenta, que no se pide. Gmail la vacia solo.
        AccountProvider::Gmail => Err("Gmail borra por sí mismo lo que lleva 30 días en la papelera.".to_string()),
    };
    explain(account, result)
}

/// Envia el borrador. `Ok` lleva un aviso si el mensaje salio pero no se pudo archivar en Enviados.
pub fn send(
    account: &MailAccount,
    draft: &Draft,
    folders: &[MailFolder],
) -> Result<Option<String>, String> {
    if !draft.recipient_valid() {
        return Err("Completa un destinatario válido antes de enviar.".to_string());
    }
    match account.provider {
        // Gmail guarda la copia en Enviados por si mismo.
        AccountProvider::Gmail => explain(account, gmail::send(account, draft)).map(|()| {
            draft.delivery_receipt.then(|| {
                "Gmail no ofrece confirmación de entrega: puede que no llegue ningún aviso.".to_string()
            })
        }),
        AccountProvider::Microsoft365 => {
            // Exchange guarda la copia en Enviados por si mismo.
            explain(account, graph::send(account, draft)).map(|()| None)
        }
        AccountProvider::ImapSmtp => {
            let password = password_for(account)?;
            let (raw, warning) = explain(account, smtp::send(account, &password, draft))?;
            if provider_saves_sent_copy(account) {
                return Ok(warning);
            }
            let Some(sent) = services::folder_with_role(folders, FolderRole::Sent) else {
                return Ok(Some(
                    "No se encontró la carpeta Enviados: no se guardó copia.".to_string(),
                ));
            };
            Ok(imap::append_sent(account, &sent.id, &raw)
                .err()
                .map(|error| format!("No se pudo guardar copia en Enviados: {error}"))
                .or(warning))
        }
    }
}

/// Estos servidores copian lo enviado por SMTP; subirlo otra vez lo duplicaria.
fn provider_saves_sent_copy(account: &MailAccount) -> bool {
    let host = account.smtp_host.to_ascii_lowercase();
    host.ends_with("gmail.com") || host.ends_with("googlemail.com")
}

/// Prueba la configuracion escrita en el formulario, antes de guardarla.
pub fn test_imap(account: &MailAccount, password: &str) -> Result<String, String> {
    explain(account, imap::test_connection(account, password))
}

pub fn test_smtp(account: &MailAccount, password: &str) -> Result<String, String> {
    explain(account, smtp::test_connection(account, password))
}

/// Datos de la persona que acaba de iniciar sesion.
pub fn fetch_profile(account: &MailAccount, access_token: &str) -> Result<graph::Profile, String> {
    let result = match account.provider {
        AccountProvider::Gmail => gmail::fetch_profile(access_token),
        _ => graph::fetch_profile(access_token),
    };
    explain(account, result)
}

/// Quien responde por las tareas o el calendario de una cuenta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Microsoft,
    Google,
    CalDav,
    ThisPc,
}

/// Lo que ofrece el proveedor del correo. De un buzon compartido solo se pide permiso para el correo.
fn provider_backend(account: &MailAccount) -> Option<Backend> {
    match account.provider {
        _ if account.shared_mailbox => None,
        AccountProvider::Microsoft365 => Some(Backend::Microsoft),
        AccountProvider::Gmail => Some(Backend::Google),
        AccountProvider::ImapSmtp => presets::caldav_server(account).map(|_| Backend::CalDav),
    }
}

pub fn calendar_backend(account: &MailAccount) -> Option<Backend> {
    match account.calendar_source {
        ServiceSource::Provider => provider_backend(account),
        ServiceSource::CalDav => Some(Backend::CalDav),
        ServiceSource::ThisPc | ServiceSource::None => None,
    }
}

pub fn tasks_backend(account: &MailAccount) -> Option<Backend> {
    match account.tasks_source {
        // iCloud y Google no dan sus tareas por CalDAV.
        ServiceSource::Provider => provider_backend(account)
            .filter(|backend| *backend != Backend::CalDav || presets::caldav_server(account).is_some_and(|known| known.tasks)),
        ServiceSource::CalDav => Some(Backend::CalDav),
        ServiceSource::ThisPc => Some(Backend::ThisPc),
        ServiceSource::None => None,
    }
}

pub fn supports_tasks(account: &MailAccount) -> bool {
    tasks_backend(account).is_some()
}

pub fn supports_contacts(account: &MailAccount) -> bool {
    account.provider != AccountProvider::ImapSmtp && !account.shared_mailbox
}

pub fn supports_calendar(account: &MailAccount) -> bool {
    calendar_backend(account).is_some()
}

pub fn check_shared_mailbox(account: &MailAccount, access_token: &str) -> Result<(), String> {
    explain(account, graph::check_shared_mailbox(account, access_token))
}

const NO_TASKS: &str = "Esta cuenta no tiene tareas. Elige dónde guardarlas en Configuración › Cuentas.";
const NO_CALENDAR: &str = "Esta cuenta no tiene calendario. Elige uno en Configuración › Cuentas.";

pub fn list_tasks(account: &MailAccount) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
    match tasks_backend(account) {
        Some(Backend::Microsoft) => {
            oauth::require_tasks_and_contacts(account)?;
            explain(account, graph::list_tasks(account))
        }
        Some(Backend::Google) => {
            oauth::require_tasks_and_contacts(account)?;
            explain(account, gmail::list_tasks(account))
        }
        Some(Backend::CalDav) => caldav::list_tasks(account),
        Some(Backend::ThisPc) => local_tasks::list_tasks(account),
        None => Err(NO_TASKS.to_string()),
    }
}

pub fn add_task(
    account: &MailAccount,
    list_id: &str,
    title: &str,
    due: Option<chrono::NaiveDate>,
) -> Result<TaskItem, String> {
    match tasks_backend(account) {
        Some(Backend::Microsoft) => explain(account, graph::add_task(account, list_id, title, due)),
        Some(Backend::Google) => explain(account, gmail::add_task(account, list_id, title, due)),
        Some(Backend::CalDav) => caldav::add_task(account, list_id, title, due),
        Some(Backend::ThisPc) => local_tasks::add_task(account, title, due),
        None => Err(NO_TASKS.to_string()),
    }
}

pub fn set_task_completed(account: &MailAccount, task: &TaskItem, completed: bool) -> Result<(), String> {
    match tasks_backend(account) {
        Some(Backend::Microsoft) => explain(account, graph::set_task_completed(account, task, completed)),
        Some(Backend::Google) => explain(account, gmail::set_task_completed(account, task, completed)),
        Some(Backend::CalDav) => caldav::set_task_completed(account, task, completed),
        Some(Backend::ThisPc) => local_tasks::set_task_completed(account, task, completed),
        None => Err(NO_TASKS.to_string()),
    }
}

pub fn delete_task(account: &MailAccount, task: &TaskItem) -> Result<(), String> {
    match tasks_backend(account) {
        Some(Backend::Microsoft) => explain(account, graph::delete_task(account, task)),
        Some(Backend::Google) => explain(account, gmail::delete_task(account, task)),
        Some(Backend::CalDav) => caldav::delete_task(account, task),
        Some(Backend::ThisPc) => local_tasks::delete_task(account, task),
        None => Err(NO_TASKS.to_string()),
    }
}

/// Prueba el servidor CalDAV escrito en el formulario, antes de guardarlo.
pub fn test_caldav(account: &MailAccount, password: &str) -> Result<String, String> {
    caldav::test_connection(account, password)
}

pub fn list_contacts(account: &MailAccount) -> Result<Vec<ContactCard>, String> {
    oauth::require_tasks_and_contacts(account)?;
    explain(account, match account.provider {
        AccountProvider::Microsoft365 => graph::list_contacts(account),
        AccountProvider::Gmail => gmail::list_contacts(account),
        AccountProvider::ImapSmtp => Err("Esta cuenta no sincroniza contactos.".to_string()),
    })
}

/// Foto de un contacto sincronizado. Solo las cuentas de Microsoft la ofrecen.
pub fn contact_photo(account: &MailAccount, contact_id: &str) -> Result<Option<Vec<u8>>, String> {
    match account.provider {
        AccountProvider::Microsoft365 => graph::contact_photo(account, contact_id),
        _ => Ok(None),
    }
}

/// Calendarios de la cuenta y eventos entre dos dias, el ultimo excluido.
pub fn calendar_range(
    account: &MailAccount,
    first: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<(Vec<CalendarInfo>, Vec<CalendarEvent>), String> {
    match calendar_backend(account) {
        Some(Backend::Microsoft) => explain(account, graph::calendar_range(account, first, end)),
        Some(Backend::Google) => {
            oauth::require_calendar(account)?;
            explain(account, gmail::calendar_range(account, first, end))
        }
        Some(Backend::CalDav) => caldav::calendar_range(account, first, end),
        Some(Backend::ThisPc) | None => Err(NO_CALENDAR.to_string()),
    }
}

/// Crea un evento en un calendario de la cuenta. Pide antes el permiso de escritura.
pub fn create_event(account: &MailAccount, calendar_id: &str, event: &NewEvent) -> Result<(), String> {
    match calendar_backend(account) {
        Some(Backend::Microsoft) => {
            oauth::require_calendar_write(account)?;
            explain(account, graph::create_event(account, calendar_id, event))
        }
        Some(Backend::Google) => {
            oauth::require_calendar_write(account)?;
            explain(account, gmail::create_event(account, calendar_id, event))
        }
        Some(Backend::CalDav) => caldav::create_event(account, calendar_id, event),
        Some(Backend::ThisPc) | None => Err(NO_CALENDAR.to_string()),
    }
}

/// Permiso de escritura del calendario, si la cuenta lo pide.
fn writable_calendar(account: &MailAccount) -> Result<Backend, String> {
    let backend = calendar_backend(account).filter(|backend| *backend != Backend::ThisPc).ok_or(NO_CALENDAR)?;
    if matches!(backend, Backend::Microsoft | Backend::Google) {
        oauth::require_calendar_write(account)?;
    }
    Ok(backend)
}

/// Cambia un evento, o la serie a la que pertenece.
/// Copia una cita de un archivo `.ics`, sin invitados.
pub fn import_event(account: &MailAccount, calendar_id: &str, item: &ical::import::ImportedEvent) -> Result<(), String> {
    if calendar_backend(account) == Some(Backend::CalDav) {
        return caldav::import_event(account, calendar_id, &item.source);
    }
    item.events.iter().try_for_each(|event| create_event(account, calendar_id, event))
}

/// `Ok` lleva un aviso si los invitados no se van a enterar.
pub fn update_event(account: &MailAccount, event: &CalendarEvent, change: &EventChange, scope: EventScope) -> Result<Option<String>, String> {
    match writable_calendar(account)? {
        Backend::Microsoft => explain(account, graph::update_event(account, event, change, scope)).map(|()| None),
        Backend::Google => explain(account, gmail::update_event(account, event, change, scope)).map(|()| None),
        _ => caldav::update_event(account, event, change, scope),
    }
}

pub fn delete_event(account: &MailAccount, event: &CalendarEvent, scope: EventScope) -> Result<(), String> {
    match writable_calendar(account)? {
        Backend::Microsoft => explain(account, graph::delete_event(account, event, scope)),
        Backend::Google => explain(account, gmail::delete_event(account, event, scope)),
        _ => caldav::delete_event(account, event, scope),
    }
}

/// Contesta a una cita del calendario. `Ok` lleva un aviso si no se ha podido avisar a quien organiza.
pub fn respond_event(account: &MailAccount, event: &CalendarEvent, response: EventResponse) -> Result<Option<String>, String> {
    match writable_calendar(account)? {
        Backend::Microsoft => explain(account, graph::respond_event(account, event, response)).map(|()| None),
        Backend::Google => explain(account, gmail::respond_event(account, event, response)).map(|()| None),
        _ => Ok(caldav::respond_event(account, event, response)?.and_then(|source| {
            mail_event_reply(account, &source, &event.organizer_email, &event.title, response)
                .err()
                .map(|error| format!("Guardado en tu calendario, pero no se ha podido avisar a quien organiza: {error}"))
        })),
    }
}

/// Contesta a una invitacion recibida por correo. `Ok` lleva un aviso si algo ha quedado a medias.
pub fn answer_invitation(account: &MailAccount, invitation: &Invitation, response: EventResponse) -> Result<Option<String>, String> {
    let backend = calendar_backend(account);
    if !invitation.event_id.is_empty() {
        oauth::require_calendar_write(account)?;
        return explain(account, graph::answer_invitation(account, &invitation.event_id, response)).map(|()| None);
    }
    if backend == Some(Backend::Google) {
        oauth::require_calendar_write(account)?;
        return explain(account, gmail::answer_invitation(account, &invitation.uid, response)).map(|()| None);
    }
    let mut warning = None;
    if backend == Some(Backend::CalDav) {
        match caldav::answer_invitation(account, invitation, response) {
            Ok(true) => return Ok(None),
            Ok(false) => {}
            Err(error) => warning = Some(format!("Respuesta enviada, pero no se ha guardado en tu calendario: {error}")),
        }
    }
    mail_event_reply(account, &invitation.source, &invitation.organizer_email, &invitation.title, response)?;
    Ok(warning)
}

/// Avisa por correo a quien organiza, cuando el calendario no lo hace.
fn mail_event_reply(account: &MailAccount, source: &str, organizer: &str, title: &str, response: EventResponse) -> Result<(), String> {
    let calendar = ical::edit::reply(source, account.from_address(), &account.display_name, response, chrono::Utc::now())?;
    let (subject, text) = match response {
        EventResponse::Accept => ("Aceptada", "He aceptado la invitación."),
        EventResponse::Tentative => ("Provisional", "Quizá asista; aún no lo sé seguro."),
        EventResponse::Decline => ("Rechazada", "No podré asistir."),
    };
    let subject = format!("{subject}: {title}");
    let reply = smtp::EventReply { to: organizer, subject: &subject, text, calendar: &calendar };
    match account.provider {
        AccountProvider::Gmail => explain(account, gmail::send_event_reply(account, &reply)),
        AccountProvider::ImapSmtp => explain(account, smtp::send_event_reply(account, &password_for(account)?, &reply)),
        AccountProvider::Microsoft365 => Err("Microsoft solo contesta las citas de su propio calendario.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Crea, cambia y borra citas sin invitados en el calendario de la primera cuenta que lo permita:
    /// `cargo test -- --ignored live_calendar --nocapture`. Borra lo que crea aunque algo falle.
    #[test]
    #[ignore]
    fn live_calendar_events_can_be_changed() {
        use crate::model::EventTimes;
        use crate::quick_add::{Frequency, Recurrence};
        let settings = crate::storage::load_user_settings();
        let first = chrono::Local::now().date_naive() + chrono::Duration::days(45);
        let title = format!("Prueba de Pulse Mail {}", chrono::Local::now().timestamp());
        let found = settings.accounts.iter().enumerate().filter(|(_, account)| supports_calendar(account)).find_map(|(index, account)| {
            match writable_calendar(account).and_then(|_| calendar_range(account, first, first)) {
                Ok((calendars, _)) => calendars
                    .into_iter()
                    .find(|calendar| calendar.can_edit && calendar.is_default)
                    .map(|calendar| (index, account.clone(), calendar)),
                Err(error) => {
                    println!("cuenta {}: {error}", index + 1);
                    None
                }
            }
        });
        let (index, account, calendar) = found.expect("ninguna cuenta permite escribir en su calendario");
        println!("cuenta {}: {:?}", index + 1, account.provider);
        let ours = || -> Vec<CalendarEvent> {
            let (_, events) = calendar_range(&account, first, first + chrono::Duration::days(10)).expect("lectura");
            let mut events: Vec<_> = events.into_iter().filter(|event| event.title.starts_with(&title)).collect();
            events.sort_by_key(|event| event.start_epoch);
            events
        };
        let wait = |what: &str, done: &dyn Fn(&[CalendarEvent]) -> bool| {
            let mut last = Vec::new();
            for _ in 0..8 {
                last = ours();
                if done(&last) {
                    println!("ok: {what}");
                    return last;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            panic!("no se ha visto: {what}; quedan {}", last.len());
        };
        let at = |day: i64, hour: u32| (first + chrono::Duration::days(day)).and_hms_opt(hour, 0, 0).expect("hora");
        let new = |recurrence| NewEvent {
            title: title.clone(),
            start: at(0, 10),
            end: at(0, 11),
            all_day: false,
            location: "Sala 1".into(),
            notes: "Notas; de prueba".into(),
            recurrence,
        };
        let steps = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            create_event(&account, &calendar.id, &new(None)).expect("crear");
            let event = wait("cita creada", &|events| events.len() == 1).remove(0);
            assert!(event.can_edit && event.attendees.is_empty());
            let times = EventTimes { start: at(1, 16), end: at(1, 18), all_day: false };
            let change = EventChange { title: Some(format!("{title} cambiada; ñ")), location: Some("Sala 2".into()), times: Some(times), guests: None };
            update_event(&account, &event, &change, EventScope::One).expect("cambiar");
            let expected = at(1, 16).and_local_timezone(chrono::Local).earliest().expect("hora").timestamp();
            let event = wait("cita cambiada y movida", &|events| {
                matches!(events, [event] if event.title.ends_with("cambiada; ñ") && event.location == "Sala 2"
                    && event.start_epoch == Some(expected) && event.end_epoch == Some(expected + 7200))
            })
            .remove(0);
            delete_event(&account, &event, EventScope::One).expect("borrar");
            wait("cita borrada", &|events| events.is_empty());

            let daily = Recurrence {
                frequency: Frequency::Daily,
                interval: 1,
                weekdays: Vec::new(),
                until: Some(first + chrono::Duration::days(2)),
            };
            create_event(&account, &calendar.id, &new(Some(daily))).expect("crear serie");
            let series = wait("serie de tres citas", &|events| events.len() == 3);
            delete_event(&account, &series[1], EventScope::One).expect("borrar una");
            let series = wait("borrada solo una cita de la serie", &|events| events.len() == 2);
            let change = EventChange { title: Some(format!("{title} serie")), ..EventChange::default() };
            update_event(&account, &series[0], &change, EventScope::Series).expect("cambiar serie");
            let series = wait("serie renombrada", &|events| events.len() == 2 && events.iter().all(|event| event.title.ends_with(" serie")));
            delete_event(&account, &series[0], EventScope::Series).expect("borrar serie");
            wait("serie borrada", &|events| events.is_empty());
        }));
        for event in ours() {
            let scope = if event.recurring { EventScope::Series } else { EventScope::One };
            println!("limpieza: {:?}", delete_event(&account, &event, scope));
        }
        assert!(ours().is_empty(), "han quedado citas de prueba");
        steps.expect("algún paso ha fallado");
    }

    #[test]
    fn folders_sort_by_role_then_name() {
        let folder = |name: &str, role| MailFolder {
            id: name.to_string(),
            name: name.to_string(),
            role,
            ..MailFolder::default()
        };
        let sorted = sort_folders(vec![
            folder("zeta", FolderRole::Other),
            folder("Papelera", FolderRole::Trash),
            folder("alfa", FolderRole::Other),
            folder("Entrada", FolderRole::Inbox),
        ]);
        let names: Vec<&str> = sorted.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, vec!["Entrada", "Papelera", "alfa", "zeta"]);
    }

    #[test]
    fn each_account_chooses_who_keeps_its_tasks_and_calendar() {
        let account = |provider, host: &str| MailAccount { provider, imap_host: host.to_string(), ..MailAccount::default() };
        let backends = |account: &MailAccount| (calendar_backend(account), tasks_backend(account));
        let microsoft = account(AccountProvider::Microsoft365, "");
        assert_eq!(backends(&microsoft), (Some(Backend::Microsoft), Some(Backend::Microsoft)));
        assert_eq!(backends(&account(AccountProvider::Gmail, "")), (Some(Backend::Google), Some(Backend::Google)));
        assert_eq!(backends(&account(AccountProvider::ImapSmtp, "imap.fastmail.com")), (Some(Backend::CalDav), Some(Backend::CalDav)));
        // Ni Apple ni Google dan sus tareas por CalDAV.
        assert_eq!(backends(&account(AccountProvider::ImapSmtp, "imap.mail.me.com")), (Some(Backend::CalDav), None));
        assert_eq!(backends(&account(AccountProvider::ImapSmtp, "imap.gmail.com")), (Some(Backend::CalDav), None));
        assert_eq!(backends(&account(AccountProvider::ImapSmtp, "imap.empresa.example")), (None, None));
        let shared = MailAccount { shared_mailbox: true, ..microsoft.clone() };
        assert_eq!(backends(&shared), (None, None));

        // El correo en Microsoft, las tareas en un servidor propio y sus contactos donde estaban.
        let mixed = MailAccount { tasks_source: ServiceSource::CalDav, ..microsoft.clone() };
        assert_eq!(backends(&mixed), (Some(Backend::Microsoft), Some(Backend::CalDav)));
        assert!(supports_contacts(&mixed));
        let local = MailAccount { tasks_source: ServiceSource::ThisPc, calendar_source: ServiceSource::None, ..microsoft };
        assert_eq!(backends(&local), (None, Some(Backend::ThisPc)));
    }

    #[test]
    fn caldav_uses_the_mail_password_only_for_password_accounts() {
        let mut account = MailAccount { id: "test-caldav-secret".to_string(), ..MailAccount::default() };
        remember_session_password(&account.id, "correo");
        assert_eq!(caldav_password_for(&account).as_deref(), Ok("correo"));
        account.provider = AccountProvider::Microsoft365;
        assert!(caldav_password_for(&account).is_err());
        remember_session_caldav_password(&account.id, "propia");
        assert_eq!(caldav_password_for(&account).as_deref(), Ok("propia"));
        forget_session_secrets(&account.id);
    }

    #[test]
    fn gmail_does_not_get_a_duplicate_sent_copy() {
        let mut account = MailAccount {
            smtp_host: "smtp.gmail.com".to_string(),
            ..MailAccount::default()
        };
        assert!(provider_saves_sent_copy(&account));
        account.smtp_host = "smtp.fastmail.com".to_string();
        assert!(!provider_saves_sent_copy(&account));
    }

    #[test]
    fn session_password_overrides_and_can_be_forgotten() {
        let account = MailAccount {
            id: "test-session-secret".to_string(),
            ..MailAccount::default()
        };
        assert!(password_for(&account).is_err());
        remember_session_password(&account.id, "abc");
        assert_eq!(password_for(&account).as_deref(), Ok("abc"));
        forget_session_secrets(&account.id);
        assert!(password_for(&account).is_err());
    }
}
