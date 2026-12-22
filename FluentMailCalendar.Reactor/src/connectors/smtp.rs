//! Envio SMTP: 465 con TLS directo; 587, 25 y demas con STARTTLS obligatorio.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lettre::message::header::{ContentType, HeaderName, HeaderValue};
use lettre::message::{Attachment, Mailbox, Message, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{SmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Ehlo, Mail, Rcpt};
use lettre::transport::smtp::extension::{ClientId, Extension, MailBodyParameter, MailParameter, RcptParameter};
use lettre::{SmtpTransport, Transport};

use crate::html;
use crate::model::{Draft, MailAccount, parse_recipients, recipient_address, recipient_name};
use crate::services::normalize_newlines;

const IMPLICIT_TLS_PORT: u16 = 465;
const TIMEOUT: Duration = Duration::from_secs(30);

fn mailbox(recipient: &str) -> Result<Mailbox, String> {
    let address = recipient_address(recipient)
        .parse()
        .map_err(|error| format!("Dirección no válida '{recipient}': {error}"))?;
    let name = recipient_name(recipient);
    Ok(Mailbox::new(
        (!name.is_empty()).then(|| name.to_string()),
        address,
    ))
}

fn from_mailbox(account: &MailAccount) -> Result<Mailbox, String> {
    let address = account
        .from_address()
        .parse()
        .map_err(|error| format!("Remitente no válido '{}': {error}", account.from_address()))?;
    let name = account.display_name.trim();
    Ok(Mailbox::new(
        (!name.is_empty()).then(|| name.to_string()),
        address,
    ))
}

/// Sin Message-ID las respuestas no se enlazan y algunos filtros lo penalizan. Se usa el dominio
/// del remitente para no revelar el nombre del equipo.
fn new_message_id(account: &MailAccount) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let domain = account
        .from_address()
        .rsplit_once('@')
        .map(|(_, domain)| domain)
        .unwrap_or("localhost");
    format!("<{nanos:x}.{:x}.{sequence:x}@{domain}>", std::process::id())
}

pub fn build_message(account: &MailAccount, draft: &Draft) -> Result<Message, String> {
    let mut builder = Message::builder()
        .from(from_mailbox(account)?)
        .message_id(Some(new_message_id(account)))
        .subject(draft.subject.trim());
    for recipient in parse_recipients(&draft.to) {
        builder = builder.to(mailbox(&recipient)?);
    }
    for recipient in parse_recipients(&draft.cc) {
        builder = builder.cc(mailbox(&recipient)?);
    }
    for recipient in parse_recipients(&draft.bcc) {
        builder = builder.bcc(mailbox(&recipient)?);
    }
    if !draft.in_reply_to.trim().is_empty() {
        builder = builder.in_reply_to(draft.in_reply_to.trim().to_string());
    }
    if !draft.references.trim().is_empty() {
        builder = builder.references(draft.references.trim().to_string());
    }

    let mut raw_headers: Vec<(&'static str, String)> = Vec::new();
    match draft.priority.as_str() {
        "high" => raw_headers.extend([("X-Priority", "1".to_string()), ("Importance", "high".to_string())]),
        "low" => raw_headers.extend([("X-Priority", "5".to_string()), ("Importance", "low".to_string())]),
        _ => {}
    }
    if draft.read_receipt {
        raw_headers.push(("Disposition-Notification-To", account.from_address().to_string()));
    }
    if draft.delivery_receipt {
        // Para los servidores que la atienden aunque no admitan DSN.
        raw_headers.push(("Return-Receipt-To", account.from_address().to_string()));
    }
    if draft.auto_reply {
        raw_headers.extend([
            ("Auto-Submitted", "auto-replied".to_string()),
            // Exchange y Outlook: que no contesten con su propia respuesta automatica.
            ("X-Auto-Response-Suppress", "All".to_string()),
        ]);
    }
    for (name, value) in raw_headers {
        builder = builder.raw_header(HeaderValue::new(HeaderName::new_from_ascii_str(name), value));
    }

    let body = normalize_newlines(&draft.body);
    if !draft.reaction.is_empty() {
        return builder.multipart(reaction_alternative(&body, &draft.reaction)?).map_err(|error| error.to_string());
    }
    let result = if draft.body_html.trim().is_empty() {
        if draft.attachments.is_empty() {
            builder.singlepart(SinglePart::plain(body))
        } else {
            let mut parts = MultiPart::mixed().singlepart(SinglePart::plain(body));
            for path in &draft.attachments {
                parts = parts.singlepart(attachment_part(path)?);
            }
            builder.multipart(parts)
        }
    } else {
        let alternative = html_alternative(body, &draft.body_html)?;
        if draft.attachments.is_empty() {
            builder.multipart(alternative)
        } else {
            let mut parts = MultiPart::mixed().multipart(alternative);
            for path in &draft.attachments {
                parts = parts.singlepart(attachment_part(path)?);
            }
            builder.multipart(parts)
        }
    };
    result.map_err(|error| error.to_string())
}

/// Reaccion de Gmail: texto, la parte JSON de la reaccion y HTML, en ese orden (el que recomienda
/// Google, porque unos clientes muestran la primera parte y otros la ultima).
/// Respuesta a una invitacion, para quien la organiza.
pub struct EventReply<'a> {
    pub to: &'a str,
    pub subject: &'a str,
    pub text: &'a str,
    /// El iCalendar con `METHOD:REPLY`.
    pub calendar: &'a str,
}

/// El programa de quien organiza busca la parte `text/calendar` y apunta la respuesta el solo.
pub fn build_event_reply(account: &MailAccount, reply: &EventReply<'_>) -> Result<Message, String> {
    let calendar = ContentType::parse("text/calendar; charset=utf-8; method=REPLY").map_err(|error| error.to_string())?;
    // Un asunto recibido puede traer saltos de linea.
    let subject = reply.subject.split_whitespace().collect::<Vec<_>>().join(" ");
    Message::builder()
        .from(from_mailbox(account)?)
        .to(mailbox(reply.to)?)
        .message_id(Some(new_message_id(account)))
        .subject(subject)
        .multipart(
            MultiPart::alternative()
                .singlepart(SinglePart::plain(reply.text.to_string()))
                .singlepart(SinglePart::builder().header(calendar).body(reply.calendar.to_string())),
        )
        .map_err(|error| error.to_string())
}

pub fn send_event_reply(account: &MailAccount, password: &str, reply: &EventReply<'_>) -> Result<(), String> {
    transport(account, password)?.send(&build_event_reply(account, reply)?).map(drop).map_err(|error| error.to_string())
}

fn reaction_alternative(text: &str, emoji: &str) -> Result<MultiPart, String> {
    let kind = ContentType::parse("text/vnd.google.email-reaction+json; charset=UTF-8").map_err(|error| error.to_string())?;
    let json = serde_json::json!({ "emoji": emoji, "version": 1 }).to_string();
    Ok(MultiPart::alternative()
        .singlepart(SinglePart::plain(text.to_string()))
        .singlepart(SinglePart::builder().header(kind).body(json))
        .singlepart(SinglePart::html(html::outgoing(&html::escape(text)))))
}

/// Texto plano y HTML; este ultimo acompanado de sus imagenes si las tiene.
fn html_alternative(text: String, body_html: &str) -> Result<MultiPart, String> {
    let (body_html, images) = html::extract_data_images(body_html);
    let html_part = SinglePart::html(html::outgoing(&body_html));
    let alternative = MultiPart::alternative().singlepart(SinglePart::plain(text));
    if images.is_empty() {
        return Ok(alternative.singlepart(html_part));
    }
    let mut related = MultiPart::related().singlepart(html_part);
    for image in images {
        let content_type = ContentType::parse(&image.mime).map_err(|error| error.to_string())?;
        related = related.singlepart(Attachment::new_inline(image.content_id).body(image.bytes, content_type));
    }
    Ok(alternative.multipart(related))
}

fn attachment_part(path: &str) -> Result<SinglePart, String> {
    let contents =
        std::fs::read(path).map_err(|error| format!("No se pudo leer el adjunto {path}: {error}"))?;
    let name = Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("adjunto")
        .to_string();
    let content_type = ContentType::parse("application/octet-stream").map_err(|error| error.to_string())?;
    Ok(Attachment::new(name).body(contents, content_type))
}

fn transport(account: &MailAccount, password: &str) -> Result<SmtpTransport, String> {
    let host = account.smtp_host.trim();
    if host.is_empty() {
        return Err("Falta el servidor SMTP.".to_string());
    }
    if password.is_empty() {
        return Err("Falta la contraseña SMTP.".to_string());
    }
    let builder = if account.smtp_port == IMPLICIT_TLS_PORT {
        SmtpTransport::relay(host)
    } else {
        SmtpTransport::starttls_relay(host)
    }
    .map_err(|error| error.to_string())?;

    Ok(builder
        .port(account.smtp_port)
        .timeout(Some(TIMEOUT))
        .credentials(Credentials::new(
            account.login_name().to_string(),
            password.to_string(),
        ))
        .build())
}

const NO_DELIVERY_RECEIPT: &str =
    "El servidor SMTP no ofrece confirmación de entrega: puede que no llegue ningún aviso.";

/// Envia y devuelve el mensaje tal como salio (sin Bcc), para archivarlo en Enviados, y un aviso si
/// el servidor no admite la confirmacion de entrega pedida.
pub fn send(account: &MailAccount, password: &str, draft: &Draft) -> Result<(Vec<u8>, Option<String>), String> {
    let message = build_message(account, draft)?;
    let transport = transport(account, password)?;
    if !draft.delivery_receipt {
        transport.send(&message).map_err(|error| error.to_string())?;
        return Ok((message.formatted(), None));
    }
    let hello = ClientId::default();
    let mut connection = connect(account, password, &hello)?;
    let sent = send_with_receipt(&mut connection, &hello, &message);
    let _ = connection.quit();
    Ok((message.formatted(), (!sent?).then(|| NO_DELIVERY_RECEIPT.to_string())))
}

/// `SmtpTransport` no deja anadir opciones a RCPT, asi que la conexion se abre aqui con las mismas
/// condiciones: TLS directo en el 465 y STARTTLS obligatorio en el resto.
fn connect(account: &MailAccount, password: &str, hello: &ClientId) -> Result<SmtpConnection, String> {
    let host = account.smtp_host.trim();
    let text = |error: lettre::transport::smtp::Error| error.to_string();
    let tls = TlsParameters::new(host.to_string()).map_err(text)?;
    let direct = account.smtp_port == IMPLICIT_TLS_PORT;
    let mut connection =
        SmtpConnection::connect((host, account.smtp_port), Some(TIMEOUT), hello, direct.then_some(&tls), None)
            .map_err(text)?;
    if !direct {
        connection.starttls(&tls, hello).map_err(text)?;
    }
    let credentials = Credentials::new(account.login_name().to_string(), password.to_string());
    connection.auth(&[Mechanism::Plain, Mechanism::Login], &credentials).map_err(text)?;
    Ok(connection)
}

/// Entrega el mensaje pidiendo aviso de entrega (RFC 3461). Devuelve si el servidor lo admite.
fn send_with_receipt(connection: &mut SmtpConnection, hello: &ClientId, message: &Message) -> Result<bool, String> {
    let text = |error: lettre::transport::smtp::Error| error.to_string();
    // lettre no conserva las extensiones que no conoce: se vuelve a saludar para leerlas.
    let greeting = connection.command(Ehlo::new(hello.clone())).map_err(text)?;
    let supported = greeting
        .message()
        .any(|line| line.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("DSN")));
    let contents = message.formatted();
    if !supported {
        connection.send(message.envelope(), &contents).map_err(text)?;
        return Ok(false);
    }

    let mut options = Vec::new();
    if message.envelope().to().iter().chain(message.envelope().from()).any(|address| !address.to_string().is_ascii()) {
        if !connection.server_info().supports_feature(Extension::SmtpUtfEight) {
            return Err("El servidor SMTP no admite direcciones con caracteres especiales.".to_string());
        }
        options.push(MailParameter::SmtpUtfEight);
    }
    if !contents.is_ascii() {
        options.push(MailParameter::Body(MailBodyParameter::EightBitMime));
    }
    // El aviso solo necesita las cabeceras, no devolver el mensaje entero.
    options.push(MailParameter::Other { keyword: "RET".to_string(), value: Some("HDRS".to_string()) });
    connection.command(Mail::new(message.envelope().from().cloned(), options)).map_err(text)?;
    for recipient in message.envelope().to() {
        let notify = RcptParameter::Other {
            keyword: "NOTIFY".to_string(),
            value: Some("SUCCESS,FAILURE,DELAY".to_string()),
        };
        connection.command(Rcpt::new(recipient.clone(), vec![notify])).map_err(text)?;
    }
    connection.command(Data).map_err(text)?;
    connection.message(&contents).map_err(text)?;
    Ok(true)
}

pub fn test_connection(account: &MailAccount, password: &str) -> Result<String, String> {
    let connected = transport(account, password)?
        .test_connection()
        .map_err(|error| error.to_string())?;
    if connected {
        Ok("SMTP conectado y credenciales aceptadas.".to_string())
    } else {
        Err("El servidor SMTP rechazó la conexión.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lettre::transport::smtp::client::Tls;
    use mail_parser::MimeHeaders as _;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    fn account() -> MailAccount {
        MailAccount {
            email: "yo@b.com".to_string(),
            display_name: "Jose".to_string(),
            smtp_host: "smtp.b.com".to_string(),
            ..MailAccount::default()
        }
    }

    fn draft() -> Draft {
        Draft {
            to: "Ana <ana@a.com>, pepe@c.org".to_string(),
            cc: "\"Ruiz, Marta\" <m@d.es>".to_string(),
            bcc: "oculto@e.net".to_string(),
            subject: "Prueba ñ".to_string(),
            body: "linea1\r\nlinea2".to_string(),
            in_reply_to: "<m1@a.com>".to_string(),
            references: "<m0@a.com> <m1@a.com>".to_string(),
            ..Draft::default()
        }
    }

    #[test]
    fn event_replies_carry_a_calendar_part_the_organizer_can_read() {
        let calendar = "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Reunión\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let reply = EventReply { to: "eva@example.com", subject: "Aceptada: uno\r\nBcc: otro@example.com", text: "Voy", calendar };
        let message = build_event_reply(&account(), &reply).expect("mensaje");
        assert_eq!(message.envelope().to().len(), 1);
        let raw = message.formatted();
        let parsed = mail_parser::MessageParser::default().parse(&raw).expect("mensaje");
        assert_eq!(parsed.subject(), Some("Aceptada: uno Bcc: otro@example.com"));
        assert!(parsed.bcc().is_none());
        let part = parsed.parts.iter().find(|part| part.content_type().is_some_and(|kind| kind.subtype() == Some("calendar"))).expect("cita");
        assert_eq!(part.content_type().and_then(|kind| kind.attribute("method")), Some("REPLY"));
        assert_eq!(part.text_contents().map(|text| text.replace("\r\n", "\n")), Some(calendar.replace("\r\n", "\n")));
        assert!(build_event_reply(&account(), &EventReply { to: "nadie", ..reply }).is_err());
    }

    #[test]
    fn message_has_all_recipients_threading_and_hides_bcc() {
        let message = build_message(&account(), &draft()).expect("mensaje");
        let envelope: Vec<String> = message.envelope().to().iter().map(ToString::to_string).collect();
        assert_eq!(envelope, ["ana@a.com", "pepe@c.org", "m@d.es", "oculto@e.net"]);

        let raw = String::from_utf8(message.formatted()).expect("utf8");
        assert!(raw.contains("From: Jose <yo@b.com>"), "{raw}");
        assert!(raw.contains("Ana <ana@a.com>"), "{raw}");
        assert!(raw.contains("In-Reply-To: <m1@a.com>"), "{raw}");
        assert!(raw.contains("References: <m0@a.com> <m1@a.com>"), "{raw}");
        assert!(raw.contains("Message-ID: <"), "{raw}");
        assert!(raw.contains("@b.com>"), "el id usa el dominio del remitente: {raw}");
        assert!(!raw.contains("oculto@e.net"), "el Bcc no debe viajar en cabeceras: {raw}");
    }

    #[test]
    fn automatic_replies_say_so_and_normal_mail_does_not() {
        let normal = String::from_utf8(build_message(&account(), &draft()).expect("mensaje").formatted()).expect("utf8");
        assert!(!normal.contains("Auto-Submitted"));
        let automatic = Draft { auto_reply: true, ..draft() };
        let raw = String::from_utf8(build_message(&account(), &automatic).expect("mensaje").formatted()).expect("utf8");
        assert!(raw.contains("Auto-Submitted: auto-replied"));
        assert!(raw.contains("X-Auto-Response-Suppress: All"));
    }

    #[test]
    fn invalid_recipient_is_rejected_with_its_name() {
        let bad = Draft { to: "no válido".to_string(), ..draft() };
        assert!(build_message(&account(), &bad).unwrap_err().contains("no válido"));
    }

    #[test]
    fn attachments_become_multipart_and_missing_files_fail() {
        let path = std::env::temp_dir().join(format!("fluent-adj-{}.txt", std::process::id()));
        std::fs::write(&path, b"contenido").expect("archivo");
        let with_file = Draft { attachments: vec![path.display().to_string()], ..draft() };
        let raw = String::from_utf8(build_message(&account(), &with_file).expect("mensaje").formatted()).expect("utf8");
        assert!(raw.contains("multipart/mixed"), "{raw}");
        assert!(raw.contains(&format!("fluent-adj-{}.txt", std::process::id())), "{raw}");
        std::fs::remove_file(&path).expect("limpieza");

        let missing = Draft { attachments: vec![path.display().to_string()], ..draft() };
        assert!(build_message(&account(), &missing).unwrap_err().contains("adjunto"));
    }

    #[test]
    fn html_body_goes_with_its_text_images_and_options() {
        let with_html = Draft {
            body: "hola".to_string(),
            body_html: "<b>hola</b><img src=\"data:image/png;base64,AQID\">".to_string(),
            priority: "high".to_string(),
            read_receipt: true,
            delivery_receipt: true,
            ..draft()
        };
        let raw = String::from_utf8(build_message(&account(), &with_html).expect("mensaje").formatted()).expect("utf8");
        for expected in [
            "multipart/alternative",
            "multipart/related",
            "text/plain",
            "text/html",
            "Content-ID: <imagen1@fluentmail>",
            "X-Priority: 1",
            "Importance: high",
            "Disposition-Notification-To: yo@b.com",
            "Return-Receipt-To: yo@b.com",
        ] {
            assert!(raw.contains(expected), "falta {expected}: {raw}");
        }
        // El HTML viaja codificado: se comprueba como lo veria quien lo recibe.
        let parsed = mail_parser::MessageParser::default().parse(raw.as_bytes()).expect("mensaje");
        let html = parsed.body_html(0).expect("html");
        assert!(html.contains("cid:imagen1@fluentmail"), "{html}");
        assert!(!html.contains("data:image"), "{html}");
    }

    #[test]
    fn missing_settings_are_reported_before_connecting() {
        let no_host = MailAccount { smtp_host: String::new(), ..account() };
        assert_eq!(send(&no_host, "x", &draft()).unwrap_err(), "Falta el servidor SMTP.");
        assert_eq!(send(&account(), "", &draft()).unwrap_err(), "Falta la contraseña SMTP.");
    }

    #[test]
    fn reaction_has_the_gmail_part_between_text_and_html() {
        let reaction = Draft { reaction: "👍".to_string(), body: "Ha reaccionado con 👍".to_string(), ..draft() };
        let raw = String::from_utf8(build_message(&account(), &reaction).expect("mensaje").formatted()).expect("utf8");
        let text = raw.find("text/plain").expect("texto");
        let json = raw.find("text/vnd.google.email-reaction+json").expect("reaccion");
        let html = raw.find("text/html").expect("html");
        assert!(text < json && json < html, "{raw}");
        assert!(raw.contains("In-Reply-To: <m1@a.com>"), "{raw}");
        let parsed = mail_parser::MessageParser::default().parse(raw.as_bytes()).expect("mensaje");
        let json = "{\"emoji\":\"👍\",\"version\":1}";
        assert!(parsed.parts.iter().any(|part| part.text_contents() == Some(json)), "{raw}");
    }

    /// Servidor de una sola conexion que apunta lo que recibe.
    fn scripted_server(ehlo: &'static [u8]) -> (u16, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut writer = stream.try_clone().expect("clone");
            let mut reader = BufReader::new(stream);
            writer.write_all(b"220 prueba ESMTP\r\n").expect("saludo");
            let (mut seen, mut in_data, mut line) = (Vec::new(), false, String::new());
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let current = line.trim_end().to_string();
                line.clear();
                let reply: &[u8] = if in_data {
                    if current != "." {
                        continue;
                    }
                    in_data = false;
                    b"250 aceptado\r\n"
                } else if current.starts_with("EHLO") {
                    ehlo
                } else if current == "DATA" {
                    in_data = true;
                    b"354 adelante\r\n"
                } else if current == "QUIT" {
                    b"221 adios\r\n"
                } else {
                    b"250 ok\r\n"
                };
                seen.push(current);
                writer.write_all(reply).expect("respuesta");
            }
            seen
        });
        (port, server)
    }

    fn deliver_with_receipt(ehlo: &'static [u8]) -> (bool, Vec<String>) {
        let (port, server) = scripted_server(ehlo);
        let hello = ClientId::default();
        let message = build_message(&account(), &draft()).expect("mensaje");
        let mut connection =
            SmtpConnection::connect(("127.0.0.1", port), Some(TIMEOUT), &hello, None, None).expect("conexion");
        let supported = send_with_receipt(&mut connection, &hello, &message).expect("envio");
        let _ = connection.quit();
        drop(connection);
        (supported, server.join().expect("servidor"))
    }

    #[test]
    fn delivery_receipt_is_requested_for_every_recipient() {
        let (supported, seen) = deliver_with_receipt(b"250-prueba\r\n250-8BITMIME\r\n250 DSN\r\n");
        assert!(supported);
        assert!(
            seen.iter().any(|line| line.starts_with("MAIL FROM:<yo@b.com>") && line.ends_with(" RET=HDRS")),
            "{seen:?}"
        );
        let recipients: Vec<&String> = seen.iter().filter(|line| line.starts_with("RCPT")).collect();
        assert_eq!(recipients.len(), 4, "{seen:?}");
        assert!(recipients.iter().all(|line| line.ends_with(" NOTIFY=SUCCESS,FAILURE,DELAY")), "{seen:?}");
    }

    #[test]
    fn without_dsn_the_message_is_sent_anyway() {
        let (supported, seen) = deliver_with_receipt(b"250-prueba\r\n250 8BITMIME\r\n");
        assert!(!supported);
        let recipients = seen.iter().filter(|line| line.starts_with("RCPT")).count();
        assert_eq!(recipients, 4, "{seen:?}");
        assert!(!seen.iter().any(|line| line.contains("NOTIFY")), "{seen:?}");
    }

    /// Dialogo SMTP real contra un servidor local: comprueba que se entrega a todo el sobre.
    #[test]
    fn delivers_to_every_envelope_recipient() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut writer = stream.try_clone().expect("clone");
            let mut reader = BufReader::new(stream);
            writer.write_all(b"220 prueba ESMTP\r\n").expect("saludo");
            let mut seen = Vec::new();
            let mut in_data = false;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let current = line.trim_end().to_string();
                line.clear();
                if in_data {
                    if current == "." {
                        in_data = false;
                        writer.write_all(b"250 aceptado\r\n").expect("data");
                    }
                    continue;
                }
                seen.push(current.clone());
                let reply: &[u8] = if current.starts_with("EHLO") {
                    b"250 prueba\r\n"
                } else if current == "DATA" {
                    in_data = true;
                    b"354 adelante\r\n"
                } else if current == "QUIT" {
                    writer.write_all(b"221 adios\r\n").expect("quit");
                    break;
                } else {
                    b"250 ok\r\n"
                };
                writer.write_all(reply).expect("respuesta");
            }
            seen
        });

        let message = build_message(&account(), &draft()).expect("mensaje");
        SmtpTransport::builder_dangerous("127.0.0.1")
            .port(port)
            .tls(Tls::None)
            .build()
            .send(&message)
            .expect("envio");

        let seen = server.join().expect("servidor");
        for address in ["ana@a.com", "pepe@c.org", "m@d.es", "oculto@e.net"] {
            assert!(
                seen.iter().any(|line| line.contains("RCPT TO") && line.contains(address)),
                "falta {address}: {seen:?}"
            );
        }
    }
}
