use base64::Engine as _;
use serde::Deserialize;
use std::sync::OnceLock;
use ureq::tls::{TlsConfig, TlsProvider};

use crate::model::{CalendarEvent, Draft, MailAccount, MailMessage};

// Agente HTTPS compartido con native-tls — evita el panic de ureq v3 cuando rustls
// no está compilado (ring no compila en aarch64-pc-windows-msvc).
static HTTPS_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

fn https_agent() -> &'static ureq::Agent {
    HTTPS_AGENT.get_or_init(|| {
        ureq::config::Config::builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .build(),
            )
            .build()
            .new_agent()
    })
}

const GRAPH_SCOPES: &str =
    "offline_access User.Read Mail.Read Mail.Send Calendars.ReadWrite Contacts.Read";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MicrosoftDeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u32,
    pub interval: u32,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MicrosoftToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u32,
    pub scope: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MicrosoftProfile {
    pub display_name: String,
    pub mail: String,
    pub user_principal_name: String,
}

pub fn test_imap_connection(account: &MailAccount, password: &str) -> Result<String, String> {
    if account.imap_host.trim().is_empty() {
        return Err("Falta el servidor IMAP.".to_string());
    }
    if account.username.trim().is_empty() {
        return Err("Falta el usuario IMAP.".to_string());
    }
    if password.is_empty() {
        return Err("Introduce la contrasena o app password para esta prueba.".to_string());
    }

    let tls = native_tls::TlsConnector::builder()
        .build()
        .map_err(|error| error.to_string())?;
    let client = imap::connect(
        (account.imap_host.as_str(), account.imap_port),
        account.imap_host.as_str(),
        &tls,
    )
    .map_err(|error| error.to_string())?;
    let mut session = client
        .login(account.username.as_str(), password)
        .map_err(|(error, _)| error.to_string())?;
    let mailboxes = session
        .list(None, Some("*"))
        .map_err(|error| error.to_string())?;
    let count = mailboxes.len();
    let _ = session.logout();

    Ok(format!("IMAP conectado. Carpetas detectadas: {count}."))
}

pub fn fetch_imap_inbox_preview(
    account: &MailAccount,
    password: &str,
    limit: usize,
) -> Result<Vec<MailMessage>, String> {
    if account.imap_host.trim().is_empty() {
        return Err("Falta el servidor IMAP.".to_string());
    }
    if account.username.trim().is_empty() {
        return Err("Falta el usuario IMAP.".to_string());
    }
    if password.is_empty() {
        return Err("Introduce la contrasena o app password para leer IMAP.".to_string());
    }

    let tls = native_tls::TlsConnector::builder()
        .build()
        .map_err(|error| error.to_string())?;
    let client = imap::connect(
        (account.imap_host.as_str(), account.imap_port),
        account.imap_host.as_str(),
        &tls,
    )
    .map_err(|error| error.to_string())?;
    let mut session = client
        .login(account.username.as_str(), password)
        .map_err(|(error, _)| error.to_string())?;
    let mailbox = session.select("INBOX").map_err(|error| error.to_string())?;

    if mailbox.exists == 0 {
        let _ = session.logout();
        return Ok(Vec::new());
    }

    let requested = limit.clamp(1, 200);
    let mut uids = session
        .uid_search("ALL")
        .map_err(|error| format!("No se pudieron listar UIDs IMAP: {error}"))?
        .into_iter()
        .collect::<Vec<_>>();
    uids.sort_unstable();

    let uid_set = uids.into_iter().rev().take(requested).collect::<Vec<_>>();
    if uid_set.is_empty() {
        let _ = session.logout();
        return Ok(Vec::new());
    }

    let range = uid_set
        .iter()
        .rev()
        .map(|uid| uid.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let fetches = session
        .uid_fetch(range, "(UID ENVELOPE FLAGS)")
        .map_err(|error| error.to_string())?;
    let mut messages = fetches
        .iter()
        .filter_map(|fetch| {
            let envelope = fetch.envelope()?;
            let subject = decode_bytes(envelope.subject).unwrap_or_else(|| "(Sin asunto)".into());
            let sender = envelope
                .from
                .as_ref()
                .and_then(|addresses| addresses.first())
                .map(|address| {
                    let name = decode_bytes(address.name);
                    let mailbox = decode_bytes(address.mailbox);
                    let host = decode_bytes(address.host);
                    match (name, mailbox, host) {
                        (Some(name), Some(mailbox), Some(host)) => {
                            format!("{name} <{mailbox}@{host}>")
                        }
                        (_, Some(mailbox), Some(host)) => format!("{mailbox}@{host}"),
                        (Some(name), _, _) => name,
                        _ => "Remitente desconocido".to_string(),
                    }
                })
                .unwrap_or_else(|| "Remitente desconocido".to_string());
            let date = decode_bytes(envelope.date).unwrap_or_else(|| "Fecha no disponible".into());
            let read = fetch
                .flags()
                .iter()
                .any(|flag| matches!(flag, imap::types::Flag::Seen));

            Some(MailMessage {
                id: fetch
                    .uid
                    .map(|uid| format!("imap-{uid}"))
                    .unwrap_or_else(|| format!("imap-seq-{}", fetch.message)),
                sender: sender.clone(),
                subject: subject.clone(),
                preview: String::new(),
                date,
                folder: "Bandeja de entrada".to_string(),
                unread: !read,
                has_attachments: false,
                category: "IMAP".to_string(),
                search_index: format!("{} {} imap", sender.to_lowercase(), subject.to_lowercase()),
            })
        })
        .collect::<Vec<_>>();
    messages.sort_by_key(|message| std::cmp::Reverse(imap_message_uid(message)));
    let _ = session.logout();

    Ok(messages)
}

pub fn send_smtp_message(
    account: &MailAccount,
    password: &str,
    draft: &Draft,
) -> Result<String, String> {
    if account.smtp_host.trim().is_empty() {
        return Err("Falta el servidor SMTP.".to_string());
    }
    if password.is_empty() {
        return Err("Introduce la contrasena o app password SMTP para enviar.".to_string());
    }
    if !draft.can_send() {
        return Err("Completa destinatario y asunto antes de enviar.".to_string());
    }

    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{Message, SmtpTransport, Transport};

    let from = if account.email.trim().is_empty() {
        account.username.as_str()
    } else {
        account.email.as_str()
    };

    let email = Message::builder()
        .from(
            from.parse::<lettre::message::Mailbox>()
                .map_err(|error| error.to_string())?,
        )
        .to(draft
            .to
            .parse::<lettre::message::Mailbox>()
            .map_err(|error| error.to_string())?)
        .subject(draft.subject.clone())
        .body(draft.body.clone())
        .map_err(|error| error.to_string())?;
    let creds = Credentials::new(account.username.clone(), password.to_string());
    // Port 465 uses implicit TLS (relay); all other ports (587, 25) use STARTTLS.
    let builder = if account.smtp_port == 465 {
        SmtpTransport::relay(account.smtp_host.as_str()).map_err(|error| error.to_string())?
    } else {
        SmtpTransport::starttls_relay(account.smtp_host.as_str())
            .map_err(|error| error.to_string())?
    };
    let mailer = builder
        .port(account.smtp_port)
        .credentials(creds)
        .build();

    mailer.send(&email).map_err(|error| error.to_string())?;
    Ok("Mensaje enviado por SMTP.".to_string())
}

pub fn start_microsoft_device_code(account: &MailAccount) -> Result<MicrosoftDeviceCode, String> {
    if account.microsoft_client_id.trim().is_empty() {
        return Err("Falta el Client ID de la app registrada en Azure.".to_string());
    }

    let endpoint = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/devicecode",
        microsoft_tenant(account)
    );
    let mut response = https_agent()
        .post(endpoint)
        .send_form([
            ("client_id", account.microsoft_client_id.trim()),
            ("scope", GRAPH_SCOPES),
        ])
        .map_err(|error| error.to_string())?;
    let response: DeviceCodeResponse =
        response.body_mut().read_json().map_err(|e| e.to_string())?;

    Ok(MicrosoftDeviceCode {
        device_code: response.device_code,
        user_code: response.user_code,
        verification_uri: response.verification_uri,
        expires_in: response.expires_in,
        interval: response.interval.unwrap_or(5),
        message: response.message,
    })
}

pub fn poll_microsoft_token(
    account: &MailAccount,
    device_code: &str,
) -> Result<MicrosoftToken, String> {
    if device_code.trim().is_empty() {
        return Err("Primero inicia el login de Microsoft 365.".to_string());
    }

    let endpoint = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        microsoft_tenant(account)
    );
    let mut response = https_agent()
        .post(endpoint)
        .config()
        .http_status_as_error(false)
        .build()
        .send_form([
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", account.microsoft_client_id.trim()),
            ("device_code", device_code.trim()),
        ])
        .map_err(|error| error.to_string())?;

    if !response.status().is_success() {
        let error = response
            .body_mut()
            .read_json::<TokenErrorResponse>()
            .map(|body| match body.error.as_str() {
                "authorization_pending" => {
                    "Login pendiente. Completa el codigo en el navegador y vuelve a comprobar."
                        .to_string()
                }
                "authorization_declined" => "Login cancelado por el usuario.".to_string(),
                "expired_token" => "El codigo ha caducado. Inicia el login otra vez.".to_string(),
                _ => body
                    .error_description
                    .unwrap_or_else(|| format!("Microsoft 365 fallo: {}", body.error)),
            })
            .unwrap_or_else(|_| format!("Microsoft 365 devolvio HTTP {}.", response.status()));
        return Err(error);
    }

    let token: TokenResponse = response.body_mut().read_json().map_err(|e| e.to_string())?;
    Ok(MicrosoftToken {
        access_token: token.access_token,
        refresh_token: token.refresh_token.unwrap_or_default(),
        expires_in: token.expires_in,
        scope: token.scope.unwrap_or_default(),
    })
}

pub fn refresh_microsoft_token(
    account: &MailAccount,
    refresh_token: &str,
) -> Result<MicrosoftToken, String> {
    if refresh_token.trim().is_empty() {
        return Err("No hay refresh token guardado para Microsoft 365.".to_string());
    }

    let endpoint = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        microsoft_tenant(account)
    );
    let mut response = https_agent()
        .post(endpoint)
        .config()
        .http_status_as_error(false)
        .build()
        .send_form([
            ("grant_type", "refresh_token"),
            ("client_id", account.microsoft_client_id.trim()),
            ("refresh_token", refresh_token.trim()),
            ("scope", GRAPH_SCOPES),
        ])
        .map_err(|error| error.to_string())?;

    if !response.status().is_success() {
        let error = response
            .body_mut()
            .read_json::<TokenErrorResponse>()
            .map(|body| {
                body.error_description
                    .unwrap_or_else(|| format!("Microsoft 365 fallo: {}", body.error))
            })
            .unwrap_or_else(|_| format!("Microsoft 365 devolvio HTTP {}.", response.status()));
        return Err(error);
    }

    let token: TokenResponse = response.body_mut().read_json().map_err(|e| e.to_string())?;
    Ok(MicrosoftToken {
        access_token: token.access_token,
        refresh_token: token.refresh_token.unwrap_or_default(),
        expires_in: token.expires_in,
        scope: token.scope.unwrap_or_default(),
    })
}

pub fn graph_profile(access_token: &str) -> Result<MicrosoftProfile, String> {
    let mut response = graph_get("https://graph.microsoft.com/v1.0/me", access_token)?;
    let profile: GraphProfileResponse =
        response.body_mut().read_json().map_err(|e| e.to_string())?;

    Ok(MicrosoftProfile {
        display_name: profile.display_name.unwrap_or_default(),
        mail: profile.mail.unwrap_or_default(),
        user_principal_name: profile.user_principal_name.unwrap_or_default(),
    })
}

pub fn graph_inbox_preview(access_token: &str, limit: usize) -> Result<Vec<MailMessage>, String> {
    let limit = limit.clamp(1, 200);
    let endpoint = format!(
        "https://graph.microsoft.com/v1.0/me/mailFolders/inbox/messages?$top={limit}&$select=id,from,subject,receivedDateTime,isRead,hasAttachments,bodyPreview&$orderby=receivedDateTime desc"
    );
    let mut response = graph_get(&endpoint, access_token)?;
    let messages: GraphMessagesResponse =
        response.body_mut().read_json().map_err(|e| e.to_string())?;

    Ok(messages
        .value
        .into_iter()
        .map(|message| {
            let sender = message
                .from
                .and_then(|from| from.email_address)
                .map(|mailbox| {
                    if mailbox.name.trim().is_empty() {
                        mailbox.address
                    } else {
                        format!("{} <{}>", mailbox.name, mailbox.address)
                    }
                })
                .unwrap_or_else(|| "Remitente desconocido".to_string());
            let subject = message
                .subject
                .unwrap_or_else(|| "(Sin asunto)".to_string());

            MailMessage {
                id: message.id,
                sender: sender.clone(),
                subject: subject.clone(),
                preview: message.body_preview.unwrap_or_default(),
                date: message.received_date_time.unwrap_or_default(),
                folder: "Bandeja de entrada".to_string(),
                unread: !message.is_read.unwrap_or(true),
                has_attachments: message.has_attachments.unwrap_or(false),
                category: "Microsoft 365".to_string(),
                search_index: format!(
                    "{} {} microsoft 365 graph",
                    sender.to_lowercase(),
                    subject.to_lowercase()
                ),
            }
        })
        .collect())
}

pub fn graph_calendar_events(
    access_token: &str,
    limit: usize,
) -> Result<Vec<CalendarEvent>, String> {
    let limit = limit.clamp(1, 50);
    let endpoint = format!(
        "https://graph.microsoft.com/v1.0/me/events?$top={limit}&$select=id,subject,start,end,location,calendar&$orderby=start/dateTime"
    );
    let mut response = graph_get(&endpoint, access_token)?;
    let events: GraphEventsResponse = response.body_mut().read_json().map_err(|e| e.to_string())?;

    Ok(events
        .value
        .into_iter()
        .map(|event| {
            let title = event
                .subject
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "(Sin titulo)".to_string());
            let start = event.start.map(|value| value.date_time).unwrap_or_default();
            let end = event.end.map(|value| value.date_time).unwrap_or_default();
            let time = if start.trim().is_empty() && end.trim().is_empty() {
                "Hora no disponible".to_string()
            } else if end.trim().is_empty() {
                start
            } else {
                format!("{start} - {end}")
            };
            let location = event
                .location
                .and_then(|value| value.display_name)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "Sin ubicacion".to_string());
            let calendar = event
                .calendar
                .and_then(|value| value.name)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "Microsoft 365".to_string());

            CalendarEvent {
                id: event.id,
                title,
                time,
                location,
                calendar,
            }
        })
        .collect())
}

fn graph_get(
    endpoint: &str,
    access_token: &str,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    if access_token.trim().is_empty() {
        return Err("No hay token de Microsoft 365 en esta sesion.".to_string());
    }

    https_agent()
        .get(endpoint)
        .header("Authorization", format!("Bearer {}", access_token.trim()))
        .call()
        .map_err(|error| error.to_string())
}

fn microsoft_tenant(account: &MailAccount) -> &str {
    if account.microsoft_tenant.trim().is_empty() {
        "common"
    } else {
        account.microsoft_tenant.trim()
    }
}

fn decode_bytes(value: Option<&[u8]>) -> Option<String> {
    value
        .map(|bytes| {
            let raw = String::from_utf8_lossy(bytes);
            decode_rfc2047(raw.trim())
        })
        .filter(|value| !value.is_empty())
}

// Decodes RFC 2047 encoded words (=?charset?B/Q?...?=) in IMAP envelope headers.
fn decode_rfc2047(input: &str) -> String {
    if !input.contains("=?") {
        return input.to_string();
    }

    let mut output = String::new();
    let mut remaining = input;

    loop {
        let Some(start) = remaining.find("=?") else {
            output.push_str(remaining);
            break;
        };

        output.push_str(&remaining[..start]);
        remaining = &remaining[start + 2..];

        // charset (skip it — we interpret decoded bytes as UTF-8 or Latin-1)
        let Some(q1) = remaining.find('?') else {
            output.push_str("=?");
            output.push_str(remaining);
            break;
        };
        remaining = &remaining[q1 + 1..];

        // encoding: B (base64) or Q (quoted-printable)
        let Some(q2) = remaining.find('?') else {
            break;
        };
        let encoding = remaining[..q2].to_ascii_uppercase();
        remaining = &remaining[q2 + 1..];

        // encoded text
        let Some(q3) = remaining.find("?=") else {
            break;
        };
        let encoded_text = &remaining[..q3];
        remaining = &remaining[q3 + 2..];

        let decoded_bytes: Option<Vec<u8>> = match encoding.as_str() {
            "B" => base64::engine::general_purpose::STANDARD
                .decode(encoded_text)
                .ok(),
            "Q" => Some(decode_rfc2047_qp(encoded_text)),
            _ => None,
        };

        if let Some(bytes) = decoded_bytes {
            let text = String::from_utf8(bytes.clone())
                .unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
            output.push_str(&text);
        } else {
            output.push_str(encoded_text);
        }

        // skip optional whitespace between consecutive encoded words
        let after_ws = remaining.trim_start_matches([' ', '\t']);
        if after_ws.starts_with("=?") {
            remaining = after_ws;
        }
    }

    output
}

fn decode_rfc2047_qp(input: &str) -> Vec<u8> {
    let mut result = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'_' => result.push(b' '),
            b'=' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    result.push(byte);
                    i += 2;
                } else {
                    result.push(b'=');
                }
            }
            b => result.push(b),
        }
        i += 1;
    }
    result
}

fn imap_message_uid(message: &MailMessage) -> u32 {
    message
        .id
        .strip_prefix("imap-")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or_default()
}

#[derive(Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u32,
    interval: Option<u32>,
    message: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u32,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct TokenErrorResponse {
    error: String,
    error_description: Option<String>,
}

#[derive(Deserialize)]
struct GraphProfileResponse {
    #[serde(rename = "displayName")]
    display_name: Option<String>,
    mail: Option<String>,
    #[serde(rename = "userPrincipalName")]
    user_principal_name: Option<String>,
}

#[derive(Deserialize)]
struct GraphMessagesResponse {
    value: Vec<GraphMessageResponse>,
}

#[derive(Deserialize)]
struct GraphMessageResponse {
    id: String,
    from: Option<GraphRecipient>,
    subject: Option<String>,
    #[serde(rename = "receivedDateTime")]
    received_date_time: Option<String>,
    #[serde(rename = "isRead")]
    is_read: Option<bool>,
    #[serde(rename = "hasAttachments")]
    has_attachments: Option<bool>,
    #[serde(rename = "bodyPreview")]
    body_preview: Option<String>,
}

#[derive(Deserialize)]
struct GraphRecipient {
    #[serde(rename = "emailAddress")]
    email_address: Option<GraphEmailAddress>,
}

#[derive(Deserialize)]
struct GraphEmailAddress {
    name: String,
    address: String,
}

#[derive(Deserialize)]
struct GraphEventsResponse {
    value: Vec<GraphEventResponse>,
}

#[derive(Deserialize)]
struct GraphEventResponse {
    id: String,
    subject: Option<String>,
    start: Option<GraphDateTimeTimeZone>,
    end: Option<GraphDateTimeTimeZone>,
    location: Option<GraphLocation>,
    calendar: Option<GraphCalendar>,
}

#[derive(Deserialize)]
struct GraphDateTimeTimeZone {
    #[serde(rename = "dateTime")]
    date_time: String,
}

#[derive(Deserialize)]
struct GraphLocation {
    #[serde(rename = "displayName")]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct GraphCalendar {
    name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str) -> MailMessage {
        MailMessage {
            id: id.to_string(),
            sender: String::new(),
            subject: String::new(),
            preview: String::new(),
            date: String::new(),
            folder: "Bandeja de entrada".to_string(),
            unread: false,
            has_attachments: false,
            category: String::new(),
            search_index: String::new(),
        }
    }

    #[test]
    fn imap_message_uid_extracts_numeric_uid() {
        assert_eq!(imap_message_uid(&message("imap-42")), 42);
        assert_eq!(imap_message_uid(&message("imap-seq-42")), 0);
    }

    #[test]
    fn imap_messages_sort_newest_uid_first() {
        let mut messages = [message("imap-10"), message("imap-30"), message("imap-20")];

        messages.sort_by_key(|message| std::cmp::Reverse(imap_message_uid(message)));

        assert_eq!(messages[0].id, "imap-30");
        assert_eq!(messages[1].id, "imap-20");
        assert_eq!(messages[2].id, "imap-10");
    }
}
