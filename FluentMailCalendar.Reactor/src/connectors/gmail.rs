//! Gmail con su API: permite pedir un permiso mas concreto que el acceso total que exige IMAP.

use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use serde_json::{Value, json};

use super::graph::{Profile, https_agent};
use super::{Conversation, events, MessagePage, QueuedMoveError, ServerSearchPage, imap, oauth, relocated_message, smtp};
use crate::model::{
    CalendarEvent, CalendarInfo, ContactCard, Draft, EventAttendee, EventChange, EventResponse, EventScope, FolderRole, MailAccount, MailFolder, MailMessage,
    MessageBody, NewEvent, TaskItem, TaskList,
    parse_recipients, recipient_address,
};
use crate::services::mail_search::{MailSearch, SearchField};

const GMAIL_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const TASKS_BASE: &str = "https://tasks.googleapis.com/tasks/v1";
const PEOPLE_BASE: &str = "https://people.googleapis.com/v1";
const CALENDAR_BASE: &str = "https://www.googleapis.com/calendar/v3";
const USERINFO: &str = "https://www.googleapis.com/oauth2/v3/userinfo";
/// Gmail no tiene etiqueta de archivo: es el correo que ha salido de la bandeja de entrada.
const ARCHIVE_ID: &str = "FM_ARCHIVE";
const ARCHIVE_QUERY: &str = "-in:inbox -in:sent -in:drafts -in:trash -in:spam";
const SYSTEM_LABELS: [(&str, FolderRole); 5] = [
    ("INBOX", FolderRole::Inbox),
    ("SENT", FolderRole::Sent),
    ("DRAFT", FolderRole::Drafts),
    ("TRASH", FolderRole::Trash),
    ("SPAM", FolderRole::Junk),
];
const MAX_LABELS: usize = 60;
const MAX_PAGE_SIZE: usize = 500;
/// Cada mensaje de la lista es una peticion. Muy por debajo del limite de Gmail por usuario.
const PARALLEL_REQUESTS: usize = 8;
const HEADERS: [&str; 15] = [
    "From",
    "To",
    "Cc",
    "Reply-To",
    "Subject",
    "Date",
    "Message-ID",
    "References",
    "In-Reply-To",
    "Content-Type",
    // Senales de correo masivo o automatico para la bandeja inteligente.
    "List-Unsubscribe",
    "List-Id",
    "Auto-Submitted",
    "Precedence",
    // Para el aviso de estafas.
    "Authentication-Results",
];

pub fn fetch_profile(access_token: &str) -> Result<Profile, String> {
    let value = Client::new("", access_token).get_url(USERINFO)?;
    Ok(Profile {
        display_name: value["name"].as_str().unwrap_or_default().to_string(),
        address: value["email"].as_str().unwrap_or_default().to_string(),
    })
}

pub fn list_folders(account: &MailAccount) -> Result<Vec<MailFolder>, String> {
    Client::for_account(account)?.list_folders()
}

pub fn fetch_page(account: &MailAccount, folder: &MailFolder, offset: u32, limit: u32) -> Result<MessagePage, String> {
    Client::for_account(account)?.fetch_page(folder, offset as usize, limit as usize)
}

pub fn refresh_older(account: &MailAccount, folder: &MailFolder, older: &[MailMessage]) -> Result<super::OlderChanges, String> {
    Client::for_account(account)?.refresh_older(folder, older)
}

pub fn fetch_body(account: &MailAccount, message: &MailMessage) -> Result<MessageBody, String> {
    Ok(imap::parse_body(&fetch_raw(account, message)?))
}

pub fn search_messages(
    account: &MailAccount, folders: &[MailFolder], query: &MailSearch, limit: usize,
) -> Result<ServerSearchPage, String> {
    Client::for_account(account)?.search_messages(folders, query, limit)
}

pub fn fetch_conversation(
    account: &MailAccount, folders: &[MailFolder], anchor: &MailMessage,
) -> Result<Conversation, String> {
    Client::for_account(account)?.fetch_conversation(folders, anchor)
}

fn gmail_search_expression(query: &MailSearch) -> Result<String, String> {
    let mut clauses = Vec::new();
    for term in &query.terms {
        let value = format!("\"{}\"", term.value.replace('\\', "\\\\").replace('"', "\\\""));
        let clause = match term.field {
            SearchField::Any => value,
            SearchField::Sender => format!("from:{value}"),
            SearchField::Recipient => format!("{{to:{value} cc:{value}}}"),
            SearchField::Subject => format!("subject:{value}"),
            SearchField::Attachment => format!("filename:{value}"),
            SearchField::Body => return Err("Gmail no ofrece un filtro exclusivo del cuerpo. Busca esas palabras como texto libre.".into()),
        };
        clauses.push(clause);
    }
    if let Some(after) = query.after {
        clauses.push(format!("after:{}", after.saturating_sub(1)));
    }
    if let Some(before) = query.before {
        clauses.push(format!("before:{before}"));
    }
    if let Some(attached) = query.attachments {
        clauses.push(if attached { "has:attachment".into() } else { "-has:attachment".into() });
    }
    Ok(clauses.join(" "))
}

fn search_folder<'a>(message: &Value, folders: &'a [MailFolder]) -> &'a str {
    let labels = message["labelIds"].as_array();
    let has = |id: &str| labels.is_some_and(|labels| labels.iter().any(|label| label.as_str() == Some(id)));
    // Papelera y spam ganan a otras etiquetas. Las etiquetas del usuario siguen ordenadas por
    // la lista de carpetas. El archivo virtual sirve para correo sin una etiqueta visible.
    ["TRASH", "SPAM", "INBOX", "SENT", "DRAFT"].into_iter().find(|id| has(id))
        .or_else(|| folders.iter().find(|folder| has(&folder.id)).map(|folder| folder.id.as_str()))
        .unwrap_or(ARCHIVE_ID)
}

pub fn fetch_raw(account: &MailAccount, message: &MailMessage) -> Result<Vec<u8>, String> {
    Client::for_account(account)?.fetch_raw(message)
}

pub fn download_attachment(account: &MailAccount, message: &MailMessage, attachment_id: &str) -> Result<Vec<u8>, String> {
    imap::attachment_from_raw(&Client::for_account(account)?.fetch_raw(message)?, attachment_id)
}

pub fn set_read(account: &MailAccount, message: &MailMessage, read: bool) -> Result<(), String> {
    Client::for_account(account)?.set_read(message, read)
}

pub fn move_message(account: &MailAccount, message: &MailMessage, target_id: &str) -> Result<(), String> {
    Client::for_account(account)?.move_message(message, target_id)
}

/// En Gmail, la marca de seguimiento es la estrella.
pub fn set_flagged(account: &MailAccount, message: &MailMessage, flagged: bool) -> Result<(), String> {
    let client = Client::for_account(account)?;
    if flagged { client.modify(message, &["STARRED"], &[]) } else { client.modify(message, &[], &["STARRED"]) }
}

pub fn apply_queued_move(account: &MailAccount, message: &MailMessage, target: &MailFolder) -> Result<Option<MailMessage>, QueuedMoveError> {
    let client = Client::for_account(account).map_err(QueuedMoveError::Retry)?;
    client.apply_queued_move(message, target)
}

pub fn send(account: &MailAccount, draft: &Draft) -> Result<(), String> {
    let raw = raw_with_bcc(smtp::build_message(account, draft)?.formatted(), &draft.bcc);
    Client::for_account(account)?.send_raw(&raw)
}

fn tasks_client(account: &MailAccount) -> Result<Client, String> {
    Ok(Client::new(TASKS_BASE, &oauth::access_token(account)?))
}

pub fn list_tasks(account: &MailAccount) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
    tasks_client(account)?.list_tasks()
}

pub fn add_task(
    account: &MailAccount,
    list_id: &str,
    title: &str,
    due: Option<chrono::NaiveDate>,
) -> Result<TaskItem, String> {
    tasks_client(account)?.add_task(list_id, title, due)
}

pub fn set_task_completed(account: &MailAccount, task: &TaskItem, completed: bool) -> Result<(), String> {
    tasks_client(account)?.set_task_completed(task, completed)
}

pub fn delete_task(account: &MailAccount, task: &TaskItem) -> Result<(), String> {
    tasks_client(account)?.delete_task(task)
}

pub fn list_contacts(account: &MailAccount) -> Result<Vec<ContactCard>, String> {
    Client::new(PEOPLE_BASE, &oauth::access_token(account)?).list_contacts()
}

/// Calendarios de la cuenta y sus eventos entre dos dias, el ultimo excluido.
pub fn calendar_range(
    account: &MailAccount,
    first: chrono::NaiveDate,
    end: chrono::NaiveDate,
) -> Result<(Vec<CalendarInfo>, Vec<CalendarEvent>), String> {
    Client::new(CALENDAR_BASE, &oauth::access_token(account)?).calendar_range(&account.id, first, end)
}

pub fn create_event(account: &MailAccount, calendar_id: &str, event: &NewEvent) -> Result<(), String> {
    Client::new(CALENDAR_BASE, &oauth::access_token(account)?).create_event(calendar_id, event, events::local_zone())
}

fn calendar_client(account: &MailAccount) -> Result<Client, String> {
    Ok(Client::new(CALENDAR_BASE, &oauth::access_token(account)?))
}

pub fn update_event(account: &MailAccount, event: &CalendarEvent, change: &EventChange, scope: EventScope) -> Result<(), String> {
    calendar_client(account)?.update_event(event, change, scope, events::local_zone())
}

pub fn delete_event(account: &MailAccount, event: &CalendarEvent, scope: EventScope) -> Result<(), String> {
    calendar_client(account)?.delete_event(event, scope)
}

pub fn respond_event(account: &MailAccount, event: &CalendarEvent, response: EventResponse) -> Result<(), String> {
    calendar_client(account)?.respond(&event_path(event, EventScope::Series), response)
}

pub fn answer_invitation(account: &MailAccount, uid: &str, response: EventResponse) -> Result<(), String> {
    calendar_client(account)?.answer_invitation(uid, response)
}

/// Contesta por correo una invitacion cuyo calendario no lleva Google.
pub fn send_event_reply(account: &MailAccount, reply: &smtp::EventReply<'_>) -> Result<(), String> {
    Client::for_account(account)?.send_raw(&smtp::build_event_reply(account, reply)?.formatted())
}

fn calendar_from_json(account_id: &str, value: &Value) -> CalendarInfo {
    let text = |key: &str| value[key].as_str().unwrap_or_default().trim();
    let name = [text("summaryOverride"), text("summary")].into_iter().find(|name| !name.is_empty()).unwrap_or("Calendario");
    CalendarInfo {
        id: text("id").to_string(),
        account_id: account_id.to_string(),
        name: name.to_string(),
        color: Some(text("backgroundColor")).filter(|color| color.len() == 7 && color.starts_with('#')).unwrap_or_default().to_uppercase(),
        can_edit: matches!(text("accessRole"), "owner" | "writer"),
        is_default: value["primary"].as_bool().unwrap_or(false),
    }
}

fn google_response(status: &str) -> Option<&'static str> {
    match status {
        "accepted" => Some("accepted"),
        "declined" => Some("declined"),
        "tentative" => Some("tentativelyAccepted"),
        _ => None,
    }
}

/// Cuerpo de `PATCH`: solo lo cambiado. Google mezcla lo nuevo con lo que hay, asi que al pasar de
/// hora a todo el dia, o al reves, hay que vaciar el otro campo.
fn change_json(change: &EventChange, zone: chrono_tz::Tz) -> Value {
    let mut body = json!({});
    if let Some(title) = &change.title {
        body["summary"] = json!(title.trim());
    }
    if let Some(location) = &change.location {
        body["location"] = json!(location.trim());
    }
    if let Some(times) = &change.times {
        let moment = |value: chrono::NaiveDateTime| {
            if times.all_day {
                json!({"date": value.date().to_string(), "dateTime": null, "timeZone": null})
            } else {
                json!({"date": null, "dateTime": value.format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": zone.name()})
            }
        };
        body["start"] = moment(times.start);
        body["end"] = moment(times.end);
    }
    body
}

/// Direccion de un evento, o de su serie entera. Los cambios avisan a los invitados.
fn event_path(event: &CalendarEvent, scope: EventScope) -> String {
    let own = event.id.strip_prefix(&event.calendar_id).and_then(|rest| rest.strip_prefix('/')).unwrap_or(&event.id);
    let id = if scope == EventScope::Series && !event.series_id.is_empty() { &event.series_id } else { own };
    format!("/calendars/{}/events/{}?sendUpdates=all", encode(&event.calendar_id), encode(id))
}

/// `None` si no es un evento que mostrar: los cancelados y la marca de «desde donde trabajo».
fn event_from_json(value: &Value, calendar: &CalendarInfo) -> Option<CalendarEvent> {
    if value["status"].as_str() == Some("cancelled") || value["eventType"].as_str() == Some("workingLocation") {
        return None;
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_string();
    let all_day = value["start"]["date"].is_string();
    let moment = |key: &str| -> Option<i64> {
        if all_day {
            // Fechas sin zona: son dias del equipo, no instantes.
            crate::planner::parse_day(value[key]["date"].as_str()?).map(crate::planner::local_midnight)
        } else {
            chrono::DateTime::parse_from_rfc3339(value[key]["dateTime"].as_str()?).ok().map(|date| date.timestamp())
        }
    };
    let (start, end) = (moment("start"), moment("end"));
    let person = |value: &Value| Some(text(&value["displayName"])).filter(|name| !name.is_empty()).unwrap_or_else(|| text(&value["email"]));
    let attendees = value["attendees"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| EventAttendee {
            name: text(&item["displayName"]),
            email: text(&item["email"]),
            response: google_response(item["responseStatus"].as_str().unwrap_or_default()).unwrap_or("none").to_string(),
            kind: if item["resource"].as_bool() == Some(true) {
                "resource"
            } else if item["optional"].as_bool() == Some(true) {
                "optional"
            } else {
                "required"
            }
            .to_string(),
        })
        .collect();
    let me = value["attendees"].as_array().into_iter().flatten().find(|item| item["self"].as_bool() == Some(true));
    // Un evento sin organizador es del propio calendario.
    let is_organizer = value["organizer"].is_null() || value["organizer"]["self"].as_bool() == Some(true);
    let video = value["conferenceData"]["entryPoints"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["entryPointType"].as_str() == Some("video"))
        .map(|entry| text(&entry["uri"]));
    let description = value["description"].as_str().unwrap_or_default();
    // Google admite HTML en la descripcion; si no lo lleva, sus saltos de linea deben conservarse.
    let is_html = ["<br", "<p>", "<a ", "<b>", "<ul>", "<div", "<span", "</"].iter().any(|tag| description.contains(tag));
    let title = text(&value["summary"]);
    Some(CalendarEvent {
        // El mismo evento puede estar en dos calendarios de la cuenta.
        id: format!("{}/{}", calendar.id, text(&value["id"])),
        title: if title.is_empty() { "(Sin título)".to_string() } else { title },
        start_epoch: start,
        end_epoch: end,
        all_day,
        time: events::time_text(start, end, all_day),
        location: text(&value["location"]),
        calendar: calendar.name.clone(),
        account_id: calendar.account_id.clone(),
        calendar_id: calendar.id.clone(),
        notes: events::clip_notes(&if is_html { crate::store::templates::html_to_text(description) } else { description.to_string() }),
        organizer: person(&value["organizer"]),
        organizer_email: text(&value["organizer"]["email"]),
        can_edit: calendar.can_edit
            && value["locked"].as_bool() != Some(true)
            && value["eventType"].as_str() != Some("birthday")
            && (is_organizer || value["guestsCanModify"].as_bool() == Some(true)),
        can_respond: calendar.can_edit && !is_organizer && me.is_some(),
        my_response: me
            .filter(|_| !is_organizer)
            .and_then(|me| google_response(me["responseStatus"].as_str().unwrap_or_default()))
            .unwrap_or_default()
            .to_string(),
        series_id: text(&value["recurringEventId"]),
        attendees,
        online_url: video.filter(|url| !url.is_empty()).unwrap_or_else(|| text(&value["hangoutLink"])),
        web_link: text(&value["htmlLink"]),
        recurring: value["recurringEventId"].as_str().is_some_and(|id| !id.is_empty()),
        cancelled: false,
        show_as: match (value["eventType"].as_str(), value["transparency"].as_str(), value["status"].as_str()) {
            (Some("outOfOffice"), _, _) => "oof",
            (_, Some("transparent"), _) => "free",
            (_, _, Some("tentative")) => "tentative",
            _ => "busy",
        }
        .to_string(),
    })
}

/// Sin asistentes: invitar a alguien envia correo en nombre del usuario.
fn new_event_json(event: &NewEvent, zone: chrono_tz::Tz) -> Value {
    let moment = |value: chrono::NaiveDateTime| {
        if event.all_day {
            json!({"date": value.date().to_string()})
        } else {
            json!({"dateTime": value.format("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": zone.name()})
        }
    };
    let mut body = json!({"summary": event.title, "start": moment(event.start), "end": moment(event.end)});
    if !event.location.trim().is_empty() {
        body["location"] = json!(event.location.trim());
    }
    if !event.notes.trim().is_empty() {
        body["description"] = json!(event.notes.trim());
    }
    if let Some(rule) = &event.recurrence {
        body["recurrence"] = json!([format!("RRULE:{}", events::recurrence_rule(rule, event, zone))]);
    }
    body
}

fn task_from_json(list_id: &str, value: &Value) -> TaskItem {
    TaskItem {
        id: value["id"].as_str().unwrap_or_default().to_string(),
        list_id: list_id.to_string(),
        title: value["title"].as_str().unwrap_or_default().to_string(),
        completed: value["status"].as_str() == Some("completed"),
        due: value["due"].as_str().and_then(crate::planner::parse_day),
    }
}

fn contact_from_json(value: &Value) -> ContactCard {
    let strings = |list: &str, field: &str| -> Vec<String> {
        value[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item[field].as_str())
            .map(str::to_string)
            .collect()
    };
    ContactCard {
        id: value["resourceName"].as_str().unwrap_or_default().to_string(),
        name: strings("names", "displayName").into_iter().next().unwrap_or_default(),
        company: strings("organizations", "name").into_iter().next().unwrap_or_default(),
        emails: strings("emailAddresses", "value"),
        phones: strings("phoneNumbers", "value"),
    }
}

/// `lettre` quita la copia oculta de las cabeceras, pero la API de Gmail lee de ahi los destinatarios
/// (y la borra antes de entregar el mensaje).
fn raw_with_bcc(raw: Vec<u8>, bcc: &str) -> Vec<u8> {
    let addresses: Vec<String> = parse_recipients(bcc).iter().map(|item| recipient_address(item).to_string()).collect();
    if addresses.is_empty() {
        return raw;
    }
    let mut out = format!("Bcc: {}\r\n", addresses.join(", ")).into_bytes();
    out.extend(raw);
    out
}

fn role_of_label(id: &str) -> FolderRole {
    SYSTEM_LABELS.iter().find(|(label, _)| *label == id).map_or(FolderRole::Other, |(_, role)| *role)
}

/// Solo interesan las etiquetas propias y las de sistema que funcionan como carpetas.
fn is_folder_label(label: &Value) -> bool {
    let id = label["id"].as_str().unwrap_or_default();
    label["type"].as_str() == Some("user") || SYSTEM_LABELS.iter().any(|(system, _)| *system == id)
}

fn folder_from_label(label: &Value) -> MailFolder {
    let id = label["id"].as_str().unwrap_or_default();
    let role = role_of_label(id);
    let name = match role.label() {
        Some(name) => name.to_string(),
        None => imap::display_name(label["name"].as_str().unwrap_or(id), Some("/")),
    };
    MailFolder {
        id: id.to_string(),
        name,
        role,
        unread: label["messagesUnread"].as_u64().unwrap_or_default() as u32,
        total: label["messagesTotal"].as_u64().unwrap_or_default() as u32,
    }
}

fn message_from_metadata(folder_id: &str, value: &Value) -> MailMessage {
    let id = value["id"].as_str().unwrap_or_default();
    let mut header = String::new();
    let mut has_content_type = false;
    for item in value["payload"]["headers"].as_array().into_iter().flatten() {
        if let (Some(name), Some(text)) = (item["name"].as_str(), item["value"].as_str()) {
            has_content_type |= name.eq_ignore_ascii_case("Content-Type");
            header.push_str(&format!("{name}: {text}\r\n"));
        }
    }
    if !has_content_type && let Some(mime) = value["payload"]["mimeType"].as_str() {
        header.push_str(&format!("Content-Type: {mime}\r\n"));
    }
    header.push_str("\r\n");

    let labels = value["labelIds"].as_array();
    let unread = labels.is_some_and(|labels| labels.iter().any(|label| label == "UNREAD"));
    let mut message = imap::message_from_headers(format!("gmail-{folder_id}-{id}"), id, folder_id, header.as_bytes(), unread);
    message.is_draft = labels.is_some_and(|labels| labels.iter().any(|label| label == "DRAFT"));
    message.flagged = labels.is_some_and(|labels| labels.iter().any(|label| label == "STARRED"));
    message.conversation_id = value["threadId"].as_str().unwrap_or_default().into();
    message.labels = labels
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|label| label.starts_with("CATEGORY_") || *label == "IMPORTANT")
        .map(str::to_string)
        .collect();
    message.preview = mail_parser::decoders::html::html_to_text(value["snippet"].as_str().unwrap_or_default())
        .trim()
        .to_string();
    if message.date_epoch == 0 {
        message.date_epoch = value["internalDate"]
            .as_str()
            .and_then(|millis| millis.parse::<i64>().ok())
            .map_or(0, |millis| millis / 1000);
    }
    message
}

/// Aplica `work` a cada elemento con varias conexiones a la vez, conservando el orden.
fn parallel_map<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, Result<R, String>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..PARALLEL_REQUESTS.min(items.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            return done;
                        };
                        done.push((index, work(item)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_default()).collect()
    });
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

struct Client {
    base: String,
    token: String,
}

impl Client {
    fn new(base: &str, token: &str) -> Self {
        Self { base: base.to_string(), token: token.to_string() }
    }

    fn for_account(account: &MailAccount) -> Result<Self, String> {
        Ok(Self::new(GMAIL_BASE, &oauth::access_token(account)?))
    }

    fn get(&self, path: &str) -> Result<Value, String> {
        self.get_url(&format!("{}{path}", self.base))
    }

    fn get_url(&self, url: &str) -> Result<Value, String> {
        let mut response = https_agent()
            .get(url)
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let text = response
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_string()
            .map_err(|error| error.to_string())?;
        decode_response(status, &text)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        let mut response = https_agent()
            .post(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(|error| error.to_string())?;
        decode_response(status, &text)
    }

    fn change(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let auth = format!("Bearer {}", self.token);
        let result = match body {
            Some(body) => https_agent()
                .patch(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json")
                .send(body.to_string()),
            None => {
                debug_assert_eq!(method, "DELETE");
                https_agent().delete(&url).header("Authorization", &auth).call()
            }
        };
        let mut response = result.map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(|error| error.to_string())?;
        decode_response(status, &text)
    }

    /// Recorre las paginas de una lista de las API de Google.
    fn paged(&self, path: &str, field: &str) -> Result<Vec<Value>, String> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let mut items = Vec::new();
        let mut token = String::new();
        loop {
            let page = if token.is_empty() {
                self.get(path)?
            } else {
                self.get(&format!("{path}{separator}pageToken={}", encode(&token)))?
            };
            items.extend(page[field].as_array().cloned().unwrap_or_default());
            match page["nextPageToken"].as_str() {
                Some(next) if !next.is_empty() => token = next.to_string(),
                _ => return Ok(items),
            }
        }
    }

    fn list_tasks(&self) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
        let mut lists = Vec::new();
        let mut tasks = Vec::new();
        for list in self.paged("/users/@me/lists?maxResults=100", "items")? {
            let id = list["id"].as_str().unwrap_or_default().to_string();
            let path = format!("/lists/{}/tasks?maxResults=100&showCompleted=true&showHidden=true", encode(&id));
            let items = self.paged(&path, "items")?;
            tasks.extend(items.iter().map(|item| task_from_json(&id, item)));
            lists.push(TaskList { name: list["title"].as_str().unwrap_or_default().to_string(), id });
        }
        Ok((lists, tasks))
    }

    fn add_task(&self, list_id: &str, title: &str, due: Option<chrono::NaiveDate>) -> Result<TaskItem, String> {
        let mut body = json!({"title": title});
        if let Some(due) = due {
            body["due"] = json!(format!("{due}T00:00:00.000Z"));
        }
        let created = self.post(&format!("/lists/{}/tasks", encode(list_id)), &body)?;
        Ok(task_from_json(list_id, &created))
    }

    fn set_task_completed(&self, task: &TaskItem, completed: bool) -> Result<(), String> {
        let status = if completed { "completed" } else { "needsAction" };
        let path = format!("/lists/{}/tasks/{}", encode(&task.list_id), encode(&task.id));
        self.change("PATCH", &path, Some(&json!({"status": status}))).map(drop)
    }

    fn delete_task(&self, task: &TaskItem) -> Result<(), String> {
        let path = format!("/lists/{}/tasks/{}", encode(&task.list_id), encode(&task.id));
        self.change("DELETE", &path, None).map(drop)
    }

    fn calendar_range(
        &self,
        account_id: &str,
        first: chrono::NaiveDate,
        end: chrono::NaiveDate,
    ) -> Result<(Vec<CalendarInfo>, Vec<CalendarEvent>), String> {
        // `freeBusyReader` solo deja saber si hay hueco, no que eventos hay.
        let mut calendars: Vec<CalendarInfo> = self
            .paged("/users/me/calendarList?maxResults=250&minAccessRole=reader", "items")?
            .iter()
            .map(|item| calendar_from_json(account_id, item))
            .collect();
        calendars.sort_by_key(|calendar| !calendar.is_default);
        let moment = |day: chrono::NaiveDate| {
            let start = chrono::DateTime::from_timestamp(crate::planner::local_midnight(day), 0).unwrap_or_default();
            encode(&start.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        };
        let (from, to) = (moment(first), moment(end));
        let mut found = Vec::new();
        for calendar in &calendars {
            let path = format!(
                "/calendars/{}/events?singleEvents=true&orderBy=startTime&maxResults=2500&timeMin={from}&timeMax={to}",
                encode(&calendar.id)
            );
            match self.paged(&path, "items") {
                Ok(items) => found.extend(items.iter().filter_map(|item| event_from_json(item, calendar))),
                // Una suscripcion cuyo calendario ya no existe sigue en la lista: no impide ver los demas.
                Err(error) if error.contains("Not Found") => {}
                Err(error) => return Err(error),
            }
        }
        Ok((calendars, found))
    }

    fn create_event(&self, calendar_id: &str, event: &NewEvent, zone: chrono_tz::Tz) -> Result<(), String> {
        self.post(&format!("/calendars/{}/events", encode(calendar_id)), &new_event_json(event, zone)).map(drop)
    }

    fn update_event(&self, event: &CalendarEvent, change: &EventChange, scope: EventScope, zone: chrono_tz::Tz) -> Result<(), String> {
        let path = event_path(event, scope);
        let mut body = change_json(change, zone);
        if let Some(guests) = &change.guests {
            // La lista se manda entera: los que siguen, tal como estan alli, con su respuesta.
            let current = self.get(path.split('?').next().unwrap_or(&path))?;
            let known = |email: &str| {
                let mut people = current["attendees"].as_array().into_iter().flatten();
                people.find(|item| item["email"].as_str().is_some_and(|found| found.eq_ignore_ascii_case(email))).cloned()
            };
            body["attendees"] = guests
                .iter()
                .map(|guest| {
                    let email = guest.email.trim();
                    known(email).unwrap_or_else(|| match guest.name.trim() {
                        "" => json!({"email": email}),
                        name => json!({"email": email, "displayName": name}),
                    })
                })
                .collect();
        }
        self.change("PATCH", &path, Some(&body)).map(drop)
    }

    fn delete_event(&self, event: &CalendarEvent, scope: EventScope) -> Result<(), String> {
        match self.change("DELETE", &event_path(event, scope), None) {
            // Si ya no esta, es lo que se queria.
            Err(error) if error == NOT_FOUND || error.contains("Not Found") || error.contains("has been deleted") => Ok(()),
            result => result.map(drop),
        }
    }

    /// Con `attendeesOmitted`, Google cambia solo la respuesta de quien se manda y deja a los demas.
    fn respond(&self, event_path: &str, response: EventResponse) -> Result<(), String> {
        let current = self.get(event_path.split('?').next().unwrap_or(event_path))?;
        let me = current["attendees"].as_array().into_iter().flatten().find(|item| item["self"].as_bool() == Some(true));
        let email = me.and_then(|me| me["email"].as_str()).ok_or("No estás entre los invitados de esta cita.")?;
        let status = match response {
            EventResponse::Accept => "accepted",
            EventResponse::Tentative => "tentative",
            EventResponse::Decline => "declined",
        };
        let body = json!({"attendeesOmitted": true, "attendees": [{"email": email, "responseStatus": status}]});
        self.change("PATCH", event_path, Some(&body)).map(drop)
    }

    fn answer_invitation(&self, uid: &str, response: EventResponse) -> Result<(), String> {
        let found = self.paged(&format!("/calendars/primary/events?iCalUID={}", encode(uid)), "items")?;
        // Con excepciones, la serie es la que no pertenece a otra.
        let event = found
            .iter()
            .find(|item| item["recurringEventId"].is_null())
            .or(found.first())
            .and_then(|item| item["id"].as_str())
            .ok_or("Esta invitación no está en tu calendario de Google. Ábrela en Google Calendar para contestarla.")?;
        self.respond(&format!("/calendars/primary/events/{}?sendUpdates=all", encode(event)), response)
    }

    fn list_contacts(&self) -> Result<Vec<ContactCard>, String> {
        let people = self.paged(
            "/people/me/connections?pageSize=1000&personFields=names,emailAddresses,phoneNumbers,organizations",
            "connections",
        )?;
        Ok(people.iter().map(contact_from_json).collect())
    }

    fn list_folders(&self) -> Result<Vec<MailFolder>, String> {
        let labels = self.get("/labels")?;
        let wanted: Vec<&Value> = labels["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|label| is_folder_label(label))
            .take(MAX_LABELS)
            .collect();
        // La lista no trae contadores: hay que pedirlos etiqueta a etiqueta.
        let mut folders = parallel_map(&wanted, |label| {
            let id = label["id"].as_str().unwrap_or_default();
            Ok(folder_from_label(&self.get(&format!("/labels/{}", encode(id)))?))
        })?;
        folders.push(MailFolder {
            id: ARCHIVE_ID.to_string(),
            name: FolderRole::Archive.label().unwrap_or_default().to_string(),
            role: FolderRole::Archive,
            ..MailFolder::default()
        });
        Ok(folders)
    }

    /// De los antiguos sin leer, cuales lo siguen estando. Se piden solo los ids.
    fn refresh_older(&self, folder: &MailFolder, older: &[MailMessage]) -> Result<super::OlderChanges, String> {
        let mut stale: Vec<&MailMessage> = older.iter().filter(|message| message.unread).collect();
        let mut page_token = String::new();
        // Van de mas reciente a mas antiguo: basta con llegar hasta haberlos encontrado todos.
        while !stale.is_empty() {
            let mut path = format!("/messages?maxResults={MAX_PAGE_SIZE}&labelIds={}&labelIds=UNREAD", encode(&folder.id));
            if !page_token.is_empty() {
                path.push_str(&format!("&pageToken={}", encode(&page_token)));
            }
            let page = self.get(&path)?;
            for item in page["messages"].as_array().into_iter().flatten() {
                stale.retain(|message| item["id"].as_str() != Some(&message.remote_id));
            }
            match page["nextPageToken"].as_str().filter(|next| !next.is_empty() && *next != page_token) {
                Some(next) => page_token = next.to_string(),
                None => break,
            }
        }
        Ok(super::OlderChanges { unread: stale.iter().map(|message| (message.id.clone(), false)).collect(), gone: Vec::new() })
    }

    fn fetch_page(&self, folder: &MailFolder, offset: usize, limit: usize) -> Result<MessagePage, String> {
        let selector = match folder.id.as_str() {
            ARCHIVE_ID => format!("q={}", encode(ARCHIVE_QUERY)),
            "SPAM" | "TRASH" => format!("labelIds={}&includeSpamTrash=true", folder.id),
            id => format!("labelIds={}", encode(id)),
        };
        // La API pagina con testigos, no con posiciones. Cada pagina de ids es barata, asi que se
        // avanza desde el principio y la app no tiene que guardar testigos entre sesiones.
        let wanted = offset + limit;
        let mut ids: Vec<String> = Vec::with_capacity(wanted);
        let mut page_token = String::new();
        let mut estimate = 0;
        loop {
            let size = (wanted - ids.len()).clamp(1, MAX_PAGE_SIZE);
            let mut path = format!("/messages?maxResults={size}&{selector}");
            if !page_token.is_empty() {
                path.push_str(&format!("&pageToken={}", encode(&page_token)));
            }
            let page = self.get(&path)?;
            estimate = estimate.max(page["resultSizeEstimate"].as_u64().unwrap_or_default() as usize);
            ids.extend(
                page["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item["id"].as_str().map(str::to_string)),
            );
            page_token = page["nextPageToken"].as_str().unwrap_or_default().to_string();
            if ids.len() >= wanted || page_token.is_empty() {
                break;
            }
        }
        let has_more = !page_token.is_empty();
        let selected = ids.get(offset..).unwrap_or_default().to_vec();
        let messages = parallel_map(&selected, |id| {
            let value = self.fetch_metadata(id)?;
            Ok(message_from_metadata(&folder.id, &value))
        })?;
        // El archivo no tiene contador: se estima, sin dejar de ofrecer la pagina siguiente.
        let known = offset + messages.len();
        let total = if folder.total > 0 {
            folder.total as usize
        } else if has_more {
            estimate.max(known + 1)
        } else {
            known
        };
        Ok(MessagePage { messages, total: total as u32 })
    }

    fn fetch_metadata(&self, id: &str) -> Result<Value, String> {
        let header_filter: String = HEADERS.iter().map(|name| format!("&metadataHeaders={name}")).collect();
        self.get(&format!("/messages/{}?format=metadata{header_filter}", encode(id)))
    }

    fn fetch_conversation(&self, folders: &[MailFolder], anchor: &MailMessage) -> Result<Conversation, String> {
        let metadata;
        let thread_id = if anchor.conversation_id.is_empty() {
            metadata = self.get(&format!("/messages/{}?format=minimal", encode(&anchor.remote_id)))?;
            metadata["threadId"].as_str().filter(|id| !id.is_empty())
                .ok_or("Gmail no devolvió el identificador de esta conversación.")?
        } else {
            &anchor.conversation_id
        };
        let header_filter: String = HEADERS.iter().map(|name| format!("&metadataHeaders={name}")).collect();
        let thread = self.get(&format!("/threads/{}?format=metadata{header_filter}", encode(thread_id)))?;
        if thread["id"].as_str() != Some(thread_id) {
            return Err("Gmail devolvió una conversación distinta.".into());
        }
        let items = thread["messages"].as_array().ok_or("Gmail no devolvió los mensajes de la conversación.")?;
        let messages = items.iter()
            .filter(|item| item["id"].as_str().is_some_and(|id| !id.is_empty()))
            .filter(|item| item["threadId"].as_str().is_none_or(|id| id == thread_id))
            .filter(|item| !item["labelIds"].as_array().is_some_and(|labels| labels.iter().any(|label| label == "DRAFT")))
            .map(|item| {
                let mut message = message_from_metadata(search_folder(item, folders), item);
                message.conversation_id = thread_id.to_string();
                message
            }).collect();
        Ok(Conversation { messages, partial: false })
    }

    fn search_messages(&self, folders: &[MailFolder], query: &MailSearch, limit: usize) -> Result<ServerSearchPage, String> {
        let expression = gmail_search_expression(query)?;
        let page = self.get(&format!("/messages?maxResults={limit}&q={}", encode(&expression)))?;
        let ids: Vec<_> = page["messages"].as_array().into_iter().flatten()
            .filter_map(|item| item["id"].as_str().filter(|id| !id.is_empty()))
            .take(limit).collect();
        let messages = parallel_map(&ids, |id| {
            let value = self.fetch_metadata(id)?;
            let mut message = message_from_metadata(search_folder(&value, folders), &value);
            if let Some(attachments) = query.attachments {
                message.has_attachments = attachments;
            }
            Ok(message)
        })?;
        Ok(ServerSearchPage { messages: messages.into_iter().filter(|message| !message.id.is_empty()).collect(),
            has_more: page["nextPageToken"].is_string(), ..ServerSearchPage::default() })
    }

    fn fetch_raw(&self, message: &MailMessage) -> Result<Vec<u8>, String> {
        let value = self.get(&format!("/messages/{}?format=raw&fields=raw", encode(&message.remote_id)))?;
        let raw = value["raw"].as_str().ok_or_else(|| "Gmail no devolvió el mensaje.".to_string())?;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw.trim_end_matches('='))
            .map_err(|error| error.to_string())
    }

    fn modify(&self, message: &MailMessage, add: &[&str], remove: &[&str]) -> Result<(), String> {
        let path = format!("/messages/{}/modify", encode(&message.remote_id));
        self.post(&path, &json!({"addLabelIds": add, "removeLabelIds": remove})).map(drop)
    }

    fn set_read(&self, message: &MailMessage, read: bool) -> Result<(), String> {
        let result = if read {
            self.modify(message, &[], &["UNREAD"])
        } else {
            self.modify(message, &["UNREAD"], &[])
        };
        match result {
            // Borrado desde otro sitio: no queda nada que marcar ni que reintentar.
            Err(error) if error == NOT_FOUND => Ok(()),
            result => result,
        }
    }

    fn move_message(&self, message: &MailMessage, target: &str) -> Result<(), String> {
        let id = encode(&message.remote_id);
        if target == "TRASH" {
            return self.post(&format!("/messages/{id}/trash"), &json!({})).map(drop);
        }
        let source = message.folder_id.as_str();
        if source == "TRASH" {
            self.post(&format!("/messages/{id}/untrash"), &json!({}))?;
        }
        // Enviados y Borradores no son etiquetas que se puedan quitar, y el archivo no es etiqueta.
        let removable = !matches!(source, ARCHIVE_ID | "TRASH" | "SENT" | "DRAFT");
        let remove: &[&str] = if removable { &[source] } else { &[] };
        let add: &[&str] = if target == ARCHIVE_ID { &[] } else { &[target] };
        if add.is_empty() && remove.is_empty() {
            return Ok(());
        }
        self.modify(message, add, remove)
    }

    fn apply_queued_move(&self, message: &MailMessage, target: &MailFolder) -> Result<Option<MailMessage>, QueuedMoveError> {
        if matches!(target.id.as_str(), "SENT" | "DRAFT")
            || (target.id == ARCHIVE_ID && matches!(message.folder_id.as_str(), "SENT" | "DRAFT"))
        {
            return Err(QueuedMoveError::Review("Gmail reserva las etiquetas de Enviados y Borradores.".into()));
        }
        if target.id == ARCHIVE_ID {
            let id = encode(&message.remote_id);
            if message.folder_id == "TRASH" {
                self.post(&format!("/messages/{id}/untrash"), &json!({})).map_err(QueuedMoveError::Review)?;
            }
            let mut remove = vec!["INBOX"];
            if !matches!(message.folder_id.as_str(), "INBOX" | "TRASH" | ARCHIVE_ID) {
                remove.push(&message.folder_id);
            }
            self.modify(message, &[], &remove).map_err(QueuedMoveError::Review)?;
        } else {
            self.move_message(message, &target.id).map_err(QueuedMoveError::Review)?;
        }
        Ok(Some(relocated_message(message, &target.id,
            format!("gmail-{}-{}", target.id, message.remote_id), message.remote_id.clone())))
    }

    fn send_raw(&self, raw: &[u8]) -> Result<(), String> {
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        self.post("/messages/send", &json!({"raw": encoded})).map(drop)
    }
}

/// Texto con el que Gmail responde 404 cuando el mensaje ya no existe.
const NOT_FOUND: &str = "Requested entity was not found.";

fn decode_response(status: u16, text: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(text).unwrap_or_default();
    match status {
        200..=299 => Ok(value),
        401 => Err("La sesión de Google ha caducado. Vuelve a iniciar sesión en Configuración › Cuentas.".to_string()),
        _ => Err(value["error"]["message"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| format!("Google devolvió HTTP {status}."))),
    }
}

fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::graph::tests::fake_graph;
    use super::*;

    #[test]
    fn conversation_gets_thread_headers_and_keeps_sent_and_inbox_labels() {
        let (base, log) = fake_graph(|request| {
            let body = if request.path.contains("/messages/first?") {
                json!({"threadId":"t/1"})
            } else {
                json!({"id":"t/1", "messages":[
                    {"id":"first", "labelIds":["INBOX","Label_7","UNREAD"], "payload":{"headers":[{"name":"Subject","value":"Acta"}]}},
                    {"id":"reply", "threadId":"t/1", "labelIds":["SENT"], "internalDate":"10000",
                     "payload":{"headers":[{"name":"Content-Type","value":"multipart/mixed; boundary=a"}]}},
                    {"id":"draft", "labelIds":["DRAFT"]},
                ]})
            };
            (200, body.to_string())
        });
        let anchor = MailMessage { remote_id: "first".into(), ..MailMessage::default() };
        let result = Client::new(&base, "token").fetch_conversation(&[], &anchor).unwrap();
        assert_eq!(result.messages.len(), 2);
        assert_eq!(result.messages[0].id, "gmail-INBOX-first");
        assert_eq!(result.messages[0].conversation_id, "t/1");
        assert!(result.messages[0].unread);
        assert_eq!(result.messages[1].id, "gmail-SENT-reply");
        assert_eq!(result.messages[1].date_epoch, 10);
        assert!(result.messages[1].has_attachments);
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 2);
        assert!(log[0].path.ends_with("/messages/first?format=minimal"));
        assert!(log[1].path.contains("/threads/t%2F1?format=metadata"));
    }

    #[test]
    fn queued_archive_removes_the_source_label_and_inbox_from_the_same_message() {
        let (base, log) = fake_graph(|_| (200, "{}".into()));
        let message = MailMessage { id: "gmail-Label_7-g42".into(), remote_id: "g42".into(),
            folder_id: "Label_7".into(), ..MailMessage::default() };
        let archive = MailFolder { id: ARCHIVE_ID.into(), ..MailFolder::default() };
        let moved = Client::new(&base, "token").apply_queued_move(&message, &archive).unwrap().unwrap();
        assert_eq!(moved.id, format!("gmail-{ARCHIVE_ID}-g42"));
        assert_eq!(moved.remote_id, "g42");
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert!(log[0].path.ends_with("/messages/g42/modify"));
        let body: Value = serde_json::from_str(&log[0].body).unwrap();
        assert_eq!(body["removeLabelIds"], json!(["INBOX", "Label_7"]));
    }

    #[test]
    fn server_search_sends_gmail_query_and_returns_the_real_label_and_message_id() {
        let (base, log) = fake_graph(|request| {
            if request.path.contains("/messages?") {
                (200, json!({"messages":[{"id":"g42"}], "nextPageToken":"resto"}).to_string())
            } else {
                (200, json!({"id":"g42","threadId":"t1","labelIds":["Label_7","UNREAD"],
                    "payload":{"headers":[{"name":"Subject","value":"Acta anual"}]}}).to_string())
            }
        });
        let folders = [MailFolder { id: "Label_7".into(), name: "Proyectos".into(), ..MailFolder::default() }];
        let query = MailSearch::remote("cuenta:trabajo asunto:\"Acta anual\" adjunto:acta.pdf", false).unwrap();
        let result = Client::new(&base, "token").search_messages(&folders, &query, 25).unwrap();
        assert!(result.has_more);
        assert_eq!(result.messages[0].folder_id, "Label_7");
        assert_eq!(result.messages[0].id, "gmail-Label_7-g42");
        assert_eq!(result.messages[0].conversation_id, "t1");
        assert!(result.messages[0].has_attachments);
        let requests = log.lock().unwrap();
        assert!(requests[0].path.contains("q=subject%3A%22Acta%20anual%22%20filename%3A%22acta.pdf%22%20has%3Aattachment"));
        assert!(!requests[0].path.contains("trabajo"));
        assert!(requests[1].path.contains("/messages/g42?format=metadata"));
    }

    #[test]
    fn google_tasks_walk_their_pages_and_changes_use_the_right_status() {
        let (base, log) = crate::connectors::graph::tests::fake_graph(|request| {
            let body = if request.path.contains("/users/@me/lists") {
                json!({"items": [{"id": "l1", "title": "Mis tareas"}]})
            } else if request.method == "POST" {
                json!({"id": "9", "title": "Nueva", "status": "needsAction"})
            } else if request.method != "GET" {
                json!({})
            } else if request.path.contains("pageToken=p2") {
                json!({"items": [{"id": "2", "title": "Segunda", "status": "completed"}]})
            } else {
                json!({"nextPageToken": "p2", "items": [{"id": "1", "title": "Primera", "status": "needsAction"}]})
            };
            (200, body.to_string())
        });
        let client = Client::new(&base, "t");
        let (lists, tasks) = client.list_tasks().expect("tareas");
        assert_eq!(lists[0].name, "Mis tareas");
        assert_eq!(tasks.len(), 2);
        assert!(!tasks[0].completed && tasks[1].completed);
        let created = client.add_task("l1", "Nueva", chrono::NaiveDate::from_ymd_opt(2026, 11, 12)).expect("creada");
        assert!(log.lock().expect("log").iter().any(|request| request.method == "POST" && request.body.contains("2026-11-12T00:00:00.000Z")));
        assert_eq!(created.id, "9");
        client.set_task_completed(&created, false).expect("pendiente");
        client.delete_task(&created).expect("borrada");
        let requests = log.lock().expect("log");
        let patch = requests.iter().find(|request| request.method == "PATCH").expect("cambio");
        assert!(patch.path.ends_with("/lists/l1/tasks/9"));
        assert!(patch.body.contains("needsAction"));
        assert!(requests.iter().any(|request| request.method == "DELETE" && request.path.ends_with("/lists/l1/tasks/9")));
    }

    #[test]
    fn google_contacts_keep_what_the_person_has() {
        let (base, _) = crate::connectors::graph::tests::fake_graph(|_| {
            (200, json!({"connections": [
                {
                    "resourceName": "people/1",
                    "names": [{"displayName": "Ana"}],
                    "organizations": [{"name": "ACME"}],
                    "emailAddresses": [{"value": "ana@example.com"}, {"value": "a@example.com"}],
                    "phoneNumbers": [{"value": "111"}],
                },
                {"resourceName": "people/2"},
            ]}).to_string())
        });
        let contacts = Client::new(&base, "t").list_contacts().expect("contactos");
        assert_eq!(contacts[0].name, "Ana");
        assert_eq!(contacts[0].company, "ACME");
        assert_eq!(contacts[0].emails.len(), 2);
        assert_eq!(contacts[0].phones, ["111"]);
        assert_eq!(contacts[1].name, "");
    }

    fn metadata(id: &str, unread: bool) -> Value {
        let labels = if unread { json!(["INBOX", "UNREAD"]) } else { json!(["INBOX"]) };
        json!({
            "id": id,
            "labelIds": labels,
            "snippet": "Hola &amp; adi\u{f3}s",
            "internalDate": "1700000000000",
            "payload": {
                "mimeType": "multipart/mixed",
                "headers": [
                    {"name": "From", "value": "Ana Ruiz <ana@example.com>"},
                    {"name": "To", "value": "yo@example.com"},
                    {"name": "Subject", "value": format!("Asunto {id}")},
                    {"name": "Message-ID", "value": format!("<{id}@example.com>")}
                ]
            }
        })
    }

    #[test]
    fn folders_keep_system_and_own_labels_only() {
        let (base, log) = fake_graph(|request| {
            if request.path.ends_with("/labels") {
                return (200, json!({"labels": [
                    {"id": "INBOX", "name": "INBOX", "type": "system"},
                    {"id": "SPAM", "name": "SPAM", "type": "system"},
                    {"id": "CATEGORY_PROMOTIONS", "name": "CATEGORY_PROMOTIONS", "type": "system"},
                    {"id": "UNREAD", "name": "UNREAD", "type": "system"},
                    {"id": "Label_1", "name": "Clientes/awin", "type": "user"}
                ]}).to_string());
            }
            let id = request.path.rsplit('/').next().unwrap_or_default();
            let name = if id == "Label_1" { "Clientes/awin" } else { id };
            (200, json!({"id": id, "name": name, "messagesUnread": 2, "messagesTotal": 9}).to_string())
        });
        let folders = Client::new(&base, "t").list_folders().expect("carpetas");
        let names: Vec<&str> = folders.iter().map(|folder| folder.name.as_str()).collect();
        assert_eq!(names, ["Bandeja de entrada", "Spam", "Awin", "Archivo"]);
        assert_eq!(folders[0].role, FolderRole::Inbox);
        assert_eq!(folders[1].role, FolderRole::Junk);
        assert_eq!((folders[0].unread, folders[0].total), (2, 9));
        assert_eq!(folders[3].role, FolderRole::Archive);
        assert!(log.lock().expect("log")[0].headers.iter().any(|header| header == "authorization: Bearer t" || header == "Authorization: Bearer t"));
    }

    #[test]
    fn pages_skip_to_the_offset_and_keep_their_order() {
        let (base, log) = fake_graph(|request| {
            if request.path.contains("/messages?") {
                return if request.path.contains("pageToken=sig") {
                    (200, json!({"messages": [{"id": "m3"}, {"id": "m4"}], "resultSizeEstimate": 4}).to_string())
                } else {
                    (200, json!({"messages": [{"id": "m1"}, {"id": "m2"}], "nextPageToken": "sig", "resultSizeEstimate": 4}).to_string())
                };
            }
            let id = request.path.split("/messages/").nth(1).unwrap_or_default().split('?').next().unwrap_or_default();
            (200, metadata(id, id == "m4").to_string())
        });
        let folder = MailFolder { id: "INBOX".to_string(), total: 4, ..MailFolder::default() };
        let page = Client::new(&base, "t").fetch_page(&folder, 2, 2).expect("pagina");
        assert_eq!(page.total, 4);
        let ids: Vec<&str> = page.messages.iter().map(|message| message.remote_id.as_str()).collect();
        assert_eq!(ids, ["m3", "m4"]);
        let last = &page.messages[1];
        assert!(last.unread);
        assert!(!page.messages[0].unread);
        assert_eq!(last.id, "gmail-INBOX-m4");
        assert_eq!(last.subject, "Asunto m4");
        assert_eq!(last.preview, "Hola & adi\u{f3}s");
        assert_eq!(last.date_epoch, 1_700_000_000);
        assert_eq!(last.message_id, "<m4@example.com>");
        assert!(last.sender.contains("Ana Ruiz"));
        assert!(last.has_attachments);
        let requests = log.lock().expect("log");
        assert!(requests[0].path.contains("labelIds=INBOX"));
    }

    #[test]
    fn archive_is_a_query_and_estimates_its_total() {
        let (base, log) = fake_graph(|request| {
            if request.path.contains("/messages?") {
                (200, json!({"messages": [{"id": "m1"}], "nextPageToken": "x", "resultSizeEstimate": 201}).to_string())
            } else {
                (200, metadata("m1", false).to_string())
            }
        });
        let folder = MailFolder { id: ARCHIVE_ID.to_string(), role: FolderRole::Archive, ..MailFolder::default() };
        let page = Client::new(&base, "t").fetch_page(&folder, 0, 1).expect("pagina");
        assert_eq!(page.total, 201);
        assert!(log.lock().expect("log")[0].path.contains("q=-in%3Ainbox"));
    }

    #[test]
    fn raw_message_is_decoded_and_parsed() {
        let raw = "From: Ana <ana@example.com>\r\nSubject: Hola\r\nContent-Type: text/html\r\n\r\n<b>hola</b>";
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        let (base, _) = fake_graph(move |_| (200, json!({"raw": encoded}).to_string()));
        let message = MailMessage { remote_id: "m1".to_string(), ..MailMessage::default() };
        let body = imap::parse_body(&Client::new(&base, "t").fetch_raw(&message).expect("raw"));
        assert_eq!(body.html.as_deref(), Some("<b>hola</b>"));
    }

    fn bodies_after(action: impl FnOnce(&Client)) -> Vec<(String, Value)> {
        let (base, log) = fake_graph(|_| (200, "{}".to_string()));
        action(&Client::new(&base, "t"));
        log.lock()
            .expect("log")
            .iter()
            .map(|request| (request.path.replace("/v1.0", ""), serde_json::from_str(&request.body).unwrap_or_default()))
            .collect()
    }

    #[test]
    fn moving_translates_to_labels() {
        let message = |folder: &str| MailMessage { remote_id: "m1".to_string(), folder_id: folder.to_string(), ..MailMessage::default() };

        let trash = bodies_after(|client| client.move_message(&message("INBOX"), "TRASH").expect("papelera"));
        assert_eq!(trash[0].0, "/messages/m1/trash");

        let archive = bodies_after(|client| client.move_message(&message("INBOX"), ARCHIVE_ID).expect("archivo"));
        assert_eq!(archive[0].1, json!({"addLabelIds": [], "removeLabelIds": ["INBOX"]}));

        let restore = bodies_after(|client| client.move_message(&message("TRASH"), "INBOX").expect("restaurar"));
        assert_eq!(restore[0].0, "/messages/m1/untrash");
        assert_eq!(restore[1].1, json!({"addLabelIds": ["INBOX"], "removeLabelIds": []}));

        let from_archive = bodies_after(|client| client.move_message(&message(ARCHIVE_ID), "INBOX").expect("volver"));
        assert_eq!(from_archive[0].1, json!({"addLabelIds": ["INBOX"], "removeLabelIds": []}));

        let read = bodies_after(|client| client.set_read(&message("INBOX"), true).expect("leido"));
        assert_eq!(read[0].1, json!({"addLabelIds": [], "removeLabelIds": ["UNREAD"]}));
    }

    #[test]
    fn hidden_copies_reach_the_api_in_the_raw_message() {
        let raw = raw_with_bcc(b"From: a@b.c\r\n\r\nhola".to_vec(), "Oculto <o@e.net>, otro@e.net");
        assert!(String::from_utf8_lossy(&raw).starts_with("Bcc: o@e.net, otro@e.net\r\nFrom: a@b.c"));
        assert_eq!(raw_with_bcc(b"x".to_vec(), " "), b"x");

        let sent = bodies_after(|client| client.send_raw(b"hola?>").expect("envio"));
        assert_eq!(sent[0].0, "/messages/send");
        let encoded = sent[0].1["raw"].as_str().expect("raw");
        assert!(!encoded.contains(['+', '/', '=']), "base64url sin relleno");
    }

    #[test]
    fn marking_a_deleted_message_as_read_is_done() {
        let (base, _) = fake_graph(|_| (404, json!({"error": {"code": 404, "message": NOT_FOUND}}).to_string()));
        let message = MailMessage { remote_id: "ido".into(), ..Default::default() };
        assert_eq!(Client::new(&base, "t").set_read(&message, true), Ok(()));
    }

    #[test]
    fn older_unread_mail_read_elsewhere_is_noticed() {
        let (base, _) = fake_graph(|request| {
            let second = request.path.contains("pageToken=p2");
            let body = if second { json!({"messages": [{"id": "c"}]}) } else { json!({"messages": [{"id": "a"}], "nextPageToken": "p2"}) };
            (200, body.to_string())
        });
        let message = |id: &str| MailMessage { id: id.into(), remote_id: id.into(), unread: true, ..Default::default() };
        let folder = MailFolder { id: "INBOX".into(), ..Default::default() };
        let changes = Client::new(&base, "t").refresh_older(&folder, &[message("a"), message("b"), message("c")]).expect("cambios");
        assert_eq!(changes.unread, vec![("b".to_string(), false)]);
    }

    #[test]
    fn google_calendars_and_their_events_are_read() {
        let (base, log) = fake_graph(|request| {
            let path = &request.path;
            let body = if path.contains("/calendarList") {
                json!({"items": [
                    {"id": "es.spain#holiday@group.v.calendar.google.com", "summary": "Festivos", "accessRole": "reader", "backgroundColor": "#16a765"},
                    {"id": "borrado@x", "summary": "Ya no existe", "accessRole": "reader"},
                    {"id": "ana@gmail.com", "summary": "ana@gmail.com", "summaryOverride": "Ana", "primary": true, "accessRole": "owner"},
                ]})
            } else if path.contains("/calendars/ana%40gmail.com/") && !path.contains("pageToken") {
                json!({"nextPageToken": "p2", "items": [
                    {"id": "e1", "summary": "Reunión", "start": {"dateTime": "2026-07-06T09:00:00+02:00"}, "end": {"dateTime": "2026-07-06T10:00:00+02:00"},
                     "description": "Hola<br>Trae <b>todo</b>", "location": "Bilbao", "recurringEventId": "serie", "htmlLink": "https://calendar.google.com/e1",
                     "hangoutLink": "https://meet.google.com/x", "organizer": {"email": "eva@example.com"},
                     "attendees": [{"email": "luis@example.com", "responseStatus": "tentative", "optional": true}]},
                    {"id": "e2", "status": "cancelled"},
                    {"id": "e3", "eventType": "workingLocation", "start": {"date": "2026-07-06"}, "end": {"date": "2026-07-07"}},
                ]})
            } else if path.contains("/calendars/ana%40gmail.com/") {
                json!({"items": [{"id": "e4", "start": {"date": "2026-07-08"}, "end": {"date": "2026-07-10"}, "transparency": "transparent"}]})
            } else if path.contains("borrado") {
                return (404, json!({"error": {"message": "Not Found"}}).to_string());
            } else {
                json!({"items": []})
            };
            (200, body.to_string())
        });
        let day = |text: &str| text.parse::<chrono::NaiveDate>().expect("dia");
        let (calendars, events) = Client::new(&base, "t").calendar_range("a", day("2026-07-01"), day("2026-08-01")).expect("calendario");
        assert_eq!((calendars.len(), calendars[0].name.as_str(), calendars[0].is_default, calendars[0].can_edit), (3, "Ana", true, true));
        assert_eq!((calendars[1].color.as_str(), calendars[1].can_edit), ("#16A765", false));
        assert_eq!(events.len(), 2);
        let meeting = &events[0];
        assert_eq!(meeting.start_epoch, chrono::DateTime::parse_from_rfc3339("2026-07-06T07:00:00Z").ok().map(|date| date.timestamp()));
        assert_eq!(meeting.notes, "Hola\nTrae todo");
        assert_eq!((meeting.recurring, meeting.organizer.as_str(), meeting.online_url.as_str()), (true, "eva@example.com", "https://meet.google.com/x"));
        assert_eq!((meeting.attendees[0].response.as_str(), meeting.attendees[0].kind.as_str()), ("tentativelyAccepted", "optional"));
        let holiday = &events[1];
        assert!(holiday.all_day && holiday.show_as == "free" && holiday.title == "(Sin título)");
        assert_eq!(holiday.end_epoch, Some(crate::planner::local_midnight(day("2026-07-10"))));
        let log = log.lock().expect("log");
        assert!(log.iter().any(|request| request.path.contains("singleEvents=true") && request.path.contains("timeMin=2026")));
    }

    #[test]
    fn google_events_are_changed_deleted_and_answered() {
        let calendar = CalendarInfo { id: "ana@x.com".into(), can_edit: true, ..CalendarInfo::default() };
        let read = |value: Value| event_from_json(&value, &calendar).expect("evento");
        let guest = read(json!({"id": "e1", "organizer": {"email": "eva@x.com"}, "attendees": [{"email": "ana@x.com", "self": true, "responseStatus": "tentative"}]}));
        assert_eq!((guest.can_edit, guest.can_respond, guest.my_response.as_str()), (false, true, "tentativelyAccepted"));
        let mine = read(json!({"id": "e2_1", "recurringEventId": "e2", "organizer": {"email": "ana@x.com", "self": true}}));
        assert_eq!((mine.can_edit, mine.can_respond, mine.my_response.as_str()), (true, false, ""));
        assert!(!read(json!({"id": "e3", "eventType": "birthday"})).can_edit);

        let (base, log) = fake_graph(|request| {
            let body = if request.path.contains("iCalUID=u%40x") {
                json!({"items": [{"id": "rara", "recurringEventId": "e1"}, {"id": "e1"}]})
            } else if request.path.contains("iCalUID") {
                json!({"items": []})
            } else if request.method == "DELETE" {
                return (410, json!({"error": {"message": "Resource has been deleted"}}).to_string());
            } else {
                json!({"attendees": [{"email": "luis@x.com"}, {"email": "ana+citas@x.com", "self": true}]})
            };
            (200, body.to_string())
        });
        let client = Client::new(&base, "t");
        let day: chrono::NaiveDate = "2026-07-06".parse().expect("dia");
        let times = |all_day| crate::model::EventTimes {
            start: day.and_hms_opt(0, 0, 0).expect("hora"),
            end: day.succ_opt().and_then(|day| day.and_hms_opt(0, 0, 0)).expect("hora"),
            all_day,
        };
        let change = |all_day| change_json(&EventChange { times: Some(times(all_day)), ..EventChange::default() }, chrono_tz::Tz::Europe__Madrid);
        assert_eq!(change(true)["end"], json!({"date": "2026-07-07", "dateTime": null, "timeZone": null}));
        assert_eq!(change(false)["start"], json!({"date": null, "dateTime": "2026-07-06T00:00:00", "timeZone": "Europe/Madrid"}));
        assert_eq!(event_path(&mine, EventScope::One), "/calendars/ana%40x.com/events/e2_1?sendUpdates=all");
        assert_eq!(event_path(&mine, EventScope::Series), "/calendars/ana%40x.com/events/e2?sendUpdates=all");
        assert_eq!(client.delete_event(&mine, EventScope::One), Ok(()));

        // Los invitados que siguen van como estaban; los que faltan en la lista se quitan.
        let guests = ["ANA+citas@x.com", "nueva@x.com"].map(|email| EventAttendee { email: email.into(), ..EventAttendee::default() });
        let change = EventChange { guests: Some(guests.to_vec()), ..EventChange::default() };
        client.update_event(&mine, &change, EventScope::One, chrono_tz::Tz::UTC).expect("invitados");
        let sent = log.lock().expect("log").pop().expect("cambio");
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).expect("json"),
            json!({"attendees": [{"email": "ana+citas@x.com", "self": true}, {"email": "nueva@x.com"}]})
        );

        client.answer_invitation("u@x", EventResponse::Accept).expect("respuesta");
        assert!(client.answer_invitation("otra", EventResponse::Accept).unwrap_err().contains("Google Calendar"));
        let log = log.lock().expect("log");
        let sent = log.iter().find(|request| request.method == "PATCH").expect("cambio");
        assert!(sent.path.ends_with("/calendars/primary/events/e1?sendUpdates=all"), "{}", sent.path);
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).expect("json"),
            json!({"attendeesOmitted": true, "attendees": [{"email": "ana+citas@x.com", "responseStatus": "accepted"}]})
        );
    }

    #[test]
    fn a_new_google_event_keeps_its_hour_and_zone() {
        use crate::quick_add::{Frequency, Recurrence};
        let day: chrono::NaiveDate = "2026-07-06".parse().expect("dia");
        let mut event = NewEvent {
            title: "Reunión".into(),
            start: day.and_hms_opt(9, 0, 0).expect("hora"),
            end: day.and_hms_opt(10, 0, 0).expect("hora"),
            all_day: false,
            location: "Bilbao".into(),
            notes: String::new(),
            recurrence: Some(Recurrence { frequency: Frequency::Weekly, interval: 1, weekdays: Vec::new(), until: None }),
        };
        let sent = bodies_after(|client| client.create_event("ana@gmail.com", &event, chrono_tz::Tz::Europe__Madrid).expect("crear"));
        assert_eq!(sent[0].0, "/calendars/ana%40gmail.com/events");
        assert_eq!(
            sent[0].1,
            json!({"summary": "Reunión", "location": "Bilbao", "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO"],
                "start": {"dateTime": "2026-07-06T09:00:00", "timeZone": "Europe/Madrid"},
                "end": {"dateTime": "2026-07-06T10:00:00", "timeZone": "Europe/Madrid"}})
        );
        event.all_day = true;
        event.recurrence = None;
        assert_eq!(new_event_json(&event, chrono_tz::Tz::Europe__Madrid)["start"], json!({"date": "2026-07-06"}));
    }

    #[test]
    fn errors_are_explained() {
        assert!(decode_response(401, "{}").unwrap_err().contains("Vuelve a iniciar sesión"));
        assert_eq!(decode_response(403, r#"{"error":{"message":"Insufficient"}}"#).unwrap_err(), "Insufficient");
        assert!(decode_response(500, "no json").unwrap_err().contains("500"));
    }
}
