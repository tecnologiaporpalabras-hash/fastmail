//! Microsoft 365 y Outlook.com: API de Microsoft Graph. El inicio de sesion esta en `oauth`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine as _;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone, Utc};
use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::{Conversation, MessagePage, QueuedMoveError, ServerSearchPage, oauth, relocated_message};
use crate::model::{
    AttachmentInfo, CalendarEvent, CalendarInfo, ContactCard, Draft, EventAttendee, EventChange, EventResponse, EventScope, Invitation, NewEvent, FolderRole, GraphCursor, MailAccount, MailFolder, MailMessage, TaskItem, TaskList,
    MessageBody, parse_recipients, recipient_address, recipient_name,
};
use crate::services::normalize_newlines;
use crate::services::mail_search::{MailSearch, SearchField};

const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";
const DELTA_EXPIRED: &str = "El punto de sincronización de Microsoft ha caducado.";
const MESSAGE_FIELDS: &str = "id,from,toRecipients,ccRecipients,replyTo,subject,receivedDateTime,isRead,isDraft,flag,hasAttachments,bodyPreview,inferenceClassification,internetMessageId,conversationId,internetMessageHeaders";
const UPLOAD_SESSION_THRESHOLD: u64 = 3 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 150 * 1024 * 1024;
const UPLOAD_CHUNK_BYTES: usize = 10 * 320 * 1024;
const WELL_KNOWN_FOLDERS: [(&str, FolderRole); 6] = [
    ("inbox", FolderRole::Inbox),
    ("sentitems", FolderRole::Sent),
    ("drafts", FolderRole::Drafts),
    ("archive", FolderRole::Archive),
    ("deleteditems", FolderRole::Trash),
    ("junkemail", FolderRole::Junk),
];

// Agente HTTPS compartido con native-tls: ring no compila en aarch64-pc-windows-msvc.
// Las raíces son las del almacén de Windows: con las de WebPki (las de ureq por defecto) Schannel
// rechaza cadenas válidas como la de Google («unable to find any user-specified roots»).
static HTTPS_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

pub fn https_agent() -> &'static ureq::Agent {
    HTTPS_AGENT.get_or_init(|| {
        ureq::config::Config::builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .max_redirects(0)
            // CalDAV usa PROPFIND y REPORT.
            .allow_non_standard_methods(true)
            .timeout_global(Some(Duration::from_secs(120)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .build()
            .new_agent()
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub display_name: String,
    pub address: String,
}

/// Datos de la persona que acaba de iniciar sesion.
pub fn fetch_profile(access_token: &str) -> Result<Profile, String> {
    let profile = Client::new(GRAPH_BASE, access_token).get_json("/me")?;
    Ok(profile_from_json(&profile))
}

fn profile_from_json(value: &Value) -> Profile {
    let non_empty = |key: &str| value[key].as_str().filter(|text| !text.trim().is_empty());
    Profile {
        display_name: non_empty("displayName").unwrap_or_default().to_string(),
        address: non_empty("mail")
            .or_else(|| non_empty("userPrincipalName"))
            .unwrap_or_default()
            .to_string(),
    }
}

/// Comprueba, antes de crear la cuenta, que quien ha iniciado sesion puede abrir el buzon compartido.
pub fn check_shared_mailbox(account: &MailAccount, access_token: &str) -> Result<(), String> {
    open_shared_inbox(&Client::with_mailbox(GRAPH_BASE, access_token, account))
}

/// Sin permiso, Exchange dice a veces que la bandeja no existe: aqui significa lo mismo.
fn open_shared_inbox(client: &Client) -> Result<(), String> {
    match client.get_json("/me/mailFolders/inbox?$select=id") {
        Ok(_) => Ok(()),
        Err(error) if error.contains("ItemNotFound") => Err(format!("ErrorAccessDenied ({error})")),
        Err(error) => Err(error),
    }
}

pub fn list_folders(account: &MailAccount) -> Result<Vec<MailFolder>, String> {
    Client::for_account(account)?.list_folders()
}

pub fn fetch_page(
    account: &MailAccount,
    folder: &MailFolder,
    offset: u32,
    limit: u32,
) -> Result<MessagePage, String> {
    Client::for_account(account)?.fetch_page(folder, offset, limit)
}

pub fn fetch_body(account: &MailAccount, message: &MailMessage) -> Result<MessageBody, String> {
    Client::for_account(account)?.fetch_body(message)
}

pub fn search_messages(
    account: &MailAccount, folders: &[MailFolder], query: &MailSearch, limit: usize,
) -> Result<ServerSearchPage, String> {
    Client::for_account(account)?.search_messages(folders, query, limit)
}

pub fn fetch_conversation(
    account: &MailAccount, folders: &[MailFolder], anchor: &MailMessage, canceled: impl Fn() -> bool,
) -> Result<Conversation, String> {
    Client::for_account(account)?.fetch_conversation(folders, anchor, canceled)
}

fn graph_search_expression(query: &MailSearch) -> String {
    let mut clauses = Vec::new();
    for term in &query.terms {
        let text = &term.value;
        let value = if text.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '@' | '.' | '_' | '-'))
            && !["AND", "OR", "NOT", "NEAR", "ONEAR"].iter().any(|operator| text.eq_ignore_ascii_case(operator))
        {
            text.to_string()
        } else {
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
        };
        let field = match term.field {
            SearchField::Any => "",
            SearchField::Sender => "from:",
            SearchField::Recipient => "recipients:",
            SearchField::Subject => "subject:",
            SearchField::Body => "body:",
            SearchField::Attachment => "attachment:",
        };
        clauses.push(format!("{field}{value}"));
    }
    if let Some(attached) = query.attachments {
        clauses.push(format!("hasAttachments:{attached}"));
    }
    for (symbol, date) in [(">=", query.after), ("<", query.before)] {
        if let Some(date) = date.and_then(|timestamp| DateTime::from_timestamp(timestamp, 0)) {
            clauses.push(format!("received{symbol}{}", date.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)));
        }
    }
    // OData envuelve la expresión. Las comillas internas forman parte de KQL.
    let expression = clauses.join(" AND ").replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{expression}\"")
}

pub fn fetch_raw(account: &MailAccount, message: &MailMessage) -> Result<Vec<u8>, String> {
    let path = format!("/me/messages/{}/$value", encode(&message.remote_id));
    Client::for_account(account)?.download_binary(&path, 200 * 1024 * 1024)
}

pub struct MessageDelta {
    pub updated: Vec<MailMessage>,
    pub removed: HashSet<String>,
    pub cursor: GraphCursor,
}

pub fn fetch_delta(
    account: &MailAccount,
    folder: &MailFolder,
    cursor: &GraphCursor,
    cached: &[MailMessage],
) -> Result<Option<MessageDelta>, String> {
    Client::for_account(account)?.fetch_delta(folder, cursor, cached)
}

pub fn refresh_older(account: &MailAccount, folder: &MailFolder, older: &[MailMessage]) -> Result<super::OlderChanges, String> {
    Client::for_account(account)?.refresh_older(folder, older)
}

pub fn download_attachment(
    account: &MailAccount,
    message: &MailMessage,
    attachment_id: &str,
) -> Result<Vec<u8>, String> {
    Client::for_account(account)?.download_attachment(message, attachment_id)
}

pub fn set_read(account: &MailAccount, message: &MailMessage, read: bool) -> Result<(), String> {
    Client::for_account(account)?.set_read(message, read)
}

pub fn move_message(
    account: &MailAccount,
    message: &MailMessage,
    target_id: &str,
) -> Result<(), String> {
    Client::for_account(account)?.move_to(message, target_id).map(drop)
}

pub fn set_flagged(account: &MailAccount, message: &MailMessage, flagged: bool) -> Result<(), String> {
    let status = if flagged { "flagged" } else { "notFlagged" };
    Client::for_account(account)?
        .request("PATCH", &format!("/me/messages/{}", encode(&message.remote_id)), Some(json!({"flag": {"flagStatus": status}})))
        .map(drop)
}

pub fn apply_queued_move(account: &MailAccount, message: &MailMessage, target: &MailFolder) -> Result<Option<MailMessage>, QueuedMoveError> {
    let client = Client::for_account(account).map_err(QueuedMoveError::Retry)?;
    client.apply_queued_move(message, target)
}

pub fn delete_permanently(account: &MailAccount, message: &MailMessage) -> Result<(), String> {
    Client::for_account(account)?
        .request("DELETE", &format!("/me/messages/{}", encode(&message.remote_id)), None)
        .map(drop)
}

pub fn send(account: &MailAccount, draft: &Draft) -> Result<(), String> {
    Client::for_account(account)?.send(draft)
}

pub fn list_tasks(account: &MailAccount) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
    Client::for_account(account)?.list_tasks()
}

pub fn add_task(
    account: &MailAccount,
    list_id: &str,
    title: &str,
    due: Option<chrono::NaiveDate>,
) -> Result<TaskItem, String> {
    Client::for_account(account)?.add_task(list_id, title, due)
}

pub fn set_task_completed(account: &MailAccount, task: &TaskItem, completed: bool) -> Result<(), String> {
    Client::for_account(account)?.set_task_completed(task, completed)
}

pub fn delete_task(account: &MailAccount, task: &TaskItem) -> Result<(), String> {
    Client::for_account(account)?.delete_task(task)
}

pub fn list_contacts(account: &MailAccount) -> Result<Vec<ContactCard>, String> {
    Client::for_account(account)?.list_contacts()
}

pub fn contact_photo(account: &MailAccount, contact_id: &str) -> Result<Option<Vec<u8>>, String> {
    Client::for_account(account)?.contact_photo(contact_id)
}

fn task_from_json(list_id: &str, value: &Value) -> TaskItem {
    TaskItem {
        id: value["id"].as_str().unwrap_or_default().to_string(),
        list_id: list_id.to_string(),
        title: value["title"].as_str().unwrap_or_default().to_string(),
        completed: value["status"].as_str() == Some("completed"),
        due: value["dueDateTime"]["dateTime"].as_str().and_then(crate::planner::parse_day),
    }
}

fn contact_from_json(value: &Value) -> ContactCard {
    let emails = value["emailAddresses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["address"].as_str())
        .map(str::to_string)
        .collect();
    let mut phones: Vec<String> = Vec::new();
    for key in ["businessPhones", "homePhones"] {
        phones.extend(value[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
    }
    phones.extend(value["mobilePhone"].as_str().map(str::to_string));
    ContactCard {
        id: value["id"].as_str().unwrap_or_default().to_string(),
        name: value["displayName"].as_str().unwrap_or_default().to_string(),
        company: value["companyName"].as_str().unwrap_or_default().to_string(),
        emails,
        phones,
    }
}

/// Calendarios de la cuenta y sus eventos entre dos dias locales, el ultimo excluido.
pub fn calendar_range(
    account: &MailAccount,
    first: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<(Vec<CalendarInfo>, Vec<CalendarEvent>), String> {
    let local_start = |date: chrono::NaiveDate| {
        Local
            .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap_or_default())
            .earliest()
            .map(|value| value.with_timezone(&Utc))
            .unwrap_or_else(Utc::now)
    };
    let client = Client::for_account(account)?;
    let calendars = client.list_calendars(&account.id)?;
    let mut events = Vec::new();
    for calendar in &calendars {
        events.extend(client.calendar_view(calendar, local_start(first), local_start(end))?);
    }
    Ok((calendars, events))
}

pub fn create_event(account: &MailAccount, calendar_id: &str, event: &NewEvent) -> Result<(), String> {
    Client::for_account(account)?.create_event(calendar_id, event, &windows_time_zone())
}

/// Microsoft avisa por su cuenta a los invitados de un cambio, una anulacion o una respuesta.
pub fn update_event(account: &MailAccount, event: &CalendarEvent, change: &EventChange, scope: EventScope) -> Result<(), String> {
    Client::for_account(account)?.update_event(event, change, scope, &windows_time_zone())
}

pub fn delete_event(account: &MailAccount, event: &CalendarEvent, scope: EventScope) -> Result<(), String> {
    Client::for_account(account)?.delete_event(event, scope)
}

pub fn respond_event(account: &MailAccount, event: &CalendarEvent, response: EventResponse) -> Result<(), String> {
    Client::for_account(account)?.respond(&event_path(event, EventScope::Series), response)
}

pub fn answer_invitation(account: &MailAccount, event_id: &str, response: EventResponse) -> Result<(), String> {
    Client::for_account(account)?.respond(&format!("/me/events/{}", encode(event_id)), response)
}

/// Zona horaria de Windows («Romance Standard Time»), que Graph acepta tal cual. Con ella, una
/// cita semanal a las 9:00 sigue a las 9:00 tras el cambio de hora; en UTC se moveria una hora.
fn windows_time_zone() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
        let wide = |text: &str| text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let key = wide(r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation");
        let name = wide("TimeZoneKeyName");
        let mut buffer = [0u16; 128];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: claves terminadas en cero y un bufer con su tamaño en bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status == 0 {
            let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
            let zone = String::from_utf16_lossy(&buffer[..length]);
            if !zone.trim().is_empty() {
                return zone;
            }
        }
    }
    "UTC".to_string()
}

/// Codifica lo que va en una URL: los espacios sin codificar invalidan la peticion.
fn encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn format_recipient(value: &Value) -> String {
    let address = value["emailAddress"]["address"].as_str().unwrap_or_default().trim();
    let name = value["emailAddress"]["name"].as_str().unwrap_or_default().trim();
    match (name.is_empty() || name == address, address.is_empty()) {
        (_, true) => name.to_string(),
        (true, false) => address.to_string(),
        (false, false) if name.contains([',', ';']) => format!("\"{name}\" <{address}>"),
        (false, false) => format!("{name} <{address}>"),
    }
}

fn format_recipient_list(value: &Value) -> String {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(format_recipient)
                .filter(|item| !item.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// PidTagLastVerbExecuted: la ultima accion de Outlook sobre el mensaje (responder, reenviar…).
const LAST_VERB: &str = "Integer 0x1081";

fn verbs_expand() -> String {
    format!("$expand={}", encode(&format!("singleValueExtendedProperties($filter=id eq '{LAST_VERB}')")))
}

/// `(respondido, reenviado)` segun la ultima accion; `None` si la respuesta no trae la propiedad.
fn last_verb(value: &Value) -> Option<(bool, bool)> {
    let properties = value.get("singleValueExtendedProperties")?.as_array()?;
    let verb = properties
        .iter()
        .find(|property| property["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(LAST_VERB)))
        .and_then(|property| property["value"].as_str())
        .and_then(|value| value.trim().parse::<u32>().ok());
    // 102 responder, 103 responder a todos, 104 reenviar (MS-OXOMSG).
    Some(match verb {
        Some(102 | 103) => (true, false),
        Some(104) => (false, true),
        _ => (false, false),
    })
}

fn message_from_json(value: &Value, folder_id: &str, is_inbox: bool) -> MailMessage {
    let sender = format_recipient(&value["from"]);
    let subject = value["subject"].as_str().unwrap_or_default().trim();
    let header = |name: &str| {
        value["internetMessageHeaders"].as_array().into_iter().flatten()
            .find(|header| header["name"].as_str().is_some_and(|key| key.eq_ignore_ascii_case(name)))
            .and_then(|header| header["value"].as_str()).unwrap_or_default().trim()
    };
    let submitted = header("Auto-Submitted");
    let (answered, forwarded) = last_verb(value).unwrap_or_default();
    MailMessage {
        id: value["id"].as_str().unwrap_or_default().to_string(),
        remote_id: value["id"].as_str().unwrap_or_default().to_string(),
        folder_id: folder_id.to_string(),
        sender: if sender.is_empty() { "Remitente desconocido".to_string() } else { sender },
        to: format_recipient_list(&value["toRecipients"]),
        cc: format_recipient_list(&value["ccRecipients"]),
        reply_to: format_recipient_list(&value["replyTo"]),
        subject: if subject.is_empty() { "(Sin asunto)".to_string() } else { subject.to_string() },
        preview: value["bodyPreview"].as_str().unwrap_or_default().trim().to_string(),
        date_epoch: value["receivedDateTime"]
            .as_str()
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|date| date.timestamp())
            .unwrap_or_default(),
        unread: !value["isRead"].as_bool().unwrap_or(true),
        is_draft: value["isDraft"].as_bool().unwrap_or_default(),
        flagged: value["flag"]["flagStatus"].as_str() == Some("flagged"),
        answered,
        forwarded,
        has_attachments: value["hasAttachments"].as_bool().unwrap_or(false),
        category: if is_inbox {
            value["inferenceClassification"].as_str().unwrap_or_default().to_string()
        } else {
            String::new()
        },
        message_id: value["internetMessageId"].as_str().unwrap_or_default().to_string(),
        conversation_id: value["conversationId"].as_str().unwrap_or_default().to_string(),
        references: header("References").to_string(),
        in_reply_to: header("In-Reply-To").to_string(),
        list_unsubscribe: !header("List-Unsubscribe").is_empty(),
        list_id: header("List-Id").to_string(),
        auto_submitted: !submitted.is_empty() && !submitted.eq_ignore_ascii_case("no"),
        bulk: matches!(header("Precedence").to_ascii_lowercase().as_str(), "bulk" | "list" | "junk"),
        auth: crate::scam::sender_auth(header("Authentication-Results")),
        ..MailMessage::default()
    }
}

fn message_from_delta(item: &Value, folder: &MailFolder, previous: Option<&MailMessage>) -> MailMessage {
    let mut message = message_from_json(item, &folder.id, folder.role == FolderRole::Inbox);
    if let Some(previous) = previous {
        macro_rules! keep_missing {
            ($($field:ident => $key:literal),+ $(,)?) => {
                $(if item.get($key).is_none() {
                    message.$field = previous.$field.clone();
                })+
            };
        }
        keep_missing!(
            sender => "from", to => "toRecipients", cc => "ccRecipients", reply_to => "replyTo",
            subject => "subject", preview => "bodyPreview", date_epoch => "receivedDateTime",
            unread => "isRead", is_draft => "isDraft", flagged => "flag", has_attachments => "hasAttachments", category => "inferenceClassification",
            message_id => "internetMessageId", conversation_id => "conversationId",
            references => "internetMessageHeaders", in_reply_to => "internetMessageHeaders",
            list_unsubscribe => "internetMessageHeaders", list_id => "internetMessageHeaders",
            auto_submitted => "internetMessageHeaders", bulk => "internetMessageHeaders",
            auth => "internetMessageHeaders",
            answered => "singleValueExtendedProperties", forwarded => "singleValueExtendedProperties",
        );
    }
    message
}

fn recipients_json(list: &str) -> Value {
    Value::Array(
        parse_recipients(list)
            .iter()
            .map(|recipient| {
                let name = recipient_name(recipient);
                let address = recipient_address(recipient);
                if name.is_empty() {
                    json!({"emailAddress": {"address": address}})
                } else {
                    json!({"emailAddress": {"address": address, "name": name}})
                }
            })
            .collect(),
    )
}

fn message_json(draft: &Draft) -> Value {
    let body = if draft.body_html.trim().is_empty() {
        json!({"contentType": "Text", "content": normalize_newlines(&draft.body)})
    } else {
        let (html, _) = crate::html::extract_data_images(&draft.body_html);
        json!({"contentType": "HTML", "content": crate::html::outgoing(&html)})
    };
    let mut message = json!({
        "subject": draft.subject.trim(),
        "body": body,
        "toRecipients": recipients_json(&draft.to),
        "ccRecipients": recipients_json(&draft.cc),
        "bccRecipients": recipients_json(&draft.bcc),
    });
    if !draft.priority.is_empty() {
        message["importance"] = json!(draft.priority);
    }
    if draft.read_receipt {
        message["isReadReceiptRequested"] = json!(true);
    }
    if draft.delivery_receipt {
        message["isDeliveryReceiptRequested"] = json!(true);
    }
    if draft.auto_reply {
        // Graph solo admite cabeceras propias que empiecen por X-: Auto-Submitted no se puede poner.
        message["internetMessageHeaders"] = json!([{"name": "X-Auto-Response-Suppress", "value": "All"}]);
    }
    message
}

/// Las imagenes del editor viajan como adjuntos en linea, referenciados por `cid:` en el cuerpo.
fn inline_attachments_json(draft: &Draft) -> Vec<Value> {
    let (_, images) = crate::html::extract_data_images(&draft.body_html);
    images
        .into_iter()
        .map(|image| {
            json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": image.content_id,
                "contentType": image.mime,
                "contentId": image.content_id,
                "isInline": true,
                "contentBytes": base64::engine::general_purpose::STANDARD.encode(image.bytes),
            })
        })
        .collect()
}

struct FileAttachment<'a> {
    path: &'a Path,
    size: u64,
}

impl FileAttachment<'_> {
    fn name(&self) -> &str {
        self.path.file_name().and_then(|value| value.to_str()).unwrap_or("adjunto")
    }

    fn as_json(&self) -> Result<Value, String> {
        let file = std::fs::File::open(self.path)
            .map_err(|error| format!("No se pudo leer el adjunto {}: {error}", self.name()))?;
        let mut contents = Vec::new();
        file.take(self.size + 1).read_to_end(&mut contents)
            .map_err(|error| format!("No se pudo leer el adjunto {}: {error}", self.name()))?;
        if contents.len() as u64 != self.size {
            return Err(format!("El adjunto {} cambió al preparar el envío.", self.name()));
        }
        Ok(json!({
            "@odata.type": "#microsoft.graph.fileAttachment",
            "name": self.name(),
            "contentBytes": base64::engine::general_purpose::STANDARD.encode(contents),
        }))
    }
}

fn prepare_files(paths: &[String]) -> Result<Vec<FileAttachment<'_>>, String> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let metadata = std::fs::metadata(path)
            .map_err(|error| format!("No se pudo leer el adjunto {path}: {error}"))?;
        let file = FileAttachment { path: Path::new(path), size: metadata.len() };
        if !metadata.is_file() || file.size > MAX_FILE_BYTES {
            return Err(format!("El adjunto {} debe ser un archivo de hasta 150 MB.", file.name()));
        }
        files.push(file);
    }
    Ok(files)
}

/// Color de Graph cuando el calendario no tiene `hexColor`.
fn calendar_color(value: &Value) -> String {
    if let Some(hex) = value["hexColor"].as_str().filter(|hex| hex.len() == 7 && hex.starts_with('#')) {
        return hex.to_uppercase();
    }
    match value["color"].as_str().unwrap_or_default() {
        "lightBlue" => "#0F6CBD",
        "lightGreen" => "#107C10",
        "lightOrange" => "#CA5010",
        "lightGray" => "#5C5C5C",
        "lightYellow" => "#986F0B",
        "lightTeal" => "#038387",
        "lightPink" => "#C239B3",
        "lightBrown" => "#8E562E",
        "lightRed" => "#C42B1C",
        _ => "",
    }
    .to_string()
}

fn calendar_from_json(account_id: &str, value: &Value) -> CalendarInfo {
    CalendarInfo {
        id: value["id"].as_str().unwrap_or_default().to_string(),
        account_id: account_id.to_string(),
        name: value["name"].as_str().unwrap_or("Calendario").to_string(),
        color: calendar_color(value),
        can_edit: value["canEdit"].as_bool().unwrap_or(false),
        is_default: value["isDefaultCalendar"].as_bool().unwrap_or(false),
    }
}

fn event_from_json(value: &Value, calendar: &CalendarInfo) -> CalendarEvent {
    // Se pide en UTC con `Prefer`: aqui se convierte a la hora local del equipo.
    let parse = |key: &str| -> Option<DateTime<Local>> {
        let text = value[key]["dateTime"].as_str()?;
        let naive = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f").ok()?;
        Some(Utc.from_utc_datetime(&naive).with_timezone(&Local))
    };
    let start = parse("start");
    let end = parse("end");
    let is_all_day = value["isAllDay"].as_bool().unwrap_or(false);
    // Los de todo el dia son fechas sin zona: pasarlos a la hora local podria cambiarles el dia.
    let day = |key: &str| -> Option<i64> {
        let date = crate::planner::parse_day(value[key]["dateTime"].as_str()?)?;
        Some(crate::planner::local_midnight(date))
    };
    let (start_epoch, end_epoch) = if is_all_day {
        (day("start"), day("end"))
    } else {
        (start.map(|date| date.timestamp()), end.map(|date| date.timestamp()))
    };
    let time = super::events::time_text(start_epoch, end_epoch, is_all_day);
    let text_or = |pointer: &str, fallback: &str| {
        value
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(fallback)
            .to_string()
    };
    let attendees = value["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| EventAttendee {
            name: item["emailAddress"]["name"].as_str().unwrap_or_default().to_string(),
            email: item["emailAddress"]["address"].as_str().unwrap_or_default().to_string(),
            response: item["status"]["response"].as_str().unwrap_or("none").to_string(),
            kind: item["type"].as_str().unwrap_or("required").to_string(),
        })
        .collect();
    let is_organizer = value["isOrganizer"].as_bool().unwrap_or(true);
    let has_guests = value["attendees"].as_array().is_some_and(|list| !list.is_empty());
    let cancelled = value["isCancelled"].as_bool().unwrap_or(false);
    let organizer = match (value["organizer"]["emailAddress"]["name"].as_str(), value["organizer"]["emailAddress"]["address"].as_str()) {
        (Some(name), _) if !name.trim().is_empty() => name.to_string(),
        (_, Some(address)) => address.to_string(),
        _ => String::new(),
    };
    let mut notes = super::events::clip_notes(value["body"]["content"].as_str().unwrap_or_default());
    if notes.is_empty() {
        notes = super::events::clip_notes(value["bodyPreview"].as_str().unwrap_or_default());
    }
    let online_url = value["onlineMeeting"]["joinUrl"]
        .as_str()
        .or(value["onlineMeetingUrl"].as_str())
        .unwrap_or_default()
        .to_string();
    CalendarEvent {
        id: value["id"].as_str().unwrap_or_default().to_string(),
        title: text_or("/subject", "(Sin título)"),
        start_epoch,
        end_epoch,
        all_day: is_all_day,
        time,
        location: text_or("/location/displayName", ""),
        calendar: calendar.name.clone(),
        account_id: calendar.account_id.clone(),
        calendar_id: calendar.id.clone(),
        notes,
        organizer,
        organizer_email: value["organizer"]["emailAddress"]["address"].as_str().unwrap_or_default().to_string(),
        // Una copia de una cita sin invitados es del usuario aunque la creara otro programa.
        can_edit: calendar.can_edit && (is_organizer || !has_guests),
        can_respond: calendar.can_edit && !is_organizer && has_guests && !cancelled,
        my_response: if is_organizer { String::new() } else { own_response(value) },
        series_id: value["seriesMasterId"].as_str().unwrap_or_default().to_string(),
        attendees,
        online_url,
        web_link: value["webLink"].as_str().unwrap_or_default().to_string(),
        recurring: matches!(value["type"].as_str(), Some("occurrence" | "exception")) || value["seriesMasterId"].as_str().is_some_and(|id| !id.is_empty()),
        cancelled,
        show_as: value["showAs"].as_str().unwrap_or_default().to_string(),
    }
}

/// Lo contestado a una invitacion: vacio si aun no se ha contestado.
fn own_response(value: &Value) -> String {
    let response = value["responseStatus"]["response"].as_str().unwrap_or_default();
    EventResponse::from_id(response).map_or(String::new(), |response| response.id().to_string())
}

/// La cita de un correo de invitacion. `None` en las respuestas de otros invitados.
fn invitation_from_json(message: &Value) -> Option<Invitation> {
    let cancelled = match message["meetingMessageType"].as_str()? {
        "meetingRequest" => false,
        "meetingCancelled" | "meetingCanceled" => true,
        _ => return None,
    };
    let value = &message["event"];
    let event = event_from_json(value, &CalendarInfo { can_edit: true, ..CalendarInfo::default() });
    if event.id.is_empty() || value["isOrganizer"].as_bool() == Some(true) {
        return None;
    }
    Some(Invitation {
        uid: value["iCalUId"].as_str().unwrap_or_default().to_string(),
        title: event.title,
        start_epoch: event.start_epoch,
        end_epoch: event.end_epoch,
        all_day: event.all_day,
        location: event.location,
        organizer: event.organizer,
        organizer_email: event.organizer_email,
        recurring: event.recurring || value["type"].as_str() == Some("seriesMaster"),
        cancelled: cancelled || event.cancelled,
        response: event.my_response,
        // Se contesta a la serie entera, que es a lo que invitan.
        event_id: if event.series_id.is_empty() { event.id } else { event.series_id },
        source: String::new(),
    })
}

/// Cuerpo de `PATCH`: solo lo cambiado, para no pisar el resto ni repetir avisos.
fn change_json(change: &EventChange, time_zone: &str) -> Value {
    let mut body = json!({});
    if let Some(title) = &change.title {
        body["subject"] = json!(title.trim());
    }
    if let Some(location) = &change.location {
        body["location"] = json!({"displayName": location.trim()});
    }
    if let Some(times) = &change.times {
        let moment = |value: NaiveDateTime| json!({"dateTime": value.format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": time_zone});
        body["isAllDay"] = json!(times.all_day);
        body["start"] = moment(times.start);
        body["end"] = moment(times.end);
    }
    if let Some(guests) = &change.guests {
        // La lista entera: Microsoft invita a los nuevos y avisa a los que ya no estan.
        body["attendees"] = guests
            .iter()
            .map(|guest| {
                let name = if guest.name.trim().is_empty() { guest.email.trim() } else { guest.name.trim() };
                let kind = if guest.kind.is_empty() { "required" } else { guest.kind.as_str() };
                json!({"emailAddress": {"address": guest.email.trim(), "name": name}, "type": kind})
            })
            .collect();
    }
    body
}

/// Direccion de un evento, o de su serie entera.
fn event_path(event: &CalendarEvent, scope: EventScope) -> String {
    let id = if scope == EventScope::Series && !event.series_id.is_empty() { &event.series_id } else { &event.id };
    if event.calendar_id.is_empty() {
        format!("/me/events/{}", encode(id))
    } else {
        format!("/me/calendars/{}/events/{}", encode(&event.calendar_id), encode(id))
    }
}

/// Cuerpo de `POST /calendars/{id}/events`. Sin asistentes: invitar a alguien envia correo en su nombre.
fn new_event_json(event: &NewEvent, time_zone: &str) -> Value {
    use chrono::Datelike;
    let format = "%Y-%m-%dT%H:%M:%S";
    let mut body = json!({
        "subject": event.title,
        "isAllDay": event.all_day,
        "start": {"dateTime": event.start.format(format).to_string(), "timeZone": time_zone},
        "end": {"dateTime": event.end.format(format).to_string(), "timeZone": time_zone},
    });
    if !event.location.trim().is_empty() {
        body["location"] = json!({"displayName": event.location.trim()});
    }
    if !event.notes.trim().is_empty() {
        body["body"] = json!({"contentType": "text", "content": event.notes.trim()});
    }
    if let Some(rule) = &event.recurrence {
        use crate::quick_add::Frequency;
        let start = event.start.date();
        let day_name = |day: chrono::Weekday| {
            ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"][day.num_days_from_monday() as usize]
        };
        let pattern = match rule.frequency {
            Frequency::Daily => json!({"type": "daily", "interval": rule.interval}),
            Frequency::Weekly => {
                let days: Vec<&str> = if rule.weekdays.is_empty() {
                    vec![day_name(start.weekday())]
                } else {
                    rule.weekdays.iter().map(|day| day_name(*day)).collect()
                };
                json!({"type": "weekly", "interval": rule.interval, "daysOfWeek": days, "firstDayOfWeek": "monday"})
            }
            Frequency::Monthly => json!({"type": "absoluteMonthly", "interval": rule.interval, "dayOfMonth": start.day()}),
            Frequency::Yearly => {
                json!({"type": "absoluteYearly", "interval": rule.interval, "dayOfMonth": start.day(), "month": start.month()})
            }
        };
        let range = match rule.until {
            Some(until) => json!({"type": "endDate", "startDate": start.to_string(), "endDate": until.to_string()}),
            None => json!({"type": "noEnd", "startDate": start.to_string()}),
        };
        body["recurrence"] = json!({"pattern": pattern, "range": range});
    }
    body
}

struct Client {
    base: String,
    token: String,
    /// Direccion del buzon compartido sobre el que se actua; sin ella, el de quien ha entrado.
    mailbox: Option<String>,
}

impl Client {
    fn new(base: &str, token: &str) -> Self {
        Self { base: base.to_string(), token: token.to_string(), mailbox: None }
    }

    fn with_mailbox(base: &str, token: &str, account: &MailAccount) -> Self {
        let mailbox = account.shared_mailbox.then(|| account.email.trim().to_string());
        Self { mailbox, ..Self::new(base, token) }
    }

    fn for_account(account: &MailAccount) -> Result<Self, String> {
        Ok(Self::with_mailbox(GRAPH_BASE, &oauth::access_token(account)?, account))
    }

    /// Las rutas se escriben con `/me/`. En un buzon compartido todas van a `/users/<direccion>/`.
    fn url(&self, path: &str) -> String {
        // `@odata.nextLink` ya trae la URL completa.
        if path.starts_with("http") {
            return path.to_string();
        }
        match (&self.mailbox, path.strip_prefix("/me/")) {
            (Some(mailbox), Some(rest)) => format!("{}/users/{}/{rest}", self.base, encode(mailbox)),
            _ => format!("{}{path}", self.base),
        }
    }

    /// Enviado por `/users/<direccion>`, Exchange guarda la copia en los Enviados del buzon compartido.
    fn outgoing_json(&self, draft: &Draft) -> Value {
        let mut message = message_json(draft);
        if let Some(mailbox) = &self.mailbox {
            message["from"] = json!({"emailAddress": {"address": mailbox}});
        }
        message
    }

    fn get_json(&self, path: &str) -> Result<Value, String> {
        self.request("GET", path, None)
    }

    fn move_to(&self, message: &MailMessage, target: &str) -> Result<Value, String> {
        self.request("POST", &format!("/me/messages/{}/move", encode(&message.remote_id)),
            Some(json!({"destinationId": target})))
    }

    /// Si el mensaje ya no esta (lo movieron o borraron desde otro sitio, y al moverlo cambia de id)
    /// no queda nada que marcar: darlo por hecho evita reintentarlo en cada sincronizacion.
    fn set_read(&self, message: &MailMessage, read: bool) -> Result<(), String> {
        match self.request("PATCH", &format!("/me/messages/{}", encode(&message.remote_id)), Some(json!({"isRead": read}))) {
            Err(error) if !error.starts_with("ErrorItemNotFound:") => Err(error),
            _ => Ok(()),
        }
    }

    fn apply_queued_move(&self, message: &MailMessage, target: &MailFolder) -> Result<Option<MailMessage>, QueuedMoveError> {
        let path = format!("/me/mailFolders/{}/messages/{}/move",
            encode(&message.folder_id), encode(&message.remote_id));
        let payload = json!({"destinationId": target.id});
        let mut response = self.send_raw("POST", &path, Some(&payload), &[]).map_err(QueuedMoveError::Review)?;
        let status = response.status().as_u16();
        if status == 429 {
            return Err(QueuedMoveError::Retry("Microsoft limita las peticiones. Se retomará en otra sincronización.".into()));
        }
        let body = response.body_mut().read_to_string().map_err(|error| QueuedMoveError::Review(error.to_string()))?;
        let value = parse_graph_response(status, &body).map_err(QueuedMoveError::Review)?;
        if value["parentFolderId"].as_str().is_some_and(|id| id != target.id) {
            return Err(QueuedMoveError::Review("Microsoft devolvió una carpeta de destino distinta.".into()));
        }
        let Some(id) = value["id"].as_str().filter(|id| !id.is_empty()) else { return Ok(None) };
        let mut new = relocated_message(message, &target.id, id.to_string(), id.to_string());
        new.category = if target.role == FolderRole::Inbox {
            value["inferenceClassification"].as_str().unwrap_or_default().into()
        } else {
            String::new()
        };
        if let Some(read) = value["isRead"].as_bool() {
            new.unread = !read;
        }
        Ok(Some(new))
    }

    /// Ejecuta la peticion, respeta una vez el `Retry-After` de un 429 y traduce los errores de Graph.
    fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        self.request_with_headers(method, path, body, &[])
    }

    fn request_with_headers(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        headers: &[(&str, &str)],
    ) -> Result<Value, String> {
        for attempt in 0..2 {
            let mut response = self.send_raw(method, path, body.as_ref(), headers)?;
            let status = response.status().as_u16();
            if status == 429 && attempt == 0 {
                let wait = response
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(5)
                    .min(30);
                std::thread::sleep(Duration::from_secs(wait));
                continue;
            }
            let text = response.body_mut().read_to_string().map_err(|error| error.to_string())?;
            return parse_graph_response(status, &text);
        }
        Err("Microsoft limita las peticiones: prueba de nuevo en un momento.".to_string())
    }

    fn send_raw(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Result<ureq::http::Response<ureq::Body>, String> {
        let url = self.url(path);
        let auth = format!("Bearer {}", self.token);
        let result = match method {
            "GET" | "DELETE" => {
                let mut request = if method == "GET" { https_agent().get(&url) } else { https_agent().delete(&url) };
                request = request.header("Authorization", &auth);
                for (name, value) in headers {
                    request = request.header(*name, *value);
                }
                request.call()
            }
            _ => {
                let mut request = if method == "PATCH" { https_agent().patch(&url) } else { https_agent().post(&url) };
                request = request.header("Authorization", &auth);
                for (name, value) in headers {
                    request = request.header(*name, *value);
                }
                match body {
                    Some(body) => request.send_json(body),
                    None => request.header("Content-Length", "0").send_empty(),
                }
            }
        };
        result.map_err(|error| error.to_string())
    }

    fn get_paged(&self, first_path: &str) -> Result<Vec<Value>, String> {
        let mut items = Vec::new();
        let mut next = Some(first_path.to_string());
        while let Some(path) = next {
            let page = self.get_json(&path)?;
            items.extend(page["value"].as_array().cloned().unwrap_or_default());
            next = page["@odata.nextLink"].as_str().map(str::to_string);
        }
        Ok(items)
    }

    fn list_folders(&self) -> Result<Vec<MailFolder>, String> {
        const SELECT: &str = "id,displayName,unreadItemCount,totalItemCount,childFolderCount";
        let mut raw = self.get_paged(&format!("/me/mailFolders?$top=100&$select={SELECT}"))?;
        // Un nivel de subcarpetas, solo en las que declaran tenerlas.
        let parents: Vec<String> = raw
            .iter()
            .filter(|folder| folder["childFolderCount"].as_u64().unwrap_or(0) > 0)
            .filter_map(|folder| folder["id"].as_str().map(str::to_string))
            .collect();
        for parent in parents {
            raw.extend(self.get_paged(&format!(
                "/me/mailFolders/{}/childFolders?$top=100&$select={SELECT}",
                encode(&parent)
            ))?);
        }

        let mut folders: Vec<MailFolder> = raw
            .iter()
            .map(|folder| MailFolder {
                id: folder["id"].as_str().unwrap_or_default().to_string(),
                name: folder["displayName"].as_str().unwrap_or_default().to_string(),
                role: FolderRole::Other,
                unread: folder["unreadItemCount"].as_u64().unwrap_or(0) as u32,
                total: folder["totalItemCount"].as_u64().unwrap_or(0) as u32,
            })
            .collect();

        // Los nombres dependen del idioma de la cuenta; los alias bien conocidos no.
        for (well_known, role) in WELL_KNOWN_FOLDERS {
            let Ok(found) = self.get_json(&format!("/me/mailFolders/{well_known}?$select=id")) else {
                continue;
            };
            if let Some(id) = found["id"].as_str()
                && let Some(folder) = folders.iter_mut().find(|folder| folder.id == id)
            {
                folder.role = role;
                if let Some(label) = role.label() {
                    folder.name = label.to_string();
                }
            }
        }
        Ok(folders)
    }

    /// Pide tambien la ultima accion del mensaje; si Graph rechazara la ampliacion, repite sin ella.
    fn get_with_verbs(&self, path: &str) -> Result<Value, String> {
        self.get_json(&format!("{path}&{}", verbs_expand())).or_else(|error| {
            crate::storage::log_fault("graph-last-verb", &error);
            self.get_json(path)
        })
    }

    /// Ultima accion (respondido, reenviado) y marca de los 100 mensajes mas recientes de la carpeta.
    /// Los enlaces delta creados antes de pedir `flag` no la traen: asi tambien llega en ellos.
    fn recent_verbs(&self, folder: &MailFolder) -> Result<Vec<(String, Option<(bool, bool)>, bool)>, String> {
        let path = format!(
            "/me/mailFolders/{}/messages?$top=100&$select=id,flag&$orderby={}&{}",
            encode(&folder.id),
            encode("receivedDateTime desc"),
            verbs_expand(),
        );
        let response = self.get_json(&path)?;
        Ok(response["value"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let id = item["id"].as_str().filter(|id| !id.is_empty())?.to_string();
                Some((id, last_verb(item), item["flag"]["flagStatus"].as_str() == Some("flagged")))
            })
            .collect())
    }

    fn fetch_page(&self, folder: &MailFolder, offset: u32, limit: u32) -> Result<MessagePage, String> {
        let path = format!(
            "/me/mailFolders/{}/messages?$top={limit}&$skip={offset}&$select={MESSAGE_FIELDS}&$orderby={}",
            encode(&folder.id),
            encode("receivedDateTime desc"),
        );
        let response = self.get_with_verbs(&path)?;
        let is_inbox = folder.role == FolderRole::Inbox;
        let messages: Vec<MailMessage> = response["value"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|item| message_from_json(item, &folder.id, is_inbox))
                    .collect()
            })
            .unwrap_or_default();
        // `total` puede estar desfasado si llegan mensajes: se ajusta a lo que ya se ha visto.
        let loaded = offset + messages.len() as u32;
        let has_more = response["@odata.nextLink"].is_string();
        let total = if has_more {
            folder.total.max(loaded + 1)
        } else {
            loaded
        };
        Ok(MessagePage { messages, total })
    }

    fn search_messages(&self, folders: &[MailFolder], query: &MailSearch, limit: usize) -> Result<ServerSearchPage, String> {
        let path = format!("/me/messages?$search={}&$top={limit}&$select={MESSAGE_FIELDS},parentFolderId",
            encode(&graph_search_expression(query)));
        let response = self.get_with_verbs(&path)?;
        let hits = response["value"].as_array().ok_or("Microsoft no devolvió resultados de búsqueda válidos.")?;
        let messages = hits.iter().take(limit).filter_map(|item| {
            let folder = item["parentFolderId"].as_str().filter(|folder| !folder.is_empty())?;
            let role = folders.iter().find(|known| known.id == folder).map(|known| known.role);
            let message = message_from_json(item, folder, role == Some(FolderRole::Inbox));
            (!message.id.is_empty()).then_some(message)
        }).collect();
        Ok(ServerSearchPage { messages, has_more: hits.len() > limit || response["@odata.nextLink"].is_string(),
            ..ServerSearchPage::default() })
    }

    fn fetch_conversation(
        &self, folders: &[MailFolder], anchor: &MailMessage, canceled: impl Fn() -> bool,
    ) -> Result<Conversation, String> {
        let metadata;
        let conversation_id = if anchor.conversation_id.is_empty() {
            metadata = self.get_json(&format!("/me/messages/{}?$select=conversationId", encode(&anchor.remote_id)))?;
            metadata["conversationId"].as_str().filter(|id| !id.is_empty())
                .ok_or("Microsoft no devolvió el identificador de esta conversación.")?
        } else {
            &anchor.conversation_id
        };
        let filter = encode(&format!("conversationId eq '{}'", conversation_id.replace('\'', "''")));
        let collection = self.url("/me/messages");
        let shared_collection = self.mailbox.as_ref().map(|mailbox| format!("{}/users/{mailbox}/messages", self.base));
        let mut path = format!("{collection}?$filter={filter}&$top=50&$select={MESSAGE_FIELDS},parentFolderId,isDraft");
        let mut result = Conversation::default();
        let mut seen = HashSet::new();
        let mut pages = HashSet::new();
        loop {
            if canceled() {
                return Ok(result);
            }
            let page = self.get_json(&path)?;
            let items = page["value"].as_array().ok_or("Microsoft no devolvió los mensajes de la conversación.")?;
            for item in items {
                if item["conversationId"].as_str() != Some(conversation_id) || item["isDraft"] == true {
                    continue;
                }
                let Some(folder) = item["parentFolderId"].as_str().filter(|id| !id.is_empty()) else { continue };
                let inbox = folders.iter().any(|known| known.id == folder && known.role == FolderRole::Inbox);
                let message = message_from_json(item, folder, inbox);
                if message.id.is_empty() || !seen.insert(message.id.clone()) {
                    continue;
                }
                result.messages.push(message);
            }
            let Some(next) = page["@odata.nextLink"].as_str() else { return Ok(result) };
            // Sigue el cursor completo, con el mismo origen, buzón y colección.
            let endpoint = next.split_once('?').map(|(endpoint, _)| endpoint);
            let valid = endpoint == Some(collection.as_str())
                || shared_collection.as_deref().is_some_and(|shared| endpoint == Some(shared));
            if !valid || next == path || !pages.insert(next.to_string()) {
                return Err("Microsoft devolvió un enlace inválido para continuar la conversación.".into());
            }
            path = next.to_string();
        }
    }

    fn fetch_delta(
        &self,
        folder: &MailFolder,
        cursor: &GraphCursor,
        cached: &[MailMessage],
    ) -> Result<Option<MessageDelta>, String> {
        let initial = cursor.link.is_empty();
        let mut path = if initial {
            let floor = DateTime::from_timestamp(cursor.floor_epoch, 0).ok_or("Fecha inválida para sincronizar.")?.to_rfc3339();
            format!("/me/mailFolders/{}/messages/delta?$select={MESSAGE_FIELDS}&$filter={}",
                encode(&folder.id), encode(&format!("receivedDateTime ge {floor}")))
        } else {
            self.delta_link(&cursor.link)?
        };
        let cached: HashMap<_, _> = cached.iter().map(|message| (message.id.as_str(), message)).collect();
        let mut updated = HashMap::<String, MailMessage>::new();
        let mut removed = HashSet::new();
        for _ in 0..105 {
            let page = match self.request_with_headers("GET", &path, None, &[("Prefer", "odata.maxpagesize=50")]) {
                Ok(page) => page,
                Err(error) if error == DELTA_EXPIRED => return Ok(None),
                Err(error) => return Err(error),
            };
            for item in page["value"].as_array().ok_or("Microsoft Graph no devolvió los cambios de la carpeta.")? {
                let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) else { continue };
                if item.get("@removed").is_some() {
                    updated.remove(id);
                    removed.insert(id.to_string());
                    continue;
                }
                let previous = updated.get(id).or_else(|| cached.get(id).copied());
                if previous.is_none() && item["receivedDateTime"].as_str().is_none() {
                    continue;
                }
                let message = message_from_delta(item, folder, previous);
                if previous.is_some() || message.date_epoch >= cursor.floor_epoch {
                    removed.remove(id);
                    updated.insert(id.to_string(), message);
                }
            }
            if let Some(next) = page["@odata.nextLink"].as_str() {
                path = self.delta_link(next)?;
                continue;
            }
            let link = self.delta_link(page["@odata.deltaLink"].as_str().ok_or("Microsoft Graph no devolvió el punto de sincronización.")?)?;
            if initial {
                removed.extend(cached.values()
                    .filter(|message| message.date_epoch >= cursor.floor_epoch && !updated.contains_key(&message.id))
                    .map(|message| message.id.clone()));
            }
            // Delta no deja ampliar propiedades extendidas («Parsing OData Select and Expand failed»):
            // la ultima accion de los mensajes recientes se pide aparte, con una lista ligera.
            if let Ok(verbs) = self.recent_verbs(folder) {
                for (id, verbs, flagged) in verbs {
                    if removed.contains(&id) {
                        continue;
                    }
                    let Some(known) = updated.get(&id).or_else(|| cached.get(id.as_str()).copied()) else { continue };
                    let (answered, forwarded) = verbs.unwrap_or((known.answered, known.forwarded));
                    if known.answered != answered || known.forwarded != forwarded || known.flagged != flagged {
                        let mut message = known.clone();
                        message.answered = answered;
                        message.forwarded = forwarded;
                        message.flagged = flagged;
                        updated.insert(id, message);
                    }
                }
            }
            return Ok(Some(MessageDelta {
                updated: updated.into_values().collect(),
                removed,
                cursor: GraphCursor { link, floor_epoch: cursor.floor_epoch },
            }));
        }
        Err("Microsoft Graph devolvió demasiadas páginas de cambios.".into())
    }

    /// De los antiguos sin leer, cuales lo siguen estando. Se piden solo los ids.
    fn refresh_older(&self, folder: &MailFolder, older: &[MailMessage]) -> Result<super::OlderChanges, String> {
        let stale: Vec<&MailMessage> = older.iter().filter(|message| message.unread && message.date_epoch > 0).collect();
        let dates = || stale.iter().map(|message| message.date_epoch);
        let (Some(first), Some(last)) = (dates().min(), dates().max()) else {
            return Ok(Default::default());
        };
        let day = |epoch: i64| DateTime::from_timestamp(epoch, 0).map(|date| date.format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .ok_or("Fecha inválida para sincronizar.");
        let filter = format!("receivedDateTime ge {} and receivedDateTime lt {} and isRead eq false", day(first)?, day(last + 1)?);
        let unread: HashSet<String> = self
            .get_paged(&format!("/me/mailFolders/{}/messages?$top=500&$select=id&$filter={}", encode(&folder.id), encode(&filter)))?
            .iter()
            .filter_map(|item| item["id"].as_str().map(str::to_string))
            .collect();
        Ok(super::OlderChanges {
            unread: stale.iter().filter(|message| !unread.contains(&message.remote_id)).map(|message| (message.id.clone(), false)).collect(),
            gone: Vec::new(),
        })
    }

    fn delta_link(&self, link: &str) -> Result<String, String> {
        let base: ureq::http::Uri = self.base.parse().map_err(|_| "Dirección de Microsoft Graph inválida.")?;
        let uri: ureq::http::Uri = link.parse().map_err(|_| "Enlace de sincronización inválido.")?;
        if uri.scheme() == base.scheme() && uri.authority() == base.authority()
            && uri.path().to_ascii_lowercase().ends_with("/messages/delta")
        {
            return Ok(link.to_string());
        }
        Err("Microsoft Graph devolvió un enlace de sincronización de otro origen.".into())
    }

    fn fetch_body(&self, message: &MailMessage) -> Result<MessageBody, String> {
        let value = self.request(
            "GET",
            &format!(
                "/me/messages/{}?$select=body&$expand=attachments($select=id,name,size,isInline)",
                encode(&message.remote_id)
            ),
            None,
        )?;
        let attachments = value["attachments"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter(|item| !item["isInline"].as_bool().unwrap_or(false))
                    .map(|item| AttachmentInfo {
                        id: item["id"].as_str().unwrap_or_default().to_string(),
                        name: item["name"].as_str().unwrap_or("adjunto").to_string(),
                        size: item["size"].as_u64().unwrap_or(0) as usize,
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Microsoft marca asi los correos de reuniones. Un buzon compartido no da acceso al calendario.
        let is_meeting = value["@odata.type"].as_str().is_some_and(|kind| kind.starts_with("#microsoft.graph.eventMessage"));
        let invitation = if is_meeting && self.mailbox.is_none() { self.invitation(message) } else { None };
        let content = value["body"]["content"].as_str().unwrap_or_default();
        if !value["body"]["contentType"].as_str().unwrap_or_default().eq_ignore_ascii_case("html") {
            return Ok(MessageBody { text: content.trim().to_string(), attachments, invitation, invitation_checked: true, ..MessageBody::default() });
        }
        Ok(MessageBody {
            text: mail_parser::decoders::html::html_to_text(content).trim().to_string(),
            has_remote_images: crate::html::has_remote_images(content),
            html: Some(self.with_inline_images(message, content)),
            attachments,
            invitation,
            invitation_checked: true,
        })
    }

    /// Sin estas imagenes el mensaje se sigue pudiendo leer: un fallo aqui no impide abrirlo.
    fn with_inline_images(&self, message: &MailMessage, content: &str) -> String {
        if !content.contains("cid:") {
            return content.to_string();
        }
        let path = format!(
            "/me/messages/{}/attachments?$filter={}",
            encode(&message.remote_id),
            encode("isInline eq true")
        );
        let Ok(response) = self.request("GET", &path, None) else {
            return content.to_string();
        };
        let decoded: Vec<(String, String, Vec<u8>)> = response["value"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|item| {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(item["contentBytes"].as_str()?)
                    .ok()?;
                let id = item["contentId"].as_str()?.trim_matches(['<', '>']).to_string();
                Some((id, item["contentType"].as_str().unwrap_or("image/png").to_string(), bytes))
            })
            .collect();
        let images: Vec<crate::html::CidImage<'_>> = decoded
            .iter()
            .map(|(id, mime, bytes)| crate::html::CidImage { content_id: id, mime: mime.clone(), bytes })
            .collect();
        crate::html::inline_cid_images(content.to_string(), &images)
    }

    /// Foto de un contacto de Outlook. `None` si no tiene: Graph responde 404.
    fn contact_photo(&self, contact_id: &str) -> Result<Option<Vec<u8>>, String> {
        let path = format!("/me/contacts/{}/photo/$value", encode(contact_id));
        let mut response = self.send_raw("GET", &path, None, &[])?;
        let status = response.status().as_u16();
        if status == 404 {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            let text = response.body_mut().read_to_string().unwrap_or_default();
            return parse_graph_response(status, &text).map(|_| None);
        }
        response
            .body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_to_vec()
            .map(Some)
            .map_err(|error| error.to_string())
    }

    fn download_attachment(&self, message: &MailMessage, attachment_id: &str) -> Result<Vec<u8>, String> {
        let path = format!(
            "/me/messages/{}/attachments/{}/$value",
            encode(&message.remote_id),
            encode(attachment_id)
        );
        self.download_binary(&path, 150 * 1024 * 1024)
    }

    fn download_binary(&self, path: &str, limit: u64) -> Result<Vec<u8>, String> {
        let mut response = self.send_raw("GET", path, None, &[])?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let text = response.body_mut().read_to_string().unwrap_or_default();
            return parse_graph_response(status, &text).map(|_| Vec::new());
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|error| error.to_string())
    }

    fn send(&self, draft: &Draft) -> Result<(), String> {
        let files = prepare_files(&draft.attachments)?;
        let inline = inline_attachments_json(draft);
        let reply = !draft.reply_to_remote_id.trim().is_empty();
        let inline_bytes: usize = inline.iter().map(|item| item["contentBytes"].as_str().map_or(0, str::len)).sum();
        let direct_bytes = files.iter().map(|file| file.size.div_ceil(3) * 4).sum::<u64>() + inline_bytes as u64;
        if !reply && direct_bytes < UPLOAD_SESSION_THRESHOLD
            && files.iter().all(|file| file.size < UPLOAD_SESSION_THRESHOLD)
        {
            let mut attachments = files.iter().map(FileAttachment::as_json).collect::<Result<Vec<_>, _>>()?;
            attachments.extend(inline);
            let mut message = self.outgoing_json(draft);
            if !attachments.is_empty() {
                message["attachments"] = Value::Array(attachments);
            }
            return self
                .request("POST", "/me/sendMail", Some(json!({"message": message, "saveToSentItems": true})))
                .map(drop);
        }

        let created = if reply {
            // Una respuesta se crea desde el original para conservar la conversación.
            self.request("POST", &format!("/me/messages/{}/createReply", encode(&draft.reply_to_remote_id)), None)?
        } else {
            self.request("POST", "/me/messages", Some(self.outgoing_json(draft)))?
        };
        let id = created["id"]
            .as_str()
            .ok_or("Microsoft no devolvió el identificador del borrador.")?;
        let path = format!("/me/messages/{}", encode(id));
        let prepare = (|| {
            if reply {
                self.request("PATCH", &path, Some(self.outgoing_json(draft)))?;
            }
            let endpoint = format!("{path}/attachments");
            for attachment in inline {
                self.request("POST", &endpoint, Some(attachment))?;
            }
            for file in &files {
                if file.size >= UPLOAD_SESSION_THRESHOLD {
                    self.upload_file(&endpoint, file)?;
                } else {
                    self.request("POST", &endpoint, Some(file.as_json()?))?;
                }
            }
            Ok::<_, String>(())
        })();
        if let Err(error) = prepare {
            let _ = self.request("DELETE", &path, None);
            return Err(error);
        }
        self.request("POST", &format!("{path}/send"), None).map(drop)
    }

    fn upload_file(&self, endpoint: &str, file: &FileAttachment<'_>) -> Result<(), String> {
        let mut input = std::fs::File::open(file.path)
            .map_err(|error| format!("No se pudo abrir {}: {error}", file.name()))?;
        if input.metadata().map_err(|error| error.to_string())?.len() != file.size {
            return Err(format!("El adjunto {} cambió al preparar el envío.", file.name()));
        }
        let session = self.request("POST", &format!("{endpoint}/createUploadSession"), Some(json!({
            "AttachmentItem": {"attachmentType": "file", "name": file.name(), "size": file.size}
        })))?;
        let url = session["uploadUrl"].as_str().ok_or("Microsoft no devolvió la dirección de subida.")?;
        if !self.valid_attachment_upload_url(url) {
            return Err("La dirección de subida de adjuntos no pertenece a Outlook.".into());
        }
        let mut offset = 0;
        let mut buffer = vec![0; UPLOAD_CHUNK_BYTES];
        while offset < file.size {
            let count = (file.size - offset).min(UPLOAD_CHUNK_BYTES as u64) as usize;
            input.read_exact(&mut buffer[..count]).map_err(|error| format!("No se pudo leer {}: {error}", file.name()))?;
            let next = offset + count as u64;
            let response = https_agent().put(url)
                .header("Content-Type", "application/octet-stream")
                .header("Content-Length", &count.to_string())
                .header("Content-Range", &format!("bytes {offset}-{}/{}", next - 1, file.size))
                .send(&buffer[..count])
                .map_err(|_| format!("Se interrumpió la subida de {}.", file.name()))?;
            let expected = if next == file.size { 201 } else { 200 };
            if response.status().as_u16() != expected {
                return Err(format!("Microsoft rechazó la subida de {} (HTTP {}).", file.name(), response.status().as_u16()));
            }
            offset = next;
        }
        Ok(())
    }

    fn valid_attachment_upload_url(&self, url: &str) -> bool {
        let Ok(uri) = url.parse::<ureq::http::Uri>() else { return false };
        if cfg!(test) && let Ok(base) = self.base.parse::<ureq::http::Uri>()
            && uri.scheme() == base.scheme() && uri.authority() == base.authority()
        {
            return true;
        }
        uri.scheme_str() == Some("https")
            && matches!(uri.host(), Some("outlook.office.com" | "outlook.office365.com"))
            && uri.authority().is_some_and(|authority| !authority.as_str().contains('@'))
    }

    fn list_calendars(&self, account_id: &str) -> Result<Vec<CalendarInfo>, String> {
        let items = self.get_paged("/me/calendars?$top=50&$select=id,name,hexColor,color,canEdit,isDefaultCalendar")?;
        let mut calendars: Vec<CalendarInfo> = items.iter().map(|item| calendar_from_json(account_id, item)).collect();
        calendars.sort_by_key(|calendar| !calendar.is_default);
        // Un calendario por cuenta como minimo: si la lista no llega, el predeterminado.
        if calendars.is_empty() {
            calendars.push(CalendarInfo {
                id: String::new(),
                account_id: account_id.to_string(),
                name: "Calendario".to_string(),
                can_edit: true,
                is_default: true,
                ..CalendarInfo::default()
            });
        }
        Ok(calendars)
    }

    /// `calendarView` expande las series recurrentes; `/me/events` no. `/me/calendarView` solo
    /// mira el calendario predeterminado, asi que se pide calendario a calendario.
    fn calendar_view(&self, calendar: &CalendarInfo, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<CalendarEvent>, String> {
        const SELECT: &str = "id,subject,start,end,location,isAllDay,attendees,organizer,body,bodyPreview,onlineMeeting,onlineMeetingUrl,webLink,isCancelled,showAs,type,seriesMasterId,isOrganizer,responseStatus";
        const MAX_PAGES: usize = 12;
        let format = "%Y-%m-%dT%H:%M:%SZ";
        let base = if calendar.id.is_empty() { "/me".to_string() } else { format!("/me/calendars/{}", encode(&calendar.id)) };
        let mut next = Some(format!(
            "{base}/calendarView?startDateTime={}&endDateTime={}&$top=250&$select={SELECT}&$orderby={}",
            encode(&start.format(format).to_string()),
            encode(&end.format(format).to_string()),
            encode("start/dateTime"),
        ));
        let mut events = Vec::new();
        let mut pages = 0;
        while let Some(path) = next.take() {
            let response = self.request_with_headers(
                "GET",
                &path,
                None,
                &[("Prefer", "outlook.timezone=\"UTC\""), ("Prefer", "outlook.body-content-type=\"text\"")],
            )?;
            events.extend(response["value"].as_array().into_iter().flatten().map(|item| event_from_json(item, calendar)));
            pages += 1;
            if pages < MAX_PAGES {
                next = response["@odata.nextLink"].as_str().map(str::to_string);
            }
        }
        Ok(events)
    }

    fn create_event(&self, calendar_id: &str, event: &NewEvent, time_zone: &str) -> Result<(), String> {
        let path = if calendar_id.is_empty() { "/me/events".to_string() } else { format!("/me/calendars/{}/events", encode(calendar_id)) };
        self.request("POST", &path, Some(new_event_json(event, time_zone))).map(drop)
    }

    fn update_event(&self, event: &CalendarEvent, change: &EventChange, scope: EventScope, time_zone: &str) -> Result<(), String> {
        self.request("PATCH", &event_path(event, scope), Some(change_json(change, time_zone))).map(drop)
    }

    fn delete_event(&self, event: &CalendarEvent, scope: EventScope) -> Result<(), String> {
        match self.request("DELETE", &event_path(event, scope), None) {
            // Si ya no esta, es lo que se queria.
            Err(error) if error.starts_with("ErrorItemNotFound") => Ok(()),
            result => result.map(drop),
        }
    }

    fn respond(&self, event_path: &str, response: EventResponse) -> Result<(), String> {
        let action = match response {
            EventResponse::Accept => "accept",
            EventResponse::Tentative => "tentativelyAccept",
            EventResponse::Decline => "decline",
        };
        self.request("POST", &format!("{event_path}/{action}"), Some(json!({"sendResponse": true}))).map(drop)
    }

    /// Un fallo aqui no impide leer el correo: solo se queda sin botones.
    fn invitation(&self, message: &MailMessage) -> Option<Invitation> {
        let path = format!("/me/messages/{}?$expand=microsoft.graph.eventMessage/event", encode(&message.remote_id));
        self.request_with_headers("GET", &path, None, &[("Prefer", "outlook.timezone=\"UTC\"")])
            .ok()
            .and_then(|value| invitation_from_json(&value))
    }
}

fn parse_graph_response(status: u16, text: &str) -> Result<Value, String> {
    if (200..300).contains(&status) {
        return if text.trim().is_empty() {
            Ok(Value::Null)
        } else {
            serde_json::from_str(text).map_err(|error| error.to_string())
        };
    }
    let error: Value = serde_json::from_str(text).unwrap_or_default();
    let code = error["error"]["code"].as_str().unwrap_or_default();
    let message = error["error"]["message"].as_str().unwrap_or_default();
    Err(match (status, code.is_empty()) {
        (401, _) => "La sesión de Microsoft ha caducado: invalid_grant".to_string(),
        (410, _) => DELTA_EXPIRED.to_string(),
        (_, false) => format!("{code}: {message}"),
        _ => format!("Microsoft Graph devolvió HTTP {status}."),
    })
}

impl Client {
    fn list_tasks(&self) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
        let mut raw_lists = self.get_paged("/me/todo/lists")?;
        // "Correo marcado" lo gestiona Outlook y no admite tareas nuevas.
        raw_lists.retain(|list| list["wellknownListName"].as_str() != Some("flaggedEmails"));
        raw_lists.sort_by_key(|list| list["wellknownListName"].as_str() != Some("defaultList"));
        let mut lists = Vec::new();
        let mut tasks = Vec::new();
        for list in &raw_lists {
            let id = list["id"].as_str().unwrap_or_default();
            lists.push(TaskList {
                id: id.to_string(),
                name: list["displayName"].as_str().unwrap_or_default().to_string(),
            });
            let items = self.get_paged(&format!("/me/todo/lists/{}/tasks?$top=100", encode(id)))?;
            tasks.extend(items.iter().map(|item| task_from_json(id, item)));
        }
        Ok((lists, tasks))
    }

    fn add_task(&self, list_id: &str, title: &str, due: Option<chrono::NaiveDate>) -> Result<TaskItem, String> {
        let mut body = json!({"title": title});
        if let Some(due) = due {
            body["dueDateTime"] = json!({"dateTime": format!("{due}T00:00:00"), "timeZone": "UTC"});
        }
        let created = self.request("POST", &format!("/me/todo/lists/{}/tasks", encode(list_id)), Some(body))?;
        Ok(task_from_json(list_id, &created))
    }

    fn set_task_completed(&self, task: &TaskItem, completed: bool) -> Result<(), String> {
        let status = if completed { "completed" } else { "notStarted" };
        self.request(
            "PATCH",
            &format!("/me/todo/lists/{}/tasks/{}", encode(&task.list_id), encode(&task.id)),
            Some(json!({"status": status})),
        )
        .map(drop)
    }

    fn delete_task(&self, task: &TaskItem) -> Result<(), String> {
        self.request("DELETE", &format!("/me/todo/lists/{}/tasks/{}", encode(&task.list_id), encode(&task.id)), None)
            .map(drop)
    }

    fn list_contacts(&self) -> Result<Vec<ContactCard>, String> {
        let items = self.get_paged(
            "/me/contacts?$top=200&$select=id,displayName,companyName,emailAddresses,businessPhones,homePhones,mobilePhone",
        )?;
        Ok(items.iter().map(contact_from_json).collect())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn conversation_follows_shared_mailbox_pages_and_keeps_real_folders() {
        let (base, log) = fake_graph(|request| {
            let body = if request.path.contains("cursor=2") {
                json!({"value": [
                    {"id":"sent", "conversationId":"c'42", "parentFolderId":"sent-folder", "subject":"RE: Acta"},
                    {"id":"draft", "conversationId":"c'42", "parentFolderId":"drafts", "isDraft":true},
                    {"id":"unrelated", "conversationId":"another", "parentFolderId":"in"},
                ]})
            } else if request.path.ends_with("/original?$select=conversationId") {
                json!({"conversationId":"c'42"})
            } else {
                let host = request.headers.iter().find_map(|header| header.strip_prefix("Host: ").or_else(|| header.strip_prefix("host: "))).unwrap();
                json!({"value":[{"id":"original", "conversationId":"c'42", "parentFolderId":"in"}],
                    "@odata.nextLink": format!("http://{host}/v1.0/users/shared@example.test/messages?cursor=2")})
            };
            (200, body.to_string())
        });
        let account = MailAccount { shared_mailbox: true, email: "shared@example.test".into(), ..MailAccount::default() };
        let client = Client::with_mailbox(&base, "token", &account);
        let anchor = MailMessage { remote_id: "original".into(), ..MailMessage::default() };
        let result = client.fetch_conversation(&[], &anchor, || false).unwrap();
        assert_eq!(result.messages.len(), 2);
        assert_eq!(result.messages[1].id, "sent");
        assert_eq!(result.messages[1].folder_id, "sent-folder");
        assert!(!result.partial);
        let log = log.lock().unwrap();
        assert!(log.iter().all(|request| request.method == "GET"));
        assert!(log[1].path.starts_with("/v1.0/users/shared%40example.test/messages?"));
        assert!(log[1].path.contains("$filter=conversationId%20eq%20%27c%27%2742%27"));
        assert_eq!(log[2].path, "/v1.0/users/shared@example.test/messages?cursor=2");
    }

    #[test]
    fn queued_move_uses_the_source_folder_and_returns_the_new_graph_id() {
        let (base, log) = fake_graph(|_| (201, json!({
            "id": "new", "parentFolderId": "archive", "isRead": false,
        }).to_string()));
        let message = MailMessage { id: "old".into(), remote_id: "old".into(),
            folder_id: "in/box".into(), subject: "Acta".into(), ..MailMessage::default() };
        let archive = MailFolder { id: "archive".into(), ..MailFolder::default() };
        let moved = Client::new(&base, "token").apply_queued_move(&message, &archive).unwrap().unwrap();
        assert_eq!(moved.id, "new");
        assert_eq!(moved.folder_id, "archive");
        assert_eq!(moved.subject, "Acta");
        assert!(moved.unread);
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].method, "POST");
        assert_eq!(log[0].path, "/v1.0/me/mailFolders/in%2Fbox/messages/old/move");
        assert_eq!(serde_json::from_str::<Value>(&log[0].body).unwrap(), json!({"destinationId": "archive"}));
    }

    #[test]
    fn server_search_uses_the_graph_mailbox_and_preserves_the_parent_folder() {
        let (base, log) = fake_graph(|_| (200, json!({
            "value":[{"id":"g42","parentFolderId":"folder-a","subject":"Acta anual","isRead":false,
                "bodyPreview":"El original sigue en el servidor"}],
            "@odata.nextLink":"next",
        }).to_string()));
        let folders = [MailFolder { id: "folder-a".into(), role: FolderRole::Inbox, ..MailFolder::default() }];
        let query = MailSearch::remote("cuenta:\"correo personal\" asunto:\"Acta anual\" de:ana@example.test", false).unwrap();
        let result = Client::new(&base, "token").search_messages(&folders, &query, 25).unwrap();
        assert!(result.has_more);
        assert_eq!(result.messages[0].folder_id, "folder-a");
        assert_eq!(result.messages[0].remote_id, "g42");
        assert!(result.messages[0].unread);
        let requests = log.lock().unwrap();
        assert!(requests[0].path.starts_with("/v1.0/me/messages?$search="));
        assert!(requests[0].path.contains("subject%3A%5C%22Acta%20anual%5C%22%20AND%20from%3Aana%40example.test"));
        assert!(requests[0].path.contains("parentFolderId"));
        assert!(!requests[0].path.contains("personal"));
    }

    #[test]
    fn tasks_skip_flagged_mail_and_start_with_the_default_list() {
        let (base, log) = fake_graph(|request| {
            let body = if request.path.ends_with("/me/todo/lists") {
                json!({"value": [
                    {"id": "marcado", "displayName": "Correo marcado", "wellknownListName": "flaggedEmails"},
                    {"id": "casa", "displayName": "Casa", "wellknownListName": "none"},
                    {"id": "a/b", "displayName": "Tareas", "wellknownListName": "defaultList"},
                ]})
            } else if request.path.contains("a%2Fb") {
                json!({"value": [{"id": "1", "title": "Pagar", "status": "completed", "dueDateTime": {"dateTime": "2026-11-12T00:00:00.0000000", "timeZone": "UTC"}}]})
            } else {
                json!({"value": [{"id": "2", "title": "Comprar", "status": "notStarted"}]})
            };
            (200, body.to_string())
        });
        let (lists, tasks) = Client::new(&base, "t").list_tasks().expect("tareas");
        let names: Vec<&str> = lists.iter().map(|list| list.name.as_str()).collect();
        assert_eq!(names, ["Tareas", "Casa"]);
        assert_eq!(tasks[0], TaskItem { id: "1".into(), list_id: "a/b".into(), title: "Pagar".into(), completed: true, due: chrono::NaiveDate::from_ymd_opt(2026, 11, 12) });
        assert!(!tasks[1].completed);
        assert!(!log.lock().expect("log").iter().any(|request| request.path.contains("marcado")));
    }

    #[test]
    fn task_changes_reach_the_right_addresses() {
        let (base, log) = fake_graph(|request| {
            let body = if request.method == "POST" { json!({"id": "9", "title": "Nueva"}).to_string() } else { String::new() };
            (if request.method == "DELETE" { 204 } else { 200 }, body)
        });
        let client = Client::new(&base, "t");
        let task = client.add_task("l", "Nueva", chrono::NaiveDate::from_ymd_opt(2026, 11, 12)).expect("creada");
        assert_eq!(task.id, "9");
        client.set_task_completed(&task, true).expect("completada");
        client.set_task_completed(&task, false).expect("pendiente");
        client.delete_task(&task).expect("borrada");
        let requests = log.lock().expect("log");
        assert!(requests[0].path.ends_with("/me/todo/lists/l/tasks"));
        assert!(requests[0].body.contains("Nueva"));
        assert!(requests[0].body.contains("2026-11-12T00:00:00"));
        assert_eq!(requests[1].method, "PATCH");
        assert!(requests[1].body.contains("\"completed\""));
        assert!(requests[2].body.contains("notStarted"));
        assert_eq!(requests[3].method, "DELETE");
        assert!(requests[3].path.ends_with("/me/todo/lists/l/tasks/9"));
    }

    #[test]
    fn contacts_gather_every_page_address_and_phone() {
        let (base, _) = fake_graph(|request| {
            let body = if request.path.contains("segunda") {
                json!({"value": [{"id": "2", "displayName": "Bea"}]})
            } else {
                json!({
                    "@odata.nextLink": "/me/contacts?segunda=1",
                    "value": [{
                        "id": "1", "displayName": "Ana", "companyName": "ACME",
                        "emailAddresses": [{"address": "ana@example.com"}],
                        "businessPhones": ["111"], "homePhones": ["222"], "mobilePhone": "333",
                    }],
                })
            };
            (200, body.to_string())
        });
        let contacts = Client::new(&base, "t").list_contacts().expect("contactos");
        assert_eq!(contacts.len(), 2);
        assert_eq!(contacts[0].emails, ["ana@example.com"]);
        assert_eq!(contacts[0].phones, ["111", "222", "333"]);
        assert_eq!(contacts[0].company, "ACME");
    }
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex as StdMutex};
    use std::thread;

    #[derive(Clone, Debug)]
    pub(crate) struct Recorded {
        pub(crate) method: String,
        pub(crate) path: String,
        pub(crate) headers: Vec<String>,
        pub(crate) body: String,
    }

    /// Graph falso: responde segun el closure y registra cada peticion.
    pub(crate) fn fake_graph(
        respond: impl Fn(&Recorded) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, Arc<StdMutex<Vec<Recorded>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let recorded = Arc::new(StdMutex::new(Vec::new()));
        let log = recorded.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let mut writer = stream.try_clone().expect("clone");
                let mut reader = BufReader::new(stream);
                let mut start = String::new();
                if reader.read_line(&mut start).unwrap_or(0) == 0 {
                    continue;
                }
                let mut parts = start.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut headers = Vec::new();
                let mut length = 0_usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    headers.push(line.trim().to_string());
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).expect("cuerpo");
                let request = Recorded { method, path, headers, body: String::from_utf8_lossy(&body).into_owned() };
                let (status, text) = respond(&request);
                log.lock().expect("log").push(request);
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = writer.write_all(response.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}/v1.0"), recorded)
    }

    #[test]
    fn folders_get_roles_from_well_known_aliases_in_any_language() {
        let (base, _) = fake_graph(|request| {
            let path = &request.path;
            let body = if path.contains("/childFolders") {
                json!({"value": [{"id": "sub", "displayName": "Clientes", "childFolderCount": 0}]})
            } else if path.starts_with("/v1.0/me/mailFolders/inbox") {
                json!({"id": "A"})
            } else if path.starts_with("/v1.0/me/mailFolders/sentitems") {
                json!({"id": "B"})
            } else if path.starts_with("/v1.0/me/mailFolders/archive") {
                return (404, json!({"error": {"code": "ErrorItemNotFound", "message": "x"}}).to_string());
            } else if path.starts_with("/v1.0/me/mailFolders/") && !path.contains("$top") {
                json!({"id": "desconocido"})
            } else {
                json!({"value": [
                    {"id": "A", "displayName": "Boîte de réception", "unreadItemCount": 4, "totalItemCount": 9, "childFolderCount": 1},
                    {"id": "B", "displayName": "Éléments envoyés", "childFolderCount": 0},
                ]})
            };
            (200, body.to_string())
        });

        let folders = Client::new(&base, "t").list_folders().expect("carpetas");
        assert_eq!(folders.len(), 3);
        assert_eq!(folders[0].name, "Bandeja de entrada");
        assert_eq!(folders[0].role, FolderRole::Inbox);
        assert_eq!(folders[0].unread, 4);
        assert_eq!(folders[1].role, FolderRole::Sent);
        assert_eq!(folders[2].name, "Clientes");
    }

    #[test]
    fn folder_listing_follows_pagination() {
        let (base, log) = fake_graph(move |request| {
            if request.path.contains("segunda") {
                (200, json!({"value": [{"id": "2", "displayName": "Dos"}]}).to_string())
            } else if request.path.contains("$top") {
                let host = request
                    .headers
                    .iter()
                    .find_map(|header| {
                        let (name, value) = header.split_once(':')?;
                        name.eq_ignore_ascii_case("host").then(|| value.trim().to_string())
                    })
                    .expect("cabecera Host");
                let next = format!("http://{host}/v1.0/segunda");
                (200, json!({"value": [{"id": "1", "displayName": "Uno"}], "@odata.nextLink": next}).to_string())
            } else {
                (404, String::new())
            }
        });
        let folders = Client::new(&base, "t").list_folders().expect("carpetas");
        assert_eq!(folders.len(), 2);
        assert!(log.lock().expect("log").iter().any(|request| request.path.contains("segunda")));
    }

    #[test]
    fn messages_url_is_encoded_and_fields_are_mapped() {
        let (base, log) = fake_graph(|_| {
            (200, json!({"value": [{
                "id": "m1",
                "from": {"emailAddress": {"address": "ana@a.com"}},
                "toRecipients": [{"emailAddress": {"name": "Yo", "address": "yo@b.com"}}],
                "subject": "",
                "receivedDateTime": "2026-06-01T10:45:00Z",
                "isRead": false,
                "hasAttachments": true,
                "bodyPreview": "Hola ",
                "inferenceClassification": "other",
                "internetMessageId": "<x@a.com>"
            }], "@odata.nextLink": "http://x/siguiente"}).to_string())
        });
        let folder = MailFolder {
            id: "AQ==/x".to_string(),
            role: FolderRole::Inbox,
            total: 40,
            ..MailFolder::default()
        };
        let page = Client::new(&base, "t").fetch_page(&folder, 10, 1).expect("página");
        let message = &page.messages[0];
        assert_eq!(message.sender, "ana@a.com", "un remitente sin nombre no debe romper el parseo");
        assert_eq!(message.to, "Yo <yo@b.com>");
        assert_eq!(message.subject, "(Sin asunto)");
        assert_eq!(message.preview, "Hola");
        assert_eq!(message.date_epoch, 1_780_310_700);
        assert!(message.unread && message.has_attachments);
        assert_eq!(message.category, "other");
        assert_eq!(page.total, 40);

        let requests = log.lock().expect("log");
        let path = &requests[0].path;
        assert!(path.contains("/mailFolders/AQ%3D%3D%2Fx/messages"), "{path}");
        assert!(path.contains("$orderby=receivedDateTime%20desc"), "{path}");
        assert!(path.contains("$skip=10"), "{path}");
        assert!(!path.contains(' '), "{path}");
        assert!(requests[0].headers.iter().any(|h| h == "authorization: Bearer t" || h == "Authorization: Bearer t"));
    }

    #[test]
    fn focused_classification_only_applies_to_inbox() {
        let value = json!({"id": "1", "inferenceClassification": "other"});
        assert_eq!(message_from_json(&value, "x", false).category, "");
        assert_eq!(message_from_json(&value, "x", true).category, "other");
    }

    #[test]
    fn last_page_total_matches_loaded_messages() {
        let (base, _) = fake_graph(|_| (200, json!({"value": [{"id": "1"}]}).to_string()));
        let folder = MailFolder { total: 99, ..MailFolder::default() };
        assert_eq!(Client::new(&base, "t").fetch_page(&folder, 4, 50).expect("página").total, 5);
    }

    #[test]
    fn html_body_keeps_its_html_and_a_text_version() {
        let (base, log) = fake_graph(|request| {
            if request.path.contains("attachments?") {
                (200, json!({"value": [{"contentId": "<logo>", "contentType": "image/png", "contentBytes": "AQID"}]}).to_string())
            } else {
                (200, json!({
                    "body": {"contentType": "html", "content": "<p>Hola</p><img src=\"cid:logo\"><img src=\"https://t.example/p.gif\">"},
                    "attachments": []
                }).to_string())
            }
        });
        let message = MailMessage { remote_id: "m1".to_string(), ..MailMessage::default() };
        let body = Client::new(&base, "t").fetch_body(&message).expect("cuerpo");
        assert!(body.text.contains("Hola"));
        assert!(body.has_remote_images);
        assert!(body.html.as_deref().expect("html").contains("data:image/png;base64,AQID"));
        assert_eq!(log.lock().expect("log").len(), 2);
    }

    #[test]
    fn html_draft_is_sent_as_html_with_inline_images() {
        let draft = Draft {
            body_html: "<b>x</b><img src=\"data:image/png;base64,AQID\">".to_string(),
            priority: "low".to_string(),
            read_receipt: true,
            delivery_receipt: true,
            ..draft()
        };
        let message = message_json(&draft);
        assert_eq!(message["body"]["contentType"], "HTML");
        assert!(message["body"]["content"].as_str().expect("html").contains("cid:imagen1@fluentmail"));
        assert_eq!(message["importance"], "low");
        assert_eq!(message["isReadReceiptRequested"], true);
        assert_eq!(message["isDeliveryReceiptRequested"], true);
        let inline = inline_attachments_json(&draft);
        assert_eq!(inline[0]["contentId"], "imagen1@fluentmail");
        assert_eq!(inline[0]["isInline"], true);
    }

    #[test]
    fn marking_a_vanished_message_as_read_is_done_but_other_errors_are_not() {
        let (base, log) = fake_graph(|request| {
            let (status, code) = if request.path.ends_with("/ido") { (404, "ErrorItemNotFound") } else { (403, "ErrorAccessDenied") };
            (status, json!({"error": {"code": code, "message": "x"}}).to_string())
        });
        let client = Client::new(&base, "t");
        let message = |id: &str| MailMessage { remote_id: id.to_string(), ..MailMessage::default() };
        assert_eq!(client.set_read(&message("ido"), true), Ok(()));
        assert!(client.set_read(&message("otro"), true).is_err());
        assert!(log.lock().expect("log")[0].body.contains("\"isRead\": true"));
    }

    #[test]
    fn body_hides_inline_attachments() {
        let (base, log) = fake_graph(|_| {
            (200, json!({
                "body": {"contentType": "text", "content": " Hola \r\n"},
                "attachments": [
                    {"id": "a1", "name": "factura.pdf", "size": 2048, "isInline": false},
                    {"id": "a2", "name": "logo.png", "size": 10, "isInline": true}
                ]
            }).to_string())
        });
        let message = MailMessage { remote_id: "m1".to_string(), ..MailMessage::default() };
        let body = Client::new(&base, "t").fetch_body(&message).expect("cuerpo");
        assert_eq!(body.text, "Hola");
        assert_eq!(body.attachments.len(), 1);
        assert_eq!(body.attachments[0].name, "factura.pdf");
        assert_eq!(body.html, None);
        assert_eq!(log.lock().expect("log").len(), 1);
    }

    fn draft() -> Draft {
        Draft {
            to: "Ana <ana@a.com>, pepe@c.org".to_string(),
            cc: "m@d.es".to_string(),
            bcc: "oculto@e.net".to_string(),
            subject: "Hola".to_string(),
            body: "uno\r\ndos".to_string(),
            ..Draft::default()
        }
    }

    #[test]
    fn new_message_sends_all_recipients_via_send_mail() {
        let (base, log) = fake_graph(|_| (202, String::new()));
        Client::new(&base, "t").send(&draft()).expect("envio");
        let requests = log.lock().expect("log");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1.0/me/sendMail");
        let body: Value = serde_json::from_str(&requests[0].body).expect("json");
        assert_eq!(body["message"]["toRecipients"].as_array().expect("to").len(), 2);
        assert_eq!(body["message"]["toRecipients"][0]["emailAddress"]["name"], "Ana");
        assert_eq!(body["message"]["ccRecipients"][0]["emailAddress"]["address"], "m@d.es");
        assert_eq!(body["message"]["bccRecipients"][0]["emailAddress"]["address"], "oculto@e.net");
        assert_eq!(body["message"]["body"]["content"], "uno\ndos");
    }

    fn shared_account() -> MailAccount {
        MailAccount {
            email: " info@example.com ".to_string(),
            username: "ana@example.com".to_string(),
            provider: crate::model::AccountProvider::Microsoft365,
            shared_mailbox: true,
            ..MailAccount::default()
        }
    }

    #[test]
    fn shared_mailbox_reads_and_replies_in_its_own_name() {
        let (base, log) = fake_graph(|request| {
            if request.path.ends_with("/createReply") {
                (201, json!({"id": "nuevo"}).to_string())
            } else if request.method == "GET" {
                (200, json!({"value": []}).to_string())
            } else {
                (202, String::new())
            }
        });
        let client = Client::with_mailbox(&base, "t", &shared_account());
        let folder = MailFolder { id: "AAA".to_string(), ..MailFolder::default() };
        client.fetch_page(&folder, 0, 10).expect("pagina");
        client.send(&draft()).expect("envio");
        client.send(&Draft { reply_to_remote_id: "orig".to_string(), ..draft() }).expect("respuesta");
        let requests = log.lock().expect("log");
        assert!(requests.iter().all(|r| r.path.starts_with("/v1.0/users/info%40example.com/")), "{requests:?}");
        assert!(requests[0].path.contains("/mailFolders/AAA/messages"));
        assert!(requests[1].path.ends_with("/sendMail"));
        let sent: Value = serde_json::from_str(&requests[1].body).expect("json");
        assert_eq!(sent["message"]["from"]["emailAddress"]["address"], "info@example.com");
        assert_eq!(sent["saveToSentItems"], true);
        let reply: Value = serde_json::from_str(&requests[3].body).expect("json");
        assert_eq!(reply["from"]["emailAddress"]["address"], "info@example.com");
    }

    #[test]
    fn shared_mailbox_without_permission_is_detected() {
        let (base, log) = fake_graph(|_| (404, json!({"error": {"code": "ErrorItemNotFound", "message": "x"}}).to_string()));
        let error = open_shared_inbox(&Client::with_mailbox(&base, "t", &shared_account())).expect_err("sin permiso");
        assert!(crate::presets::with_hint(&shared_account(), error).contains("Acceso total"));
        assert!(log.lock().expect("log")[0].path.starts_with("/v1.0/users/info%40example.com/mailFolders/inbox"));
    }

    #[test]
    fn normal_accounts_keep_their_own_mailbox_and_no_from() {
        let mut account = shared_account();
        account.shared_mailbox = false;
        let client = Client::with_mailbox("https://example.com", "t", &account);
        assert_eq!(client.url("/me/messages/1"), "https://example.com/me/messages/1");
        assert!(client.outgoing_json(&draft())["from"].is_null());
        let shared = Client::with_mailbox("https://example.com", "t", &shared_account());
        assert_eq!(shared.url("https://example.com/siguiente"), "https://example.com/siguiente");
    }

    #[test]
    fn reply_is_created_from_original_to_keep_the_thread() {
        let (base, log) = fake_graph(|request| {
            if request.path.ends_with("/createReply") {
                (201, json!({"id": "nuevo"}).to_string())
            } else {
                (202, String::new())
            }
        });
        let reply = Draft { reply_to_remote_id: "orig".to_string(), ..draft() };
        Client::new(&base, "t").send(&reply).expect("respuesta");
        let requests = log.lock().expect("log");
        let calls: Vec<String> = requests.iter().map(|r| format!("{} {}", r.method, r.path)).collect();
        assert_eq!(calls, [
            "POST /v1.0/me/messages/orig/createReply",
            "PATCH /v1.0/me/messages/nuevo",
            "POST /v1.0/me/messages/nuevo/send",
        ]);
    }

    #[test]
    fn oversized_attachments_are_rejected_before_sending() {
        let path = std::env::temp_dir().join(format!("fluent-grande-{}.bin", std::process::id()));
        std::fs::File::create(&path).unwrap().set_len(MAX_FILE_BYTES + 1).expect("archivo");
        let (base, log) = fake_graph(|_| (202, String::new()));
        let big = Draft { attachments: vec![path.display().to_string()], ..draft() };
        let error = Client::new(&base, "t").send(&big).expect_err("demasiado grande");
        assert!(error.contains("150 MB"), "{error}");
        assert!(log.lock().expect("log").is_empty());
        std::fs::remove_file(&path).expect("limpieza");
    }

    #[test]
    fn uploads_large_attachment_in_order_without_forwarding_the_graph_token() {
        let path = std::env::temp_dir().join(format!("pulse-upload-{}.bin", std::process::id()));
        std::fs::File::create(&path).unwrap().set_len(4 * 1024 * 1024).unwrap();
        let (base, log) = fake_graph(|request| {
            let origin = request.headers.iter().find_map(|header| header.strip_prefix("Host: ").or_else(|| header.strip_prefix("host: "))).unwrap();
            if request.path.ends_with("/createUploadSession") {
                (201, json!({"uploadUrl": format!("http://{origin}/upload?secret=mock")}).to_string())
            } else if request.method == "PUT" {
                if request.body.len() == UPLOAD_CHUNK_BYTES { (200, "{}".into()) } else { (201, String::new()) }
            } else if request.path.ends_with("/send") {
                (202, String::new())
            } else {
                (201, json!({"id": "draft"}).to_string())
            }
        });
        let message = Draft { attachments: vec![path.display().to_string()], ..draft() };
        let result = Client::new(&base, "graph-token").send(&message);
        std::fs::remove_file(&path).unwrap();
        result.unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 5);
        assert!(log[0].path.ends_with("/me/messages"));
        assert!(log[1].path.ends_with("/draft/attachments/createUploadSession"));
        assert!(log[2].headers.iter().any(|header| header.ends_with("bytes 0-3276799/4194304")));
        assert!(log[3].headers.iter().any(|header| header.ends_with("bytes 3276800-4194303/4194304")));
        assert!(!log[2..4].iter().flat_map(|request| &request.headers).any(|header| header.contains("graph-token")));
        assert!(log[4].path.ends_with("/draft/send"));
    }

    #[test]
    fn flag_comes_from_outlook_and_a_delta_without_it_keeps_the_old_one() {
        let folder = MailFolder { id: "inbox".into(), role: FolderRole::Inbox, ..Default::default() };
        let flagged = message_from_json(&json!({"id":"m","flag":{"flagStatus":"flagged"}}), "inbox", true);
        assert!(flagged.flagged);
        assert!(!message_from_json(&json!({"id":"m","flag":{"flagStatus":"complete"}}), "inbox", true).flagged);
        assert!(message_from_delta(&json!({"id":"m","isRead":true}), &folder, Some(&flagged)).flagged);
        assert!(!message_from_delta(&json!({"id":"m","flag":{"flagStatus":"notFlagged"}}), &folder, Some(&flagged)).flagged);
    }

    #[test]
    fn last_verb_marks_replied_and_forwarded_and_delta_keeps_it_when_missing() {
        let verb = |value: &str| json!({"id":"m","receivedDateTime":"2026-12-01T10:00:00Z",
            "singleValueExtendedProperties":[{"id":"Integer 0x1081","value":value}]});
        let folder = MailFolder { id: "inbox".into(), role: FolderRole::Inbox, ..Default::default() };
        let replied = message_from_json(&verb("102"), "inbox", true);
        assert!(replied.answered && !replied.forwarded);
        assert!(message_from_json(&verb("103"), "inbox", true).answered);
        let forwarded = message_from_json(&verb("104"), "inbox", true);
        assert!(forwarded.forwarded && !forwarded.answered);
        let none = json!({"id":"m","singleValueExtendedProperties":[]});
        assert!(!message_from_json(&none, "inbox", true).answered);
        // Un cambio de delta sin la propiedad (p. ej. solo leido) conserva lo que ya se sabia.
        let read_only = json!({"id":"m","isRead":true});
        assert!(message_from_delta(&read_only, &folder, Some(&replied)).answered);
        assert!(!message_from_delta(&none, &folder, Some(&replied)).answered);
    }

    #[test]
    fn delta_handles_read_changes_removals_and_cursor_expiry() {
        let (base, log) = fake_graph(|request| {
            let origin = request.headers.iter().find_map(|header| header.strip_prefix("Host: ").or_else(|| header.strip_prefix("host: "))).unwrap();
            if request.path.ends_with("expired") {
                return (410, "{}".into());
            }
            if request.path.contains("singleValueExtendedProperties") {
                return (200, json!({"value": [
                    {"id":"cached", "singleValueExtendedProperties":[{"id":"Integer 0x1081","value":"102"}]},
                    {"id":"unknown", "singleValueExtendedProperties":[{"id":"Integer 0x1081","value":"104"}]},
                ]}).to_string());
            }
            if request.path.ends_with("next") {
                return (200, json!({
                    "value": [{"id":"removed", "@removed":{"reason":"deleted"}}],
                    "@odata.deltaLink": format!("http://{origin}/v1.0/me/mailFolders/inbox/messages/delta?$deltatoken=finished"),
                }).to_string());
            }
            (200, json!({
                "value": [{"id":"cached","isRead":true}],
                "@odata.nextLink": format!("http://{origin}/v1.0/me/mailFolders/inbox/messages/delta?$skiptoken=next"),
            }).to_string())
        });
        let client = Client::new(&base, "t");
        let folder = MailFolder { id: "inbox".into(), role: FolderRole::Inbox, ..Default::default() };
        let cursor = GraphCursor { link: format!("{base}/me/mailFolders/inbox/messages/delta?$deltatoken=begin"), floor_epoch: 10 };
        let old = MailMessage { id: "cached".into(), subject: "Reunión".into(), unread: true, date_epoch: 20, ..Default::default() };
        let result = client.fetch_delta(&folder, &cursor, &[old]).unwrap().unwrap();
        assert_eq!(result.updated[0].subject, "Reunión");
        assert!(!result.updated[0].unread);
        // La ultima accion llega en una lista aparte; un id que no esta en cache se ignora.
        assert!(result.updated[0].answered);
        assert_eq!(result.updated.len(), 1);
        assert!(result.removed.contains("removed"));
        assert!(result.cursor.link.ends_with("finished"));
        let expired = GraphCursor { link: format!("{base}/me/mailFolders/inbox/messages/delta?$deltatoken=expired"), ..cursor };
        assert!(client.fetch_delta(&folder, &expired, &[]).unwrap().is_none());
        assert_eq!(log.lock().unwrap().len(), 4);
    }

    #[test]
    fn older_unread_mail_read_elsewhere_is_noticed() {
        let (base, log) = fake_graph(|_| (200, json!({"value": [{"id": "b"}]}).to_string()));
        let client = Client::new(&base, "t");
        let folder = MailFolder { id: "inbox".into(), role: FolderRole::Inbox, ..Default::default() };
        let message = |id: &str, unread: bool| MailMessage { id: id.into(), remote_id: id.into(), unread, date_epoch: 1_700_000_000, ..Default::default() };
        let changes = client.refresh_older(&folder, &[message("a", true), message("b", true), message("c", false)]).unwrap();
        assert_eq!((changes.unread, changes.gone), (vec![("a".to_string(), false)], Vec::new()));
        assert_eq!(client.refresh_older(&folder, &[message("c", false)]).unwrap(), Default::default());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn graph_errors_are_translated_and_401_asks_for_login() {
        assert_eq!(
            parse_graph_response(403, r#"{"error":{"code":"ErrorAccessDenied","message":"Access is denied."}}"#).unwrap_err(),
            "ErrorAccessDenied: Access is denied."
        );
        assert!(parse_graph_response(401, "").unwrap_err().contains("invalid_grant"));
        assert!(parse_graph_response(500, "no json").unwrap_err().contains("HTTP 500"));
        assert_eq!(parse_graph_response(204, "").unwrap(), Value::Null);
    }

    #[test]
    fn throttling_is_retried_once() {
        let calls = Arc::new(StdMutex::new(0));
        let counter = calls.clone();
        let (base, _) = fake_graph(move |_| {
            let mut count = counter.lock().expect("contador");
            *count += 1;
            if *count == 1 { (429, String::new()) } else { (200, json!({"ok": true}).to_string()) }
        });
        // Sin Retry-After se esperan 5 s: se prueba con la cabecera ausente y tope real.
        let value = Client::new(&base, "t").get_json("/x").expect("reintento");
        assert_eq!(value["ok"], true);
        assert_eq!(*calls.lock().expect("contador"), 2);
    }

    #[test]
    fn profile_falls_back_to_user_principal_name() {
        let profile = profile_from_json(&json!({"displayName": "José", "mail": null, "userPrincipalName": "jose@outlook.com"}));
        assert_eq!(profile.address, "jose@outlook.com");
    }

    #[test]
    fn calendar_uses_calendar_view_and_converts_times_to_local() {
        let (base, log) = fake_graph(|_| {
            (200, json!({"value": [{
                "id": "e1",
                "subject": "",
                "start": {"dateTime": "2026-06-01T10:00:00.0000000", "timeZone": "UTC"},
                "end": {"dateTime": "2026-06-01T11:30:00.0000000", "timeZone": "UTC"},
                "location": {"displayName": "Sala"}
            }]}).to_string())
        });
        let start = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).single().expect("fecha");
        let end = Utc.with_ymd_and_hms(2026, 6, 8, 0, 0, 0).single().expect("fecha");
        let calendar = CalendarInfo { id: "c1".into(), account_id: "a".into(), name: "Trabajo".into(), ..CalendarInfo::default() };
        let events = Client::new(&base, "t").calendar_view(&calendar, start, end).expect("eventos");
        assert_eq!(events[0].title, "(Sin título)");
        assert_eq!(events[0].location, "Sala");
        assert_eq!((events[0].calendar.as_str(), events[0].calendar_id.as_str(), events[0].account_id.as_str()), ("Trabajo", "c1", "a"));
        assert_eq!(events[0].start_epoch, Some(1_780_308_000));
        let expected = Utc.timestamp_opt(1_780_308_000, 0).single().expect("fecha").with_timezone(&Local);
        assert!(events[0].time.contains(&expected.format("%H:%M").to_string()), "{}", events[0].time);

        let requests = log.lock().expect("log");
        assert!(requests[0].path.starts_with("/v1.0/me/calendars/c1/calendarView?startDateTime=2026-06-01T00%3A00%3A00Z"), "{}", requests[0].path);
        assert!(requests[0].headers.iter().any(|h| h.to_lowercase().contains("outlook.timezone")));
        assert!(requests[0].headers.iter().any(|h| h.to_lowercase().contains("body-content-type")));
    }

    #[test]
    fn calendars_bring_colors_and_events_bring_people_notes_and_links() {
        let calendar = calendar_from_json("a", &json!({"id": "c", "name": "Casa", "hexColor": "#aa00cc", "canEdit": true}));
        assert_eq!((calendar.color.as_str(), calendar.can_edit), ("#AA00CC", true));
        assert_eq!(calendar_from_json("a", &json!({"color": "lightGreen", "hexColor": ""})).color, "#107C10");
        assert_eq!(calendar_from_json("a", &json!({"color": "auto"})).color, "");

        let event = event_from_json(
            &json!({
                "id": "e",
                "subject": "Revisión",
                "start": {"dateTime": "2026-06-01T10:00:00"},
                "end": {"dateTime": "2026-06-01T11:00:00"},
                "body": {"contentType": "text", "content": "Orden del día\r\n1. Cifras"},
                "organizer": {"emailAddress": {"name": "Ana", "address": "ana@example.com"}},
                "attendees": [
                    {"type": "required", "status": {"response": "accepted"}, "emailAddress": {"name": "Luis", "address": "luis@example.com"}},
                    {"type": "optional", "status": {"response": "none"}, "emailAddress": {"address": "eva@example.com"}}
                ],
                "onlineMeeting": {"joinUrl": "https://teams.microsoft.com/l/meetup-join/abc"},
                "webLink": "https://outlook.office365.com/owa/?itemid=e",
                "type": "occurrence",
                "showAs": "busy"
            }),
            &calendar,
        );
        assert_eq!(event.notes, "Orden del día\n1. Cifras");
        assert_eq!(event.organizer, "Ana");
        assert_eq!(event.attendees.len(), 2);
        assert_eq!((event.attendees[0].response.as_str(), event.attendees[1].kind.as_str()), ("accepted", "optional"));
        assert_eq!(event.online_url, "https://teams.microsoft.com/l/meetup-join/abc");
        assert!(event.recurring);
        assert_eq!(event.location, "", "sin ubicación no se inventa ninguna");
    }

    #[test]
    fn new_events_carry_zone_place_and_repetition() {
        use crate::quick_add::{Frequency, Recurrence};
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).expect("fecha");
        let event = NewEvent {
            title: "Reunión".into(),
            start: day.and_hms_opt(9, 0, 0).expect("hora"),
            end: day.and_hms_opt(10, 0, 0).expect("hora"),
            all_day: false,
            location: "Sala 2".into(),
            notes: String::new(),
            recurrence: Some(Recurrence {
                frequency: Frequency::Weekly,
                interval: 1,
                weekdays: vec![chrono::Weekday::Mon],
                until: None,
            }),
        };
        let body = new_event_json(&event, "Romance Standard Time");
        assert_eq!(body["start"]["dateTime"], "2026-12-14T09:00:00");
        assert_eq!(body["start"]["timeZone"], "Romance Standard Time");
        assert_eq!(body["location"]["displayName"], "Sala 2");
        assert_eq!(body["recurrence"]["pattern"]["daysOfWeek"], json!(["monday"]));
        assert_eq!(body["recurrence"]["range"]["type"], "noEnd");
        assert!(body.get("attendees").is_none());

        let (base, log) = fake_graph(|_| (201, json!({"id": "nuevo"}).to_string()));
        Client::new(&base, "t").create_event("c 1", &event, "UTC").expect("creado");
        let requests = log.lock().expect("log");
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/v1.0/me/calendars/c%201/events");
    }

    #[test]
    fn events_are_changed_deleted_and_answered() {
        let own = |extra: Value| {
            let mut value = json!({"id": "e/1", "isOrganizer": false, "attendees": [{"emailAddress": {"address": "ana@x.com"}}], "responseStatus": {"response": "tentativelyAccepted"}, "seriesMasterId": "serie"});
            value.as_object_mut().expect("objeto").extend(extra.as_object().expect("extra").clone());
            event_from_json(&value, &CalendarInfo { id: "c".into(), can_edit: true, ..CalendarInfo::default() })
        };
        let guest = own(json!({}));
        assert_eq!((guest.can_edit, guest.can_respond, guest.my_response.as_str()), (false, true, "tentativelyAccepted"));
        assert_eq!(own(json!({"responseStatus": {"response": "notResponded"}})).my_response, "");
        let mine = own(json!({"isOrganizer": true, "responseStatus": {"response": "organizer"}}));
        assert_eq!((mine.can_edit, mine.can_respond, mine.my_response.as_str()), (true, false, ""));
        assert!(own(json!({"attendees": []})).can_edit);
        assert!(!own(json!({"isCancelled": true})).can_respond);

        let (base, log) = fake_graph(|request| {
            if request.method == "DELETE" {
                (404, json!({"error": {"code": "ErrorItemNotFound", "message": "no"}}).to_string())
            } else {
                (202, String::new())
            }
        });
        let client = Client::new(&base, "t");
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).expect("dia");
        let at = |hour| day.and_hms_opt(hour, 0, 0).expect("hora");
        let change = EventChange {
            times: Some(crate::model::EventTimes { start: at(9), end: at(10), all_day: false }),
            ..EventChange::default()
        };
        client.update_event(&mine, &change, EventScope::One, "Romance Standard Time").expect("cambio");
        let eva = EventAttendee { email: "eva@x.com".into(), kind: "optional".into(), ..EventAttendee::default() };
        assert_eq!(
            change_json(&EventChange { guests: Some(vec![eva]), ..EventChange::default() }, "UTC"),
            json!({"attendees": [{"emailAddress": {"address": "eva@x.com", "name": "eva@x.com"}, "type": "optional"}]})
        );
        let title = EventChange { title: Some("Nuevo".into()), location: Some(String::new()), ..EventChange::default() };
        client.update_event(&mine, &title, EventScope::Series, "UTC").expect("serie");
        client.delete_event(&mine, EventScope::One).expect("lo ya borrado vale");
        client.respond(&event_path(&guest, EventScope::Series), EventResponse::Decline).expect("respuesta");
        let log = log.lock().expect("log");
        let sent: Vec<(&str, &str)> = log.iter().map(|request| (request.method.as_str(), request.path.trim_start_matches("/v1.0"))).collect();
        assert_eq!(
            sent,
            [
                ("PATCH", "/me/calendars/c/events/e%2F1"),
                ("PATCH", "/me/calendars/c/events/serie"),
                ("DELETE", "/me/calendars/c/events/e%2F1"),
                ("POST", "/me/calendars/c/events/serie/decline"),
            ]
        );
        let body = |index: usize| serde_json::from_str::<Value>(&log[index].body).expect("json");
        assert_eq!(
            body(0),
            json!({"isAllDay": false, "start": {"dateTime": "2026-12-15T09:00:00", "timeZone": "Romance Standard Time"},
                "end": {"dateTime": "2026-12-15T10:00:00", "timeZone": "Romance Standard Time"}})
        );
        assert_eq!(body(1), json!({"subject": "Nuevo", "location": {"displayName": ""}}));
        assert_eq!(body(3), json!({"sendResponse": true}));
    }

    #[test]
    fn meeting_mail_brings_its_invitation() {
        let (base, log) = fake_graph(|request| {
            let body = if request.path.contains("eventMessage/event") {
                json!({"meetingMessageType": "meetingRequest", "event": {
                    "id": "e", "iCalUId": "u", "subject": "Comité", "type": "seriesMaster", "isOrganizer": false,
                    "start": {"dateTime": "2026-06-01T10:00:00"}, "end": {"dateTime": "2026-06-01T11:00:00"},
                    "organizer": {"emailAddress": {"name": "Eva", "address": "eva@x.com"}},
                    "attendees": [{"emailAddress": {"address": "ana@x.com"}}], "responseStatus": {"response": "accepted"}}})
            } else if request.path.contains("normal") {
                json!({"body": {"contentType": "text", "content": "Hola"}})
            } else {
                json!({"@odata.type": "#microsoft.graph.eventMessageRequest", "body": {"contentType": "text", "content": "Ven"}})
            };
            (200, body.to_string())
        });
        let client = Client::new(&base, "t");
        let message = |id: &str| MailMessage { remote_id: id.into(), ..MailMessage::default() };
        let found = client.fetch_body(&message("cita")).expect("cuerpo").invitation.expect("invitacion");
        assert_eq!((found.event_id.as_str(), found.organizer_email.as_str(), found.response.as_str()), ("e", "eva@x.com", "accepted"));
        assert!(found.recurring && !found.cancelled);
        let before = log.lock().expect("log").len();
        assert_eq!(client.fetch_body(&message("normal")).expect("cuerpo").invitation, None);
        assert_eq!(log.lock().expect("log").len(), before + 1, "un correo normal no pide nada mas");
        assert_eq!(invitation_from_json(&json!({"meetingMessageType": "meetingAccepted", "event": {"id": "e"}})), None);
    }

    #[test]
    fn all_day_events_do_not_show_a_time_range() {
        let event = event_from_json(
            &json!({
                "isAllDay": true,
                "start": {"dateTime": "2026-06-01T12:00:00.0000000"},
                "end": {"dateTime": "2026-06-02T12:00:00.0000000"}
            }),
            &CalendarInfo::default(),
        );
        assert!(event.time.contains("Todo el día"), "{}", event.time);
    }

    #[test]
    fn encoding_keeps_safe_characters_only() {
        assert_eq!(encode("a b/c=d-_.~"), "a%20b%2Fc%3Dd-_.~");
    }

    /// Necesita Internet: `cargo test -- --ignored https_agent_trusts`.
    #[test]
    #[ignore]
    fn https_agent_trusts_google_and_microsoft_certificates() {
        for url in [
            "https://oauth2.googleapis.com/token",
            "https://gmail.googleapis.com/",
            "https://tasks.googleapis.com/",
            "https://people.googleapis.com/",
            "https://login.microsoftonline.com/",
            "https://graph.microsoft.com/v1.0/",
        ] {
            if let Err(error) = https_agent().get(url).call() {
                panic!("{url}: {error}");
            }
        }
    }
}
