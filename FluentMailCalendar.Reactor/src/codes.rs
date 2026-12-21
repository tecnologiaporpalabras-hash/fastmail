//! Codigos de verificacion en un correo nuevo, para copiarlos desde el aviso. Reglas deterministas,
//! sin red ni IA. Ante la duda no se ofrece nada: copiar un numero que no es el codigo es peor que
//! abrir el correo.

use crate::model::MailMessage;

/// Palabras que pueden separar «codigo» del codigo, segun vaya este despues o antes.
const WORDS_AFTER: usize = 30;
const WORDS_BEFORE: usize = 8;
/// Un codigo con letras se confunde con otras cosas: tiene que estar mas cerca.
const WORDS_AFTER_MIXED: usize = 14;
/// A partir de este largo, el servidor puede haber cortado el extracto a mitad del codigo.
const CLIPPED_PREVIEW: usize = 120;

const NAMES: [&str; 11] =
    ["codigo", "code", "passcode", "otp", "pin", "clave", "contrasena", "password", "codi", "2fa", "mfa"];
/// Expresiones que solo se usan con codigos de verificacion.
const STRONG: [&str; 24] = [
    "codigo de verificacion",
    "codigo de seguridad",
    "codigo de acceso",
    "codigo de autenticacion",
    "codigo de inicio de sesion",
    "codigo de un solo uso",
    "codigo de un unico uso",
    "codigo temporal",
    "clave de un solo uso",
    "clave temporal",
    "contrasena de un solo uso",
    "codi de verificacio",
    "verification code",
    "security code",
    "access code",
    "authentication code",
    "login code",
    "log-in code",
    "sign-in code",
    "one-time",
    "single-use code",
    "passcode",
    "otp",
    "2fa",
];
/// Junto a «codigo» tambien indican una verificacion, pero salen en otros correos.
const WEAK: [&str; 14] = [
    "verifi", "iniciar sesion", "inicio de sesion", "inicies sesion", "autentic", "authentic", "sign in", "signing in",
    "log in", "login", "identidad", "identity", "no lo compartas", "share this code",
];
const PROMOTION: [&str; 7] = ["descuento", "discount", "% off", "cupon", "coupon", "promo", "rebaja"];
/// «Codigo postal», «order code»: otra clase de codigo.
const OTHER_KIND_AFTER: [&str; 13] = [
    "postal", "promocional", "descuento", "pedido", "reserva", "seguimiento", "barras", "fuente", "cliente", "qr", "iban",
    "swift", "producto",
];
const OTHER_KIND_BEFORE: [&str; 14] = [
    "postal", "zip", "promo", "promotional", "discount", "coupon", "tracking", "booking", "source", "area", "order",
    "referral", "qr", "product",
];
/// Lo que sigue a estas palabras es un numero de otra cosa.
const LABELS: [&str; 26] = [
    "cuenta", "account", "pedido", "order", "factura", "invoice", "telefono", "tel", "phone", "ticket", "ref", "referencia",
    "reference", "terminada", "terminado", "ending", "tarjeta", "card", "cp", "n.º", "nº", "numero", "eur", "usd", "id",
    "caso",
];
const UNITS: [&str; 10] = ["eur", "euros", "€", "usd", "$", "%", "puntos", "points", "minutos", "minutes"];

/// El asunto o el extracto hablan de un codigo de verificacion, aunque no se vea cual es.
pub fn mentions_code(message: &MailMessage) -> bool {
    let text = plain(&format!("{} {}", message.subject, message.preview));
    about_verification(&text, &words(&text))
}

/// El codigo, si ya se ve en el asunto o en el extracto que trae la lista.
pub fn in_summary(message: &MailMessage) -> Option<String> {
    let preview = message.preview.trim_end();
    let clipped = preview.chars().count() >= CLIPPED_PREVIEW;
    let preview = match preview.rfind(char::is_whitespace) {
        // La ultima palabra puede estar a medias: mejor mirar el cuerpo que copiar medio codigo.
        Some(space) if clipped => &preview[..space],
        _ => preview,
    };
    find(&message.subject, preview)
}

/// El codigo de verificacion de un correo, tal y como hay que escribirlo.
pub fn find(subject: &str, text: &str) -> Option<String> {
    let all = format!("{subject}\n{text}");
    let folded = plain(&all);
    let original = words(&all);
    let lower: Vec<String> = original.iter().map(|word| plain(word)).collect();
    if !about_verification(&folded, &lower) {
        return None;
    }
    let strong = has_strong(&folded, &lower);
    let names: Vec<usize> = (0..lower.len()).filter(|&at| names_a_code(&lower, at)).collect();
    let mut best: Option<(usize, String)> = None;
    let mut at = 0;
    while at < original.len() {
        let (code, used) = candidate(&original, at);
        let first = at;
        let last = at + used - 1;
        at += used;
        let Some(code) = code else { continue };
        let mixed = code.chars().any(|ch| ch.is_ascii_alphabetic());
        let reach = if mixed { WORDS_AFTER_MIXED } else { WORDS_AFTER };
        let distance = names
            .iter()
            .filter_map(|&name| {
                if name < first {
                    Some(first - name).filter(|distance| *distance <= reach)
                } else {
                    Some(name - last).filter(|distance| *distance <= WORDS_BEFORE)
                }
            })
            .min();
        if let Some(distance) = distance
            && (strong || !mixed)
            && !is_something_else(&lower, first, last)
            && best.as_ref().is_none_or(|(shortest, _)| distance < *shortest)
        {
            best = Some((distance, code));
        }
    }
    best.map(|(_, code)| code)
}

fn has_strong(folded: &str, words: &[String]) -> bool {
    STRONG.iter().any(|phrase| {
        // Las siglas sueltas, solo como palabra: «laptop» lleva «otp» dentro.
        if phrase.len() <= 3 { words.iter().any(|word| word == phrase) } else { folded.contains(phrase) }
    })
}

fn about_verification(folded: &str, words: &[String]) -> bool {
    if has_strong(folded, words) {
        return true;
    }
    (0..words.len()).any(|at| names_a_code(words, at))
        && WEAK.iter().any(|hint| folded.contains(hint))
        && !PROMOTION.iter().any(|word| folded.contains(word))
}

fn names_a_code(words: &[String], at: usize) -> bool {
    if !NAMES.contains(&words[at].as_str()) {
        return false;
    }
    let next = words.get(at + 1).map(String::as_str).unwrap_or_default();
    let kind = if next == "de" { words.get(at + 2).map(String::as_str).unwrap_or_default() } else { next };
    let previous = at.checked_sub(1).map(|index| words[index].as_str()).unwrap_or_default();
    !OTHER_KIND_AFTER.contains(&kind) && !OTHER_KIND_BEFORE.contains(&previous)
}

fn is_something_else(words: &[String], first: usize, last: usize) -> bool {
    let previous = first.checked_sub(1).map(|index| words[index].as_str()).unwrap_or_default();
    // «Terminada en 4821», «ending in 4821».
    let label = if matches!(previous, "en" | "in" | "de" | "number") {
        first.checked_sub(2).map(|index| words[index].as_str()).unwrap_or_default()
    } else {
        previous
    };
    let next = words.get(last + 1).map(String::as_str).unwrap_or_default();
    LABELS.contains(&previous) || LABELS.contains(&label) || UNITS.contains(&previous) || UNITS.contains(&next)
}

/// El codigo que empieza en esa palabra, si lo hay, y cuantas palabras se han mirado. Los numeros
/// seguidos se miran juntos: un trozo de un telefono no es un codigo.
fn candidate(words: &[String], at: usize) -> (Option<String>, usize) {
    let digits = |index: usize| {
        words.get(index).map(String::as_str).filter(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit()))
    };
    if digits(at).is_some() {
        let run: Vec<&str> = (at..).map_while(digits).collect();
        let joined = run.concat();
        let is_code = match run.as_slice() {
            [one] => (4..=8).contains(&one.len()) && !is_year(one),
            [one, other] => one.len() == other.len() && matches!(one.len(), 3 | 4),
            // «4 8 2 9 1 3»: cada cifra en su casilla.
            many => many.iter().all(|group| group.len() == 1) && (4..=8).contains(&many.len()),
        };
        return (is_code.then_some(joined), run.len());
    }
    (single_word(&words[at]), 1)
}

fn single_word(word: &str) -> Option<String> {
    if let Some(rest) = word.strip_prefix("G-")
        && rest.len() == 6
        && rest.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Some(rest.to_string());
    }
    if let Some((one, other)) = word.split_once('-') {
        let part = |part: &str| (3..=4).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
        if !part(one) || !part(other) || one.len() != other.len() || !word.bytes().any(|byte| byte.is_ascii_digit()) {
            return None;
        }
        // «482-913» se escribe sin guion; «ABC-123», tal cual.
        let only_digits = word.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-');
        return Some(if only_digits { word.replace('-', "") } else { word.to_string() });
    }
    let mixed = (5..=8).contains(&word.len())
        && word.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && word.bytes().any(|byte| byte.is_ascii_digit())
        && word.bytes().any(|byte| byte.is_ascii_uppercase());
    mixed.then(|| word.to_string())
}

fn is_year(word: &str) -> bool {
    word.len() == 4 && (word.starts_with("19") || word.starts_with("20"))
}

/// Palabras sin la puntuacion de los lados. Lo que lleva simbolos dentro (fechas, importes,
/// direcciones web) se queda entero y no pasa por codigo.
fn words(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    for word in text.split(|ch: char| ch.is_whitespace() || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{feff}' | '\u{ad}')) {
        // «Codigo:482913» sin espacio; las horas y las direcciones web no se parten.
        match word.split_once(':') {
            Some((name, value)) if name.chars().all(char::is_alphabetic) && !value.starts_with("//") => {
                push_word(&mut result, name);
                push_word(&mut result, value);
            }
            _ => push_word(&mut result, word),
        }
    }
    result
}

fn push_word(words: &mut Vec<String>, word: &str) {
    let trimmed = word.trim_matches(|ch: char| {
        matches!(ch, '.' | ',' | ':' | ';' | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | '*' | '!' | '¡' | '?' | '¿' | '|' | '_')
            || matches!(ch, '«' | '»' | '“' | '”' | '‘' | '’' | '…' | '–' | '—')
    });
    if !trimmed.is_empty() {
        words.push(trimmed.to_string());
    }
}

/// Minusculas, sin tildes y con un solo espacio entre palabras.
fn plain(text: &str) -> String {
    crate::scam::plain(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(subject: &str, text: &str) -> Option<String> {
        find(subject, text)
    }

    #[test]
    fn finds_the_usual_codes() {
        let cases = [
            ("Tu código de verificación", "Hola: tu código es 482913. Caduca en 10 minutos.", "482913"),
            ("482913 is your verification code", "", "482913"),
            ("Verify your identity", "Enter this code to sign in: 123 456", "123456"),
            ("Código de verificación de Google", "G-739201 es tu código de verificación.", "739201"),
            ("Security code", "Your code is 482-913.", "482913"),
            ("Tu código de acceso", "4 8 2 9 1 3", "482913"),
            ("Slack", "Your verification code: ABC-1X3", "ABC-1X3"),
            ("Steam", "Your login code\nR4X2P", "R4X2P"),
            ("Aviso", "Código de seguridad:0042", "0042"),
            ("Your one-time password", "Password: 20481937 (valid until 21/12/2026 10:30)", "20481937"),
        ];
        for (subject, text, expected) in cases {
            assert_eq!(code(subject, text).as_deref(), Some(expected), "{subject} / {text}");
        }
    }

    #[test]
    fn other_numbers_are_not_codes() {
        let cases = [
            ("Pedido 482913 enviado", "Gracias por tu compra. Código postal 28013."),
            ("20 % de descuento", "Usa el código 5544 al iniciar sesión."),
            ("Ofertas", "Use code SAVE20 at checkout. Log in to your account."),
            ("Reunión", "Nos vemos en 2026, llama al 900 123 456."),
            ("Código de verificación", "Lo tienes en la app. Teléfono 900 123 456. Total: 1234 € el 21/12/2026."),
            ("Código de verificación", "Lo hemos enviado a la cuenta terminada en 4821."),
            ("Verification code", "Open https://example.com/v/482913?c=739201"),
            ("Laptop", "Your laptop order 482913 has shipped."),
        ];
        for (subject, text) in cases {
            assert_eq!(code(subject, text), None, "{subject} / {text}");
        }
    }

    #[test]
    fn the_closest_number_wins() {
        let text = "Cuenta 11112222. Tu código de verificación es 482913. Si no has sido tú, cita el caso 99887766.";
        assert_eq!(code("Inicio de sesión", text).as_deref(), Some("482913"));
    }

    #[test]
    fn a_clipped_preview_never_gives_half_a_code() {
        let filler = "Hemos recibido una solicitud para entrar en tu cuenta desde un equipo nuevo y queremos comprobar que has sido tú. ";
        let message = MailMessage {
            subject: "Código de verificación".to_string(),
            preview: format!("{filler}Tu código es 4829"),
            ..MailMessage::default()
        };
        assert_eq!(in_summary(&message), None);
        assert!(mentions_code(&message));
        let whole = MailMessage { preview: format!("{filler}Tu código es 482913 y caduca"), ..message };
        assert_eq!(in_summary(&whole).as_deref(), Some("482913"));
    }

    #[test]
    fn ordinary_mail_does_not_mention_codes() {
        let message = MailMessage {
            subject: "Factura de diciembre".to_string(),
            preview: "Adjunto la factura 482913. Un saludo.".to_string(),
            ..MailMessage::default()
        };
        assert!(!mentions_code(&message));
    }
}
