//! Aviso de estafas: reglas deterministas sobre un correo ya descargado. Sin red, sin IA y sin
//! estado, para poder probarlas.
//!
//! Cada señal suma puntos. Una sola suele tener una explicacion inocente; por eso las debiles no
//! avisan por si solas, y los enlaces se desactivan solo cuando el conjunto es grave. Nunca se dice
//! que un correo sea seguro: que no haya aviso solo significa que estas reglas no han visto nada.

use std::collections::{HashMap, HashSet};

use crate::model::{MailMessage, MessageBody, SenderAuth, parse_recipients, recipient_address, recipient_name};

/// A partir de aqui se avisa.
const CAUTION: u32 = 2;
/// A partir de aqui se desactivan ademas los enlaces y las imagenes.
const DANGER: u32 = 4;
/// Correos recibidos de un dominio para considerarlo habitual.
const REGULAR_MESSAGES: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    None,
    Caution,
    Danger,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub level: Level,
    /// Frases para el usuario, la mas grave primero.
    pub reasons: Vec<String>,
}

/// Con quien se trata, segun el correo y los contactos que hay en el equipo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// Direcciones de las cuentas propias.
    own: HashSet<String>,
    own_names: HashSet<String>,
    /// Direcciones a las que se ha escrito o que estan en los contactos.
    trusted: HashSet<String>,
    /// Nombre de cada una de ellas, en minusculas, y sus direcciones.
    names: HashMap<String, HashSet<String>>,
    /// Correos recibidos de cada dominio registrado.
    received: HashMap<String, usize>,
    /// Dominios registrados propios, de contactos y de destinatarios.
    domains: HashSet<String>,
}

impl Known {
    pub fn add_own(&mut self, name: &str, address: &str) {
        let address = address.trim().to_lowercase();
        if let Some(domain) = domain_of(&address) {
            self.domains.insert(registrable(domain));
            self.own.insert(address);
        }
        if full_name(name) {
            self.own_names.insert(plain(name));
        }
    }

    pub fn add_trusted(&mut self, name: &str, address: &str) {
        let address = address.trim().to_lowercase();
        let Some(domain) = domain_of(&address) else { return };
        self.domains.insert(registrable(domain));
        if full_name(name) {
            self.names.entry(plain(name)).or_default().insert(address.clone());
        }
        self.trusted.insert(address);
    }

    pub fn add_recipients(&mut self, list: &str) {
        for recipient in parse_recipients(list) {
            self.add_trusted(recipient_name(&recipient), recipient_address(&recipient));
        }
    }

    pub fn add_received(&mut self, sender: &str) {
        if let Some(domain) = domain_of(recipient_address(sender)) {
            *self.received.entry(registrable(domain)).or_default() += 1;
        }
    }

    fn regular(&self, domain: &str) -> bool {
        self.domains.contains(domain) || self.received.get(domain).is_some_and(|count| *count >= REGULAR_MESSAGES)
    }

    fn regular_domains(&self) -> impl Iterator<Item = &str> {
        self.domains
            .iter()
            .chain(self.received.iter().filter(|(_, count)| **count >= REGULAR_MESSAGES).map(|(domain, _)| domain))
            .map(String::as_str)
    }
}

// ---------- Autenticacion del remitente ----------

/// Lee `Authentication-Results`, que escribe el servidor que recibe el correo. Debe ser la primera
/// cabecera del mensaje: las de debajo pudo ponerlas cualquiera por el camino.
pub fn sender_auth(header: &str) -> SenderAuth {
    // Los comentarios entre parentesis pueden llevar cualquier texto.
    let mut depth = 0_u32;
    let clean: String = header
        .chars()
        .filter(|ch| match ch {
            '(' => {
                depth += 1;
                false
            }
            ')' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .flat_map(char::to_lowercase)
        .collect();
    let results = |method: &str| -> Vec<String> {
        clean
            .split(';')
            .filter_map(|part| part.trim().strip_prefix(method)?.trim_start().strip_prefix('='))
            .filter_map(|value| value.split_whitespace().next().map(str::to_string))
            .collect()
    };
    let dmarc = results("dmarc");
    if dmarc.iter().any(|result| result == "pass") {
        return SenderAuth::Pass;
    }
    if dmarc.iter().any(|result| result == "fail") {
        return SenderAuth::Fail;
    }
    // Sin DMARC solo cuenta que fallen las dos: reenviar un correo rompe SPF, y una lista, DKIM.
    let (spf, dkim) = (results("spf"), results("dkim"));
    if spf.iter().any(|result| result == "fail") && !dkim.is_empty() && dkim.iter().all(|result| result == "fail") {
        return SenderAuth::Fail;
    }
    SenderAuth::Unknown
}

// ---------- Analisis ----------

/// `settled_ibans`: cuentas que ya usaba este remitente en correos anteriores. Vacio si no hay.
pub fn analyze(message: &MailMessage, body: &MessageBody, known: &Known, settled_ibans: &HashSet<String>) -> Report {
    let mut signals: Vec<(u32, String)> = Vec::new();
    let address = recipient_address(&message.sender).to_lowercase();
    let name = recipient_name(&message.sender);
    let host = domain_of(&address).unwrap_or_default().to_string();
    let domain = registrable(&host);
    let mass = message.bulk || message.list_unsubscribe || !message.list_id.is_empty();
    let forged = message.auth == SenderAuth::Fail;

    if forged {
        // Las listas de correo reenvian con el remitente original, y eso rompe la comprobacion.
        let points = if message.list_id.is_empty() { 3 } else { 1 };
        signals.push((points, format!("El servidor no pudo confirmar que el correo venga de verdad de {domain}.")));
    }
    // Quien ya es de confianza no se hace pasar por nadie, salvo que su direccion este falsificada.
    let trusted = !forged && (known.trusted.contains(&address) || known.own.contains(&address));
    if !trusted && !domain.is_empty() {
        signals.extend(impersonation(message, name, &address, &host, &domain, known));
    }
    if !mass && !trusted
        && let Some(reply) = parse_recipients(&message.reply_to).first()
        && let Some(reply_host) = domain_of(recipient_address(reply))
        && registrable(reply_host) != domain
    {
        signals.push((1, format!("La respuesta no iría a {domain}, sino a {}.", recipient_address(reply))));
    }

    let text = crate::intelligence::context::strip_quoted(&body.text);
    let words = plain(&format!("{}\n{text}", message.subject));
    let ibans = find_ibans(&text);
    if !settled_ibans.is_empty()
        && let Some(iban) = ibans.iter().find(|iban| !settled_ibans.contains(*iban))
    {
        signals.push((4, format!("Pide pagar en una cuenta ({}) distinta de las que usaba hasta ahora este remitente.", short_iban(iban))));
    } else if BANK_CHANGE.iter().any(|phrase| words.contains(phrase)) {
        let points = if ibans.is_empty() { 2 } else { 3 };
        signals.push((points, "Anuncia un cambio de cuenta bancaria.".to_string()));
    }
    if !trusted && URGENCY.iter().any(|phrase| words.contains(phrase)) && DEMANDS.iter().any(|phrase| words.contains(phrase)) {
        signals.push((1, "Mete prisa para pagar o dar datos.".to_string()));
    }
    if let Some(html) = &body.html {
        signals.extend(link_signal(&links(html), mass));
    }

    signals.sort_by_key(|(points, _)| std::cmp::Reverse(*points));
    let total: u32 = signals.iter().map(|(points, _)| points).sum();
    let level = match total {
        DANGER.. => Level::Danger,
        CAUTION.. => Level::Caution,
        _ => return Report::default(),
    };
    Report { level, reasons: signals.into_iter().map(|(_, reason)| reason).collect() }
}

fn impersonation(message: &MailMessage, name: &str, address: &str, host: &str, domain: &str, known: &Known) -> Option<(u32, String)> {
    // `"ana@empresa.com" <x@otro.com>`: muchos programas solo enseñan el nombre.
    if message.list_id.is_empty()
        && let Some(shown) = name.split(|ch: char| ch.is_whitespace() || "<>()[]\"',;".contains(ch)).find(|word| crate::model::is_valid_address(word))
        && let Some(shown_domain) = domain_of(shown)
        && registrable(shown_domain) != domain
    {
        return Some((3, format!("Se presenta como {shown}, pero la dirección real es {address}.")));
    }
    if !known.regular(domain) && !FREE_MAIL.contains(&domain) {
        if let Some((points, real)) = lookalike(host, domain, known) {
            return Some((points, format!("El dominio {domain} imita a {real}, con el que sí tienes relación.")));
        }
    }
    let shown = plain(name);
    if let Some(brand) = impersonated_brand(&shown, domain) {
        return Some((2, format!("Se presenta como {brand}, pero escribe desde {domain}.")));
    }
    if known.names.get(&shown).is_some_and(|addresses| !addresses.contains(address) && !addresses.iter().any(|other| same_company(other, domain))) {
        return Some((2, format!("Usa el nombre de {name}, pero no la dirección que conoces.")));
    }
    if known.own_names.contains(&shown) && !known.own.iter().any(|own| same_company(own, domain)) {
        return Some((1, "Usa tu propio nombre desde una dirección que no es tuya.".to_string()));
    }
    None
}

/// Dos direcciones del mismo dominio, si es de una empresa: en Gmail, dos buzones son dos personas.
fn same_company(address: &str, domain: &str) -> bool {
    !FREE_MAIL.contains(&domain) && domain_of(address).is_some_and(|other| registrable(other) == domain)
}

fn lookalike<'a>(host: &str, domain: &str, known: &'a Known) -> Option<(u32, &'a str)> {
    let label = first_label(domain);
    known
        .regular_domains()
        .filter_map(|real| {
            let real_label = first_label(real);
            // `empresa.com.pagos-seguros.net`
            if host.starts_with(&format!("{real}.")) || host.contains(&format!(".{real}.")) {
                return Some((4, real));
            }
            // El mismo nombre en otro pais suele ser la misma empresa.
            if real_label == label || real_label.len() < 4 {
                return None;
            }
            if skeleton(real_label) == skeleton(label) {
                return Some((4, real));
            }
            (real_label.len() >= 6 && label.len() >= 6 && one_edit_apart(real_label, label)).then_some((3, real))
        })
        // Con varios parecidos, siempre el mismo: el orden del conjunto cambia en cada arranque.
        .max_by(|one, other| one.0.cmp(&other.0).then_with(|| other.1.cmp(one.1)))
}

fn impersonated_brand(shown: &str, domain: &str) -> Option<&'static str> {
    if shown.split_whitespace().count() > 3 {
        return None;
    }
    let label = first_label(domain);
    BRANDS
        .iter()
        .find(|(_, key, _)| shown.strip_prefix(key).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
        .filter(|(_, _, labels)| !labels.contains(&label))
        .map(|(brand, _, _)| *brand)
}

// ---------- Dominios ----------

fn domain_of(address: &str) -> Option<&str> {
    address.trim().rsplit_once('@').map(|(_, domain)| domain).filter(|domain| domain.contains('.'))
}

/// Con quien se habla: la empresa entera o, en un correo gratuito, esa direccion.
pub fn correspondent(address: &str) -> Option<String> {
    let domain = registrable(domain_of(address)?);
    Some(if FREE_MAIL.contains(&domain.as_str()) { address.trim().to_lowercase() } else { domain })
}

fn first_label(domain: &str) -> &str {
    domain.split('.').next().unwrap_or_default()
}

/// Dominio que se registra: `example.com`, o `example.co.uk` si el pais reparte subdominios.
fn registrable(name: &str) -> String {
    let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
    let count = match labels.as_slice() {
        [.., second, top] if top.len() == 2 && PUBLIC_SECOND_LEVEL.contains(&second.to_ascii_lowercase().as_str()) => 3,
        _ => 2,
    };
    labels[labels.len().saturating_sub(count)..].join(".").to_lowercase()
}

/// Iguala lo que a simple vista se confunde: `rn` y `m`, `0` y `o`, `1` y `l`.
fn skeleton(label: &str) -> String {
    label
        .replace("rn", "m")
        .replace("vv", "w")
        .chars()
        .filter(|ch| *ch != '-')
        .map(|ch| match ch {
            '0' => 'o',
            '1' | 'i' => 'l',
            '5' => 's',
            _ => ch,
        })
        .collect()
}

/// Una letra cambiada, añadida, quitada o dos seguidas intercambiadas.
fn one_edit_apart(one: &str, other: &str) -> bool {
    let (one, other): (Vec<char>, Vec<char>) = (one.chars().collect(), other.chars().collect());
    let start = one.iter().zip(&other).take_while(|(a, b)| a == b).count();
    let (one, other) = (&one[start..], &other[start..]);
    match (one, other) {
        ([], [_]) | ([_], []) => true,
        ([_, ..], [_, ..]) => {
            one[1..] == other[1..]
                || one[1..] == *other
                || *one == other[1..]
                || (one.len() > 1 && other.len() > 1 && one[0] == other[1] && one[1] == other[0] && one[2..] == other[2..])
        }
        _ => false,
    }
}

// ---------- Texto ----------

/// Minusculas, sin tildes y con un solo espacio entre palabras.
pub fn plain(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|ch| match ch {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            _ => ch,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Con una sola palabra («Ana») la coincidencia no dice nada.
fn full_name(name: &str) -> bool {
    name.split_whitespace().count() >= 2 && !name.contains('@')
}

fn short_iban(iban: &str) -> String {
    format!("{}…{}", &iban[..4], &iban[iban.len() - 4..])
}

/// IBAN del texto, sin espacios y con sus digitos de control comprobados.
pub fn find_ibans(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found: Vec<String> = Vec::new();
    let mut index = 0;
    while index + 4 <= chars.len() {
        let starts = (index == 0 || !chars[index - 1].is_alphanumeric())
            && chars[index].is_ascii_alphabetic()
            && chars[index + 1].is_ascii_alphabetic();
        let country: String = chars[index..index + 2].iter().collect::<String>().to_uppercase();
        let length = IBAN_LENGTHS.iter().find(|(code, _)| *code == country).map(|(_, length)| *length);
        if let Some(length) = length.filter(|_| starts) {
            let mut iban = String::with_capacity(length);
            let mut end = index;
            while end < chars.len() && iban.len() < length {
                match chars[end] {
                    ch if ch.is_ascii_alphanumeric() => iban.push(ch.to_ascii_uppercase()),
                    ' ' | '-' | '.' | '\u{A0}' | '\u{202F}' => {}
                    _ => break,
                }
                end += 1;
            }
            let ends = chars.get(end).is_none_or(|ch| !ch.is_alphanumeric());
            if iban.len() == length && ends && valid_iban(&iban) {
                if !found.contains(&iban) {
                    found.push(iban);
                }
                index = end;
                continue;
            }
        }
        index += 1;
    }
    found
}

fn valid_iban(iban: &str) -> bool {
    let rest = iban[4..].chars().chain(iban[..4].chars()).try_fold(0_u32, |rest, ch| {
        let value = ch.to_digit(36)?;
        Some(if value < 10 { (rest * 10 + value) % 97 } else { (rest * 100 + value) % 97 })
    });
    rest == Some(1)
}

// ---------- Enlaces ----------

/// Destino y texto visible de cada enlace del HTML.
fn links(html: &str) -> Vec<(String, String)> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<a").map(|found| at + found) {
        at = start + 2;
        if !lower[at..].starts_with(|ch: char| ch.is_ascii_whitespace() || ch == '/') {
            continue;
        }
        let Some(close) = lower[at..].find('>').map(|found| at + found) else { break };
        let end = lower[close..].find("</a").map_or(html.len(), |found| close + found);
        if let Some(href) = attribute(&html[at..close], "href") {
            let label = mail_parser::decoders::html::html_to_text(&html[close + 1..end.max(close + 1)]);
            out.push((href.replace("&amp;", "&"), label.trim().to_string()));
        }
        at = close + 1;
    }
    out
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let start = from + lower[from..].find(name)?;
        from = start + name.len();
        let separated = lower[..start].ends_with(|ch: char| ch.is_ascii_whitespace() || "\"'/".contains(ch));
        let Some(value) = tag[from..].trim_start().strip_prefix('=').map(str::trim_start).filter(|_| separated) else {
            continue;
        };
        return match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split(quote).next(),
            _ => value.split_ascii_whitespace().next(),
        }
        .map(|value| value.trim().to_string());
    }
}

/// Defender para Office 365 cambia los enlaces por los suyos: cuenta el destino que llevan dentro.
fn destination(href: &str) -> Option<url::Url> {
    let url = url::Url::parse(href).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    if url.host_str().is_some_and(|host| host.ends_with(".safelinks.protection.outlook.com")) {
        return url.query_pairs().find(|(key, _)| key == "url").and_then(|(_, value)| url::Url::parse(&value).ok());
    }
    Some(url)
}

fn link_signal(links: &[(String, String)], mass: bool) -> Option<(u32, String)> {
    let mut disguised = None;
    for (href, label) in links {
        let Some(url) = destination(href) else { continue };
        let host = url.host_str().unwrap_or_default().to_string();
        if matches!(url.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_))) || !url.username().is_empty() {
            return Some((2, format!("Un enlace oculta a dónde lleva ({host}).")));
        }
        let label = label.trim();
        let shown = if label.starts_with("www.") { format!("https://{label}") } else { label.to_string() };
        if disguised.is_none()
            && let Ok(shown) = url::Url::parse(&shown)
            && let Some(shown_host) = shown.host_str().filter(|_| matches!(shown.scheme(), "http" | "https"))
            && registrable(shown_host) != registrable(&host)
        {
            disguised = Some((1, format!("Un enlace dice {shown_host}, pero lleva a {host}.")));
        }
    }
    // Los boletines pasan sus enlaces por un contador de clics.
    disguised.filter(|_| !mass)
}

// ---------- Listas ----------

const PUBLIC_SECOND_LEVEL: [&str; 9] = ["co", "com", "org", "net", "gob", "gov", "edu", "ac", "nom"];

const FREE_MAIL: [&str; 24] = [
    "gmail.com", "googlemail.com", "outlook.com", "outlook.es", "hotmail.com", "hotmail.es", "live.com", "msn.com",
    "yahoo.com", "yahoo.es", "ymail.com", "icloud.com", "me.com", "mac.com", "aol.com", "gmx.com", "gmx.es", "gmx.net",
    "mail.com", "proton.me", "protonmail.com", "zoho.com", "telefonica.net", "fastmail.com",
];

/// Marca, como empieza su nombre y los dominios (sin terminacion) desde los que escribe.
const BRANDS: [(&str, &str, &[&str]); 24] = [
    ("PayPal", "paypal", &["paypal"]),
    ("Correos", "correos", &["correos", "correosexpress"]),
    ("BBVA", "bbva", &["bbva", "grupobbva"]),
    ("CaixaBank", "caixabank", &["caixabank", "lacaixa"]),
    ("Banco Santander", "banco santander", &["santander", "gruposantander", "bancosantander", "santanderbank"]),
    ("Banco Sabadell", "banco sabadell", &["bancsabadell", "bancosabadell", "sabadell"]),
    ("Bankinter", "bankinter", &["bankinter"]),
    ("la Agencia Tributaria", "agencia tributaria", &["aeat", "agenciatributaria"]),
    ("la Seguridad Social", "seguridad social", &["seg-social"]),
    ("la DGT", "dgt", &["dgt"]),
    ("Netflix", "netflix", &["netflix"]),
    ("Amazon", "amazon", &["amazon", "amazonaws"]),
    ("Microsoft", "microsoft", &["microsoft", "microsoftonline", "office365", "office", "outlook", "sharepointonline"]),
    ("Apple", "apple", &["apple", "icloud"]),
    ("Google", "google", &["google", "youtube"]),
    ("DHL", "dhl", &["dhl"]),
    ("FedEx", "fedex", &["fedex"]),
    ("UPS", "ups", &["ups"]),
    ("SEUR", "seur", &["seur"]),
    ("Endesa", "endesa", &["endesa", "endesaonline", "endesaclientes"]),
    ("Iberdrola", "iberdrola", &["iberdrola", "curenergia"]),
    ("Facebook", "facebook", &["facebook", "facebookmail", "meta"]),
    ("WhatsApp", "whatsapp", &["whatsapp"]),
    ("DocuSign", "docusign", &["docusign"]),
];

/// En minusculas y sin tildes, como las deja `plain`.
const BANK_CHANGE: [&str; 20] = [
    "nueva cuenta bancaria", "nuevo numero de cuenta", "nuevo iban", "cambio de cuenta bancaria", "cambio de numero de cuenta",
    "cambio de datos bancarios", "cambio de iban", "cambiado de banco", "cambiado de cuenta", "cambiado nuestra cuenta",
    "nuevos datos bancarios", "actualizado nuestros datos bancarios", "actualizado los datos bancarios", "modificado nuestros datos bancarios",
    "new bank account", "new bank details", "changed our bank", "updated bank details", "updated our bank", "bank details have changed",
];

const URGENCY: [&str; 15] = [
    "urgente", "inmediatamente", "de inmediato", "ultimo aviso", "24 horas", "48 horas", "sera suspendid", "sera bloquead",
    "ha sido suspendid", "ha sido bloquead", "ha sido limitad", "immediately", "final notice", "within 24 hours", "will be suspended",
];

const DEMANDS: [&str; 17] = [
    "el pago", "un pago", "pagar", "transferencia", "abonar", "verifique", "verifica tu", "verificar su", "verificar tu", "confirme sus datos",
    "confirma tus datos", "contrasena", "tarjeta", "payment", "wire transfer", "verify your", "password",
];

/// Longitud del IBAN en los paises de la zona SEPA.
const IBAN_LENGTHS: [(&str, usize); 36] = [
    ("AD", 24), ("AT", 20), ("BE", 16), ("BG", 22), ("CH", 21), ("CY", 28), ("CZ", 24), ("DE", 22), ("DK", 18), ("EE", 20),
    ("ES", 24), ("FI", 18), ("FR", 27), ("GB", 22), ("GI", 23), ("GR", 27), ("HR", 21), ("HU", 28), ("IE", 22), ("IS", 26),
    ("IT", 27), ("LI", 21), ("LT", 20), ("LU", 20), ("LV", 21), ("MC", 27), ("MT", 31), ("NL", 18), ("NO", 15), ("PL", 28),
    ("PT", 25), ("RO", 24), ("SE", 24), ("SI", 19), ("SK", 24), ("SM", 27),
];

#[cfg(test)]
mod tests {
    use super::*;

    // Ejemplos publicos de IBAN, no cuentas reales.
    const OLD_IBAN: &str = "ES91 2100 0418 4502 0005 1332";
    const NEW_IBAN: &str = "DE89 3704 0044 0532 0130 00";

    fn known() -> Known {
        let mut known = Known::default();
        known.add_own("José Pérez Gil", "jose@miempresa.es");
        known.add_trusted("Ana López", "ana@talleresnorte.com");
        known
    }

    fn mail(sender: &str) -> MailMessage {
        MailMessage { sender: sender.into(), subject: "Factura".into(), ..MailMessage::default() }
    }

    fn text(text: &str) -> MessageBody {
        MessageBody { text: text.into(), ..MessageBody::default() }
    }

    fn html(html: &str) -> MessageBody {
        MessageBody { html: Some(html.into()), ..MessageBody::default() }
    }

    fn check(message: &MailMessage, body: &MessageBody) -> Report {
        analyze(message, body, &known(), &HashSet::new())
    }

    #[test]
    fn ordinary_mail_is_left_alone() {
        for sender in [
            "Ana López <ana@talleresnorte.com>",
            "Luis Ruiz <luis@talleresnorte.com>",
            "Marta Gil <marta@otraempresa.com>",
            "PayPal <service@paypal.es>",
            "Agencia Tributaria <avisos@correo.aeat.es>",
            "Talleres Norte <hola@talleresnorte.es>",
            "soporte@gmail.com",
            "Remitente desconocido",
        ] {
            let body = text(&format!("Hola, adjunto la factura. Puedes pagar en {OLD_IBAN}. Gracias"));
            assert_eq!(check(&mail(sender), &body), Report::default(), "{sender}");
        }
    }

    #[test]
    fn web_forms_and_newsletters_do_not_warn() {
        let mut form = mail("Mi web <no-reply@miweb.com>");
        form.reply_to = "cliente@gmail.com".into();
        assert_eq!(check(&form, &text("Quiero un presupuesto")).level, Level::None);

        let mut newsletter = mail("Tienda <news@tienda.es>");
        newsletter.list_unsubscribe = true;
        newsletter.reply_to = "hola@otra.es".into();
        let mut body = html("<a href=\"https://clicks.envios.net/x\">https://tienda.es</a>");
        body.text = "Últimas 24 horas para pagar con tarjeta".into();
        assert_eq!(check(&newsletter, &body).level, Level::None);
    }

    #[test]
    fn a_domain_that_imitates_a_known_one_is_dangerous() {
        for address in ["ana@ta11eresnorte.com", "ana@talleresnorte.com.pagos.net", "ana@talleres-norte.com"] {
            let report = check(&mail(&format!("Ana <{address}>")), &text("Hola"));
            assert_eq!(report.level, Level::Danger, "{address}");
            assert!(report.reasons[0].contains("talleresnorte.com"), "{report:?}");
        }
        assert_eq!(check(&mail("Ana <ana@tallersnorte.com>"), &text("Hola")).level, Level::Caution);
        let mut regular = known();
        for _ in 0..REGULAR_MESSAGES {
            regular.add_received("x@tallersnorte.com");
        }
        assert_eq!(analyze(&mail("Ana <ana@tallersnorte.com>"), &text("Hola"), &regular, &HashSet::new()).level, Level::None);
    }

    #[test]
    fn names_that_do_not_match_the_address_warn() {
        for sender in [
            "\"ana@talleresnorte.com\" <x@random.xyz>",
            "Correos <envios@paquete-retenido.xyz>",
            "Ana Lopez <ana.lopez.1988@gmail.com>",
        ] {
            assert_eq!(check(&mail(sender), &text("Hola")).level, Level::Caution, "{sender}");
        }
        let pressing = text("Último aviso: debe realizar el pago de 1,99 €");
        let mut parcel = mail("Correos <envios@paquete-retenido.xyz>");
        parcel.reply_to = "cobros@otro.ru".into();
        let report = check(&parcel, &pressing);
        assert_eq!((report.level, report.reasons.len()), (Level::Danger, 3));
    }

    #[test]
    fn a_new_account_number_from_a_known_sender_is_dangerous() {
        let settled: HashSet<String> = find_ibans(OLD_IBAN).into_iter().collect();
        let sender = mail("Ana López <ana@talleresnorte.com>");
        let check = |body: &str| analyze(&sender, &text(body), &known(), &settled);
        let report = check(&format!("Esta vez págalo en {NEW_IBAN}, por favor."));
        assert_eq!(report.level, Level::Danger);
        assert!(report.reasons[0].contains("DE89…3000"), "{report:?}");
        assert_eq!(check(&format!("La cuenta es {OLD_IBAN}")).level, Level::None);
        assert_eq!(check(&format!("De acuerdo.\n> págalo en {NEW_IBAN}")).level, Level::None, "lo citado no cuenta");
        assert_eq!(check("Hemos cambiado de cuenta, llámame").level, Level::Caution);
    }

    #[test]
    fn ibans_are_found_however_they_are_written() {
        let expected = vec!["ES9121000418450200051332".to_string()];
        for written in ["IBAN:ES9121000418450200051332.", "es91-2100-0418-4502-0005-1332", "a ES91\u{A0}2100 0418 4502 0005 1332\ny"] {
            assert_eq!(find_ibans(written), expected, "{written}");
        }
        for other in ["ES9121000418450200051333", "REFES9121000418450200051332", "ES91 2100", "", "ñES"] {
            assert!(find_ibans(other).is_empty(), "{other}");
        }
    }

    #[test]
    fn only_a_clear_failure_of_the_sender_counts() {
        let cases = [
            ("mx.google.com; dkim=pass header.i=@a.com; spf=pass; dmarc=pass (p=REJECT) header.from=a.com", SenderAuth::Pass),
            ("spf=fail (sender IP is 1.2.3.4) smtp.mailfrom=a.com; dkim=none; dmarc=fail action=none header.from=a.com", SenderAuth::Fail),
            ("mx.a.com; spf=fail smtp.mailfrom=a.com; dkim=fail", SenderAuth::Fail),
            ("mx.a.com; spf=fail smtp.mailfrom=a.com; dkim=pass", SenderAuth::Unknown),
            ("mx.a.com; spf=softfail; dkim=none; dmarc=none", SenderAuth::Unknown),
            ("mx.a.com; spf=pass (dmarc=fail; dmarc=fail)", SenderAuth::Unknown),
            ("", SenderAuth::Unknown),
        ];
        for (header, expected) in cases {
            assert_eq!(sender_auth(header), expected, "{header}");
        }
        let mut forged = mail("Ana López <ana@talleresnorte.com>");
        forged.auth = SenderAuth::Fail;
        assert_eq!(check(&forged, &text("Hola")).level, Level::Caution);
        forged.list_id = "<lista.example.com>".into();
        assert_eq!(check(&forged, &text("Hola")).level, Level::None);
    }

    #[test]
    fn links_are_read_from_the_html() {
        let found = links("<abbr>x</abbr><A class=b HREF='https://a.com/?x=1&amp;y=2'><b>www.b.com</b></A><a data-href=\"no\">n</a><a href=https://c.com>ñ</a><a href=\"");
        assert_eq!(
            found,
            [("https://a.com/?x=1&y=2".to_string(), "www.b.com".to_string()), ("https://c.com".to_string(), "ñ".to_string())]
        );
        let signal = |html: &str| link_signal(&links(html), false).map(|(points, _)| points);
        assert_eq!(signal("<a href=\"https://malo.net/x\">https://banco.es</a>"), Some(1));
        assert_eq!(signal("<a href=\"https://www.banco.es/x\">https://banco.es</a>"), None);
        assert_eq!(signal("<a href=\"https://malo.net/x\">factura.pdf</a>"), None);
        assert_eq!(signal("<a href=\"http://192.168.1.9/x\">Entrar</a>"), Some(2));
        assert_eq!(signal("<a href=\"https://banco.es@malo.net/\">Entrar</a>"), Some(2));
        assert_eq!(
            signal("<a href=\"https://eur01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fbanco.es%2F&amp;data=1\">https://banco.es</a>"),
            None
        );
    }

    #[test]
    fn one_edit_is_one_edit() {
        for (one, other) in [("abcdef", "abxdef"), ("abcdef", "abcdefg"), ("abcdef", "bcdef"), ("abcdef", "abdcef")] {
            assert!(one_edit_apart(one, other) && one_edit_apart(other, one), "{one} {other}");
        }
        for (one, other) in [("abcdef", "abcdef"), ("abcdef", "axxdef"), ("abcdef", "abcdefgh"), ("abcdef", "badcef")] {
            assert!(!one_edit_apart(one, other) && !one_edit_apart(other, one), "{one} {other}");
        }
    }
}
