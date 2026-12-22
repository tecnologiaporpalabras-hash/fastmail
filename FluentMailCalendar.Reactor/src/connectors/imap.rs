//! IMAP sobre TLS o STARTTLS, con conexiones reutilizadas por cuenta.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use imap::types::{Flag, NameAttribute, StatusAttribute, UnsolicitedResponse};
use mail_parser::{Address, MessageParser, MimeHeaders};

use super::{Conversation, MessagePage, OlderChanges, QueuedMoveError, ServerSearchPage, password_for, relocated_message};
use crate::services::threading::header_ids;
use crate::model::{AttachmentInfo, FolderRole, MailAccount, MailFolder, MailMessage, MessageBody};
use crate::services::mail_search::{MailSearch, SearchField};

type TlsSession = imap::Session<native_tls::TlsStream<TcpStream>>;
type SessionSlot = Arc<Mutex<Option<TlsSession>>>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const STARTTLS_PORT: u16 = 143;

static POOL: OnceLock<Mutex<HashMap<String, SessionSlot>>> = OnceLock::new();

fn slot_for(account_id: &str) -> SessionSlot {
    POOL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(account_id.to_string())
        .or_default()
        .clone()
}

pub fn forget(account_id: &str) {
    POOL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(account_id);
}

fn open_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("No se pudo resolver {host}: {error}"))?;
    let mut last_error = format!("{host} no tiene direcciones");
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(stream) => {
                stream
                    .set_read_timeout(Some(IO_TIMEOUT))
                    .and_then(|()| stream.set_write_timeout(Some(IO_TIMEOUT)))
                    .map_err(|error| error.to_string())?;
                return Ok(stream);
            }
            Err(error) => last_error = format!("No se pudo conectar a {host}:{port}: {error}"),
        }
    }
    Err(last_error)
}

/// El puerto decide el cifrado: 143 usa STARTTLS y el resto TLS directo. Nunca se autentica en claro.
fn connect(account: &MailAccount, password: &str) -> Result<TlsSession, String> {
    connect_observed(account, password, |_| Ok(()))
}

fn connect_observed(
    account: &MailAccount,
    password: &str,
    observe: impl FnOnce(&TcpStream) -> std::io::Result<()>,
) -> Result<TlsSession, String> {
    let host = account.imap_host.trim();
    if host.is_empty() {
        return Err("Falta el servidor IMAP.".to_string());
    }
    if account.login_name().is_empty() {
        return Err("Falta el usuario IMAP.".to_string());
    }
    if password.is_empty() {
        return Err("Falta la contraseña IMAP.".to_string());
    }

    let tls = native_tls::TlsConnector::builder()
        .build()
        .map_err(|error| error.to_string())?;
    let stream = open_tcp(host, account.imap_port)?;
    observe(&stream).map_err(|error| error.to_string())?;
    let client = if account.imap_port == STARTTLS_PORT {
        let mut plain = imap::Client::new(stream);
        plain.read_greeting().map_err(|error| error.to_string())?;
        plain.secure(host, &tls).map_err(|error| error.to_string())?
    } else {
        let secure = tls
            .connect(host, stream)
            .map_err(|error| format!("Fallo TLS con {host}: {error}"))?;
        let mut client = imap::Client::new(secure);
        client.read_greeting().map_err(|error| error.to_string())?;
        client
    };
    client
        .login(account.login_name(), password)
        .map_err(|(error, _)| error.to_string())
}

/// Usa una conexión distinta de la que usa el lector, para que IDLE no bloquee otras órdenes.
pub fn watch_inbox(
    account: &MailAccount,
    observe: impl FnOnce(&TcpStream) -> std::io::Result<()>,
    active: impl Fn() -> bool,
    wake: impl Fn(bool),
) -> Result<(), String> {
    use imap::extensions::idle::WaitOutcome;

    let password = password_for(account)?;
    let mut session = connect_observed(account, &password, observe)?;
    let result = (|| -> imap::error::Result<()> {
        if !active() || !session.capabilities()?.has_str("IDLE") {
            return Ok(());
        }
        session.examine("INBOX")?;
        while active() {
            let result = session.idle()?.wait_with_timeout(Duration::from_secs(60))?;
            if active() {
                wake(result == WaitOutcome::MailboxChanged);
            }
        }
        Ok(())
    })();
    result.map_err(|error| error.to_string())
}

/// Ejecuta `operation` sobre la conexion de la cuenta. Un error del servidor (NO/BAD) deja la
/// conexion viva; un fallo de transporte en una conexion reutilizada, que suele estar caducada,
/// se reintenta una vez con otra nueva.
fn with_session<R>(
    account: &MailAccount,
    mut operation: impl FnMut(&mut TlsSession) -> imap::error::Result<R>,
) -> Result<R, String> {
    let password = password_for(account)?;
    let slot = slot_for(&account.id);
    let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    for attempt in 0..2 {
        let (mut session, reused) = match guard.take() {
            Some(session) => (session, true),
            None => (connect(account, &password)?, false),
        };
        match operation(&mut session) {
            Ok(result) => {
                drain_unsolicited(&session);
                *guard = Some(session);
                return Ok(result);
            }
            Err(error @ (imap::error::Error::No(_) | imap::error::Error::Bad(_))) => {
                *guard = Some(session);
                return Err(error.to_string());
            }
            Err(_) if reused && attempt == 0 => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    unreachable!("el segundo intento siempre usa una conexión nueva y retorna")
}

pub fn test_connection(account: &MailAccount, password: &str) -> Result<String, String> {
    let mut session = connect(account, password)?;
    let folders = list_folders_on(&mut session).map_err(|error| error.to_string())?;
    let _ = session.logout();
    Ok(format!("IMAP conectado. Carpetas detectadas: {}.", folders.len()))
}

pub fn list_folders(account: &MailAccount) -> Result<Vec<MailFolder>, String> {
    with_session(account, list_folders_on)
}

pub fn fetch_page(
    account: &MailAccount,
    folder_id: &str,
    offset: u32,
    limit: u32,
) -> Result<MessagePage, String> {
    with_session(account, |session| fetch_page_on(session, folder_id, offset, limit))
}

pub fn fetch_body(account: &MailAccount, message: &MailMessage) -> Result<MessageBody, String> {
    let raw = fetch_raw(account, message)?;
    Ok(parse_body(&raw))
}

pub fn search_messages(
    account: &MailAccount, folders: &[MailFolder], query: &MailSearch, limit: usize, canceled: impl Fn() -> bool,
) -> Result<ServerSearchPage, String> {
    if query.attachments.is_some() || query.terms.iter().any(|term| term.field == SearchField::Attachment) {
        return Err("IMAP no ofrece un filtro estándar de adjuntos. Usa este filtro en el correo descargado.".into());
    }
    let password = password_for(account)?;
    // Esta conexión pertenece a la búsqueda. El lector puede seguir usando la de la cuenta.
    let mut session = connect(account, &password)?;
    let non_ascii = query.terms.iter().any(|term| !term.value.is_ascii());
    let (utf8_quoted, literals) = if non_ascii {
        let caps = session.capabilities().map_err(|error| error.to_string())?;
        (
            caps.has_str("IMAP4rev2") && !caps.has_str("IMAP4rev1"),
            caps.has_str("LITERAL+") || caps.has_str("LITERAL-"),
        )
    } else {
        (false, false)
    };
    let criteria = search_criteria(query, utf8_quoted, literals)?;
    let listed;
    let folders = if folders.is_empty() {
        listed = selectable_folders(&mut session).map_err(|error| error.to_string())?;
        &listed
    } else {
        folders
    };
    let mut result = ServerSearchPage::default();
    let mut successful = false;
    let mut last_error = None;
    for folder in folders.iter().filter(|folder| !matches!(folder.role, FolderRole::Junk | FolderRole::Trash)) {
        if canceled() {
            break;
        }
        match search_folder_on(&mut session, &folder.id, &criteria, limit) {
            Ok((messages, has_more)) => {
                successful = true;
                result.messages.extend(messages);
                result.has_more |= has_more || result.messages.len() > limit;
                crate::services::sort_newest_first(&mut result.messages);
                result.messages.truncate(limit);
            }
            Err(error @ (imap::Error::No(_) | imap::Error::Bad(_))) => {
                result.skipped_folders += 1;
                last_error = Some(error.to_string());
            }
            // Una respuesta que no se entiende deja la conexion desacompasada: se para aqui, pero lo
            // encontrado en las carpetas anteriores se conserva.
            Err(error @ imap::Error::Parse(_)) if successful => {
                result.skipped_folders += 1;
                last_error = Some(error.to_string());
                break;
            }
            Err(imap::Error::Parse(_)) => {
                return Err("El servidor respondió de una forma que Pulse Mail no entiende.".into());
            }
            Err(error) => return Err(error.to_string()),
        }
        drain_unsolicited(&session);
    }
    if !successful && let Some(error) = last_error {
        return Err(error);
    }
    Ok(result)
}

fn search_criteria(query: &MailSearch, utf8_quoted: bool, literals: bool) -> Result<String, String> {
    let mut keys = Vec::new();
    for term in &query.terms {
        let value = &term.value;
        if value.chars().any(char::is_control) {
            return Err("La búsqueda IMAP debe estar en una sola línea.".into());
        }
        let argument = if value.is_ascii() || utf8_quoted {
            format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
        } else if literals && value.len() <= 4096 {
            // Un literal no sincronizante cuenta bytes UTF-8, sin incluir su salto de línea.
            format!("{{{}+}}\r\n{value}", value.len())
        } else {
            return Err("Este servidor IMAP no admite búsquedas con estos caracteres. Prueba con texto sin acentos.".into());
        };
        let key = match term.field {
            SearchField::Any => format!("TEXT {argument}"),
            SearchField::Sender => format!("FROM {argument}"),
            SearchField::Recipient => format!("OR TO {argument} CC {argument}"),
            SearchField::Subject => format!("SUBJECT {argument}"),
            SearchField::Body => format!("BODY {argument}"),
            SearchField::Attachment => return Err("El servidor IMAP no dispone de búsqueda por adjuntos.".into()),
        };
        keys.push(key);
    }
    for (key, date) in [("SINCE", query.after), ("BEFORE", query.before)] {
        if let Some(date) = date.and_then(|timestamp| chrono::DateTime::from_timestamp(timestamp, 0)) {
            keys.push(format!("{key} {}", date.with_timezone(&chrono::Local).format("%d-%b-%Y")));
        }
    }
    if !utf8_quoted && query.terms.iter().any(|term| !term.value.is_ascii()) {
        keys.insert(0, "CHARSET UTF-8".into());
    }
    Ok(keys.join(" "))
}

fn search_folder_on<S: Read + Write>(
    session: &mut imap::Session<S>, folder_id: &str, criteria: &str, limit: usize,
) -> imap::error::Result<(Vec<MailMessage>, bool)> {
    let mailbox = session.examine(folder_id)?;
    if mailbox.exists == 0 {
        return Ok((Vec::new(), false));
    }
    let raw = session.run_command_and_read_response(format!("UID SEARCH {criteria}"))?;
    let mut uids = search_uids(&raw);
    uids.sort_unstable_by(|left, right| right.cmp(left));
    let has_more = uids.len() > limit;
    let set = uids.into_iter().take(limit).map(|uid| uid.to_string()).collect::<Vec<_>>().join(",");
    if set.is_empty() {
        return Ok((Vec::new(), has_more));
    }
    let fetched = session.uid_fetch(set, "(UID FLAGS BODY.PEEK[HEADER])")?;
    Ok((messages_from_fetch(&fetched, folder_id, mailbox.uid_validity), has_more))
}

/// Numeros de las lineas `* SEARCH`. Se lee a mano porque algunos servidores (Dovecot sin indice
/// de texto) mandan avisos de progreso como `* OK Searched 15% of the mailbox` mientras buscan, y
/// la libreria IMAP los toma por un error y pierde toda la busqueda de esa cuenta.
fn search_uids(raw: &[u8]) -> Vec<u32> {
    let text = String::from_utf8_lossy(raw);
    let mut uids: Vec<u32> = text
        .lines()
        .filter_map(|line| {
            let line = line.trim_end();
            let rest = line.strip_prefix("* ")?;
            let (keyword, numbers) = rest.split_once(' ').unwrap_or((rest, ""));
            keyword.eq_ignore_ascii_case("SEARCH").then_some(numbers)
        })
        .flat_map(|numbers| numbers.split_whitespace().map_while(|number| number.parse::<u32>().ok()))
        .collect();
    uids.sort_unstable();
    uids.dedup();
    uids
}

pub fn fetch_conversation(
    account: &MailAccount, folders: &[MailFolder], anchor: &MailMessage, references: &[String], canceled: impl Fn() -> bool,
) -> Result<Conversation, String> {
    let password = password_for(account)?;
    let mut session = connect(account, &password)?;
    fetch_conversation_on(&mut session, folders, &anchor.folder_id, references, canceled)
}

fn fetch_conversation_on<S: Read + Write>(
    session: &mut imap::Session<S>, folders: &[MailFolder], source: &str, references: &[String], canceled: impl Fn() -> bool,
) -> Result<Conversation, String> {
    const FOLDER_LIMIT: usize = 24;
    const REFERENCE_LIMIT: usize = 16;
    const MATCH_LIMIT: usize = 200;
    const ROUNDS: usize = 3;
    let mut folders: Vec<_> = folders.iter().filter(|folder| folder.role != FolderRole::Drafts).collect();
    folders.sort_by_key(|folder| match folder.role {
        _ if folder.id == source => 0,
        FolderRole::Inbox | FolderRole::Sent | FolderRole::Archive => 1,
        FolderRole::Trash | FolderRole::Junk => 3,
        _ => 2,
    });
    let mut result = Conversation { partial: folders.len() > FOLDER_LIMIT, ..Conversation::default() };
    folders.truncate(FOLDER_LIMIT);
    let mut candidates: Vec<_> = references.iter().filter(|id| searchable_message_id(id)).cloned().collect();
    if candidates.is_empty() {
        return Err("El correo no tiene identificadores de mensaje que se puedan buscar por IMAP.".into());
    }
    let mut searched = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    let mut passed = false;
    let mut last_error = None;
    for round in 1..=ROUNDS {
        result.partial |= candidates.len() > REFERENCE_LIMIT;
        candidates.truncate(REFERENCE_LIMIT);
        let current: std::collections::HashSet<_> = candidates.iter().map(String::as_str).collect();
        let criteria = conversation_criteria(&candidates).map_err(|error| error.to_string())?;
        searched.extend(candidates.iter().cloned());
        let mut next = Vec::new();
        for folder in &folders {
            if canceled() {
                return Ok(result);
            }
            match search_folder_on(session, &folder.id, &criteria, MATCH_LIMIT) {
                Ok((messages, has_more)) => {
                    passed = true;
                    result.partial |= has_more;
                    for message in messages {
                        // IMAP busca subcadenas. Solo se conserva una coincidencia exacta de cabecera.
                        if !header_ids(&message).any(|id| current.contains(id)) || !seen.insert(message.id.clone()) {
                            continue;
                        }
                        if result.messages.len() == MATCH_LIMIT {
                            result.partial = true;
                            return Ok(result);
                        }
                        for id in header_ids(&message).filter(|id| searchable_message_id(id)) {
                            if !searched.contains(id) && !next.iter().any(|known| known == id) {
                                next.push(id.to_string());
                            }
                        }
                        result.messages.push(message);
                    }
                }
                Err(error @ (imap::Error::No(_) | imap::Error::Bad(_))) => {
                    result.partial = true;
                    last_error = Some(error.to_string());
                }
                Err(error) => return Err(error.to_string()),
            }
            drain_unsolicited(session);
        }
        if next.is_empty() {
            break;
        }
        result.partial |= round == ROUNDS;
        candidates = next;
    }
    if !passed && let Some(error) = last_error {
        return Err(error);
    }
    Ok(result)
}

pub(crate) fn searchable_message_id(id: &str) -> bool {
    id.len() <= 254 && id.is_ascii() && !id.bytes().any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
}

fn conversation_criteria(ids: &[String]) -> imap::error::Result<String> {
    let keys = ids.iter().map(|id| {
        let value = quoted_mailbox(id)?;
        Ok(format!("(OR OR HEADER MESSAGE-ID {value} HEADER REFERENCES {value} HEADER IN-REPLY-TO {value})"))
    }).collect::<imap::error::Result<Vec<_>>>()?;
    Ok(format!("UNDRAFT {}{}", "OR ".repeat(keys.len().saturating_sub(1)), keys.join(" ")))
}

pub fn fetch_raw(account: &MailAccount, message: &MailMessage) -> Result<Vec<u8>, String> {
    with_session(account, |session| fetch_raw_on(session, message))
}

pub fn download_attachment(
    account: &MailAccount,
    message: &MailMessage,
    attachment_id: &str,
) -> Result<Vec<u8>, String> {
    let raw = fetch_raw(account, message)?;
    attachment_from_raw(&raw, attachment_id)
}

pub(super) fn attachment_from_raw(raw: &[u8], attachment_id: &str) -> Result<Vec<u8>, String> {
    let parsed = MessageParser::default()
        .parse(raw)
        .ok_or_else(|| "No se pudo interpretar el mensaje.".to_string())?;
    let index: usize = attachment_id
        .parse()
        .map_err(|_| "Adjunto no válido.".to_string())?;
    parsed
        .attachments()
        .nth(index)
        .map(|part| part.contents().to_vec())
        .ok_or_else(|| "El adjunto ya no está en el mensaje.".to_string())
}

pub fn set_read(account: &MailAccount, message: &MailMessage, read: bool) -> Result<(), String> {
    with_session(account, |session| set_read_on(session, message, read))
}

pub fn move_message(
    account: &MailAccount,
    message: &MailMessage,
    target_id: &str,
) -> Result<(), String> {
    with_session(account, |session| move_on(session, message, target_id))
}

pub fn set_flagged(account: &MailAccount, message: &MailMessage, flagged: bool) -> Result<(), String> {
    with_session(account, |session| {
        check_uid_validity(session.select(&message.folder_id)?.uid_validity, message)?;
        let change = if flagged { "+FLAGS.SILENT (\\Flagged)" } else { "-FLAGS.SILENT (\\Flagged)" };
        session.uid_store(&message.remote_id, change)?;
        Ok(())
    })
}

pub fn apply_queued_move(account: &MailAccount, message: &MailMessage, target: &MailFolder) -> Result<Option<MailMessage>, QueuedMoveError> {
    // Esta conexión pertenece a una sola operación. Su cliente habitual reintenta los fallos de
    // transporte y un UID MOVE con respuesta perdida requiere revisión.
    let password = password_for(account).map_err(QueuedMoveError::Retry)?;
    let mut session = connect(account, &password).map_err(QueuedMoveError::Retry)?;
    queued_move_on(&mut session, message, &target.id).map_err(|error| QueuedMoveError::Retry(error.to_string()))?
}

pub fn delete_permanently(account: &MailAccount, message: &MailMessage) -> Result<(), String> {
    with_session(account, |session| {
        check_uid_validity(session.select(&message.folder_id)?.uid_validity, message)?;
        mark_deleted_and_expunge(session, &message.remote_id)
    })
}

pub fn append_sent(account: &MailAccount, folder_id: &str, raw: &[u8]) -> Result<(), String> {
    with_session(account, |session| {
        session.append_with_flags(folder_id, raw, &[Flag::Seen])
    })
}

fn list_folders_on<S: Read + Write>(
    session: &mut imap::Session<S>,
) -> imap::error::Result<Vec<MailFolder>> {
    let mut folders = selectable_folders(session)?;
    // STATUS por carpeta es una ida y vuelta: las de sistema siempre, y las demas hasta un tope para
    // que una cuenta con cientos de carpetas no tarde minutos en sincronizar.
    let mut others = 0;
    for folder in folders.iter_mut().filter(|folder| {
        if folder.role != FolderRole::Other {
            return true;
        }
        others += 1;
        others <= MAX_COUNTED_FOLDERS
    }) {
        if let Some((total, unread)) = folder_counts(session, &folder.id) {
            folder.total = total;
            folder.unread = unread;
        }
    }
    Ok(folders)
}

fn selectable_folders<S: Read + Write>(session: &mut imap::Session<S>) -> imap::error::Result<Vec<MailFolder>> {
    let names = session.list(None, Some("*"))?;
    let mut folders = Vec::new();
    for name in names.iter() {
        if name.attributes().contains(&NameAttribute::NoSelect) {
            continue;
        }
        folders.push(MailFolder {
            id: name.name().to_string(),
            name: display_name(&decode_modified_utf7(name.name()), name.delimiter()),
            role: role_from_attributes(name.attributes()),
            unread: 0,
            total: 0,
        });
    }
    drop(names);

    assign_roles_by_name(&mut folders);
    apply_role_labels(&mut folders);
    Ok(folders)
}

const MAX_COUNTED_FOLDERS: usize = 40;

/// `Inbox.awin` se muestra como `Awin`: la ruta solo sirve al servidor. Un nombre con mayusculas
/// propias (`iPhone`) se respeta.
pub(super) fn display_name(path: &str, delimiter: Option<&str>) -> String {
    let leaf = delimiter
        .filter(|delimiter| !delimiter.is_empty())
        .and_then(|delimiter| path.rsplit(delimiter).next())
        .unwrap_or(path)
        .trim();
    if leaf.chars().any(char::is_uppercase) {
        return leaf.to_string();
    }
    let mut chars = leaf.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => path.to_string(),
    }
}

/// Un servidor puede tener dos carpetas con la misma funcion (`Junk E-mail` y `spam`). La primera
/// toma el nombre de la funcion, salvo en el correo no deseado, donde manda la que se llama Junk.
/// Las demas conservan su nombre y, si coincidiera con uno ya usado, llevan un numero.
fn apply_role_labels(folders: &mut [MailFolder]) {
    let junk_named = folders
        .iter()
        .position(|folder| role_from_name(&folder.name) == FolderRole::Junk && folder.name.to_lowercase().starts_with("junk"));
    if let Some(preferred) = junk_named {
        for (index, folder) in folders.iter_mut().enumerate() {
            if index == preferred {
                folder.role = FolderRole::Junk;
            } else if folder.role == FolderRole::Junk {
                folder.role = FolderRole::Other;
            }
        }
    }
    let labels: Vec<(FolderRole, &str)> = [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Archive,
        FolderRole::Trash,
        FolderRole::Junk,
    ]
    .into_iter()
    .filter_map(|role| Some((role, role.label()?)))
    .collect();

    let mut seen = Vec::new();
    for folder in folders.iter_mut().filter(|folder| folder.role != FolderRole::Other) {
        if seen.contains(&folder.role) {
            folder.role = FolderRole::Other;
        } else {
            seen.push(folder.role);
            if let Some((_, label)) = labels.iter().find(|(role, _)| *role == folder.role) {
                folder.name = (*label).to_string();
            }
        }
    }
    let used: Vec<&str> = labels.iter().filter(|(role, _)| seen.contains(role)).map(|(_, label)| *label).collect();
    let mut repeats = 1;
    for folder in folders.iter_mut().filter(|folder| folder.role == FolderRole::Other) {
        if used.iter().any(|label| label.eq_ignore_ascii_case(&folder.name)) {
            repeats += 1;
            folder.name = format!("{} {repeats}", folder.name);
        }
    }
}

/// La libreria no rellena el valor que devuelve `status`: el resultado llega por el canal de
/// respuestas no solicitadas. Se vacia antes para no leer datos de otra carpeta.
fn folder_counts<S: Read + Write>(session: &mut imap::Session<S>, folder_id: &str) -> Option<(u32, u32)> {
    drain_unsolicited(session);
    session.status(folder_id, "(MESSAGES UNSEEN)").ok()?;
    let mut counts = None;
    while let Ok(response) = session.unsolicited_responses.try_recv() {
        if let UnsolicitedResponse::Status { attributes, .. } = response {
            let (mut total, mut unread) = (0, 0);
            for attribute in attributes {
                match attribute {
                    StatusAttribute::Messages(value) => total = value,
                    StatusAttribute::Unseen(value) => unread = value,
                    _ => {}
                }
            }
            counts = Some((total, unread));
        }
    }
    counts
}

/// Nadie mas consume este canal: sin vaciarlo crece mientras la conexion siga abierta.
fn drain_unsolicited<S: Read + Write>(session: &imap::Session<S>) {
    while session.unsolicited_responses.try_recv().is_ok() {}
}

/// `uid_copy` envia el nombre tal cual, y una carpeta como `Sent Items` necesita comillas.
fn quoted_mailbox(name: &str) -> imap::error::Result<String> {
    if name.contains(['\r', '\n']) {
        return Err(imap::error::Error::No("Nombre de carpeta no válido.".to_string()));
    }
    Ok(format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// RFC 6154: los servidores modernos declaran la funcion de cada carpeta.
fn role_from_attributes(attributes: &[NameAttribute<'_>]) -> FolderRole {
    for attribute in attributes {
        if let NameAttribute::Custom(value) = attribute {
            match value.to_ascii_lowercase().as_str() {
                "\\sent" => return FolderRole::Sent,
                "\\drafts" => return FolderRole::Drafts,
                "\\trash" => return FolderRole::Trash,
                "\\junk" | "\\spam" => return FolderRole::Junk,
                "\\archive" | "\\all" => return FolderRole::Archive,
                _ => {}
            }
        }
    }
    FolderRole::Other
}

/// Para servidores sin RFC 6154, por nombre. Lo declarado por el servidor siempre gana.
fn assign_roles_by_name(folders: &mut [MailFolder]) {
    for index in 0..folders.len() {
        if folders[index].id.eq_ignore_ascii_case("INBOX") {
            folders[index].role = FolderRole::Inbox;
        }
        if folders[index].role != FolderRole::Other {
            continue;
        }
        let role = role_from_name(&folders[index].name);
        if role != FolderRole::Other && !folders.iter().any(|folder| folder.role == role) {
            folders[index].role = role;
        }
    }
}

fn role_from_name(name: &str) -> FolderRole {
    let leaf = name
        .rsplit(['/', '.'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_lowercase();
    match leaf.as_str() {
        "sent" | "sent items" | "sent mail" | "sent messages" | "enviados" | "elementos enviados"
        | "correo enviado" | "gesendet" | "envoyés" | "inviati" => FolderRole::Sent,
        "drafts" | "draft" | "borradores" | "entwürfe" | "brouillons" | "bozze" => FolderRole::Drafts,
        "trash" | "bin" | "deleted" | "deleted items" | "deleted messages" | "papelera"
        | "elementos eliminados" | "eliminados" | "gelöscht" | "papierkorb" | "corbeille"
        | "cestino" => FolderRole::Trash,
        "junk" | "spam" | "bulk mail" | "junk e-mail" | "junk email" | "correo no deseado"
        | "no deseado" | "correo basura" => FolderRole::Junk,
        "archive" | "archives" | "archivo" | "archivados" | "archivar" | "all mail" | "archiv" => {
            FolderRole::Archive
        }
        _ => FolderRole::Other,
    }
}

/// Decodifica UTF-7 modificado (RFC 3501 §5.1.3): `Env&AO0-ados` -> `Enviados`.
fn decode_modified_utf7(input: &str) -> String {
    use base64::Engine as _;
    let engine = base64::engine::general_purpose::STANDARD_NO_PAD;
    let mut output = String::new();
    let mut rest = input;

    while let Some(start) = rest.find('&') {
        output.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('-') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let encoded = &after[..end];
        if encoded.is_empty() {
            output.push('&');
        } else {
            match engine.decode(encoded.replace(',', "/")) {
                Ok(bytes) => {
                    let units: Vec<u16> = bytes
                        .chunks_exact(2)
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                        .collect();
                    output.push_str(&String::from_utf16_lossy(&units));
                }
                Err(_) => output.push_str(&rest[start..start + end + 2]),
            }
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    output
}

/// Pide las cabeceras completas en vez de ENVELOPE: un unico decodificador cubre codificaciones
/// antiguas y mensajes mal formados, y Content-Type indica si hay adjuntos sin descargarlos.
fn fetch_page_on<S: Read + Write>(
    session: &mut imap::Session<S>,
    folder_id: &str,
    offset: u32,
    limit: u32,
) -> imap::error::Result<MessagePage> {
    let mailbox = session.examine(folder_id)?;
    let total = mailbox.exists;
    if total == 0 || offset >= total || limit == 0 {
        return Ok(MessagePage { messages: Vec::new(), total });
    }

    // Por numero de secuencia: no hace falta enumerar los UID de todo el buzon.
    let end = total - offset;
    let start = end.saturating_sub(limit - 1).max(1);
    let fetches = session.fetch(format!("{start}:{end}"), "(UID FLAGS BODY.PEEK[HEADER])")?;
    Ok(MessagePage { messages: messages_from_fetch(&fetches, folder_id, mailbox.uid_validity), total })
}

fn messages_from_fetch(fetches: &[imap::types::Fetch], folder_id: &str, validity: Option<u32>) -> Vec<MailMessage> {
    let mut messages: Vec<(u32, MailMessage)> = fetches
        .iter()
        .filter_map(|fetch| {
            let uid = fetch.uid?;
            let header = fetch.header()?;
            let id = match validity {
                Some(validity) => format!("imap-{folder_id}-{validity}-{uid}"),
                None => format!("imap-{folder_id}-{uid}"),
            };
            let mut message = message_from_headers(id, &uid.to_string(), folder_id, header, false);
            apply_flags(&mut message, fetch.flags());
            message.imap_uid_validity = validity;
            Some((uid, message))
        })
        .collect();
    messages.sort_by_key(|(uid, _)| std::cmp::Reverse(*uid));

    messages.into_iter().map(|(_, message)| message).collect()
}

fn apply_flags(message: &mut MailMessage, flags: &[Flag<'_>]) {
    let has = |standard, wire: &str| flags.iter().any(|flag| {
        *flag == standard || matches!(flag, Flag::Custom(name) if name.eq_ignore_ascii_case(wire))
    });
    message.unread = !has(Flag::Seen, "\\Seen");
    message.answered = has(Flag::Answered, "\\Answered");
    message.is_draft = has(Flag::Draft, "\\Draft");
    message.flagged = has(Flag::Flagged, "\\Flagged");
    message.forwarded = flags.iter().any(|flag| matches!(flag, Flag::Custom(name) if name.eq_ignore_ascii_case("$Forwarded")));
}

pub fn refresh_page(account: &MailAccount, folder_id: &str, limit: u32, cached: &[MailMessage]) -> Result<MessagePage, String> {
    with_session(account, |session| refresh_page_on(session, folder_id, limit, cached))
}

fn refresh_page_on<S: Read + Write>(
    session: &mut imap::Session<S>,
    folder_id: &str,
    limit: u32,
    cached: &[MailMessage],
) -> imap::error::Result<MessagePage> {
    if cached.is_empty() || limit == 0 {
        return fetch_page_on(session, folder_id, 0, limit);
    }
    let mailbox = session.examine(folder_id)?;
    let total = mailbox.exists;
    if total == 0 {
        return Ok(MessagePage { messages: Vec::new(), total });
    }
    let range = format!("{}:{total}", total.saturating_sub(limit - 1).max(1));
    let known: HashMap<u32, &MailMessage> = cached.iter()
        .filter(|message| mailbox.uid_validity.is_some() && message.imap_uid_validity == mailbox.uid_validity)
        .filter_map(|message| Some((message.remote_id.parse().ok()?, message)))
        .collect();
    if known.is_empty() {
        let fetches = session.fetch(range, "(UID FLAGS BODY.PEEK[HEADER])")?;
        return Ok(MessagePage { messages: messages_from_fetch(&fetches, folder_id, mailbox.uid_validity), total });
    }
    let fetched = session.fetch(range, "(UID FLAGS)")?;
    let mut messages = Vec::new();
    let mut missing = Vec::new();
    for item in fetched.iter() {
        let Some(uid) = item.uid else { continue };
        if let Some(message) = known.get(&uid) {
            let mut message = (*message).clone();
            apply_flags(&mut message, item.flags());
            messages.push(message);
        } else {
            missing.push(uid.to_string());
        }
    }
    if !missing.is_empty() {
        let fetches = session.uid_fetch(missing.join(","), "(UID FLAGS BODY.PEEK[HEADER])")?;
        messages.extend(messages_from_fetch(&fetches, folder_id, mailbox.uid_validity));
    }
    messages.sort_by_key(|message| std::cmp::Reverse(message.remote_id.parse::<u32>().unwrap_or(0)));
    Ok(MessagePage { messages, total })
}

pub fn refresh_older(account: &MailAccount, folder_id: &str, older: &[MailMessage]) -> Result<OlderChanges, String> {
    with_session(account, |session| refresh_older_on(session, folder_id, older))
}

fn refresh_older_on<S: Read + Write>(
    session: &mut imap::Session<S>,
    folder_id: &str,
    older: &[MailMessage],
) -> imap::error::Result<OlderChanges> {
    /// Para no mandar una orden de longitud ilimitada.
    const UIDS_PER_REQUEST: usize = 500;
    let mut changes = OlderChanges::default();
    let validity = session.examine(folder_id)?.uid_validity;
    let known: Vec<(u32, &MailMessage)> = older
        .iter()
        .filter(|message| validity.is_some() && message.imap_uid_validity == validity)
        .filter_map(|message| Some((message.remote_id.parse().ok()?, message)))
        .collect();
    for part in known.chunks(UIDS_PER_REQUEST) {
        let uids = part.iter().map(|(uid, _)| uid.to_string()).collect::<Vec<_>>().join(",");
        let fetched = session.uid_fetch(uids, "(UID FLAGS)")?;
        let flags: HashMap<u32, bool> = fetched.iter()
            .filter_map(|item| Some((item.uid?, !item.flags().iter().any(|flag| matches!(flag, Flag::Seen)))))
            .collect();
        for (uid, message) in part {
            match flags.get(uid) {
                Some(unread) if *unread != message.unread => changes.unread.push((message.id.clone(), *unread)),
                Some(_) => {}
                None => changes.gone.push(message.id.clone()),
            }
        }
    }
    Ok(changes)
}

pub(super) fn message_from_headers(id: String, remote_id: &str, folder_id: &str, header: &[u8], unread: bool) -> MailMessage {
    let mut message = MailMessage {
        id,
        remote_id: remote_id.to_string(),
        folder_id: folder_id.to_string(),
        unread,
        subject: "(Sin asunto)".to_string(),
        sender: "Remitente desconocido".to_string(),
        ..MailMessage::default()
    };
    let Some(parsed) = MessageParser::default().parse_headers(header) else {
        return message;
    };

    if let Some(subject) = parsed.subject().filter(|subject| !subject.trim().is_empty()) {
        message.subject = subject.trim().to_string();
    }
    if let Some(sender) = parsed.from().map(format_addresses).filter(|sender| !sender.is_empty()) {
        message.sender = sender;
    }
    message.to = parsed.to().map(format_addresses).unwrap_or_default();
    message.cc = parsed.cc().map(format_addresses).unwrap_or_default();
    message.reply_to = parsed.reply_to().map(format_addresses).unwrap_or_default();
    message.date_epoch = parsed.date().map(|date| date.to_timestamp()).unwrap_or_default();
    message.message_id = parsed
        .message_id()
        .map(|id| format!("<{id}>"))
        .unwrap_or_default();
    message.references = parsed
        .references()
        .as_text_list()
        .map(|ids| {
            ids.iter()
                .map(|id| format!("<{id}>"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .or_else(|| parsed.references().as_text().map(|id| format!("<{id}>")))
        .unwrap_or_default();
    message.in_reply_to = parsed.in_reply_to().as_text().map(|id| format!("<{id}>")).unwrap_or_default();
    message.has_attachments = parsed.content_type().is_some_and(|content_type| {
        content_type.c_type.eq_ignore_ascii_case("multipart")
            && content_type
                .c_subtype
                .as_deref()
                .is_some_and(|subtype| subtype.eq_ignore_ascii_case("mixed"))
    });
    let raw = |name: &str| parsed.header_raw(name).map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "));
    message.list_unsubscribe = raw("List-Unsubscribe").is_some_and(|value| !value.is_empty());
    message.list_id = raw("List-Id").unwrap_or_default();
    message.auto_submitted = raw("Auto-Submitted").is_some_and(|value| !value.is_empty() && !value.eq_ignore_ascii_case("no"));
    message.bulk = raw("Precedence")
        .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "bulk" | "list" | "junk"));
    // Solo la primera: la pone el servidor que recibe, y las de debajo pueden ser falsas.
    message.auth = parsed
        .headers_raw()
        .find(|(name, _)| name.eq_ignore_ascii_case("Authentication-Results"))
        .map(|(_, value)| crate::scam::sender_auth(value))
        .unwrap_or_default();
    message
}

fn format_addresses(address: &Address<'_>) -> String {
    address
        .iter()
        .filter_map(|item| {
            let email = item.address.as_deref().unwrap_or_default();
            let name = item.name.as_deref().unwrap_or_default().trim();
            match (name.is_empty(), email.is_empty()) {
                (_, true) if !name.is_empty() => Some(name.to_string()),
                (_, true) => None,
                (true, false) => Some(email.to_string()),
                (false, false) if name.contains([',', ';', '<', '"']) => {
                    Some(format!("\"{}\" <{email}>", name.replace('"', "'")))
                }
                (false, false) => Some(format!("{name} <{email}>")),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn fetch_raw_on<S: Read + Write>(
    session: &mut imap::Session<S>,
    message: &MailMessage,
) -> imap::error::Result<Vec<u8>> {
    check_uid_validity(session.examine(&message.folder_id)?.uid_validity, message)?;
    let fetches = session.uid_fetch(&message.remote_id, "(BODY.PEEK[])")?;
    let raw = fetches.iter().find_map(|fetch| fetch.body().map(<[u8]>::to_vec));
    raw.ok_or_else(|| imap::error::Error::No("El mensaje ya no existe en el servidor.".to_string()))
}

fn check_uid_validity(validity: Option<u32>, message: &MailMessage) -> imap::error::Result<()> {
    if validity == message.imap_uid_validity {
        Ok(())
    } else {
        Err(imap::Error::No("El servidor renovó los identificadores de esta carpeta. Actualízala antes de operar.".into()))
    }
}

pub(super) fn parse_body(raw: &[u8]) -> MessageBody {
    let Some(parsed) = MessageParser::default().parse(raw) else {
        return MessageBody {
            text: String::from_utf8_lossy(raw).into_owned(),
            ..MessageBody::default()
        };
    };
    let text = parsed
        .body_text(0)
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    // Sin parte HTML, mail-parser fabrica una a partir del texto: esa no cuenta.
    let html = parsed
        .html_part(0)
        .filter(|part| part.is_text_html())
        .and_then(|part| part.text_contents())
        .map(str::to_string);

    let content_id_of = |part: &mail_parser::MessagePart<'_>| {
        part.content_id().map(|id| id.trim_matches(['<', '>'])).filter(|id| !id.is_empty()).map(str::to_string)
    };
    // Las imagenes que el HTML usa ya se ven en el mensaje; el resto son adjuntos normales. Los ids
    // siguen la posicion en el mensaje, que es lo que espera `download_attachment`.
    let is_inline = |part: &mail_parser::MessagePart<'_>| {
        let Some(id) = content_id_of(part) else {
            return false;
        };
        html.as_deref().is_some_and(|html| html.contains(&format!("cid:{id}")))
    };
    let attachments = parsed
        .attachments()
        .enumerate()
        .filter(|(_, part)| !is_inline(part))
        .map(|(index, part)| AttachmentInfo {
            id: index.to_string(),
            name: part
                .attachment_name()
                .map(str::to_string)
                .unwrap_or_else(|| format!("adjunto-{}", index + 1)),
            size: part.contents().len(),
        })
        .collect();
    let has_remote_images = html.as_deref().is_some_and(crate::html::has_remote_images);
    let html = html.map(|html| {
        let ids: Vec<(String, String, &[u8])> = parsed
            .attachments()
            .filter_map(|part| {
                let id = content_id_of(part)?;
                let kind = part.content_type()?;
                let mime = format!("{}/{}", kind.ctype(), kind.subtype().unwrap_or("octet-stream"));
                Some((id, mime, part.contents()))
            })
            .collect();
        let images: Vec<crate::html::CidImage<'_>> = ids
            .iter()
            .map(|(id, mime, bytes)| crate::html::CidImage { content_id: id, mime: mime.clone(), bytes })
            .collect();
        crate::html::inline_cid_images(html, &images)
    });
    // La invitacion viaja como una version mas del texto, como adjunto o de las dos formas.
    let invitation = parsed
        .parts
        .iter()
        .filter(|part| {
            let calendar = part.content_type().is_some_and(|kind| {
                kind.ctype().eq_ignore_ascii_case("text") && kind.subtype().is_some_and(|kind| kind.eq_ignore_ascii_case("calendar"))
            });
            calendar || part.attachment_name().is_some_and(|name| name.to_ascii_lowercase().ends_with(".ics"))
        })
        .find_map(|part| super::ical::edit::invitation(part.text_contents()?));
    MessageBody { text, html, has_remote_images, attachments, invitation, invitation_checked: true }
}

fn set_read_on<S: Read + Write>(
    session: &mut imap::Session<S>,
    message: &MailMessage,
    read: bool,
) -> imap::error::Result<()> {
    check_uid_validity(session.select(&message.folder_id)?.uid_validity, message)?;
    let change = if read { "+FLAGS.SILENT (\\Seen)" } else { "-FLAGS.SILENT (\\Seen)" };
    session.uid_store(&message.remote_id, change)?;
    Ok(())
}

fn move_on<S: Read + Write>(
    session: &mut imap::Session<S>,
    message: &MailMessage,
    target_id: &str,
) -> imap::error::Result<()> {
    check_uid_validity(session.select(&message.folder_id)?.uid_validity, message)?;
    let has_move = session.capabilities()?.has_str("MOVE");
    if has_move {
        session.uid_mv(&message.remote_id, target_id)
    } else {
        session.uid_copy(&message.remote_id, quoted_mailbox(target_id)?)?;
        mark_deleted_and_expunge(session, &message.remote_id)
    }
}

fn queued_move_on<S: Read + Write>(
    session: &mut imap::Session<S>, message: &MailMessage, target: &str,
) -> imap::error::Result<Result<Option<MailMessage>, QueuedMoveError>> {
    let mailbox = session.select(&message.folder_id)?;
    if mailbox.uid_validity.is_none() || mailbox.uid_validity != message.imap_uid_validity {
        return Ok(Err(QueuedMoveError::Review("Los UID de la carpeta de origen cambiaron. Abre esa carpeta y comprueba el mensaje.".into())));
    }
    let capabilities = session.capabilities()?;
    if !capabilities.has_str("MOVE") && !capabilities.has_str("IMAP4rev2") {
        return Ok(Err(QueuedMoveError::Review("Este servidor IMAP no admite UID MOVE. Quita la orden y realiza el movimiento con conexión.".into())));
    }
    drop(capabilities);
    let Ok(uid) = message.remote_id.parse::<u32>() else {
        return Ok(Err(QueuedMoveError::Review("El mensaje no tiene un UID válido.".into())));
    };
    if uid == 0 || !session.uid_fetch(uid.to_string(), "(UID)")?.iter().any(|entry| entry.uid == Some(uid)) {
        return Ok(Err(QueuedMoveError::Review("El mensaje ya no está en la carpeta de origen. Comprueba el buzón.".into())));
    }
    let folder = quoted_mailbox(target)?;
    let response = match session.run_command_and_read_response(format!("UID MOVE {uid} {folder}")) {
        Ok(response) => response,
        Err(error) => return Ok(Err(QueuedMoveError::Review(error.to_string()))),
    };
    let replacement = moved_uid(&response, uid).map(|(validity, new_uid)| {
        let mut new = relocated_message(message, target, format!("imap-{target}-{validity}-{new_uid}"), new_uid.to_string());
        new.imap_uid_validity = Some(validity);
        new
    });
    Ok(Ok(replacement))
}

fn moved_uid(response: &[u8], uid: u32) -> Option<(u32, u32)> {
    let response = String::from_utf8_lossy(response).to_ascii_uppercase();
    let (_, part) = response.split_once("[COPYUID ")?;
    let (values, _) = part.split_once(']')?;
    let mut values = values.split_ascii_whitespace().map(str::parse::<u32>);
    let validity = values.next()?.ok()?;
    let source = values.next()?.ok()?;
    let target = values.next()?.ok()?;
    (source == uid && validity != 0 && target != 0 && values.next().is_none()).then_some((validity, target))
}

fn mark_deleted_and_expunge<S: Read + Write>(
    session: &mut imap::Session<S>,
    uid: &str,
) -> imap::error::Result<()> {
    session.uid_store(uid, "+FLAGS.SILENT (\\Deleted)")?;
    // UID EXPUNGE no toca lo que otros clientes hayan marcado; sin UIDPLUS solo queda EXPUNGE.
    if session.capabilities()?.has_str("UIDPLUS") {
        session.uid_expunge(uid)?;
    } else {
        session.expunge()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_bulk_mail_headers() {
        let header = b"From: Tienda <news@tienda.es>\r\nSubject: Novedades\r\nList-Unsubscribe: <mailto:baja@tienda.es>\r\nList-Id: Novedades <novedades.tienda.es>\r\nAuto-Submitted: auto-generated\r\nPrecedence: bulk\r\n\r\n";
        let message = super::message_from_headers("i".into(), "1", "INBOX", header, false);
        assert!(message.list_unsubscribe && message.auto_submitted && message.bulk);
        assert_eq!(message.list_id, "Novedades <novedades.tienda.es>");
        let plain = super::message_from_headers("i".into(), "1", "INBOX", b"From: a@b.es\r\nAuto-Submitted: no\r\n\r\n", false);
        assert!(!plain.list_unsubscribe && !plain.auto_submitted && !plain.bulk);
    }

    #[test]
    fn only_the_first_authentication_header_counts() {
        use crate::model::SenderAuth;
        let auth = |first: &str, second: &str| {
            let header = format!("Authentication-Results: mx.b.es;\r\n\tspf=pass; dmarc={first}\r\nReceived: x\r\nAuthentication-Results: mx.b.es; dmarc={second}\r\nFrom: a@b.es\r\n\r\n");
            super::message_from_headers("i".into(), "1", "INBOX", header.as_bytes(), false).auth
        };
        assert_eq!(auth("fail", "pass"), SenderAuth::Fail);
        assert_eq!(auth("pass", "fail"), SenderAuth::Pass);
    }

    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn subfolders_show_only_their_own_name() {
        assert_eq!(display_name("Inbox.awin", Some(".")), "Awin");
        assert_eq!(display_name("INBOX/Clientes/iPhone", Some("/")), "iPhone");
        assert_eq!(display_name("a.b", None), "A.b");
    }

    #[test]
    fn junk_folder_is_called_spam_even_if_another_was_declared() {
        let folder = |name: &str, role| MailFolder { id: name.to_string(), name: name.to_string(), role, ..MailFolder::default() };
        // Asi llega de un servidor real: `spam` declarada como tal y `Inbox.Junk E-Mail` sin declarar.
        let mut folders = vec![
            folder("Spam", FolderRole::Junk),
            folder("Junk E-Mail", FolderRole::Other),
            folder("Sent Items", FolderRole::Sent),
            folder("Sent", FolderRole::Sent),
            folder("Awin", FolderRole::Other),
        ];
        apply_role_labels(&mut folders);
        let names: Vec<&str> = folders.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["Spam 2", "Spam", "Enviados", "Sent", "Awin"]);
        assert_eq!(folders[1].role, FolderRole::Junk);
        assert_eq!(folders[0].role, FolderRole::Other);
    }

    #[test]
    fn html_message_keeps_html_inlines_images_and_stable_attachment_ids() {
        let raw = "From: a@b.com\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
--m\r\nContent-Type: multipart/related; boundary=r\r\n\r\n\
--r\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hola <img src=\"cid:logo\"><img src=\"https://t.example/p.gif\"></p>\r\n\
--r\r\nContent-Type: image/png\r\nContent-ID: <logo>\r\nContent-Disposition: inline; filename=logo.png\r\nContent-Transfer-Encoding: base64\r\n\r\nAQID\r\n\
--r--\r\n\
--m\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=factura.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\nBAUG\r\n\
--m--\r\n";
        let body = parse_body(raw.as_bytes());
        let html = body.html.as_deref().expect("html");
        assert!(html.contains("data:image/png;base64,AQID"), "{html}");
        assert!(body.has_remote_images);
        assert!(body.text.contains("Hola"), "{}", body.text);
        assert_eq!(body.attachments.len(), 1, "{:?}", body.attachments);
        assert_eq!(body.attachments[0].name, "factura.pdf");
        assert_eq!(body.attachments[0].id, "1", "conserva su posicion real para poder descargarlo");
    }

    #[test]
    fn plain_message_has_no_html() {
        let calendar = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART:20260706T070000Z\r\nSUMMARY:Comida\r\nORGANIZER:mailto:eva@x.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        for (kind, extra) in [("text/calendar; charset=utf-8; method=REQUEST", ""), ("application/ics; name=\"invite.ics\"", "Content-Disposition: attachment; filename=\"invite.ics\"\r\n")] {
            let raw = format!("From: eva@x.com\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nVen\r\n--b\r\nContent-Type: {kind}\r\n{extra}\r\n{calendar}\r\n--b--\r\n");
            let body = parse_body(raw.as_bytes());
            assert_eq!(body.invitation.map(|found| found.title).as_deref(), Some("Comida"), "{kind}");
        }
        let body = parse_body(b"From: a@b.com\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\nHola\r\n");
        assert!(body.invitation.is_none() && body.invitation_checked);
        assert_eq!(body.text, "Hola");
        assert_eq!(body.html, None);
    }

    /// Servidor IMAP con guion: por cada comando recibido responde con un closure y anota el comando.
    fn scripted_server(
        respond: impl Fn(&str, &str) -> String + Send + 'static,
    ) -> (imap::Session<TcpStream>, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            let mut writer = stream.try_clone().expect("clone");
            writer.write_all(b"* OK servidor de prueba\r\n").expect("greeting");
            let mut commands = Vec::new();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let (tag, command) = line.split_once(' ').unwrap_or((line.as_str(), ""));
                commands.push(command.to_string());
                let response = respond(tag, command);
                if writer.write_all(response.as_bytes()).is_err() {
                    break;
                }
            }
            commands
        });
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let mut client = imap::Client::new(stream);
        client.read_greeting().expect("greeting");
        let session = client.login("yo", "clave").map_err(|(error, _)| error).expect("login");
        (session, handle)
    }

    fn ok(tag: &str) -> String {
        format!("{tag} OK hecho\r\n")
    }

    #[test]
    fn list_detects_roles_from_gmail_and_decodes_names() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("LOGIN") {
                ok(tag)
            } else if command.starts_with("LIST") {
                format!(
                    "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                     * LIST (\\Noselect \\HasChildren) \"/\" \"[Gmail]\"\r\n\
                     * LIST (\\All \\HasNoChildren) \"/\" \"[Gmail]/Todos\"\r\n\
                     * LIST (\\Sent \\HasNoChildren) \"/\" \"[Gmail]/Enviados\"\r\n\
                     * LIST (\\Trash \\HasNoChildren) \"/\" \"[Gmail]/Papelera\"\r\n\
                     * LIST (\\HasNoChildren) \"/\" \"Espa&APE-a\"\r\n{tag} OK hecho\r\n"
                )
            } else if command.starts_with("STATUS") {
                format!("* STATUS \"INBOX\" (MESSAGES 12 UNSEEN 3)\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });

        let folders = list_folders_on(&mut session).expect("list");
        let by_role = |role| folders.iter().find(|folder| folder.role == role).expect("rol");
        assert_eq!(folders.len(), 5, "[Gmail] no es seleccionable");
        assert_eq!(by_role(FolderRole::Inbox).total, 12);
        assert_eq!(by_role(FolderRole::Inbox).unread, 3);
        assert_eq!(by_role(FolderRole::Sent).id, "[Gmail]/Enviados");
        assert_eq!(by_role(FolderRole::Archive).id, "[Gmail]/Todos");
        assert!(folders.iter().any(|folder| folder.name == "España"));
        drop(session);
        handle.join().expect("servidor");
    }

    #[test]
    fn roles_by_name_cover_servers_without_special_use() {
        let mut folders: Vec<MailFolder> = ["INBOX", "INBOX.Sent", "INBOX.Papelera", "Correo no deseado", "Clientes"]
            .iter()
            .map(|name| MailFolder { id: name.to_string(), name: name.to_string(), ..MailFolder::default() })
            .collect();
        assign_roles_by_name(&mut folders);
        let roles: Vec<FolderRole> = folders.iter().map(|folder| folder.role).collect();
        assert_eq!(
            roles,
            vec![FolderRole::Inbox, FolderRole::Sent, FolderRole::Trash, FolderRole::Junk, FolderRole::Other]
        );
    }

    #[test]
    fn modified_utf7_roundtrips_known_cases() {
        assert_eq!(decode_modified_utf7("Env&AO0-ados"), "Envíados");
        assert_eq!(decode_modified_utf7("A&-B"), "A&B");
        assert_eq!(decode_modified_utf7("&ZeVnLIqe-"), "日本語");
        assert_eq!(decode_modified_utf7("Sin cierre &AO0"), "Sin cierre &AO0");
        assert_eq!(decode_modified_utf7("INBOX"), "INBOX");
    }

    const HEADER: &str = "From: =?ISO-8859-1?Q?Jos=E9_P=E9rez?= <jose@a.com>\r\n\
        To: yo@b.com, \"Ruiz, Marta\" <m@c.es>\r\n\
        Cc: otro@d.org\r\n\
        Reply-To: ayuda@a.com\r\n\
        Subject: =?UTF-8?B?RmFjdHVyYSDwn5OO?=\r\n\
        Date: Mon, 01 Jun 2026 12:45:00 +0200\r\n\
        Message-ID: <abc@a.com>\r\n\
        References: <r1@a.com> <r2@a.com>\r\n\
        Content-Type: multipart/mixed; boundary=\"x\"\r\n\r\n";

    #[test]
    fn fetch_page_requests_only_the_requested_window_and_decodes_headers() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("EXAMINE") {
                format!("* 200 EXISTS\r\n* 0 RECENT\r\n{tag} OK [READ-ONLY] hecho\r\n")
            } else if command.starts_with("FETCH") {
                let len = HEADER.len();
                format!(
                    "* 151 FETCH (UID 900 FLAGS (\\Seen) BODY[HEADER] {{{len}}}\r\n{HEADER})\r\n\
                     * 150 FETCH (UID 899 FLAGS () BODY[HEADER] {{{len}}}\r\n{HEADER})\r\n\
                     {tag} OK hecho\r\n"
                )
            } else {
                ok(tag)
            }
        });

        let page = fetch_page_on(&mut session, "INBOX", 50, 2).expect("fetch");
        assert_eq!(page.total, 200);
        assert_eq!(page.messages.len(), 2);
        let first = &page.messages[0];
        assert_eq!(first.remote_id, "900");
        assert!(!first.unread);
        assert!(page.messages[1].unread);
        assert_eq!(first.subject, "Factura 📎");
        assert_eq!(first.sender, "José Pérez <jose@a.com>");
        assert_eq!(first.to, "yo@b.com, \"Ruiz, Marta\" <m@c.es>");
        assert_eq!(first.cc, "otro@d.org");
        assert_eq!(first.reply_to, "ayuda@a.com");
        assert_eq!(first.message_id, "<abc@a.com>");
        assert_eq!(first.references, "<r1@a.com> <r2@a.com>");
        assert_eq!(first.date_epoch, 1_780_310_700);
        assert!(first.has_attachments);

        drop(session);
        let commands = handle.join().expect("servidor");
        assert!(
            commands.iter().any(|command| command.starts_with("FETCH 149:150 ")),
            "ventana incorrecta: {commands:?}"
        );
        assert!(
            !commands.iter().any(|command| command.contains("SEARCH")),
            "no debe enumerar todo el buzón"
        );
    }

    #[test]
    fn search_reads_uids_and_ignores_progress_notices() {
        let raw = b"* OK Searched 15% of the mailbox, ETA 0:52\r\n* OK Searched 70% of the mailbox, ETA 0:10\r\n* SEARCH 812 7 45\r\n* 3 EXISTS\r\n";
        assert_eq!(search_uids(raw), vec![7, 45, 812]);
        assert!(search_uids(b"* SEARCH\r\n").is_empty());
        // Con CONDSTORE el servidor anade (MODSEQ n) al final: no son UID.
        assert_eq!(search_uids(b"* search 3 9 (MODSEQ 917162500)\r\n"), vec![3, 9]);
    }

    #[test]
    fn server_search_fetches_only_matching_uids_in_read_only_mode() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("EXAMINE") {
                format!("* 1200 EXISTS\r\n* OK [UIDVALIDITY 7] versión\r\n{tag} OK [READ-ONLY] hecho\r\n")
            } else if command.starts_with("UID SEARCH") {
                format!("* SEARCH 17 95 501\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("UID FETCH") {
                format!("* 501 FETCH (UID 501 FLAGS () BODY[HEADER] {{{}}}\r\n{HEADER})\r\n{tag} OK hecho\r\n", HEADER.len())
            } else {
                ok(tag)
            }
        });
        let query = MailSearch::remote("asunto:Acta de:ana@example.test", false).unwrap();
        let criteria = search_criteria(&query, false, false).unwrap();
        let (hits, has_more) = search_folder_on(&mut session, "INBOX", &criteria, 1).unwrap();
        assert!(has_more);
        assert_eq!(hits[0].id, "imap-INBOX-7-501");
        assert!(hits[0].unread);
        drop(session);
        let commands = handle.join().unwrap();
        assert!(commands.iter().any(|cmd| cmd == "UID SEARCH SUBJECT \"Acta\" FROM \"ana@example.test\""));
        assert!(commands.iter().any(|cmd| cmd == "UID FETCH 501 (UID FLAGS BODY.PEEK[HEADER])"));
        assert!(!commands.iter().any(|cmd| cmd.starts_with("SELECT ") || cmd.starts_with("UID STORE ")));
    }

    #[test]
    fn imap_search_encodes_non_ascii_text_as_a_literal_when_supported() {
        let query = MailSearch::remote("reunión", false).unwrap();
        assert_eq!(search_criteria(&query, false, true).unwrap(), "CHARSET UTF-8 TEXT {8+}\r\nreunión");
        assert_eq!(search_criteria(&query, true, false).unwrap(), "TEXT \"reunión\"");
        assert!(search_criteria(&query, false, false).is_err());
    }

    #[test]
    fn conversation_follows_new_references_in_sent_and_rejects_substring_matches() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let sent = AtomicBool::new(false);
        let (mut session, handle) = scripted_server(move |tag, command| {
            if command.starts_with("EXAMINE") {
                sent.store(command.contains("Sent"), Ordering::Relaxed);
                format!("* 3 EXISTS\r\n* OK [UIDVALIDITY 7] versión\r\n{tag} OK [READ-ONLY] hecho\r\n")
            } else if command.starts_with("UID SEARCH") {
                let matches = if sent.load(Ordering::Relaxed) {
                    if command.contains("parent@test") { "20" } else { "" }
                } else if command.contains("child@test") {
                    "30 40"
                } else {
                    ""
                };
                if matches.is_empty() {
                    format!("* SEARCH\r\n{tag} OK hecho\r\n")
                } else {
                    format!("* SEARCH {matches}\r\n{tag} OK hecho\r\n")
                }
            } else if command.starts_with("UID FETCH") {
                let message = |uid, headers: &str| format!("* 1 FETCH (UID {uid} FLAGS () BODY[HEADER] {{{}}}\r\n{headers})\r\n", headers.len());
                let data = if sent.load(Ordering::Relaxed) {
                    message(20, "Message-ID: <parent@test>\r\nSubject: Original\r\n\r\n")
                } else {
                    message(30, "Message-ID: <child@test>\r\nIn-Reply-To: <parent@test>\r\nSubject: RE: Original\r\n\r\n")
                        + &message(40, "Message-ID: <other-child@test>\r\nSubject: Original\r\n\r\n")
                };
                format!("{data}{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let folders = [
            MailFolder { id: "INBOX".into(), role: FolderRole::Inbox, ..MailFolder::default() },
            MailFolder { id: "Sent".into(), role: FolderRole::Sent, ..MailFolder::default() },
        ];
        let thread = fetch_conversation_on(&mut session, &folders, "INBOX", &["child@test".into()], || false).unwrap();
        assert_eq!(thread.messages.iter().map(|message| message.id.as_str()).collect::<Vec<_>>(),
            ["imap-INBOX-7-30", "imap-Sent-7-20"]);
        assert!(!thread.partial);
        drop(session);
        let commands = handle.join().unwrap();
        assert!(commands.iter().any(|command| command.contains("HEADER REFERENCES \"parent@test\"")));
        assert!(!commands.iter().any(|command| command.starts_with("UID STORE") || command.starts_with("SELECT")));
    }

    #[test]
    fn refresh_reuses_cached_headers_only_in_the_current_uid_epoch() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("EXAMINE") {
                format!("* 2 EXISTS\r\n* OK [UIDVALIDITY 7] versión\r\n{tag} OK [READ-ONLY] hecho\r\n")
            } else if command.starts_with("FETCH") {
                format!("* 1 FETCH (UID 47 FLAGS (\\Seen \\ANSWERED $FoRwArDeD))\r\n* 2 FETCH (UID 49 FLAGS (\\Draft))\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("UID FETCH") {
                format!("* 2 FETCH (UID 49 FLAGS (\\Draft) BODY[HEADER] {{{}}}\r\n{HEADER})\r\n{tag} OK hecho\r\n", HEADER.len())
            } else {
                ok(tag)
            }
        });
        let cached = MailMessage { id: "imap-INBOX-7-47".into(), remote_id: "47".into(),
            imap_uid_validity: Some(7), subject: "Caché".into(), unread: true, ..Default::default() };
        let page = refresh_page_on(&mut session, "INBOX", 2, &[cached]).unwrap();
        assert_eq!(page.messages[0].id, "imap-INBOX-7-49");
        assert!(page.messages[0].is_draft);
        assert_eq!(page.messages[1].subject, "Caché");
        assert!(!page.messages[1].unread);
        assert!(page.messages[1].answered && page.messages[1].forwarded);
        assert!(check_uid_validity(Some(8), &page.messages[1]).is_err());
        drop(session);
        let commands = handle.join().unwrap();
        assert!(commands.iter().any(|command| command == "FETCH 1:2 (UID FLAGS)"));
        assert!(commands.iter().any(|command| command.starts_with("UID FETCH 49 ")));
    }

    #[test]
    fn older_messages_learn_what_was_read_or_removed_elsewhere() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("EXAMINE") {
                format!("* 2 EXISTS\r\n* OK [UIDVALIDITY 7] versión\r\n{tag} OK [READ-ONLY] hecho\r\n")
            } else if command.starts_with("UID FETCH") {
                format!("* 1 FETCH (UID 3 FLAGS (\\Seen))\r\n* 2 FETCH (UID 5 FLAGS ())\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = |uid: &str, validity: u32| MailMessage {
            id: format!("m{uid}-{validity}"), remote_id: uid.into(), imap_uid_validity: Some(validity), unread: true, ..Default::default()
        };
        let older = [message("3", 7), message("4", 7), message("5", 7), message("6", 1)];
        let changes = refresh_older_on(&mut session, "INBOX", &older).unwrap();
        // Los de otra numeracion del buzon no se tocan.
        assert_eq!(changes, OlderChanges { unread: vec![("m3-7".into(), false)], gone: vec!["m4-7".into()] });
        drop(session);
        assert!(handle.join().unwrap().iter().any(|command| command == "UID FETCH 3,4,5 (UID FLAGS)"));
    }

    #[test]
    fn empty_folder_and_past_end_offsets_do_not_fetch() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("EXAMINE") {
                format!("* 3 EXISTS\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let page = fetch_page_on(&mut session, "INBOX", 3, 50).expect("fetch");
        assert!(page.messages.is_empty());
        assert_eq!(page.total, 3);
        drop(session);
        assert!(!handle.join().expect("servidor").iter().any(|c| c.starts_with("FETCH")));
    }

    #[test]
    fn move_falls_back_to_copy_without_move_extension() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("SELECT") {
                format!("* 1 EXISTS\r\n{tag} OK [READ-WRITE] hecho\r\n")
            } else if command.starts_with("CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1 UIDPLUS\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage {
            folder_id: "INBOX".to_string(),
            remote_id: "7".to_string(),
            ..MailMessage::default()
        };
        move_on(&mut session, &message, "Archivo").expect("move");
        drop(session);
        let commands = handle.join().expect("servidor");
        let position = |needle: &str| {
            commands
                .iter()
                .position(|command| command.starts_with(needle))
                .unwrap_or_else(|| panic!("falta {needle}: {commands:?}"))
        };
        assert!(position("UID COPY 7 \"Archivo\"") < position("UID STORE 7 +FLAGS.SILENT (\\Deleted)"));
        assert!(position("UID STORE") < position("UID EXPUNGE 7"));
        assert!(!commands.iter().any(|command| command.starts_with("EXPUNGE")));
    }

    #[test]
    fn copy_fallback_quotes_folder_names_with_spaces() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("SELECT") {
                format!("* 1 EXISTS\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage {
            folder_id: "INBOX".to_string(),
            remote_id: "7".to_string(),
            ..MailMessage::default()
        };
        move_on(&mut session, &message, "Sent Items").expect("move");
        assert!(move_on(&mut session, &message, "Mala\r\nDELETE INBOX").is_err());
        drop(session);
        let commands = handle.join().expect("servidor");
        assert!(commands.iter().any(|command| command == "UID COPY 7 \"Sent Items\""), "{commands:?}");
        assert!(!commands.iter().any(|command| command.starts_with("DELETE")), "{commands:?}");
    }

    #[test]
    fn folder_counts_ignore_stale_responses_from_other_folders() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("STATUS \"Drafts\"") {
                format!("* STATUS \"Drafts\" (MESSAGES 2 UNSEEN 0)\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("STATUS") {
                format!("* STATUS \"INBOX\" (MESSAGES 12 UNSEEN 3)\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        assert_eq!(folder_counts(&mut session, "INBOX"), Some((12, 3)));
        assert_eq!(folder_counts(&mut session, "Drafts"), Some((2, 0)));
        drop(session);
        handle.join().expect("servidor");
    }

    #[test]
    fn move_uses_move_extension_when_available() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("SELECT") {
                format!("* 1 EXISTS\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1 MOVE\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage {
            folder_id: "INBOX".to_string(),
            remote_id: "7".to_string(),
            ..MailMessage::default()
        };
        move_on(&mut session, &message, "Papelera").expect("move");
        drop(session);
        let commands = handle.join().expect("servidor");
        assert!(commands.iter().any(|command| command.starts_with("UID MOVE 7 \"Papelera\"")));
        assert!(!commands.iter().any(|command| command.contains("\\Deleted")));
    }

    #[test]
    fn queued_imap_move_uses_uid_move_and_preserves_a_known_destination_uid() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("SELECT") {
                format!("* 1 EXISTS\r\n* OK [UIDVALIDITY 70] origen\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1 MOVE\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("UID FETCH") {
                format!("* 1 FETCH (UID 7)\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("UID MOVE") {
                format!("* OK [COPYUID 80 7 11] destino\r\n* 1 EXPUNGE\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage { folder_id: "INBOX".into(), remote_id: "7".into(),
            imap_uid_validity: Some(70), ..MailMessage::default() };
        let moved = queued_move_on(&mut session, &message, "Archivo").unwrap().unwrap().unwrap();
        assert_eq!(moved.id, "imap-Archivo-80-11");
        assert_eq!(moved.imap_uid_validity, Some(80));
        drop(session);
        let commands = handle.join().unwrap();
        assert!(commands.iter().any(|command| command.starts_with("UID MOVE 7 ")));
    }

    #[test]
    fn queued_imap_move_never_copies_on_a_server_without_move() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("SELECT") {
                format!("* 1 EXISTS\r\n* OK [UIDVALIDITY 70] origen\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1 UIDPLUS\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage { folder_id: "INBOX".into(), remote_id: "7".into(),
            imap_uid_validity: Some(70), ..MailMessage::default() };
        assert!(matches!(queued_move_on(&mut session, &message, "Archivo").unwrap(), Err(QueuedMoveError::Review(_))));
        drop(session);
        let commands = handle.join().unwrap();
        assert!(!commands.iter().any(|command| command.starts_with("UID ")));
    }

    #[test]
    fn set_read_uses_silent_flag_changes() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("SELECT") {
                format!("* 1 EXISTS\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage {
            folder_id: "INBOX".to_string(),
            remote_id: "7".to_string(),
            ..MailMessage::default()
        };
        set_read_on(&mut session, &message, true).expect("leído");
        set_read_on(&mut session, &message, false).expect("no leído");
        drop(session);
        let commands = handle.join().expect("servidor");
        assert!(commands.iter().any(|c| c == "UID STORE 7 +FLAGS.SILENT (\\Seen)"));
        assert!(commands.iter().any(|c| c == "UID STORE 7 -FLAGS.SILENT (\\Seen)"));
    }

    const RAW_MESSAGE: &str = "From: a@b.com\r\nSubject: x\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
        --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hola <b>mundo</b></p>\r\n\
        --b\r\nContent-Type: application/pdf\r\n\
        Content-Disposition: attachment; filename=\"factura.pdf\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nSG9sYQ==\r\n--b--\r\n";

    #[test]
    fn body_turns_html_into_text_and_lists_attachments() {
        let body = parse_body(RAW_MESSAGE.as_bytes());
        assert!(body.text.contains("Hola"), "{}", body.text);
        assert!(!body.text.contains('<'), "no debe quedar HTML: {}", body.text);
        assert_eq!(body.attachments.len(), 1);
        assert_eq!(body.attachments[0].name, "factura.pdf");
        assert_eq!(body.attachments[0].size, 4);
    }

    #[test]
    fn fetch_raw_reads_body_by_uid_without_marking_seen() {
        let (mut session, handle) = scripted_server(|tag, command| {
            if command.starts_with("EXAMINE") {
                format!("* 1 EXISTS\r\n{tag} OK hecho\r\n")
            } else if command.starts_with("UID FETCH") {
                let len = RAW_MESSAGE.len();
                format!("* 1 FETCH (UID 7 BODY[] {{{len}}}\r\n{RAW_MESSAGE})\r\n{tag} OK hecho\r\n")
            } else {
                ok(tag)
            }
        });
        let message = MailMessage {
            folder_id: "INBOX".to_string(),
            remote_id: "7".to_string(),
            ..MailMessage::default()
        };
        let raw = fetch_raw_on(&mut session, &message).expect("cuerpo");
        assert_eq!(raw, RAW_MESSAGE.as_bytes());
        drop(session);
        assert!(handle.join().expect("servidor").iter().any(|c| c.starts_with("UID FETCH 7 (BODY.PEEK[])")));
    }

    #[test]
    fn unreachable_server_fails_with_a_clear_error() {
        // El puerto 0 no es un destino TCP y evita carreras con las otras pruebas simuladas.
        let account = MailAccount {
            imap_host: "127.0.0.1".to_string(),
            imap_port: 0,
            email: "a@b.com".to_string(),
            ..MailAccount::default()
        };
        let error = test_connection(&account, "clave").expect_err("debe fallar");
        assert!(error.contains("No se pudo conectar"), "{error}");
    }

    #[test]
    fn missing_data_is_reported_before_connecting() {
        let account = MailAccount::default();
        assert_eq!(test_connection(&account, "x").unwrap_err(), "Falta el servidor IMAP.");
        let account = MailAccount { imap_host: "h".to_string(), email: "a@b.com".to_string(), ..MailAccount::default() };
        assert_eq!(test_connection(&account, "").unwrap_err(), "Falta la contraseña IMAP.");
    }
}
