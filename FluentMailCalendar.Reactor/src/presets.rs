//! Servidores conocidos, para que el usuario solo tenga que escribir su email.

use crate::model::{AccountProvider, MailAccount};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderPreset {
    pub label: &'static str,
    pub domains: &'static [&'static str],
    pub provider: AccountProvider,
    pub imap_host: &'static str,
    pub imap_port: u16,
    pub smtp_host: &'static str,
    pub smtp_port: u16,
    pub note: &'static str,
}

pub const GMAIL_IMAP_HOST: &str = "imap.gmail.com";
pub const ICLOUD_IMAP_HOST: &str = "imap.mail.me.com";

/// Pasos para crear la contrasena de aplicacion de un proveedor que no deja entrar con la normal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppPasswordGuide {
    pub provider: &'static str,
    pub steps: &'static [&'static str],
    pub url: &'static str,
    pub button: &'static str,
}

pub const GMAIL_GUIDE: AppPasswordGuide = AppPasswordGuide {
    provider: "Gmail",
    steps: &[
        "Activa la verificación en dos pasos en tu cuenta de Google, si aún no la tienes.",
        "Abre «Contraseñas de aplicaciones», escribe «Pulse Mail» como nombre y pulsa Crear.",
        "Copia la contraseña de 16 letras que te muestra Google y pégala abajo. Los espacios dan igual.",
    ],
    url: "https://myaccount.google.com/apppasswords",
    button: "Crear contraseña de aplicación de Google",
};

pub const ICLOUD_GUIDE: AppPasswordGuide = AppPasswordGuide {
    provider: "iCloud",
    steps: &[
        "Inicia sesión en tu cuenta de Apple; necesitas tener activada la autenticación de doble factor.",
        "En «Inicio de sesión y seguridad», abre «Contraseñas específicas de app» y crea una llamada «Pulse Mail».",
        "Copia la contraseña que te muestra Apple y pégala abajo. Como correo, usa tu dirección de iCloud.",
    ],
    url: "https://account.apple.com/account/manage",
    button: "Crear contraseña específica de Apple",
};

/// Guia que corresponde al servidor IMAP de la cuenta, si su proveedor exige contrasena de aplicacion.
pub fn app_password_guide(account: &MailAccount) -> Option<&'static AppPasswordGuide> {
    if account.provider != AccountProvider::ImapSmtp {
        return None;
    }
    let host = account.imap_host.trim();
    if host.eq_ignore_ascii_case(GMAIL_IMAP_HOST) {
        Some(&GMAIL_GUIDE)
    } else if host.eq_ignore_ascii_case(ICLOUD_IMAP_HOST) {
        Some(&ICLOUD_GUIDE)
    } else {
        None
    }
}

/// Servidor CalDAV de un proveedor de correo conocido, al que se entra con la misma contrasena.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalDavServer {
    pub url: String,
    /// Da tambien listas de tareas. Apple y Google no: Recordatorios y Google Tasks van por su cuenta.
    pub tasks: bool,
}

pub fn caldav_server(account: &MailAccount) -> Option<CalDavServer> {
    if account.provider != AccountProvider::ImapSmtp {
        return None;
    }
    let server = |url: &str, tasks: bool| Some(CalDavServer { url: url.to_string(), tasks });
    match account.imap_host.trim().to_ascii_lowercase().as_str() {
        ICLOUD_IMAP_HOST => server("https://caldav.icloud.com/", false),
        GMAIL_IMAP_HOST => server(&format!("https://www.google.com/calendar/dav/{}/events/", account.login_name()), false),
        "imap.fastmail.com" => server("https://caldav.fastmail.com/", true),
        "imap.mail.yahoo.com" => server("https://caldav.calendar.yahoo.com/", true),
        "imap.aol.com" => server("https://caldav.aol.com/", true),
        "imap.gmx.com" => server("https://caldav.gmx.com/", true),
        "imap.gmx.net" => server("https://caldav.gmx.net/", true),
        "imap.zoho.com" => server("https://calendar.zoho.com/", true),
        "imap.zoho.eu" => server("https://calendar.zoho.eu/", true),
        _ => None,
    }
}

const APP_PASSWORD_NOTE: &str =
    "Este proveedor exige una contraseña de aplicación; tu contraseña normal será rechazada.";

pub const PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        label: "Outlook.com / Hotmail / Microsoft 365",
        domains: &["outlook.com", "outlook.es", "hotmail.com", "hotmail.es", "live.com", "live.es", "msn.com"],
        provider: AccountProvider::Microsoft365,
        imap_host: "",
        imap_port: 993,
        smtp_host: "",
        smtp_port: 587,
        note: "Microsoft ya no acepta contraseñas por IMAP: estas cuentas entran con inicio de sesión de Microsoft.",
    },
    ProviderPreset {
        label: "Gmail / Google Workspace",
        domains: &["gmail.com", "googlemail.com"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.gmail.com",
        imap_port: 993,
        smtp_host: "smtp.gmail.com",
        smtp_port: 587,
        note: "Por contraseña, Gmail exige verificación en dos pasos y una contraseña de aplicación (myaccount.google.com/apppasswords).",
    },
    ProviderPreset {
        label: "Yahoo Mail",
        domains: &["yahoo.com", "yahoo.es", "ymail.com", "rocketmail.com"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.mail.yahoo.com",
        imap_port: 993,
        smtp_host: "smtp.mail.yahoo.com",
        smtp_port: 465,
        note: APP_PASSWORD_NOTE,
    },
    ProviderPreset {
        label: "iCloud Mail",
        domains: &["icloud.com", "me.com", "mac.com"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.mail.me.com",
        imap_port: 993,
        smtp_host: "smtp.mail.me.com",
        smtp_port: 587,
        note: APP_PASSWORD_NOTE,
    },
    ProviderPreset {
        label: "Fastmail",
        domains: &["fastmail.com", "fastmail.fm"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.fastmail.com",
        imap_port: 993,
        smtp_host: "smtp.fastmail.com",
        smtp_port: 465,
        note: APP_PASSWORD_NOTE,
    },
    ProviderPreset {
        label: "Zoho Mail",
        domains: &["zoho.com", "zohomail.com"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.zoho.com",
        imap_port: 993,
        smtp_host: "smtp.zoho.com",
        smtp_port: 465,
        note: "",
    },
    ProviderPreset {
        label: "Zoho Mail (Europa)",
        domains: &["zoho.eu"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.zoho.eu",
        imap_port: 993,
        smtp_host: "smtp.zoho.eu",
        smtp_port: 465,
        note: "",
    },
    ProviderPreset {
        label: "GMX",
        domains: &["gmx.com", "gmx.es", "gmx.us"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.gmx.com",
        imap_port: 993,
        smtp_host: "mail.gmx.com",
        smtp_port: 587,
        note: "Activa el acceso POP3/IMAP en los ajustes de GMX.",
    },
    ProviderPreset {
        label: "AOL Mail",
        domains: &["aol.com"],
        provider: AccountProvider::ImapSmtp,
        imap_host: "imap.aol.com",
        imap_port: 993,
        smtp_host: "smtp.aol.com",
        smtp_port: 465,
        note: APP_PASSWORD_NOTE,
    },
];

/// Marcas con el mismo servidor en todos sus dominios de pais (`outlook.fr`, `yahoo.co.uk`).
/// No vale para todas: `gmx.de`, por ejemplo, usa servidores distintos de `gmx.com`.
const REGIONAL_BRANDS: &[&str] = &["outlook", "hotmail", "live", "yahoo"];

fn find_by_domain(domain: &str) -> Option<&'static ProviderPreset> {
    PRESETS
        .iter()
        .find(|preset| preset.domains.iter().any(|known| *known == domain))
}

fn is_country_suffix(suffix: &str) -> bool {
    let is_country = |code: &str| code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_lowercase());
    match suffix.split_once('.') {
        Some(("co" | "com", country)) => is_country(country),
        Some(_) => false,
        None => is_country(suffix),
    }
}

pub fn detect(email: &str) -> Option<&'static ProviderPreset> {
    let domain = email.trim().rsplit_once('@')?.1.to_ascii_lowercase();
    find_by_domain(&domain).or_else(|| {
        let (brand, suffix) = domain.split_once('.')?;
        if REGIONAL_BRANDS.contains(&brand) && is_country_suffix(suffix) {
            find_by_domain(&format!("{brand}.com"))
        } else {
            None
        }
    })
}

/// Mantiene servidores y tipo de cuenta al dia mientras se escribe el email de una cuenta nueva:
/// lo rellenado para otro dominio se olvida, y lo escrito a mano se respeta.
pub fn sync_with_email(account: &mut MailAccount, fallback_provider: AccountProvider) {
    let defaults = MailAccount::default();
    let detected = detect(&account.email);
    let wanted_imap = detected.map_or("", |preset| preset.imap_host);
    let wanted_smtp = detected.map_or("", |preset| preset.smtp_host);
    if account.imap_host != wanted_imap && PRESETS.iter().any(|preset| preset.imap_host == account.imap_host) {
        account.imap_host.clear();
        account.imap_port = defaults.imap_port;
    }
    if account.smtp_host != wanted_smtp && PRESETS.iter().any(|preset| preset.smtp_host == account.smtp_host) {
        account.smtp_host.clear();
        account.smtp_port = defaults.smtp_port;
    }
    if apply_to_account(account).is_none() {
        account.provider = fallback_provider;
    }
}

/// Limpia lo que arrastra un pegado: espacios en los extremos y, en Gmail, los que separan los
/// bloques con los que Google muestra sus contrasenas de aplicacion.
pub fn normalize_password(account: &MailAccount, typed: &str) -> String {
    let is_gmail = account.imap_host.trim().eq_ignore_ascii_case("imap.gmail.com");
    if is_gmail {
        typed.split_whitespace().collect()
    } else {
        typed.trim().to_string()
    }
}

/// Rellena los servidores segun el dominio del email. No pisa datos escritos a mano.
pub fn apply_to_account(account: &mut MailAccount) -> Option<&'static ProviderPreset> {
    let preset = detect(&account.email)?;
    account.provider = preset.provider;
    if preset.provider == AccountProvider::ImapSmtp {
        if account.imap_host.trim().is_empty() {
            account.imap_host = preset.imap_host.to_string();
            account.imap_port = preset.imap_port;
        }
        if account.smtp_host.trim().is_empty() {
            account.smtp_host = preset.smtp_host.to_string();
            account.smtp_port = preset.smtp_port;
        }
    }
    Some(preset)
}

/// Pista concreta para un fallo de conexion o de autenticacion.
pub fn error_hint(account: &MailAccount, error: &str) -> Option<String> {
    let lower = error.to_lowercase();
    // El administrador puede exigir su aprobacion antes de que nadie use una app nueva.
    if ["aadsts90094", "aadsts90095", "aadsts90099", "aadsts650052"].iter().any(|code| lower.contains(code)) {
        return Some("Tu empresa exige que un administrador de Microsoft 365 apruebe Pulse Mail. Pídele que conceda el acceso.".to_string());
    }
    if account.shared_mailbox {
        let mailbox = account.email.trim();
        if lower.contains("sendasdenied") {
            return Some(format!("Falta el permiso para enviar como {mailbox}. El administrador debe darte «Enviar como» en el buzón compartido."));
        }
        if ["accessdenied", "access is denied"].iter().any(|needle| lower.contains(needle)) {
            return Some(format!("La cuenta con la que has entrado no tiene permiso sobre {mailbox}. El administrador debe darte «Acceso total» en el buzón compartido; puede tardar una hora en aplicarse."));
        }
        if ["invaliduser", "resourcenotfound", "nonexistentmailbox", "mailboxnotenabled"].iter().any(|needle| lower.contains(needle)) {
            return Some(format!("{mailbox} no es un buzón de tu empresa. Revisa la dirección; los grupos y las listas de distribución no tienen buzón compartido."));
        }
    }
    if lower.contains("has not been used in project") || lower.contains("accessnotconfigured") {
        return Some("Falta activar esa API en el proyecto de Google Cloud de Pulse Mail.".to_string());
    }
    let is_auth = ["authenticationfailed", "authentication failed", "invalid credentials", "login failed", "username and password", "logon failure", "incorrect", "535", "534"]
        .iter()
        .any(|needle| lower.contains(needle));
    if lower.contains("basicauthblocked") || lower.contains("basic authentication") {
        return Some("El servidor ha bloqueado las contraseñas: añade la cuenta como Outlook o Microsoft 365, con inicio de sesión de Microsoft.".to_string());
    }
    if is_auth {
        let preset_note = detect(account.from_address())
            .map(|preset| preset.note)
            .filter(|note| !note.is_empty());
        return Some(
            preset_note
                .unwrap_or("Revisa el usuario y la contraseña; algunos proveedores exigen una contraseña de aplicación.")
                .to_string(),
        );
    }
    if lower.contains("timed out") || lower.contains("os error 10060") || lower.contains("os error 11001") || lower.contains("no such host") {
        // Con Microsoft y Google no hay servidor ni puerto que revisar.
        return Some(match account.provider {
            AccountProvider::ImapSmtp => "Comprueba el servidor, el puerto y tu conexión a Internet.",
            AccountProvider::Microsoft365 | AccountProvider::Gmail => "Comprueba tu conexión a Internet.",
        }.to_string());
    }
    if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake") {
        return Some("No se pudo establecer una conexión cifrada: revisa el puerto (IMAP 993/143, SMTP 465/587).".to_string());
    }
    if lower.contains("aadsts7000218") || lower.contains("aadsts70002") {
        return Some("Registra la app como cliente público (Mobile and desktop applications) en Microsoft Entra.".to_string());
    }
    if lower.contains("aadsts50011") || lower.contains("redirect_uri_mismatch") {
        return Some("Añade http://localhost como URI de redirección de la app en Microsoft Entra.".to_string());
    }
    if lower.contains("access_denied") || lower.contains("access blocked") || lower.contains("org_internal") {
        return Some("Mientras Google no verifique la app, solo pueden entrar los usuarios de prueba de su proyecto.".to_string());
    }
    if lower.contains("aadsts50059") || lower.contains("aadsts700016") || lower.contains("unauthorized_client") {
        return Some("Revisa el Client ID y que la app admita este tipo de cuenta (tenant 'common' para cuentas personales).".to_string());
    }
    if lower.contains("invalid_grant") || lower.contains("aadsts65001") || lower.contains("accessdenied") || lower.contains("access is denied") {
        return Some("Vuelve a iniciar sesión en Configuración › Cuentas para conceder los permisos de correo.".to_string());
    }
    None
}

pub fn with_hint(account: &MailAccount, error: String) -> String {
    match error_hint(account, &error) {
        Some(hint) => format!("{error} — {hint}"),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_mailbox_errors_say_which_permission_is_missing() {
        let account = MailAccount {
            email: "info@example.com".to_string(),
            provider: AccountProvider::Microsoft365,
            shared_mailbox: true,
            ..MailAccount::default()
        };
        let hint = |error: &str| error_hint(&account, error).unwrap_or_default();
        assert!(hint("ErrorSendAsDenied: The user account ...").contains("Enviar como"));
        assert!(hint("ErrorAccessDenied: Access is denied.").contains("Acceso total"));
        // Un companero pudo mover o borrar el mensaje: no es un problema de permisos.
        assert!(hint("ErrorItemNotFound: x").is_empty());
        assert!(hint("ErrorInvalidUser: x").contains("no es un buzón"));
        assert!(hint("AADSTS90094: admin").contains("administrador"));
        let normal = MailAccount { shared_mailbox: false, ..account.clone() };
        assert!(error_hint(&normal, "ErrorAccessDenied: Access is denied.").unwrap_or_default().contains("iniciar sesión"));
    }

    #[test]
    fn app_password_guides_follow_the_imap_server() {
        let mut account = MailAccount { email: "yo@icloud.com".to_string(), ..MailAccount::default() };
        apply_to_account(&mut account);
        assert_eq!(app_password_guide(&account), Some(&ICLOUD_GUIDE));
        account.imap_host = " IMAP.GMAIL.COM ".to_string();
        assert_eq!(app_password_guide(&account), Some(&GMAIL_GUIDE));
        account.imap_host = "imap.fastmail.com".to_string();
        assert_eq!(app_password_guide(&account), None);
        account.imap_host = GMAIL_IMAP_HOST.to_string();
        account.provider = AccountProvider::Gmail;
        assert_eq!(app_password_guide(&account), None);
        assert!(GMAIL_GUIDE.url.starts_with("https://") && ICLOUD_GUIDE.url.starts_with("https://"));
    }

    #[test]
    fn detects_provider_by_domain_case_insensitive() {
        assert_eq!(detect("Yo@GMAIL.com").map(|p| p.imap_host), Some("imap.gmail.com"));
        assert_eq!(
            detect("yo@outlook.com").map(|p| p.provider),
            Some(AccountProvider::Microsoft365)
        );
        assert!(detect("yo@empresa.es").is_none());
        assert!(detect("sin-arroba").is_none());
    }

    #[test]
    fn detects_regional_domains_of_known_brands_only() {
        for email in ["yo@outlook.fr", "yo@hotmail.co.uk", "yo@live.com.mx", "yo@outlook.de"] {
            assert_eq!(detect(email).map(|p| p.provider), Some(AccountProvider::Microsoft365), "{email}");
        }
        assert_eq!(detect("yo@yahoo.co.uk").map(|p| p.imap_host), Some("imap.mail.yahoo.com"));
        // Dominios ajenos que solo se parecen.
        for email in ["yo@live.empresa.com", "yo@outlook.empresa.es", "yo@yahoo.net", "yo@gmx.de"] {
            assert!(detect(email).is_none(), "{email}");
        }
    }

    #[test]
    fn changing_email_replaces_autofilled_servers_but_not_manual_ones() {
        let mut account = MailAccount { email: "yo@gmail.com".to_string(), ..MailAccount::default() };
        sync_with_email(&mut account, AccountProvider::ImapSmtp);
        assert_eq!(account.imap_host, "imap.gmail.com");

        account.email = "yo@yahoo.es".to_string();
        sync_with_email(&mut account, AccountProvider::ImapSmtp);
        assert_eq!(account.imap_host, "imap.mail.yahoo.com");
        assert_eq!(account.smtp_port, 465);

        account.email = "yo@empresa.es".to_string();
        sync_with_email(&mut account, AccountProvider::ImapSmtp);
        assert_eq!((account.imap_host.as_str(), account.smtp_host.as_str()), ("", ""));
        assert_eq!(account.smtp_port, 587);

        account.imap_host = "correo.empresa.es".to_string();
        account.email = "yo@gmail.com".to_string();
        sync_with_email(&mut account, AccountProvider::ImapSmtp);
        assert_eq!(account.imap_host, "correo.empresa.es");
        assert_eq!(account.smtp_host, "smtp.gmail.com");
    }

    #[test]
    fn provider_returns_to_the_chosen_one_when_email_is_not_known() {
        let mut account = MailAccount { email: "yo@live.com".to_string(), ..MailAccount::default() };
        sync_with_email(&mut account, AccountProvider::ImapSmtp);
        assert_eq!(account.provider, AccountProvider::Microsoft365);

        account.email = "yo@live.comx".to_string();
        sync_with_email(&mut account, AccountProvider::ImapSmtp);
        assert_eq!(account.provider, AccountProvider::ImapSmtp);

        // Microsoft 365 con dominio propio de empresa: se queda como se pidio.
        account.email = "yo@empresa.es".to_string();
        sync_with_email(&mut account, AccountProvider::Microsoft365);
        assert_eq!(account.provider, AccountProvider::Microsoft365);
    }

    #[test]
    fn pasted_passwords_lose_only_what_the_paste_added() {
        let gmail = MailAccount { imap_host: "imap.gmail.com".to_string(), ..MailAccount::default() };
        assert_eq!(normalize_password(&gmail, " abcd efgh ijkl mnop\r\n"), "abcdefghijklmnop");
        let other = MailAccount { imap_host: "mail.empresa.es".to_string(), ..MailAccount::default() };
        assert_eq!(normalize_password(&other, " mi clave\n"), "mi clave");
        assert_eq!(normalize_password(&other, ""), "");
    }

    #[test]
    fn apply_fills_blank_servers_but_keeps_manual_ones() {
        let mut account = MailAccount {
            email: "yo@yahoo.es".to_string(),
            smtp_host: "mi.smtp.local".to_string(),
            smtp_port: 2525,
            ..MailAccount::default()
        };
        apply_to_account(&mut account);
        assert_eq!(account.imap_host, "imap.mail.yahoo.com");
        assert_eq!(account.smtp_host, "mi.smtp.local");
        assert_eq!(account.smtp_port, 2525);
    }

    #[test]
    fn apply_moves_outlook_to_microsoft_login() {
        let mut account = MailAccount {
            email: "yo@hotmail.com".to_string(),
            ..MailAccount::default()
        };
        apply_to_account(&mut account);
        assert_eq!(account.provider, AccountProvider::Microsoft365);
    }

    #[test]
    fn auth_errors_explain_app_passwords() {
        let account = MailAccount {
            email: "yo@gmail.com".to_string(),
            ..MailAccount::default()
        };
        let message = with_hint(&account, "NO [AUTHENTICATIONFAILED] Invalid credentials".to_string());
        assert!(message.contains("contraseña de aplicación"));
        assert_eq!(error_hint(&account, "algo raro"), None);
    }
}
