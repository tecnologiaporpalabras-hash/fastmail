//! Inicio de sesion de Microsoft y Google: navegador del sistema, PKCE y redireccion local (RFC 8252).
//!
//! La app nunca ve la contrasena. Los Client ID son de la aplicacion, no de cada usuario: se fijan al
//! compilar o con variables de entorno del mismo nombre.

use std::collections::HashMap;
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::Value;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, BCryptHash,
};

use super::graph::https_agent;
use super::{refresh_token_for, store_refresh_token};
use crate::model::{AccountProvider, MailAccount};

const MICROSOFT_LOGIN: &str = "https://login.microsoftonline.com";
/// `Mail.ReadWrite` permite marcar y mover; sin `offline_access` no habria refresh token.
/// `Calendars.ReadWrite` permite crear eventos desde el alta rapida del calendario.
const GRAPH_SCOPES: &str = "offline_access User.Read Mail.ReadWrite Mail.Send Calendars.ReadWrite Tasks.ReadWrite Contacts.Read";
/// Lo que aceptaron las cuentas anteriores a poder crear eventos: tareas y contactos deben seguir.
const GRAPH_READ_CALENDAR_SCOPES: &str =
    "offline_access User.Read Mail.ReadWrite Mail.Send Calendars.Read Tasks.ReadWrite Contacts.Read";
/// Lo que aceptaron las cuentas anteriores a tareas y contactos: su correo debe seguir funcionando.
const GRAPH_MAIL_SCOPES: &str = "offline_access User.Read Mail.ReadWrite Mail.Send Calendars.Read";
/// Un buzon compartido pide solo lo suyo: leer y organizar el correo compartido y enviar en su nombre.
/// Las demas cuentas no conceden estos permisos. Solo existen en cuentas profesionales o educativas.
const GRAPH_SHARED_SCOPES: &str = "offline_access User.Read Mail.ReadWrite.Shared Mail.Send.Shared";
/// Un permiso nuevo no llega al token hasta que el usuario vuelve a iniciar sesion.
pub const NEEDS_CONSENT: &str = "Falta permitir el acceso a tareas y contactos.";
/// Las sesiones de Google anteriores a Google Calendar no incluyen su permiso.
pub const NEEDS_CALENDAR_ACCESS: &str = "Falta permitir el acceso a tu calendario.";
pub const NEEDS_CALENDAR_CONSENT: &str = "Falta permitir que Pulse Mail cree eventos en tu calendario.";
const GOOGLE_AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
/// Leer, organizar y enviar. No incluye borrar para siempre: eso exigiria el acceso total.
const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";
/// De Google Calendar solo se piden los eventos y la lista de calendarios, no su configuracion.
const GOOGLE_SCOPES: &str = "openid email profile https://www.googleapis.com/auth/gmail.modify https://www.googleapis.com/auth/tasks https://www.googleapis.com/auth/contacts.readonly https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly";
/// Lo que aceptaron las cuentas anteriores al calendario: correo, tareas y contactos deben seguir.
const GOOGLE_NO_CALENDAR_SCOPES: &str = "openid email profile https://www.googleapis.com/auth/gmail.modify https://www.googleapis.com/auth/tasks https://www.googleapis.com/auth/contacts.readonly";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DONE_PAGE: &str = "<!doctype html><html lang=\"es\"><meta charset=\"utf-8\"><title>Pulse Mail</title>\
<body style=\"font:16px 'Segoe UI',sans-serif;text-align:center;margin-top:20vh\">\
<h1 style=\"font-weight:600\">Listo</h1><p>Ya puedes cerrar esta pestaña y volver a Pulse Mail.</p></body></html>";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Token {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u32,
    pub scope: String,
}

/// Datos de un proveedor para un inicio de sesion.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub authorize_url: String,
    pub token_url: String,
    pub scopes: &'static str,
    /// Permisos con los que renovar una sesion que aun no ha aceptado `scopes`.
    pub fallback_scopes: &'static [&'static str],
    pub client_id: String,
    /// Google entrega un "secreto" a las apps de escritorio, que no lo es: viaja en el ejecutable.
    pub client_secret: Option<String>,
    /// Microsoft exige `localhost` para aceptar cualquier puerto; Google recomienda la IP.
    pub redirect_host: &'static str,
    pub required_scope: Option<&'static str>,
}

fn configured(name: &str, compiled: Option<&'static str>) -> Option<String> {
    std::env::var(name)
        .ok()
        .or_else(|| compiled.map(str::to_string))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn builtin_microsoft_client() -> Option<String> {
    configured("FLUENT_MAIL_MICROSOFT_CLIENT_ID", option_env!("FLUENT_MAIL_MICROSOFT_CLIENT_ID"))
}

fn builtin_google_client() -> Option<String> {
    configured("FLUENT_MAIL_GOOGLE_CLIENT_ID", option_env!("FLUENT_MAIL_GOOGLE_CLIENT_ID"))
}

fn builtin_google_secret() -> Option<String> {
    configured("FLUENT_MAIL_GOOGLE_CLIENT_SECRET", option_env!("FLUENT_MAIL_GOOGLE_CLIENT_SECRET"))
}

/// Se puede iniciar sesion sin pedirle nada al usuario.
pub fn has_builtin_client(provider: AccountProvider) -> bool {
    match provider {
        AccountProvider::Microsoft365 => builtin_microsoft_client().is_some(),
        AccountProvider::Gmail => builtin_google_client().is_some(),
        AccountProvider::ImapSmtp => false,
    }
}

/// El de la cuenta tiene prioridad: las cuentas antiguas conservan su propia App Registration.
pub fn microsoft_client_id(account: &MailAccount) -> Option<String> {
    Some(account.microsoft_client_id.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(builtin_microsoft_client)
}

pub fn endpoints(account: &MailAccount) -> Result<Endpoints, String> {
    match account.provider {
        AccountProvider::Microsoft365 => {
            let tenant = match account.microsoft_tenant.trim() {
                "" | "common" if account.shared_mailbox => "organizations",
                "" => "common",
                value => value,
            };
            Ok(Endpoints {
                authorize_url: format!("{MICROSOFT_LOGIN}/{tenant}/oauth2/v2.0/authorize"),
                token_url: format!("{MICROSOFT_LOGIN}/{tenant}/oauth2/v2.0/token"),
                scopes: if account.shared_mailbox { GRAPH_SHARED_SCOPES } else { GRAPH_SCOPES },
                fallback_scopes: if account.shared_mailbox { &[] } else { &[GRAPH_READ_CALENDAR_SCOPES, GRAPH_MAIL_SCOPES] },
                client_id: microsoft_client_id(account)
                    .ok_or_else(|| "Falta el Client ID de la app registrada en Microsoft Entra.".to_string())?,
                client_secret: None,
                redirect_host: "localhost",
                required_scope: None,
            })
        }
        AccountProvider::Gmail => Ok(Endpoints {
            authorize_url: GOOGLE_AUTHORIZE.to_string(),
            token_url: GOOGLE_TOKEN.to_string(),
            scopes: GOOGLE_SCOPES,
            fallback_scopes: &[GOOGLE_NO_CALENDAR_SCOPES],
            client_id: builtin_google_client()
                .ok_or_else(|| "Esta versión no incluye el Client ID de Google.".to_string())?,
            client_secret: builtin_google_secret(),
            redirect_host: "127.0.0.1",
            required_scope: Some(GMAIL_SCOPE),
        }),
        AccountProvider::ImapSmtp => Err("Esta cuenta usa contraseña, no inicio de sesión web.".to_string()),
    }
}

// ---------- Tokens en memoria ----------

struct AccessToken {
    token: String,
    expires: Instant,
    scope: String,
}

static ACCESS_TOKENS: OnceLock<Mutex<HashMap<String, AccessToken>>> = OnceLock::new();

fn access_tokens() -> std::sync::MutexGuard<'static, HashMap<String, AccessToken>> {
    ACCESS_TOKENS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn forget(account_id: &str) {
    access_tokens().remove(account_id);
}

pub fn remember(account: &MailAccount, token: &Token) {
    let expires = Instant::now() + Duration::from_secs(u64::from(token.expires_in).saturating_sub(120));
    access_tokens().insert(
        account.id.clone(),
        AccessToken { token: token.access_token.clone(), expires, scope: token.scope.clone() },
    );
}

/// Token de acceso vigente; lo renueva y guarda el refresh token rotado si hace falta.
pub fn access_token(account: &MailAccount) -> Result<String, String> {
    if let Some(entry) = access_tokens().get(&account.id)
        && entry.expires > Instant::now()
    {
        return Ok(entry.token.clone());
    }
    let refresh_token = refresh_token_for(account)?;
    let token = refresh(&endpoints(account)?, refresh_token.trim())?;
    store_refresh_token(account, &token.refresh_token)?;
    remember(account, &token);
    Ok(token.access_token)
}

/// Pedir un permiso que la sesion no ha aceptado hace fallar la renovacion entera; sin el segundo
/// intento, anadir permisos dejaria sin correo a las cuentas que ya habian iniciado sesion.
fn refresh(endpoints: &Endpoints, refresh_token: &str) -> Result<Token, String> {
    let with_scopes = |scopes| {
        post_token(endpoints, &[("grant_type", "refresh_token"), ("refresh_token", refresh_token), ("scope", scopes)])
    };
    let mut result = with_scopes(endpoints.scopes);
    for scopes in endpoints.fallback_scopes.iter().copied() {
        if result.is_ok() {
            break;
        }
        result = with_scopes(scopes).or(result);
    }
    result
}

/// La sesion actual permite usar tareas y contactos. Un proveedor que no informa de sus permisos
/// se comprueba al llamar a su API.
pub fn require_tasks_and_contacts(account: &MailAccount) -> Result<(), String> {
    access_token(account)?;
    match access_tokens().get(&account.id) {
        Some(entry) if !has_tasks_and_contacts(&entry.scope) => Err(NEEDS_CONSENT.to_string()),
        _ => Ok(()),
    }
}

/// La sesion permite leer el calendario. Las de Microsoft lo permitieron desde el principio.
pub fn require_calendar(account: &MailAccount) -> Result<(), String> {
    access_token(account)?;
    match access_tokens().get(&account.id) {
        Some(entry) if account.provider == AccountProvider::Gmail && !can_read_google_calendar(&entry.scope) => {
            Err(NEEDS_CALENDAR_ACCESS.to_string())
        }
        _ => Ok(()),
    }
}

fn can_read_google_calendar(scope: &str) -> bool {
    scope.is_empty() || (scope.contains("auth/calendar.events") && scope.contains("auth/calendar.calendarlist"))
}

/// La sesion permite crear eventos. Sin el permiso, hay que volver a iniciarla.
pub fn require_calendar_write(account: &MailAccount) -> Result<(), String> {
    access_token(account)?;
    match access_tokens().get(&account.id) {
        Some(entry) if !can_write_calendar(&entry.scope) => Err(NEEDS_CALENDAR_CONSENT.to_string()),
        _ => Ok(()),
    }
}

fn can_write_calendar(scope: &str) -> bool {
    let scope = scope.to_ascii_lowercase();
    scope.is_empty() || scope.contains("calendars.readwrite") || scope.contains("auth/calendar.events")
}

fn has_tasks_and_contacts(scope: &str) -> bool {
    let scope = scope.to_ascii_lowercase();
    scope.is_empty() || (scope.contains("tasks") && scope.contains("contacts"))
}

fn post_token(endpoints: &Endpoints, fields: &[(&str, &str)]) -> Result<Token, String> {
    let mut form = vec![("client_id", endpoints.client_id.as_str())];
    if let Some(secret) = &endpoints.client_secret {
        form.push(("client_secret", secret));
    }
    form.extend_from_slice(fields);
    let mut response = https_agent()
        .post(&endpoints.token_url)
        .send_form(form)
        .map_err(|error| error.to_string())?;
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().map_err(|error| error.to_string())?;
    parse_token_response(status, &text)
}

fn parse_token_response(status: u16, text: &str) -> Result<Token, String> {
    let value: Value = serde_json::from_str(text).unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(value["error_description"]
            .as_str()
            .or_else(|| value["error"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("El servidor de inicio de sesión devolvió HTTP {status}.")));
    }
    let access_token = value["access_token"].as_str().unwrap_or_default().to_string();
    if access_token.is_empty() {
        return Err("El servidor de inicio de sesión no devolvió ningún token.".to_string());
    }
    Ok(Token {
        access_token,
        refresh_token: value["refresh_token"].as_str().unwrap_or_default().to_string(),
        expires_in: value["expires_in"].as_u64().unwrap_or(3600) as u32,
        scope: value["scope"].as_str().unwrap_or_default().to_string(),
    })
}

// ---------- Inicio de sesion ----------

/// Abre el navegador predeterminado. Solo `https`: nunca se lanza un comando arbitrario.
pub fn open_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("La dirección de inicio de sesión no es segura.".to_string());
    }
    std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map(drop)
        .map_err(|error| format!("No se pudo abrir el navegador: {error}"))
}

/// Completa el inicio de sesion en el navegador. `Ok(None)` indica que el usuario cancelo desde la app.
pub fn sign_in(
    account: &MailAccount,
    keep_waiting: impl Fn() -> bool,
    open: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Option<Token>, String> {
    authorize(&endpoints(account)?, account.login_hint(), keep_waiting, open)
}

pub fn authorize(
    endpoints: &Endpoints,
    login_hint: &str,
    keep_waiting: impl Fn() -> bool,
    open: impl FnOnce(&str) -> Result<(), String>,
) -> Result<Option<Token>, String> {
    let listeners = bind_listeners()?;
    let port = listeners[0].local_addr().map_err(|error| error.to_string())?.port();
    let redirect = format!("http://{}:{port}/", endpoints.redirect_host);
    let verifier = random_token()?;
    let state = random_token()?;
    open(&authorization_url(endpoints, &redirect, &state, &code_challenge(&verifier)?, login_hint))?;

    let Some(code) = wait_for_code(&listeners, &state, keep_waiting)? else {
        return Ok(None);
    };
    let token = post_token(endpoints, &[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &redirect),
        ("code_verifier", &verifier),
        ("scope", endpoints.scopes),
    ])?;
    // En la pantalla de Google se pueden desmarcar permisos: mejor avisar ahora que fallar despues.
    if let Some(required) = endpoints.required_scope
        && !token.scope.split_whitespace().any(|scope| scope == required)
    {
        return Err("No se concedió el permiso de acceso al correo. Vuelve a intentarlo y marca esa casilla.".to_string());
    }
    Ok(Some(token))
}

/// `localhost` puede resolverse a IPv4 o IPv6 segun el navegador: se escucha en ambas si se puede.
fn bind_listeners() -> Result<Vec<TcpListener>, String> {
    let v4 = TcpListener::bind("127.0.0.1:0").map_err(|error| format!("No se pudo preparar el inicio de sesión: {error}"))?;
    let port = v4.local_addr().map_err(|error| error.to_string())?.port();
    let mut listeners = vec![v4];
    if let Ok(v6) = TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port))) {
        listeners.push(v6);
    }
    for listener in &listeners {
        listener.set_nonblocking(true).map_err(|error| error.to_string())?;
    }
    Ok(listeners)
}

fn authorization_url(endpoints: &Endpoints, redirect: &str, state: &str, challenge: &str, login_hint: &str) -> String {
    let mut parameters = vec![
        ("client_id", endpoints.client_id.as_str()),
        ("response_type", "code"),
        ("redirect_uri", redirect),
        ("scope", endpoints.scopes),
        ("state", state),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    if endpoints.required_scope.is_some() {
        // Google solo entrega refresh token si se pide acceso sin conexion y se confirma el permiso.
        parameters.extend([("access_type", "offline"), ("prompt", "consent")]);
    } else {
        parameters.push(("prompt", "select_account"));
    }
    if !login_hint.is_empty() {
        parameters.push(("login_hint", login_hint));
    }
    let query: Vec<String> = parameters
        .into_iter()
        .map(|(name, value)| format!("{name}={}", percent_encode(value)))
        .collect();
    format!("{}?{}", endpoints.authorize_url, query.join("&"))
}

fn wait_for_code(
    listeners: &[TcpListener],
    state: &str,
    keep_waiting: impl Fn() -> bool,
) -> Result<Option<String>, String> {
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    // Edge y Chrome abren conexiones de antemano y mandan la peticion buena por una de ellas mucho
    // despues, cuando el usuario acepta. Por eso se atienden todas a la vez y ninguna se cierra
    // mientras siga abierta: esperar a una sola dejaba sin respuesta la que de verdad llegaba.
    let mut pending: Vec<(TcpStream, Vec<u8>)> = Vec::new();
    while Instant::now() < deadline {
        if !keep_waiting() {
            return Ok(None);
        }
        for listener in listeners {
            while let Ok((stream, _)) = listener.accept() {
                if stream.set_nonblocking(true).is_ok() {
                    pending.push((stream, Vec::new()));
                }
            }
        }
        let mut index = 0;
        while index < pending.len() {
            match read_request_line(&mut pending[index]) {
                Read::Waiting => index += 1,
                Read::Closed => {
                    pending.swap_remove(index);
                }
                Read::Line(line) => {
                    let (stream, _) = pending.swap_remove(index);
                    if let Some(result) = handle_redirect(stream, &line, state) {
                        return result.map(Some);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("El inicio de sesión ha caducado. Vuelve a intentarlo.".to_string())
}

enum Read {
    Waiting,
    Closed,
    Line(String),
}

/// Lee sin bloquear lo que haya llegado hasta tener la primera linea de la peticion.
fn read_request_line((stream, buffer): &mut (TcpStream, Vec<u8>)) -> Read {
    let mut chunk = [0u8; 4096];
    loop {
        match std::io::Read::read(stream, &mut chunk) {
            Ok(0) => return Read::Closed,
            Ok(count) => {
                buffer.extend_from_slice(&chunk[..count]);
                if let Some(end) = buffer.windows(2).position(|pair| pair == b"\r\n") {
                    return Read::Line(String::from_utf8_lossy(&buffer[..end]).into_owned());
                }
                if buffer.len() > 64 * 1024 {
                    return Read::Closed;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Read::Waiting,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Read::Closed,
        }
    }
}

/// `None` si la peticion no es la respuesta esperada, por ejemplo la del favicon o la de otra pagina
/// que intente colar un codigo sin conocer el `state`.
fn handle_redirect(mut stream: TcpStream, line: &str, state: &str) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let result = line
        .strip_prefix("GET /?")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|query| outcome_of_redirect(query, state));
    let (status, page) = if result.is_some() { ("200 OK", DONE_PAGE) } else { ("404 Not Found", "") };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    result
}

fn outcome_of_redirect(query: &str, state: &str) -> Option<Result<String, String>> {
    let value_of = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| percent_decode(value))
    };
    if value_of("state").as_deref() != Some(state) {
        return None;
    }
    if let Some(error) = value_of("error") {
        return Some(Err(if error == "access_denied" {
            "Has cancelado el inicio de sesión.".to_string()
        } else {
            value_of("error_description").unwrap_or(error)
        }));
    }
    value_of("code").map(Ok)
}

fn percent_encode(value: &str) -> String {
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

fn percent_decode(value: &str) -> String {
    let raw = value.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        let hex = (raw[index] == b'%').then(|| raw.get(index + 1..index + 3)).flatten();
        match hex.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()) {
            Some(decoded) => {
                bytes.push(decoded);
                index += 3;
            }
            None => {
                bytes.push(if raw[index] == b'+' { b' ' } else { raw[index] });
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 48 bytes aleatorios en base64url: 64 caracteres validos como `code_verifier` y como `state`.
pub fn random_token() -> Result<String, String> {
    let mut bytes = [0_u8; 48];
    // SAFETY: el puntero y la longitud describen `bytes`, que vive durante toda la llamada.
    let status = unsafe {
        BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), bytes.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if status != 0 {
        return Err(format!("No se pudo generar un valor aleatorio (0x{status:08X})."));
    }
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn code_challenge(verifier: &str) -> Result<String, String> {
    let mut hash = [0_u8; 32];
    // SAFETY: BCRYPT_SHA256_ALG_HANDLE es un pseudo-handle del sistema; los punteros describen la
    // entrada y la salida, y la entrada no se modifica aunque la firma la declare mutable.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null_mut(),
            0,
            verifier.as_ptr().cast_mut(),
            verifier.len() as u32,
            hash.as_mut_ptr(),
            hash.len() as u32,
        )
    };
    if status != 0 {
        return Err(format!("No se pudo calcular el código de verificación (0x{status:08X})."));
    }
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash))
}

#[cfg(test)]
mod tests {
    use super::super::graph::tests::fake_graph;
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn shared_mailbox_signs_in_as_the_person_with_shared_permissions() {
        let account = MailAccount {
            email: "info@example.com".to_string(),
            username: "ana@example.com".to_string(),
            provider: AccountProvider::Microsoft365,
            microsoft_client_id: "abc".to_string(),
            shared_mailbox: true,
            ..MailAccount::default()
        };
        assert_eq!(account.login_hint(), "ana@example.com");
        let shared = endpoints(&account).expect("compartido");
        assert!(shared.scopes.contains("Mail.ReadWrite.Shared") && shared.scopes.contains("Mail.Send.Shared"));
        assert!(shared.authorize_url.contains("/organizations/"), "{}", shared.authorize_url);
        assert!(shared.fallback_scopes.is_empty());
        let normal = endpoints(&MailAccount { shared_mailbox: false, ..account }).expect("normal");
        assert!(!normal.scopes.contains(".Shared"));
    }

    fn fake_endpoints(token_url: String, required_scope: Option<&'static str>) -> Endpoints {
        Endpoints {
            authorize_url: "https://login.example.com/authorize".to_string(),
            token_url,
            scopes: "correo perfil",
            fallback_scopes: &[],
            client_id: "id de cliente".to_string(),
            client_secret: None,
            redirect_host: "127.0.0.1",
            required_scope,
        }
    }

    fn query_value(url: &str, name: &str) -> String {
        let query = url.split_once('?').expect("query").1;
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| percent_decode(value))
            .unwrap_or_default()
    }

    /// Hace de navegador: lo que Microsoft o Google harian tras identificar al usuario.
    fn browser_returns(url: &str, query: String) {
        let redirect = query_value(url, "redirect_uri");
        std::thread::spawn(move || {
            let _ = https_agent().get(format!("{redirect}?{query}")).call();
        });
    }

    #[test]
    fn challenge_matches_the_rfc_7636_example() {
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk").as_deref(),
            Ok("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")
        );
    }

    #[test]
    fn random_tokens_are_valid_verifiers_and_differ() {
        let (one, two) = (random_token().expect("uno"), random_token().expect("dos"));
        assert_ne!(one, two);
        assert_eq!(one.len(), 64);
        assert!(one.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
    }

    #[test]
    fn full_login_exchanges_the_code_with_its_verifier() {
        let (base, log) = fake_graph(|_| {
            (200, r#"{"access_token":"acceso","refresh_token":"renovar","expires_in":3600,"scope":"correo"}"#.to_string())
        });
        let endpoints = fake_endpoints(format!("{base}/token"), Some("correo"));
        let challenge = Arc::new(std::sync::Mutex::new(String::new()));
        let seen = challenge.clone();
        let token = authorize(&endpoints, "ana@example.com", || true, |url| {
            assert!(url.starts_with("https://login.example.com/authorize?"));
            assert_eq!(query_value(url, "client_id"), "id de cliente");
            assert_eq!(query_value(url, "code_challenge_method"), "S256");
            assert_eq!(query_value(url, "login_hint"), "ana@example.com");
            assert_eq!(query_value(url, "access_type"), "offline");
            *seen.lock().expect("reto") = query_value(url, "code_challenge");
            // Sin el `state` correcto no vale ningun codigo, y el favicon no interrumpe la espera.
            let redirect = query_value(url, "redirect_uri");
            let good = format!("{redirect}?code=c%C3%B3digo&state={}", query_value(url, "state"));
            std::thread::spawn(move || {
                let _ = https_agent().get(format!("{redirect}favicon.ico")).call();
                let _ = https_agent().get(format!("{redirect}?code=falso&state=otro")).call();
                let _ = https_agent().get(good).call();
            });
            Ok(())
        })
        .expect("login")
        .expect("token");
        assert_eq!(token.refresh_token, "renovar");

        let requests = log.lock().expect("log");
        assert_eq!(requests.len(), 1);
        let form = format!("x?{}", requests[0].body);
        assert_eq!(query_value(&form, "grant_type"), "authorization_code");
        assert_eq!(query_value(&form, "code"), "c\u{f3}digo");
        assert_eq!(query_value(&form, "client_id"), "id de cliente");
        let verifier = query_value(&form, "code_verifier");
        assert_eq!(code_challenge(&verifier).expect("reto"), *challenge.lock().expect("reto"));
    }

    /// Como Edge: abre conexiones de antemano y, mas de 5 s despues, manda la vuelta por una de ellas.
    #[test]
    fn idle_preconnections_do_not_block_the_real_redirect() {
        let (base, _) = fake_graph(|_| {
            (200, r#"{"access_token":"acceso","refresh_token":"r","expires_in":3600,"scope":"correo"}"#.to_string())
        });
        let token = authorize(&fake_endpoints(format!("{base}/token"), Some("correo")), "", || true, |url| {
            let redirect = query_value(url, "redirect_uri");
            let address = redirect.trim_start_matches("http://").trim_end_matches('/').to_string();
            let request = format!(
                "GET /?code=c&state={} HTTP/1.1\r\nHost: {address}\r\n\r\n",
                query_value(url, "state")
            );
            std::thread::spawn(move || {
                let mut idle: Vec<TcpStream> =
                    (0..3).map(|_| TcpStream::connect(&address).expect("preconexion")).collect();
                std::thread::sleep(Duration::from_millis(6500));
                let mut answer = String::new();
                // La primera: la que antes se cerraba a los 5 s sin haber recibido nada.
                idle[0].write_all(request.as_bytes()).expect("peticion");
                let _ = std::io::Read::read_to_string(&mut idle[0], &mut answer);
                assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
                idle.clear();
            });
            Ok(())
        })
        .expect("login")
        .expect("token");
        assert_eq!(token.access_token, "acceso");
    }

    #[test]
    fn missing_mail_permission_is_reported() {
        let (base, _) = fake_graph(|_| (200, r#"{"access_token":"a","refresh_token":"r","scope":"perfil"}"#.to_string()));
        let error = authorize(&fake_endpoints(format!("{base}/token"), Some("correo")), "", || true, |url| {
            browser_returns(url, format!("code=c&state={}", query_value(url, "state")));
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains("permiso"), "{error}");
    }

    #[test]
    fn user_refusal_and_cancel_end_the_wait() {
        let endpoints = fake_endpoints("http://127.0.0.1:9/token".to_string(), None);
        let error = authorize(&endpoints, "", || true, |url| {
            browser_returns(url, format!("error=access_denied&state={}", query_value(url, "state")));
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains("cancelado"), "{error}");

        let keep = Arc::new(AtomicBool::new(true));
        let flag = keep.clone();
        let cancelled = authorize(&endpoints, "", move || flag.load(Ordering::SeqCst), |_| {
            keep.store(false, Ordering::SeqCst);
            Ok(())
        })
        .expect("cancelar");
        assert_eq!(cancelled, None);
    }

    #[test]
    fn server_errors_keep_their_explanation() {
        assert_eq!(
            parse_token_response(400, r#"{"error":"x","error_description":"AADSTS50011: redirect"}"#).unwrap_err(),
            "AADSTS50011: redirect"
        );
        assert_eq!(parse_token_response(400, r#"{"error":"invalid_grant"}"#).unwrap_err(), "invalid_grant");
        assert!(parse_token_response(500, "no json").unwrap_err().contains("500"));
        assert!(parse_token_response(200, "{}").is_err());
    }

    #[test]
    fn scopes_allow_changing_mail_without_full_access() {
        assert!(GRAPH_SCOPES.contains("Mail.ReadWrite"));
        assert!(GRAPH_SCOPES.contains("offline_access"));
        assert!(GOOGLE_SCOPES.contains(GMAIL_SCOPE));
        assert!(!GOOGLE_SCOPES.contains("https://mail.google.com/"));
        // Una sesion anterior a Google Calendar sigue leyendo correo, tareas y contactos.
        assert!(GOOGLE_SCOPES.starts_with(GOOGLE_NO_CALENDAR_SCOPES));
        assert!(can_read_google_calendar(GOOGLE_SCOPES) && can_write_calendar(GOOGLE_SCOPES));
        assert!(!can_read_google_calendar(GOOGLE_NO_CALENDAR_SCOPES) && !can_write_calendar(GOOGLE_NO_CALENDAR_SCOPES));
        assert!(has_tasks_and_contacts(GOOGLE_NO_CALENDAR_SCOPES));
    }

    #[test]
    fn microsoft_uses_the_tenant_and_its_own_client_id() {
        let account = MailAccount {
            provider: AccountProvider::Microsoft365,
            microsoft_client_id: " propio ".to_string(),
            microsoft_tenant: "consumers".to_string(),
            ..MailAccount::default()
        };
        let endpoints = endpoints(&account).expect("datos");
        assert_eq!(endpoints.client_id, "propio");
        assert!(endpoints.authorize_url.contains("/consumers/oauth2/v2.0/authorize"));
        assert_eq!(endpoints.redirect_host, "localhost");
    }

    #[test]
    fn a_session_without_the_new_permissions_keeps_its_mail() {
        let (base, log) = crate::connectors::graph::tests::fake_graph(|request| {
            if request.body.contains("Tasks.ReadWrite") || request.body.contains("Calendars.ReadWrite") {
                (400, r#"{"error":"invalid_grant","error_description":"AADSTS65001: sin consentimiento"}"#.to_string())
            } else {
                (200, r#"{"access_token":"a","refresh_token":"r2","expires_in":3600,"scope":"Mail.ReadWrite"}"#.to_string())
            }
        });
        let endpoints = Endpoints {
            authorize_url: String::new(),
            token_url: base,
            scopes: GRAPH_SCOPES,
            fallback_scopes: &[GRAPH_READ_CALENDAR_SCOPES, GRAPH_MAIL_SCOPES],
            client_id: "app".to_string(),
            client_secret: None,
            redirect_host: "localhost",
            required_scope: None,
        };
        let token = refresh(&endpoints, "r1").expect("token");
        assert_eq!(token.access_token, "a");
        assert_eq!(log.lock().expect("log").len(), 3);
        assert!(!can_write_calendar(&token.scope));
        assert!(can_write_calendar("Calendars.ReadWrite Mail.ReadWrite"));
        assert!(!has_tasks_and_contacts(&token.scope));
        assert!(has_tasks_and_contacts("Mail.ReadWrite Tasks.ReadWrite Contacts.Read"));
        assert!(has_tasks_and_contacts("https://www.googleapis.com/auth/tasks https://www.googleapis.com/auth/contacts.readonly"));
        assert!(has_tasks_and_contacts(""));
    }

    #[test]
    fn only_https_opens_in_the_browser() {
        assert!(open_in_browser("file:///C:/Windows/System32/calc.exe").is_err());
    }
}
