//! Logica pura de correo: paginacion, fusion de paginas y preparacion de respuestas.

pub mod mail_search;
pub mod threading;

use chrono::{DateTime, Datelike, Local, TimeZone};

use crate::html;
use crate::model::{
    Draft, FolderRole, MailFolder, MailMessage, MessageBody, Signature, parse_recipients, recipient_address,
};

pub const PAGE_SIZE: usize = 50;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MailPage {
    pub messages: Vec<MailMessage>,
    pub total_matches: usize,
}
/// Criterio de "Organizar por" de la pestana Vista.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Date,
    Sender,
    Subject,
}

impl SortBy {
    pub const ALL: [(SortBy, &'static str); 3] =
        [(SortBy::Date, "Fecha"), (SortBy::Sender, "De"), (SortBy::Subject, "Asunto")];

    pub fn from_tag(tag: &str) -> Self {
        match tag {
            "sender" => Self::Sender,
            "subject" => Self::Subject,
            _ => Self::Date,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Sender => "sender",
            Self::Subject => "subject",
        }
    }

    pub fn label(self) -> &'static str {
        Self::ALL.iter().find(|(sort, _)| *sort == self).map_or("Fecha", |(_, label)| label)
    }
}

/// Filtro rapido de la lista (boton Filtro de Inicio).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListFilter {
    #[default]
    All,
    Unread,
    Attachments,
    Flagged,
    /// Los pospuestos, que el resto de filtros oculta (lo decide `store`, que sabe cuales son).
    Snoozed,
}

impl ListFilter {
    pub const ALL: [(ListFilter, &'static str); 5] = [
        (ListFilter::All, "Todos"),
        (ListFilter::Unread, "No leídos"),
        (ListFilter::Attachments, "Con datos adjuntos"),
        (ListFilter::Flagged, "Marcados"),
        (ListFilter::Snoozed, "Pospuestos"),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL.iter().find(|(filter, _)| *filter == self).map_or("Todos", |(_, label)| label)
    }

    pub fn accepts(self, message: &MailMessage) -> bool {
        match self {
            Self::All => true,
            Self::Unread => message.unread,
            Self::Attachments => message.has_attachments,
            Self::Flagged => message.flagged,
            Self::Snoozed => true,
        }
    }
}

pub fn sort_mail_rows(rows: &mut [(&str, &MailMessage)], options: ListOptions) {
    rows.sort_by(|(left_id, left), (right_id, right)| {
        right.date_epoch.cmp(&left.date_epoch)
            .then_with(|| left_id.cmp(right_id))
            .then_with(|| left.id.cmp(&right.id))
    });
    match options.sort {
        SortBy::Date => {}
        SortBy::Sender => rows.sort_by_cached_key(|(_, message)| sort_text(&message.sender)),
        SortBy::Subject => rows.sort_by_cached_key(|(_, message)| sort_text(subject_without_prefixes(&message.subject))),
    }
    if options.reverse {
        rows.reverse();
    }
}

/// Como se ordena y filtra la lista, ademas de la carpeta y la busqueda.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListOptions {
    pub sort: SortBy,
    pub reverse: bool,
    pub filter: ListFilter,
}

/// `category_filter` solo se aplica si es `Some` (bandejas con Prioritarios/Otros).
#[cfg(test)]
pub fn page_from_messages(
    source: &[MailMessage],
    folder_id: &str,
    category_filter: Option<&str>,
    query: &str,
    visible_count: usize,
) -> MailPage {
    page_with_options(source, folder_id, category_filter, query, visible_count, ListOptions::default(), &|_| true)
}

pub fn page_with_options(
    source: &[MailMessage],
    folder_id: &str,
    category_filter: Option<&str>,
    query: &str,
    visible_count: usize,
    options: ListOptions,
    // Vista del Split Inbox: decide sobre el analisis guardado, que `services` no conoce.
    keep: &dyn Fn(&MailMessage) -> bool,
) -> MailPage {
    let query_lower = query.trim().to_lowercase();
    let mut matches: Vec<&MailMessage> = source
        .iter()
        .filter(|message| {
            message.display_folder() == folder_id
                && category_filter.is_none_or(|category| message_category(message) == category)
                && options.filter.accepts(message)
                && message.matches_query(&query_lower)
                && keep(message)
        })
        .collect();

    // Los mensajes ya llegan del mas nuevo al mas viejo: ordenar por fecha es no tocarlos.
    // `sort_by` es estable, asi que dentro de un mismo remitente o asunto sigue mandando la fecha.
    match options.sort {
        SortBy::Date => {}
        SortBy::Sender => matches.sort_by_cached_key(|message| sort_text(&message.sender)),
        SortBy::Subject => matches.sort_by_cached_key(|message| sort_text(subject_without_prefixes(&message.subject))),
    }
    if options.reverse {
        matches.reverse();
    }

    MailPage {
        total_matches: matches.len(),
        messages: matches.into_iter().take(visible_count).cloned().collect(),
    }
}

fn sort_text(text: &str) -> String {
    text.trim().trim_start_matches(['"', '\'', '<']).to_lowercase()
}

/// "RE: FW: Hola" se ordena como "Hola".
pub fn subject_without_prefixes(subject: &str) -> &str {
    let mut rest = subject.trim();
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(prefix) = ["re:", "rv:", "fw:", "fwd:", "reenv:"].iter().find(|prefix| lower.starts_with(**prefix)) else {
            return rest;
        };
        rest = rest[prefix.len()..].trim_start();
    }
}

/// Correos cargados de cualquier carpeta que coinciden con una busqueda, para el panel del buscador.
pub fn search_loaded<'a>(source: &'a [MailMessage], query: &str, attachments_only: bool, limit: usize) -> Vec<&'a MailMessage> {
    let query_lower = query.trim().to_lowercase();
    if query_lower.is_empty() {
        return Vec::new();
    }
    source
        .iter()
        .filter(|message| (!attachments_only || message.has_attachments) && message.matches_query(&query_lower))
        .take(limit)
        .collect()
}

/// Anade una busqueda a las recientes: la ultima primero, sin repetir y como mucho `limit`.
pub fn remember_search(recent: &mut Vec<String>, query: &str, limit: usize) {
    let query = query.trim();
    if query.is_empty() {
        return;
    }
    recent.retain(|item| !item.eq_ignore_ascii_case(query));
    recent.insert(0, query.to_string());
    recent.truncate(limit);
}

/// Sin clasificar cuenta como prioritario, igual que hace Outlook.
pub fn message_category(message: &MailMessage) -> &str {
    if message.category == "other" { "other" } else { "focused" }
}

/// Incorpora una pagina del servidor a los mensajes de la cuenta.
///
/// Con `offset == 0` la pagina es la verdad para su rango de fechas: lo que ya no esta
/// (borrado o movido desde otro cliente) desaparece, y los mas antiguos ya cargados se conservan.
pub fn merge_page(
    existing: &mut Vec<MailMessage>,
    folder_id: &str,
    offset: u32,
    fetched: Vec<MailMessage>,
) {
    let (mut in_folder, others): (Vec<_>, Vec<_>) = std::mem::take(existing)
        .into_iter()
        .partition(|message| message.folder_id == folder_id);

    let merged = if offset == 0 {
        let oldest = fetched.iter().map(|message| message.date_epoch).min();
        let imap_window = fetched.first().and_then(|first| {
            let validity = first.imap_uid_validity?;
            let oldest_uid = fetched.iter().filter_map(|message| message.remote_id.parse::<u32>().ok()).min()?;
            Some((validity, oldest_uid))
        });
        in_folder.retain(|message| {
            !fetched.iter().any(|item| item.id == message.id)
                && match imap_window {
                    Some((validity, oldest_uid)) => message.imap_uid_validity == Some(validity)
                        && message.remote_id.parse::<u32>().is_ok_and(|uid| uid < oldest_uid),
                    None => oldest.is_some_and(|oldest| message.date_epoch < oldest),
                }
        });
        let mut merged = fetched;
        merged.extend(in_folder);
        merged
    } else {
        let mut merged = in_folder;
        for message in fetched {
            match merged.iter_mut().find(|item| item.id == message.id) {
                Some(item) => *item = message,
                None => merged.push(message),
            }
        }
        merged
    };
    let mut merged = merged;
    // La lista se ve siempre de mas reciente a mas antiguo, llegue cada pagina cuando llegue.
    sort_newest_first(&mut merged);

    *existing = others;
    existing.extend(merged);
}

/// Orden de la lista de correos. Estable: los de la misma fecha conservan el orden del servidor.
pub fn sort_newest_first(messages: &mut [MailMessage]) {
    messages.sort_by_key(|message| std::cmp::Reverse(message.date_epoch));
}

pub fn unread_from_messages(folder: &MailFolder, messages: &[MailMessage]) -> u32 {
    messages
        .iter()
        .filter(|message| message.folder_id == folder.id && message.unread)
        .count() as u32
}

pub fn folder_with_role(folders: &[MailFolder], role: FolderRole) -> Option<&MailFolder> {
    folders.iter().find(|folder| folder.role == role)
}

fn prefixed_subject(prefix: &str, subject: &str) -> String {
    let trimmed = subject.trim();
    let lower = trimmed.to_lowercase();
    let already = match prefix {
        "Re:" => ["re:", "rv:", "aw:"].iter().any(|known| lower.starts_with(known)),
        _ => ["fwd:", "fw:", "rv:", "wg:"].iter().any(|known| lower.starts_with(known)),
    };
    if already {
        trimmed.to_string()
    } else {
        format!("{prefix} {trimmed}")
    }
}

fn quoted_body(message: &MailMessage, body: Option<&MessageBody>) -> String {
    let text = body.map(|body| body.text.as_str()).unwrap_or(&message.preview);
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn with_signature(mut text: String, signature: &str) -> String {
    if !signature.trim().is_empty() {
        text = format!("\n\n{}{}", signature.trim_end(), text);
    }
    text
}

/// Lo citado en HTML: el original si lo tiene; si no, su texto.
fn quoted_html(message: &MailMessage, body: Option<&MessageBody>) -> String {
    match body.and_then(|body| body.html.as_deref()) {
        Some(original) => html::body_fragment(original),
        None => {
            let text = body.map(|body| body.text.as_str()).unwrap_or(&message.preview);
            html::text_to_editable(text)
        }
    }
}

/// Dos lineas para escribir, la firma y lo citado debajo.
fn html_with_signature(signature: &Signature, quoted: &str) -> String {
    // Sin firma el bloque va vacio: asi, al cambiar de cuenta, se sabe donde poner la de la otra.
    let block = if signature.is_empty() {
        "<div id=\"fm-signature\"></div>".to_string()
    } else {
        html::signature_block(signature)
    };
    format!("<div><br></div><div><br></div>{block}{quoted}")
}

/// Cuerpo inicial de un mensaje nuevo: solo la firma.
pub fn new_message_html(signature: &Signature) -> String {
    html_with_signature(signature, "")
}

/// Une listas de destinatarios quitando duplicados y las direcciones propias.
fn merge_recipients(lists: &[&str], own_address: &str, exclude: &[String]) -> String {
    let mut seen: Vec<String> = exclude.to_vec();
    seen.push(own_address.to_lowercase());
    let mut merged = Vec::new();
    for recipient in lists.iter().flat_map(|list| parse_recipients(list)) {
        let address = recipient_address(&recipient).to_lowercase();
        if !seen.contains(&address) {
            seen.push(address);
            merged.push(recipient);
        }
    }
    merged.join(", ")
}

pub fn build_reply(
    message: &MailMessage,
    body: Option<&MessageBody>,
    own_address: &str,
    signature: &Signature,
    reply_all: bool,
) -> Draft {
    // Contestar a un mensaje propio (Enviados) va a sus destinatarios, no a uno mismo.
    let reply_target = if !message.reply_to.trim().is_empty() {
        message.reply_to.clone()
    } else {
        message.sender.clone()
    };
    let is_own = recipient_address(&reply_target).eq_ignore_ascii_case(own_address);
    let to = if is_own {
        message.to.clone()
    } else {
        reply_target
    };
    let to_addresses: Vec<String> = parse_recipients(&to)
        .iter()
        .map(|recipient| recipient_address(recipient).to_lowercase())
        .collect();
    let cc = if reply_all {
        merge_recipients(&[&message.to, &message.cc], own_address, &to_addresses)
    } else {
        String::new()
    };
    let attribution = format!(
        "\n\nEl {}, {} escribió:\n{}",
        format_full_date(message.date_epoch),
        message.sender,
        quoted_body(message, body)
    );
    let references = [message.references.trim(), message.message_id.trim()]
        .iter()
        .filter(|value| !value.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");

    Draft {
        to,
        cc,
        subject: prefixed_subject("Re:", &message.subject),
        body: with_signature(attribution, &signature.body),
        body_html: html_with_signature(
            signature,
            &format!(
                "<div><br></div><div>El {}, {} escribió:</div><blockquote>{}</blockquote>",
                html::escape(&format_full_date(message.date_epoch)),
                html::escape(&message.sender),
                quoted_html(message, body)
            ),
        ),
        in_reply_to: message.message_id.clone(),
        references,
        reply_to_remote_id: message.remote_id.clone(),
        ..Draft::default()
    }
}

pub fn build_forward(message: &MailMessage, body: Option<&MessageBody>, signature: &Signature) -> Draft {
    let text = body.map(|body| body.text.as_str()).unwrap_or(&message.preview);
    let forwarded = format!(
        "\n\n---------- Mensaje reenviado ----------\nDe: {}\nFecha: {}\nAsunto: {}\nPara: {}\n\n{}",
        message.sender,
        format_full_date(message.date_epoch),
        message.subject,
        message.to,
        text
    );
    Draft {
        subject: prefixed_subject("Fwd:", &message.subject),
        body: with_signature(forwarded, &signature.body),
        body_html: html_with_signature(
            signature,
            &format!(
                "<div><br></div><div>---------- Mensaje reenviado ----------</div><div>De: {}</div><div>Fecha: {}</div><div>Asunto: {}</div><div>Para: {}</div><div><br></div>{}",
                html::escape(&message.sender),
                html::escape(&format_full_date(message.date_epoch)),
                html::escape(&message.subject),
                html::escape(&message.to),
                quoted_html(message, body)
            ),
        ),
        ..Draft::default()
    }
}

/// RichEditBox devuelve finales de linea `\r`; el resto de la app trabaja con `\n`.
pub fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn mentions_missing_attachment(draft: &Draft) -> bool {
    if !draft.attachments.is_empty() {
        return false;
    }
    let text = normalize_newlines(&draft.body);
    let text = crate::intelligence::context::strip_quoted(&text).to_lowercase();
    [
        "te adjunto", "le adjunto", "os adjunto", "adjunto el ", "adjunto la ",
        "adjunto los ", "adjunto las ", "envío adjunto", "encontrarás adjunto",
        "please find attached", "i have attached", "i've attached", "i’m attaching",
        "i am attaching", "see the attached", "attached is the",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

pub fn sender_display_name(sender: &str) -> String {
    let name = crate::model::recipient_name(sender);
    if !name.is_empty() {
        return name.to_string();
    }
    let address = recipient_address(sender);
    address.split('@').next().unwrap_or(address).to_string()
}

pub fn initials_from_text(source: &str) -> String {
    let initials = source
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .take(2)
        .filter_map(|part| part.chars().next())
        .collect::<String>()
        .to_uppercase();
    if initials.is_empty() {
        "?".to_string()
    } else {
        initials
    }
}

fn local_datetime(epoch: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(epoch, 0).single()
}

/// Hora si es hoy; dia y mes si es de este ano; fecha completa si no.
pub fn format_list_date(epoch: i64, now: DateTime<Local>) -> String {
    if epoch <= 0 {
        return String::new();
    }
    let Some(date) = local_datetime(epoch) else {
        return String::new();
    };
    let days_ago = (now.date_naive() - date.date_naive()).num_days();
    if days_ago == 0 {
        date.format("%H:%M").to_string()
    } else if (1..7).contains(&days_ago) {
        format!("{} {}", weekday_names(date.weekday()).1, date.format("%H:%M"))
    } else if date.year() == now.year() {
        date.format("%d/%m").to_string()
    } else {
        date.format("%d/%m/%Y").to_string()
    }
}

fn weekday_names(day: chrono::Weekday) -> (&'static str, &'static str) {
    match day {
        chrono::Weekday::Mon => ("Lunes", "lu."),
        chrono::Weekday::Tue => ("Martes", "ma."),
        chrono::Weekday::Wed => ("Miércoles", "mi."),
        chrono::Weekday::Thu => ("Jueves", "ju."),
        chrono::Weekday::Fri => ("Viernes", "vi."),
        chrono::Weekday::Sat => ("Sábado", "sá."),
        chrono::Weekday::Sun => ("Domingo", "do."),
    }
}

/// Grupo de la lista de correo al que pertenece una fecha, como en Outlook.
pub fn date_group(epoch: i64, now: DateTime<Local>) -> String {
    let Some(date) = local_datetime(epoch).filter(|_| epoch > 0) else {
        return "Sin fecha".to_string();
    };
    let days_ago = (now.date_naive() - date.date_naive()).num_days();
    let group = match days_ago {
        ..=0 => "Hoy",
        1 => "Ayer",
        2..=6 => weekday_names(date.weekday()).0,
        7..=13 => "La semana pasada",
        _ if date.year() == now.year() && date.month() == now.month() => "Este mes",
        _ if date.year() == now.year() => "Este año",
        _ => "Más antiguos",
    };
    group.to_string()
}

/// Una sola linea, sin saltos ni espacios repetidos, cortada con puntos suspensivos.
pub fn one_line(text: &str, max_chars: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let cut: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Al mencionar a alguien, Outlook y Gmail escriben `@Nombre` en el texto. Se busca con el nombre y
/// la direccion de la cuenta en el asunto y la vista previa, sin confundirlo con una direccion
/// (`ana@empresa.com`) porque delante de la arroba no puede haber letras.
pub fn mentions_me(message: &MailMessage, display_name: &str, address: &str) -> bool {
    let text = format!("{} {}", message.subject, message.preview).to_lowercase();
    let address = address.trim().to_lowercase();
    let mut names: Vec<String> = Vec::new();
    if let Some((local, _)) = address.split_once('@') {
        names.push(address.clone());
        names.push(local.to_string());
    }
    if let Some(first) = display_name.split_whitespace().next() {
        let first = first.to_lowercase();
        if first.chars().count() >= 3 {
            names.push(first);
        }
    }
    names.retain(|name| !name.is_empty());
    text.match_indices('@').any(|(index, _)| {
        let before_ok = text[..index].chars().next_back().is_none_or(|ch| !ch.is_alphanumeric());
        let rest = &text[index + 1..];
        before_ok
            && names.iter().any(|name| {
                rest.starts_with(name.as_str())
                    && rest[name.len()..].chars().next().is_none_or(|ch| !ch.is_alphanumeric())
            })
    })
}

/// Por que no se puede reaccionar a este correo, siguiendo las reglas de Gmail para reacciones.
pub fn reaction_problem(provider: crate::model::AccountProvider, own_address: &str, message: &MailMessage) -> Option<&'static str> {
    if provider == crate::model::AccountProvider::Microsoft365 {
        return Some("Microsoft no permite enviar reacciones desde otras aplicaciones: reacciona desde Outlook.");
    }
    if message.message_id.trim().is_empty() {
        return Some("Este correo no tiene identificador y la reacción no se podría asociar a él.");
    }
    let recipients: Vec<String> = parse_recipients(&message.to).into_iter().chain(parse_recipients(&message.cc)).collect();
    if recipients.len() > 20 {
        return Some("No se puede reaccionar a correos con más de 20 destinatarios.");
    }
    if !recipients.iter().any(|recipient| recipient_address(recipient).eq_ignore_ascii_case(own_address.trim())) {
        return Some("Solo se puede reaccionar a correos en los que apareces en Para o CC.");
    }
    None
}

pub fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let hex = text.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |range| u8::from_str_radix(&hex[range], 16).ok();
    Some((channel(0..2)?, channel(2..4)?, channel(4..6)?))
}

pub fn format_full_date(epoch: i64) -> String {
    if epoch <= 0 {
        return "fecha desconocida".to_string();
    }
    local_datetime(epoch)
        .map(|date| date.format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_else(|| "fecha desconocida".to_string())
}

pub fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flagged_filter_keeps_only_marked_messages() {
        let marked = MailMessage { flagged: true, ..MailMessage::default() };
        assert!(ListFilter::Flagged.accepts(&marked));
        assert!(!ListFilter::Flagged.accepts(&MailMessage::default()));
        assert_eq!(ListFilter::Flagged.label(), "Marcados");
    }

    fn sig(body: &str) -> Signature {
        Signature { body: body.to_string(), html: "".into(), ..Signature::default() }
    }

    fn message(id: &str, folder: &str, epoch: i64) -> MailMessage {
        MailMessage {
            id: id.to_string(),
            remote_id: id.to_string(),
            folder_id: folder.to_string(),
            date_epoch: epoch,
            ..MailMessage::default()
        }
    }

    #[test]
    fn merged_pages_always_list_the_newest_first() {
        let ids = |messages: &[MailMessage]| messages.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        // Un orden ya roto, y una pagina siguiente con un correo intermedio.
        let mut messages = vec![message("viejo", "INBOX", 1), message("nuevo", "INBOX", 10), message("x", "Otro", 99)];
        merge_page(&mut messages, "INBOX", 50, vec![message("medio", "INBOX", 5)]);
        assert_eq!(ids(&messages), ["x", "nuevo", "medio", "viejo"]);

        // La primera pagina con fechas desordenadas tambien se ordena.
        merge_page(&mut messages, "INBOX", 0, vec![message("medio", "INBOX", 5), message("hoy", "INBOX", 20)]);
        assert_eq!(ids(&messages), ["x", "hoy", "medio", "viejo"]);
    }

    #[test]
    fn page_counts_all_matches_but_clones_only_visible() {
        let mut messages = vec![
            message("1", "INBOX", 3),
            message("2", "INBOX", 2),
            message("3", "INBOX", 1),
            message("4", "Otro", 1),
        ];
        for item in &mut messages {
            item.subject = "Factura".to_string();
        }
        let page = page_from_messages(&messages, "INBOX", None, "factu", 2);
        assert_eq!(page.total_matches, 3);
        assert_eq!(page.messages.len(), 2);
    }

    #[test]
    fn list_options_sort_filter_and_reverse() {
        let ids = |page: &MailPage| page.messages.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
        let mut a = message("a", "INBOX", 3);
        a.sender = "Zoe <z@x.es>".to_string();
        a.subject = "RE: banco".to_string();
        let mut b = message("b", "INBOX", 2);
        b.sender = "\"ana\" <a@x.es>".to_string();
        b.subject = "Zapatos".to_string();
        b.unread = true;
        let mut c = message("c", "INBOX", 1);
        c.sender = "Mario <m@x.es>".to_string();
        c.subject = "Agenda".to_string();
        c.has_attachments = true;
        let messages = vec![a, b, c];
        let page = |options| page_with_options(&messages, "INBOX", None, "", 50, options, &|_| true);

        assert_eq!(ids(&page(ListOptions::default())), ["a", "b", "c"]);
        let by_sender = ListOptions { sort: SortBy::Sender, ..ListOptions::default() };
        assert_eq!(ids(&page(by_sender)), ["b", "c", "a"]);
        let by_subject = ListOptions { sort: SortBy::Subject, ..ListOptions::default() };
        assert_eq!(ids(&page(by_subject)), ["c", "a", "b"]);
        let oldest_first = ListOptions { reverse: true, ..ListOptions::default() };
        assert_eq!(ids(&page(oldest_first)), ["c", "b", "a"]);
        let unread = ListOptions { filter: ListFilter::Unread, ..ListOptions::default() };
        assert_eq!(ids(&page(unread)), ["b"]);
        let attachments = ListOptions { filter: ListFilter::Attachments, ..ListOptions::default() };
        assert_eq!(page(attachments).total_matches, 1);
    }

    #[test]
    fn recent_searches_keep_the_latest_first_without_repeats() {
        let mut recent = vec!["uno".to_string(), "dos".to_string()];
        remember_search(&mut recent, " Dos ", 3);
        assert_eq!(recent, ["Dos", "uno"]);
        remember_search(&mut recent, "tres", 3);
        remember_search(&mut recent, "cuatro", 3);
        assert_eq!(recent, ["cuatro", "tres", "Dos"]);
        remember_search(&mut recent, "  ", 3);
        assert_eq!(recent.len(), 3);
    }

    #[test]
    fn category_filter_treats_unclassified_as_focused() {
        let mut other = message("2", "INBOX", 2);
        other.category = "other".to_string();
        let messages = vec![message("1", "INBOX", 3), other];
        let focused = page_from_messages(&messages, "INBOX", Some("focused"), "", 50);
        assert_eq!(focused.messages[0].id, "1");
        assert_eq!(focused.total_matches, 1);
        // Las cuentas IMAP no filtran: se ve toda la bandeja.
        assert_eq!(page_from_messages(&messages, "INBOX", None, "", 50).total_matches, 2);
    }

    #[test]
    fn first_page_removes_messages_deleted_on_server_and_keeps_older() {
        let mut existing = vec![
            message("nuevo-borrado", "INBOX", 90),
            message("a", "INBOX", 80),
            message("viejo", "INBOX", 10),
            message("otra", "Otra", 85),
        ];
        merge_page(
            &mut existing,
            "INBOX",
            0,
            vec![message("b", "INBOX", 95), message("a", "INBOX", 80)],
        );
        let ids: Vec<&str> = existing.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["otra", "b", "a", "viejo"]);
    }

    #[test]
    fn empty_first_page_clears_the_folder() {
        let mut existing = vec![message("a", "INBOX", 80), message("otra", "Otra", 85)];
        merge_page(&mut existing, "INBOX", 0, Vec::new());
        assert_eq!(existing.len(), 1);
        assert_eq!(existing[0].id, "otra");
    }

    #[test]
    fn later_pages_append_without_duplicates() {
        let mut existing = vec![message("a", "INBOX", 80)];
        merge_page(
            &mut existing,
            "INBOX",
            1,
            vec![message("a", "INBOX", 80), message("b", "INBOX", 70)],
        );
        assert_eq!(existing.len(), 2);
    }

    #[test]
    fn reply_does_not_stack_prefixes_and_threads() {
        let mut original = message("1", "INBOX", 100);
        original.sender = "Ana <ana@a.com>".to_string();
        original.subject = "RE: Hola".to_string();
        original.message_id = "<m1@a.com>".to_string();
        original.references = "<m0@a.com>".to_string();
        let draft = build_reply(&original, None, "yo@b.com", &sig(""), false);
        assert_eq!(draft.to, "Ana <ana@a.com>");
        assert_eq!(draft.subject, "RE: Hola");
        assert_eq!(draft.in_reply_to, "<m1@a.com>");
        assert_eq!(draft.references, "<m0@a.com> <m1@a.com>");
    }

    #[test]
    fn reply_all_excludes_self_and_duplicates() {
        let mut original = message("1", "INBOX", 100);
        original.sender = "Ana <ana@a.com>".to_string();
        original.to = "YO@b.com, pepe@c.com".to_string();
        original.cc = "ana@a.com, luis@d.com, pepe@c.com".to_string();
        let draft = build_reply(&original, None, "yo@b.com", &sig(""), true);
        assert_eq!(draft.to, "Ana <ana@a.com>");
        assert_eq!(draft.cc, "pepe@c.com, luis@d.com");
    }

    #[test]
    fn reply_honours_reply_to_and_own_sent_messages() {
        let mut original = message("1", "INBOX", 100);
        original.sender = "Boletin <no-reply@a.com>".to_string();
        original.reply_to = "ayuda@a.com".to_string();
        assert_eq!(build_reply(&original, None, "yo@b.com", &sig(""), false).to, "ayuda@a.com");

        let mut sent = message("2", "Sent", 100);
        sent.sender = "Yo <yo@b.com>".to_string();
        sent.to = "ana@a.com".to_string();
        assert_eq!(build_reply(&sent, None, "yo@b.com", &sig(""), false).to, "ana@a.com");
    }

    #[test]
    fn reply_places_signature_above_quote() {
        let mut original = message("1", "INBOX", 100);
        original.sender = "ana@a.com".to_string();
        let body = MessageBody { text: "linea".to_string(), ..MessageBody::default() };
        let draft = build_reply(&original, Some(&body), "yo@b.com", &sig("Saludos\n"), false);
        let signature = draft.body.find("Saludos").expect("firma");
        let quote = draft.body.find("> linea").expect("cita");
        assert!(signature < quote);
    }

    #[test]
    fn reply_quotes_the_html_below_the_signature() {
        let mut original = message("1", "INBOX", 100);
        original.sender = "Ana <ana@a.com>".to_string();
        let body = MessageBody {
            text: "hola".to_string(),
            html: Some("<html><head><title>t</title></head><body><p>hola</p><script>mal()</script></body></html>".to_string()),
            ..MessageBody::default()
        };
        let draft = build_reply(&original, Some(&body), "yo@b.com", &sig("Saludos"), false);
        let html = &draft.body_html;
        assert!(html.find("fm-signature").expect("firma") < html.find("<blockquote><p>hola</p></blockquote>").expect("cita"));
        assert!(html.contains("Ana &lt;ana@a.com&gt;"), "{html}");
        assert!(!html.contains("mal()"), "{html}");

        let forwarded = build_forward(&original, Some(&body), &sig(""));
        assert!(forwarded.body_html.contains("<p>hola</p>"));
        // Sin firma solo queda el hueco vacio, para poner la de otra cuenta si se cambia el remitente.
        assert!(forwarded.body_html.contains("<div id=\"fm-signature\"></div>"));
    }

    #[test]
    fn html_signature_goes_whole_into_the_body_and_as_text_in_the_plain_part() {
        let mut original = message("1", "INBOX", 100);
        original.sender = "ana@a.com".to_string();
        let rich = Signature {
            body: "Jose".to_string(),
            html: "<table><tr><td><img src=\"data:image/png;base64,AQID\">Jose</td></tr></table>".into(),
            ..Signature::default()
        };
        let draft = build_reply(&original, None, "yo@b.com", &rich, false);
        assert!(draft.body_html.contains("<table><tr><td><img src=\"data:image/png;base64,AQID\">"));
        assert!(draft.body.contains("Jose"));
        assert!(!draft.body.contains("<table"));
        assert!(new_message_html(&rich).contains("fm-signature"));
        assert!(new_message_html(&sig("  ")).contains("<div id=\"fm-signature\"></div>"));
    }

    #[test]
    fn forward_clears_recipients_and_prefixes_subject() {
        let mut original = message("1", "INBOX", 100);
        original.subject = "Hola".to_string();
        let draft = build_forward(&original, None, &sig(""));
        assert!(draft.to.is_empty());
        assert_eq!(draft.subject, "Fwd: Hola");
    }

    #[test]
    fn newlines_are_normalized() {
        assert_eq!(normalize_newlines("a\r\nb\rc"), "a\nb\nc");
    }

    #[test]
    fn names_and_initials() {
        assert_eq!(sender_display_name("\"Ruiz, Marta\" <m@b.es>"), "Ruiz, Marta");
        assert_eq!(sender_display_name("pepe@c.org"), "pepe");
        assert_eq!(initials_from_text("Ana Ruiz Gil"), "AR");
    }

    #[test]
    fn list_date_format_depends_on_age() {
        let now = Local.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single().expect("fecha");
        let same_day = Local.with_ymd_and_hms(2026, 6, 15, 8, 5, 0).single().expect("fecha");
        let same_year = Local.with_ymd_and_hms(2026, 1, 2, 8, 5, 0).single().expect("fecha");
        let old = Local.with_ymd_and_hms(2024, 1, 2, 8, 5, 0).single().expect("fecha");
        assert_eq!(format_list_date(same_day.timestamp(), now), "08:05");
        assert_eq!(format_list_date(same_year.timestamp(), now), "02/01");
        assert_eq!(format_list_date(old.timestamp(), now), "02/01/2024");
        assert_eq!(format_list_date(0, now), "");
    }

    #[test]
    fn list_dates_and_groups_follow_outlook() {
        let at = |day, hour| Local.with_ymd_and_hms(2026, 11, day, hour, 39, 0).single().expect("fecha");
        // 6 de noviembre de 2026 es viernes.
        let now = at(6, 12);
        assert_eq!(format_list_date(at(5, 13).timestamp(), now), "ju. 13:39");
        assert_eq!(format_list_date(at(4, 19).timestamp(), now), "mi. 19:39");
        assert_eq!(format_list_date(at(1, 19).timestamp(), now), "do. 19:39");
        assert_eq!(date_group(at(6, 1).timestamp(), now), "Hoy");
        assert_eq!(date_group(at(5, 13).timestamp(), now), "Ayer");
        assert_eq!(date_group(at(4, 13).timestamp(), now), "Miércoles");
        let older = |year, month, day| Local.with_ymd_and_hms(year, month, day, 9, 0, 0).single().expect("fecha").timestamp();
        assert_eq!(date_group(older(2026, 10, 28), now), "La semana pasada");
        assert_eq!(date_group(older(2026, 3, 2), now), "Este año");
        assert_eq!(date_group(older(2024, 3, 2), now), "Más antiguos");
        assert_eq!(date_group(0, now), "Sin fecha");
    }

    #[test]
    fn long_text_becomes_one_short_line() {
        assert_eq!(one_line("  Hola\r\n\r\n  mundo ", 40), "Hola mundo");
        assert_eq!(one_line("añadir una línea larga", 10), "añadir un…");
    }

    #[test]
    fn colors_are_only_accepted_in_full() {
        assert_eq!(parse_hex_color("#0F6CBD"), Some((0x0F, 0x6C, 0xBD)));
        assert_eq!(parse_hex_color("0F6CBD"), None);
        assert_eq!(parse_hex_color("#0F6"), None);
        assert_eq!(parse_hex_color("#ññ6CB"), None);
    }

    #[test]
    fn mentions_are_found_by_name_or_address_but_not_in_addresses() {
        let message = |preview: &str| MailMessage { preview: preview.to_string(), ..MailMessage::default() };
        assert!(mentions_me(&message("Hola @Jose, ¿lo revisas?"), "José María", "jose@ibdes.net"), "por la dirección");
        assert!(mentions_me(&message("Hola @José, ¿lo revisas?"), "José María", "jose@ibdes.net"));
        assert!(mentions_me(&message("cc @jose y @ana"), "", "jose@ibdes.net"));
        assert!(!mentions_me(&message("escribe a jose@ibdes.net"), "José", "jose@ibdes.net"));
        assert!(!mentions_me(&message("@josefa lo sabe"), "", "jose@ibdes.net"));
    }

    #[test]
    fn reactions_follow_gmail_rules() {
        use crate::model::AccountProvider;
        let message = MailMessage { message_id: "<a@b>".into(), to: "yo@b.com".into(), ..MailMessage::default() };
        assert_eq!(reaction_problem(AccountProvider::Gmail, "yo@b.com", &message), None);
        assert!(reaction_problem(AccountProvider::Microsoft365, "yo@b.com", &message).is_some());
        assert!(reaction_problem(AccountProvider::Gmail, "otro@b.com", &message).is_some());
        let crowd = MailMessage { cc: (0..21).map(|i| format!("p{i}@b.com")).collect::<Vec<_>>().join(", "), ..message.clone() };
        assert!(reaction_problem(AccountProvider::ImapSmtp, "yo@b.com", &crowd).is_some());
    }
}
