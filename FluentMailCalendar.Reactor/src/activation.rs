//! Lo que Windows manda abrir: un enlace `mailto:` de cualquier web o un archivo `.eml`.
//!
//! Llega de fuera, asi que solo rellena un correo a la vista o enseña un archivo: nunca envia ni adjunta.

use std::path::PathBuf;

use crate::store;

/// Marca de los mensajes entre dos copias de la app (`COPYDATASTRUCT.dwData`).
pub const COPY_TAG: usize = 0x504D_0001;
/// Un enlace mas largo no lo escribe nadie de buena fe.
const MAX_LENGTH: usize = 32 * 1024;
const MAX_BODY: usize = 16 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mailto {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Write(Mailto),
    Read(PathBuf),
}

impl Request {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() > MAX_LENGTH {
            return None;
        }
        if let Some(mailto) = parse_mailto(text) {
            return Some(Self::Write(mailto));
        }
        let path = PathBuf::from(text);
        (path.is_absolute() && path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("eml"))).then_some(Self::Read(path))
    }
}

/// `%C3%B1` → `ñ`. El `+` es un `+`: en `mailto:` no significa espacio (RFC 6068).
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let code = (bytes[index] == b'%').then(|| bytes.get(index + 1..index + 3)).flatten();
        match code.and_then(|code| u8::from_str_radix(std::str::from_utf8(code).ok()?, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Destinatarios, asunto y texto. Lo demas (`attach`, cabeceras) se descarta.
pub fn parse_mailto(uri: &str) -> Option<Mailto> {
    const SCHEME: &str = "mailto:";
    let rest = uri.get(..SCHEME.len()).filter(|start| start.eq_ignore_ascii_case(SCHEME)).map(|_| &uri[SCHEME.len()..])?;
    let rest = rest.split('#').next().unwrap_or_default();
    let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
    // En una sola linea: un salto colaria otra cabecera.
    let one_line = |text: &str| decode(text).split(|ch: char| ch.is_control()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ").trim().to_string();
    let join = |list: &mut String, more: String| {
        if !more.is_empty() {
            if !list.is_empty() {
                list.push_str(", ");
            }
            list.push_str(&more);
        }
    };
    let mut found = Mailto { to: one_line(to), ..Mailto::default() };
    for (name, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        match name.trim_start_matches("amp;").to_ascii_lowercase().as_str() {
            "to" => join(&mut found.to, one_line(value)),
            "cc" => join(&mut found.cc, one_line(value)),
            "bcc" => join(&mut found.bcc, one_line(value)),
            "subject" => found.subject = one_line(value),
            "body" => {
                let text = decode(value).replace("\r\n", "\n").replace('\r', "\n");
                found.body = text.chars().filter(|ch| *ch == '\n' || !ch.is_control()).take(MAX_BODY).collect();
            }
            _ => {}
        }
    }
    Some(found)
}

/// Lo que ha pedido quien ha abierto este proceso.
pub fn requested() -> Option<String> {
    use windows::ApplicationModel::Activation::{ActivationKind, FileActivatedEventArgs, ProtocolActivatedEventArgs};
    use windows_core::Interface;

    let argument = std::env::args().skip(1).find_map(|argument| {
        // Una ruta relativa solo vale en la carpeta desde la que se ha escrito.
        let full = if argument.to_ascii_lowercase().ends_with(".eml") && parse_mailto(&argument).is_none() {
            std::path::absolute(&argument).ok()?.to_string_lossy().into_owned()
        } else {
            argument
        };
        Request::parse(&full).map(|_| full)
    });
    if argument.is_some() || !crate::notify::is_packaged() {
        return argument;
    }
    let args = windows::ApplicationModel::AppInstance::GetActivatedEventArgs().ok()?;
    let text = match args.Kind().ok()? {
        ActivationKind::Protocol => args.cast::<ProtocolActivatedEventArgs>().ok()?.Uri().ok()?.RawUri().ok()?.to_string_lossy(),
        ActivationKind::File => args.cast::<FileActivatedEventArgs>().ok()?.Files().ok()?.GetAt(0).ok()?.Path().ok()?.to_string_lossy(),
        _ => return None,
    };
    Request::parse(&text).map(|_| text)
}

/// Lo abre en esta ventana. `false` si no es nada que se pueda abrir.
pub fn open(text: &str) -> bool {
    match Request::parse(text) {
        Some(Request::Write(mailto)) => store::compose_mailto(mailto),
        Some(Request::Read(path)) => store::open_eml(path),
        None => return false,
    }
    true
}

/// La pagina de Windows donde se elige la app de correo.
pub fn open_default_apps() {
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentApplicationUserModelId;
    let mut buffer = [0_u16; 256];
    let mut length = buffer.len() as u32;
    // SAFETY: el buffer y su longitud van juntos.
    let packaged = unsafe { GetCurrentApplicationUserModelId(&mut length, buffer.as_mut_ptr()) } == 0;
    let page = if packaged && length > 1 {
        format!("ms-settings:defaultapps?registeredAUMID={}", String::from_utf16_lossy(&buffer[..length as usize - 1]))
    } else {
        "ms-settings:defaultapps".to_string()
    };
    if let Err(error) = crate::native::open_external_link(&page) {
        store::set_settings_error(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_fill_in_the_mail() {
        let found = parse_mailto("MAILTO:ana%2Bcitas@x.com,luis@x.com?subject=Año%20nuevo+1&amp;cc=eva@x.com&body=Hola%0D%0A%C2%BFqu%C3%A9%20tal?&to=otro@x.com").expect("enlace");
        assert_eq!(found.to, "ana+citas@x.com, luis@x.com, otro@x.com".replace("com, luis", "com,luis"));
        assert_eq!((found.subject.as_str(), found.cc.as_str(), found.body.as_str()), ("Año nuevo+1", "eva@x.com", "Hola\n¿qué tal?"));
        assert_eq!(parse_mailto("mailto:"), Some(Mailto::default()));
        assert_eq!(parse_mailto("https://x.com"), None);
        assert_eq!(parse_mailto("ñ"), None);
    }

    #[test]
    fn a_link_cannot_add_headers_or_files() {
        let found = parse_mailto("mailto:a@x.com?subject=Hola%0D%0ABcc:%20malo@x.com&attach=C:\\secreto.txt&from=b@x.com&x=%zz%").expect("enlace");
        assert_eq!(found, Mailto { to: "a@x.com".into(), subject: "Hola Bcc: malo@x.com".into(), ..Mailto::default() });
    }

    #[test]
    fn only_links_and_mail_files_are_opened() {
        assert!(matches!(Request::parse(r"C:\Correo\Año.EML"), Some(Request::Read(_))));
        for other in ["--segundo-plano", "carta.eml", r"C:\programa.exe", "https://x.com/a.eml", ""] {
            assert_eq!(Request::parse(other), None, "{other}");
        }
        assert_eq!(Request::parse(&format!("mailto:{}", "a".repeat(MAX_LENGTH))), None);
    }
}
