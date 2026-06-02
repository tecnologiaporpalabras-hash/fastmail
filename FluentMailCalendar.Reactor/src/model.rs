use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AppPage {
    Mail,
    Calendar,
    Contacts,
    Tasks,
    Accounts,
    Signatures,
    Settings,
}

impl AppPage {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Mail => "mail",
            Self::Calendar => "calendar",
            Self::Contacts => "contacts",
            Self::Tasks => "tasks",
            Self::Accounts => "accounts",
            Self::Signatures => "signatures",
            Self::Settings => "settings",
        }
    }

    pub fn from_tag(tag: &str) -> Self {
        match tag {
            "calendar" => Self::Calendar,
            "contacts" => Self::Contacts,
            "tasks" => Self::Tasks,
            "accounts" => Self::Accounts,
            "signatures" => Self::Signatures,
            "settings" => Self::Settings,
            _ => Self::Mail,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Mail => "Correo",
            Self::Calendar => "Calendario",
            Self::Contacts => "Contactos",
            Self::Tasks => "Pendientes",
            Self::Accounts => "Cuentas",
            Self::Signatures => "Firmas",
            Self::Settings => "Configuracion",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UiState {
    Loading,
    Loaded,
    Empty,
    Error,
    Offline,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct MailMessage {
    pub id: String,
    pub sender: String,
    pub subject: String,
    #[serde(default)]
    pub preview: String,
    pub date: String,
    // Campos añadidos tras la primera version de cache — default para no romper cachés antiguas
    #[serde(default)]
    pub folder: String,
    pub unread: bool,
    #[serde(default)]
    pub has_attachments: bool,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub search_index: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct MailFolder {
    pub name: String,
    pub unread: u32,
}

#[derive(Clone, PartialEq)]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    pub time: String,
    pub location: String,
    pub calendar: String,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccountProvider {
    Microsoft365,
    ImapSmtp,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct MailAccount {
    pub id: String,
    pub display_name: String,
    pub email: String,
    pub provider: AccountProvider,
    #[serde(default)]
    pub remember_credentials: bool,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub username: String,
    pub microsoft_tenant: String,
    pub microsoft_client_id: String,
}

impl Default for MailAccount {
    fn default() -> Self {
        Self {
            id: "account-1".to_string(),
            display_name: String::new(),
            email: String::new(),
            provider: AccountProvider::ImapSmtp,
            remember_credentials: false,
            imap_host: String::new(),
            imap_port: 993,
            smtp_host: String::new(),
            smtp_port: 587,
            username: String::new(),
            microsoft_tenant: "common".to_string(),
            microsoft_client_id: String::new(),
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Signature {
    pub name: String,
    pub body: String,
    pub is_default: bool,
}

impl Default for Signature {
    fn default() -> Self {
        Self {
            name: "Firma personal".to_string(),
            body: "Saludos,\n".to_string(),
            is_default: true,
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct UserSettings {
    pub accounts: Vec<MailAccount>,
    pub signatures: Vec<Signature>,
    pub default_signature_name: String,
}

impl Default for UserSettings {
    fn default() -> Self {
        let signature = Signature::default();
        Self {
            accounts: Vec::new(),
            default_signature_name: signature.name.clone(),
            signatures: vec![signature],
        }
    }
}

impl Draft {
    pub fn is_dirty(&self) -> bool {
        !self.to.trim().is_empty()
            || !self.cc.trim().is_empty()
            || !self.bcc.trim().is_empty()
            || !self.subject.trim().is_empty()
            || !self.body.trim().is_empty()
    }

    pub fn can_send(&self) -> bool {
        self.recipient_valid() && self.subject_valid()
    }

    pub fn recipient_valid(&self) -> bool {
        looks_like_recipient(&self.to)
    }

    pub fn subject_valid(&self) -> bool {
        !self.subject.trim().is_empty()
    }
}

#[derive(Clone, PartialEq)]
pub struct MailPageSnapshot {
    pub messages: Vec<MailMessage>,
    pub selected_message: Option<MailMessage>,
    pub total_matches: usize,
    pub visible_count: usize,
    pub has_more: bool,
    pub state: UiState,
    pub query_elapsed_micros: u128,
}

#[derive(Clone, PartialEq)]
pub struct SyncStatus {
    pub provider: String,
    pub last_sync: String,
    pub pending_changes: u32,
    pub is_online: bool,
    pub delta_token_hint: String,
}

#[derive(Clone, PartialEq)]
pub struct StartupMetrics {
    pub elapsed_ms: u128,
    pub cached_messages: usize,
    pub page_size: usize,
}

fn looks_like_recipient(value: &str) -> bool {
    let value = value.trim();
    // Accept both "email@domain" and "Name <email@domain>" formats.
    let email = if let Some(bracket) = value.find('<') {
        value[bracket + 1..].trim_end_matches('>')
    } else {
        value
    };
    email.contains('@') && email.contains('.')
}
