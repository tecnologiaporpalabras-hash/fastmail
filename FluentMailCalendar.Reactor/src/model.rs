use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AppPage {
    #[default]
    Mail,
    Calendar,
    Contacts,
    Tasks,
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
            Self::Signatures => "signatures",
            Self::Settings => "settings",
        }
    }

    pub fn from_tag(tag: &str) -> Self {
        match tag {
            "calendar" => Self::Calendar,
            "contacts" => Self::Contacts,
            "tasks" => Self::Tasks,
            "signatures" => Self::Signatures,
            "settings" => Self::Settings,
            _ => Self::Mail,
        }
    }
}

/// Funcion de una carpeta, independiente de su nombre en cada servidor e idioma.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FolderRole {
    Inbox,
    Sent,
    Drafts,
    Archive,
    Trash,
    Junk,
    #[default]
    Other,
}

impl FolderRole {
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Inbox => Some("Bandeja de entrada"),
            Self::Sent => Some("Enviados"),
            Self::Drafts => Some("Borradores"),
            Self::Archive => Some("Archivo"),
            Self::Trash => Some("Papelera"),
            Self::Junk => Some("Spam"),
            Self::Other => None,
        }
    }

    pub fn sort_rank(self) -> u8 {
        match self {
            Self::Inbox => 0,
            Self::Drafts => 1,
            Self::Sent => 2,
            Self::Archive => 3,
            Self::Junk => 4,
            Self::Trash => 5,
            Self::Other => 6,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailFolder {
    /// Identificador del servidor: ruta IMAP cruda o id de Graph.
    pub id: String,
    pub name: String,
    pub role: FolderRole,
    pub unread: u32,
    pub total: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailMessage {
    /// Unico dentro de la cuenta: UID IMAP (`imap-<carpeta>-<uid>`) o id de Graph.
    pub id: String,
    /// UID IMAP o id de Graph, tal y como lo espera el servidor.
    pub remote_id: String,
    /// Época de los UID en la carpeta IMAP. Al cambiar, el servidor puede reutilizar UID.
    pub imap_uid_validity: Option<u32>,
    pub folder_id: String,
    /// Carpeta mostrada mientras un movimiento sigue en la cola. El UID y folder_id son del servidor.
    #[serde(skip)]
    pub pending_folder_id: Option<String>,
    #[serde(skip)]
    pub offline_move_placeholder: bool,
    /// La cabecera llegó fuera de las páginas normales de la carpeta.
    pub found_by_search: bool,
    pub sender: String,
    pub to: String,
    pub cc: String,
    pub reply_to: String,
    pub subject: String,
    pub preview: String,
    pub date_epoch: i64,
    pub unread: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub answered: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub forwarded: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_draft: bool,
    /// Marcado para seguimiento (bandera de Outlook, `\\Flagged` en IMAP, estrella en Gmail).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub flagged: bool,
    pub has_attachments: bool,
    /// `focused` u `other` en bandejas Microsoft con Bandeja Prioritaria; vacio en el resto.
    pub category: String,
    pub message_id: String,
    pub references: String,
    pub in_reply_to: String,
    pub conversation_id: String,
    /// Cabecera `List-Unsubscribe`: envio masivo con baja.
    pub list_unsubscribe: bool,
    /// Cabecera `List-Id`, sin espacios sobrantes.
    pub list_id: String,
    /// `Auto-Submitted` distinto de `no` (RFC 3834): respuesta automatica, aviso de sistema.
    pub auto_submitted: bool,
    /// `Precedence: bulk | list | junk`.
    pub bulk: bool,
    /// Etiquetas del servidor que sirven para clasificar (Gmail: `CATEGORY_*`, `IMPORTANT`).
    pub labels: Vec<String>,
    /// Lo que dijo el servidor sobre si el remitente es autentico (`Authentication-Results`).
    #[serde(skip_serializing_if = "SenderAuth::is_unknown")]
    pub auth: SenderAuth,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SenderAuth {
    /// No lo dijo, no fue concluyente o el correo se guardo antes de que la app lo mirara.
    #[default]
    Unknown,
    Pass,
    Fail,
}

impl SenderAuth {
    fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphCursor {
    pub link: String,
    pub floor_epoch: i64,
}

impl MailMessage {
    pub fn display_folder(&self) -> &str {
        self.pending_folder_id.as_deref().unwrap_or(&self.folder_id)
    }

    pub fn matches_query(&self, query_lower: &str) -> bool {
        query_lower.is_empty()
            || [&self.subject, &self.sender, &self.to, &self.preview]
                .iter()
                .any(|field| field.to_lowercase().contains(query_lower))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachmentInfo {
    /// Posicion en el mensaje (IMAP) o id del adjunto (Graph).
    pub id: String,
    pub name: String,
    pub size: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageBody {
    pub text: String,
    /// HTML original, con las imagenes incrustadas ya resueltas. `None` en mensajes de texto.
    pub html: Option<String>,
    pub has_remote_images: bool,
    pub attachments: Vec<AttachmentInfo>,
    /// La cita que trae el correo, si es una invitacion o su cancelacion.
    #[serde(default)]
    pub invitation: Option<Invitation>,
    /// Los cuerpos guardados antes de entender las invitaciones no lo llevan.
    #[serde(default)]
    pub invitation_checked: bool,
}

impl MessageBody {
    /// Guardado por una version que no buscaba invitaciones y con un adjunto que puede serlo.
    pub fn may_hide_invitation(&self) -> bool {
        !self.invitation_checked
            && self.attachments.iter().any(|file| {
                let name = file.name.to_ascii_lowercase();
                name.ends_with(".ics") || name.starts_with("adjunto-")
            })
    }
}

/// Cita que llega por correo.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Invitation {
    pub uid: String,
    pub title: String,
    pub start_epoch: Option<i64>,
    pub end_epoch: Option<i64>,
    pub all_day: bool,
    pub location: String,
    pub organizer: String,
    pub organizer_email: String,
    pub recurring: bool,
    /// Quien organiza la ha anulado: no hay nada que contestar.
    pub cancelled: bool,
    /// Lo contestado, como en `EventAttendee::response`; vacio si aun no se ha contestado.
    pub response: String,
    /// Evento de Microsoft al que se refiere; con los demas se busca por `uid`.
    pub event_id: String,
    /// El iCalendar recibido, para contestar por correo o guardarlo en CalDAV.
    pub source: String,
}

/// Lo que se contesta a una invitacion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventResponse {
    Accept,
    Tentative,
    Decline,
}

impl EventResponse {
    pub const ALL: [Self; 3] = [Self::Accept, Self::Tentative, Self::Decline];

    /// Como se guarda en `EventAttendee::response`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Accept => "accepted",
            Self::Tentative => "tentativelyAccepted",
            Self::Decline => "declined",
        }
    }

    pub fn button(self) -> &'static str {
        match self {
            Self::Accept => "Aceptar",
            Self::Tentative => "Quizá",
            Self::Decline => "Rechazar",
        }
    }

    /// Como sigue a «Has…».
    pub fn done(self) -> &'static str {
        match self {
            Self::Accept => "aceptado",
            Self::Tentative => "contestado «quizá»",
            Self::Decline => "rechazado",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.id() == id)
    }
}

/// A que parte de una serie afecta un cambio. En un evento suelto da igual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventScope {
    #[default]
    One,
    Series,
}

/// Solo lo que se ha cambiado de un evento: lo demas ni se manda ni se toca.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventChange {
    pub title: Option<String>,
    pub location: Option<String>,
    pub times: Option<EventTimes>,
    /// La lista entera de invitados tras el cambio: a los nuevos se les invita y a los demas se les avisa.
    pub guests: Option<Vec<EventAttendee>>,
}

/// Hora local, sin zona. El fin, excluido, como en `NewEvent`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EventTimes {
    pub start: chrono::NaiveDateTime,
    pub end: chrono::NaiveDateTime,
    pub all_day: bool,
}

impl EventChange {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    pub start_epoch: Option<i64>,
    /// Fin, excluido. Los eventos de todo el dia acaban a medianoche del dia siguiente.
    pub end_epoch: Option<i64>,
    pub all_day: bool,
    pub time: String,
    pub location: String,
    /// Nombre del calendario, para mostrarlo.
    pub calendar: String,
    /// Cuenta y calendario de origen. Vacios en los eventos locales de la sesion.
    pub account_id: String,
    pub calendar_id: String,
    /// Texto del evento (Graph lo da en texto plano), recortado.
    pub notes: String,
    pub organizer: String,
    pub organizer_email: String,
    pub attendees: Vec<EventAttendee>,
    /// Se puede cambiar y borrar: es propio y el calendario lo permite.
    pub can_edit: bool,
    /// Es una invitacion de otra persona que se puede contestar.
    pub can_respond: bool,
    /// Lo que ha contestado el usuario, con los valores de `EventAttendee::response`.
    pub my_response: String,
    /// Serie a la que pertenece, en Microsoft y Google.
    pub series_id: String,
    /// Enlace de la reunion en linea que declara el servidor (Teams, Skype...).
    pub online_url: String,
    /// Enlace al evento en la web del proveedor.
    pub web_link: String,
    /// Ocurrencia de una serie.
    pub recurring: bool,
    pub cancelled: bool,
    /// `free`, `tentative`, `busy`, `oof` o `workingElsewhere`.
    pub show_as: String,
}

impl CalendarEvent {
    /// Clave unica entre cuentas: dos cuentas pueden compartir el mismo ID de evento.
    pub fn key(&self) -> String {
        format!("{}/{}", self.account_id, self.id)
    }

    pub fn calendar_key(&self) -> String {
        calendar_key(&self.account_id, &self.calendar_id)
    }
}

pub fn calendar_key(account_id: &str, calendar_id: &str) -> String {
    format!("{account_id}/{calendar_id}")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventAttendee {
    pub name: String,
    pub email: String,
    /// `accepted`, `declined`, `tentativelyAccepted`, `none`...
    pub response: String,
    /// `required`, `optional` o `resource`.
    pub kind: String,
}

/// Calendario de una cuenta, tal como lo publica el proveedor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CalendarInfo {
    pub id: String,
    pub account_id: String,
    pub name: String,
    /// `#RRGGBB`, o vacio si el proveedor no le ha dado color.
    pub color: String,
    pub can_edit: bool,
    pub is_default: bool,
}

impl CalendarInfo {
    pub fn key(&self) -> String {
        calendar_key(&self.account_id, &self.id)
    }
}

/// Evento que se va a crear desde el alta rapida. Hora local, sin zona.
#[derive(Clone, Debug, PartialEq)]
pub struct NewEvent {
    pub title: String,
    pub start: chrono::NaiveDateTime,
    /// Fin, excluido. En los de todo el dia, medianoche del dia siguiente al ultimo.
    pub end: chrono::NaiveDateTime,
    pub all_day: bool,
    pub location: String,
    pub notes: String,
    pub recurrence: Option<crate::quick_add::Recurrence>,
}

/// Grupo de calendarios que se muestran juntos.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarSet {
    pub name: String,
    /// Claves `cuenta/calendario`.
    pub calendars: Vec<String>,
}

/// Preferencias del calendario que se guardan en los ajustes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalendarSettings {
    /// Claves `cuenta/calendario` ocultas.
    pub hidden: Vec<String>,
    pub sets: Vec<CalendarSet>,
    /// Conjunto aplicado por ultima vez; vacio si se ha cambiado a mano.
    pub active_set: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    /// Cuenta remitente elegida al crear el borrador o desde el campo De.
    pub from_account_id: String,
    /// Buzón que aportó el correo original en una respuesta o reenvío.
    pub source_account_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<DraftOrigin>,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    /// Texto plano: es lo que se envia como alternativa y lo unico si no hay `body_html`.
    pub body: String,
    pub body_html: String,
    /// `high`, `low` o vacio.
    pub priority: String,
    pub read_receipt: bool,
    /// Avisar cuando el mensaje llegue al buzon de destino.
    pub delivery_receipt: bool,
    /// Reaccion con emoji (formato de Gmail): el correo solo lleva esa reaccion.
    pub reaction: String,
    /// Rutas locales de los archivos adjuntos.
    pub attachments: Vec<String>,
    /// Cabecera Message-ID del mensaje al que se responde.
    pub in_reply_to: String,
    pub references: String,
    /// Id de Graph del mensaje al que se responde, para conservar la conversacion.
    pub reply_to_remote_id: String,
    /// Avisar si nadie responde en estos dias (0: no avisar).
    #[serde(skip_serializing_if = "is_zero")]
    pub remind_days: u32,
    /// Respuesta automatica: se marca para que el otro lado no conteste a su vez (RFC 3834).
    #[serde(skip)]
    pub auto_reply: bool,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftOrigin {
    pub message_key: String,
    pub action: MailAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MailAction {
    Reply,
    Forward,
}

impl MailAction {
    pub fn bit(self) -> u8 {
        match self {
            Self::Reply => 1,
            Self::Forward => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccountProvider {
    Microsoft365,
    Gmail,
    #[default]
    ImapSmtp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailAccount {
    pub id: String,
    /// Nombre en el panel, elegido por el usuario. No cambia el remitente de lo que se envia.
    pub alias: String,
    pub display_name: String,
    pub email: String,
    pub provider: AccountProvider,
    pub remember_credentials: bool,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub username: String,
    pub microsoft_tenant: String,
    pub microsoft_client_id: String,
    /// Buzon compartido de Microsoft 365 (info@, ventas@...): no tiene contrasena propia. `email` es
    /// la direccion del buzon y `username` la persona con permiso que ha iniciado sesion.
    pub shared_mailbox: bool,
    /// Color elegido para la cuenta, como `#RRGGBB`; vacio usa el del proveedor.
    pub color: String,
    /// Logo propio: nombre del archivo en `account-logos` de la carpeta de datos; vacio, la inicial.
    pub logo: String,
    /// Firma de esta cuenta, por su nombre. Vacio: la predeterminada; [`NO_SIGNATURE`]: ninguna.
    pub signature: String,
    /// De donde salen las tareas y el calendario: no tiene por que ser quien da el correo.
    pub tasks_source: ServiceSource,
    pub calendar_source: ServiceSource,
    /// Servidor CalDAV de la cuenta. Vacio: el conocido de su proveedor o el de su dominio.
    pub caldav_url: String,
    /// Vacio: el usuario del correo.
    pub caldav_username: String,
}

/// Quien guarda las tareas o el calendario de una cuenta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceSource {
    /// El del proveedor del correo, si lo tiene.
    #[default]
    Provider,
    CalDav,
    /// Solo en este equipo. Solo para tareas.
    ThisPc,
    None,
}

/// Valor de [`MailAccount::signature`] para enviar sin firma desde esa cuenta.
pub const NO_SIGNATURE: &str = "-";

impl Default for MailAccount {
    fn default() -> Self {
        Self {
            id: String::new(),
            alias: String::new(),
            display_name: String::new(),
            email: String::new(),
            provider: AccountProvider::ImapSmtp,
            remember_credentials: true,
            imap_host: String::new(),
            imap_port: 993,
            smtp_host: String::new(),
            smtp_port: 587,
            username: String::new(),
            microsoft_tenant: "common".to_string(),
            microsoft_client_id: String::new(),
            shared_mailbox: false,
            color: String::new(),
            logo: String::new(),
            signature: String::new(),
            tasks_source: ServiceSource::Provider,
            calendar_source: ServiceSource::Provider,
            caldav_url: String::new(),
            caldav_username: String::new(),
        }
    }
}

impl MailAccount {
    /// Cuenta que se propone al iniciar sesion. En un buzon compartido entra la persona, no el buzon.
    pub fn login_hint(&self) -> &str {
        if self.shared_mailbox { self.username.trim() } else { self.email.trim() }
    }

    /// Usuario de login: la mayoria de servidores aceptan el email si no se indica otro.
    pub fn login_name(&self) -> &str {
        if self.username.trim().is_empty() {
            self.email.trim()
        } else {
            self.username.trim()
        }
    }

    /// Usuario de CalDAV: el suyo o, si no se ha escrito, el del correo.
    pub fn caldav_login(&self) -> &str {
        match self.caldav_username.trim() {
            "" if self.provider == AccountProvider::ImapSmtp => self.login_name(),
            "" => self.email.trim(),
            user => user,
        }
    }

    /// Sus tareas y su calendario salen del mismo sitio que en `other`.
    pub fn same_services(&self, other: &Self) -> bool {
        self.provider == other.provider
            && self.tasks_source == other.tasks_source
            && self.calendar_source == other.calendar_source
            && self.caldav_url == other.caldav_url
            && self.caldav_login() == other.caldav_login()
            && self.imap_host == other.imap_host
            && self.email == other.email
    }

    pub fn uses_caldav(&self) -> bool {
        self.tasks_source == ServiceSource::CalDav || self.calendar_source == ServiceSource::CalDav
    }

    pub fn from_address(&self) -> &str {
        if self.email.trim().is_empty() {
            self.username.trim()
        } else {
            self.email.trim()
        }
    }

    pub fn label(&self) -> String {
        [&self.alias, &self.display_name, &self.email, &self.username]
            .iter()
            .find(|value| !value.trim().is_empty())
            .map(|value| value.trim().to_string())
            .unwrap_or_else(|| "Cuenta sin nombre".to_string())
    }

    pub fn validate(&self) -> Result<(), String> {
        match self.provider {
            AccountProvider::Microsoft365 | AccountProvider::Gmail => {
                if self.shared_mailbox && !is_valid_address(self.email.trim()) {
                    return Err("Escribe la dirección del buzón compartido, por ejemplo info@empresa.com.".to_string());
                }
                crate::connectors::oauth::endpoints(self)?;
            }
            AccountProvider::ImapSmtp => {
                if !is_valid_address(self.from_address()) {
                    return Err("Escribe una dirección de correo válida.".to_string());
                }
                if self.imap_host.trim().is_empty() {
                    return Err("Falta el servidor IMAP.".to_string());
                }
                if self.smtp_host.trim().is_empty() {
                    return Err("Falta el servidor SMTP.".to_string());
                }
                if self.imap_port == 0 || self.smtp_port == 0 {
                    return Err("Los puertos deben ser números entre 1 y 65535.".to_string());
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Signature {
    pub name: String,
    /// Version en texto, para la parte de texto plano del correo.
    pub body: String,
    /// HTML con sus imagenes incrustadas. Compartido: los ajustes se copian en cada render.
    /// Vacio en las firmas creadas antes de admitir HTML.
    pub html: Arc<str>,
    pub is_default: bool,
}

impl Signature {
    pub fn is_empty(&self) -> bool {
        self.body.trim().is_empty() && self.html.trim().is_empty()
    }
}

impl Default for Signature {
    fn default() -> Self {
        Self {
            name: "Firma personal".to_string(),
            body: "Saludos,\n".to_string(),
            html: Arc::from(""),
            is_default: true,
        }
    }
}

pub const DEFAULT_SELECTION_COLOR: &str = "#0F6CBD";

/// Lo que hace deslizar un correo con el dedo hacia un lado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwipeAction {
    #[default]
    None,
    Delete,
    Archive,
    ToggleRead,
    Flag,
}

impl SwipeAction {
    pub const ALL: [Self; 5] = [Self::Delete, Self::Archive, Self::ToggleRead, Self::Flag, Self::None];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Nada",
            Self::Delete => "Eliminar",
            Self::Archive => "Archivar",
            Self::ToggleRead => "Leído/no leído",
            Self::Flag => "Marcar/quitar marca",
        }
    }
}

/// Lista de tareas del proveedor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskList {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskItem {
    pub id: String,
    pub list_id: String,
    pub title: String,
    pub completed: bool,
    /// Fecha de vencimiento, sin hora: To Do y Google Tasks solo guardan el dia.
    pub due: Option<chrono::NaiveDate>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactCard {
    pub id: String,
    pub name: String,
    pub company: String,
    pub emails: Vec<String>,
    pub phones: Vec<String>,
}

/// Respuesta automatica (fuera de la oficina) de una cuenta.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoReply {
    pub enabled: bool,
    /// Lo que va delante del asunto original; vacio: «Respuesta automática».
    pub subject: String,
    pub message: String,
    /// Periodo opcional, `dd/mm/aaaa`; vacio: sin limite.
    pub start: String,
    pub end: String,
    /// Solo a direcciones del mismo dominio que la cuenta (las «internas» de Outlook).
    pub only_my_domain: bool,
    /// Cuando se activaron: no se contesta a lo que llego antes.
    pub enabled_at: i64,
}

/// Regla de la bandeja de entrada: si el correo cumple las condiciones, se hace la accion.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailRule {
    pub id: String,
    /// Cuenta a la que se aplica; vacio: todas.
    pub account_id: String,
    /// Remitentes: direcciones o `@dominio`, separados por comas.
    pub from: String,
    /// El asunto contiene este texto (sin distinguir tildes ni mayusculas).
    pub subject: String,
    pub action: RuleAction,
    pub mark_read: bool,
    pub enabled: bool,
    /// Se aplica al correo que llega despues; al que ya estaba, con Aplicar ahora.
    pub created: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleAction {
    #[default]
    Junk,
    Trash,
    Archive,
    /// Por nombre, para que valga en cualquier cuenta que tenga esa carpeta.
    Folder(String),
    Keep,
}

/// Texto reutilizable al redactar. Admite {nombre}, {mi_nombre} y {fecha}.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MailTemplate {
    pub name: String,
    /// Se pone si el correo aun no tiene asunto.
    pub subject: String,
    /// HTML del cuerpo; vacio si se guardo sin el editor HTML.
    pub html: String,
    /// Version en texto, para el redactor sin HTML.
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub accounts: Vec<MailAccount>,
    pub signatures: Vec<Signature>,
    pub templates: Vec<MailTemplate>,
    pub rules: Vec<MailRule>,
    /// Por id de cuenta.
    pub auto_replies: std::collections::BTreeMap<String, AutoReply>,
    pub default_signature_name: String,
    pub background_sync: bool,
    /// Al cerrar la ventana la app sigue sincronizando y avisando, con su icono junto al reloj.
    pub keep_running: bool,
    /// Ya se ha contado, la primera vez que se cerro la ventana.
    pub keep_running_explained: bool,
    /// Muestra y redacta en HTML con WebView2. Sin el, el motor no llega a cargarse.
    pub html_view: bool,
    /// Subraya las faltas al redactar, con los diccionarios de Windows.
    pub spellcheck: bool,
    /// Color del correo seleccionado, como `#RRGGBB`.
    pub selection_color: String,
    /// Segundos para deshacer un envio, como en Outlook. 0: se envia al momento.
    pub undo_send_seconds: u32,
    pub swipe_left: SwipeAction,
    pub swipe_right: SwipeAction,
    /// Busca en Gravatar la foto de quien no la tiene en tus contactos. Envía a Gravatar un
    /// resumen (hash) de su dirección, así que está desactivado por defecto.
    pub gravatar_photos: bool,
    /// Aviso de Windows al llegar correo nuevo a la bandeja de entrada.
    pub notify_mail: bool,
    /// Avisos de citas (15 minutos antes) y de las tareas del dia.
    pub notify_reminders: bool,
    /// Numero de no leidos sobre el icono de la barra de tareas.
    pub taskbar_badge: bool,
    /// Los avisos de Windows suenan.
    pub notify_sound: bool,
    /// Ultimas busquedas, la mas reciente primero.
    pub recent_searches: Vec<String>,
    /// "Organizar por": `date`, `sender` o `subject`.
    pub sort_by: String,
    pub sort_reverse: bool,
    /// Filas de una sola linea, sin la vista previa.
    pub compact_list: bool,
    pub hide_folder_pane: bool,
    /// Anchos elegidos al arrastrar los divisores; sin valor, los de siempre (`layout`).
    pub folders_width: Option<f64>,
    pub list_width: Option<f64>,
    /// La cinta enseña solo sus pestanas hasta pulsar una, como en Office.
    pub ribbon_tabs_only: bool,
    /// Imagen de fondo: una de `backdrop::PRESETS`, `propia:archivo` o vacio.
    pub background: String,
    /// Cuanto se ve el fondo, de 5 a 100.
    pub background_strength: u32,
    /// Las tarjetas (lista, resumen, carpetas) dejan ver el fondo.
    pub background_through_cards: bool,
    /// Panel "Mi dia" junto al lector, con la agenda del dia.
    pub show_my_day: bool,
    /// Cuenta elegida en la barra de cuentas; vacio muestra todas.
    pub focused_account: String,
    /// Intelligence: proveedor, modelos y limites. Desactivada por defecto. Sin claves.
    pub ai: crate::intelligence::AiSettings,
    /// Bandeja inteligente: activada y vistas (Split Inbox).
    pub smart_inbox: crate::intelligence::smart_inbox::views::SmartInboxSettings,
    /// Calendarios ocultos y conjuntos de calendarios.
    pub calendar: CalendarSettings,
    /// Lo que ya se ha quitado del resumen de correo, por id de cuenta.
    pub digest: std::collections::BTreeMap<String, DigestMarks>,
    /// Correos con aviso de estafa que el usuario ha dado por buenos (`store::scam`).
    pub scam_cleared: Vec<String>,
    /// Briefing diario: si sale solo, desde que hora y el ultimo dia que salio (`2026-12-17`).
    pub briefing_daily: bool,
    pub briefing_hour: u32,
    pub briefing_shown: String,
}

/// Hasta que fecha se ha vaciado cada contador del resumen, y los correos quitados uno a uno.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DigestMarks {
    pub recent_until: i64,
    pub replies_until: i64,
    pub review_until: i64,
    pub done: Vec<String>,
}

/// Colores para distinguir las cuentas, los mismos tonos que usa Outlook.
pub const ACCOUNT_COLORS: [(&str, &str); 10] = [
    ("Azul", "#0F6CBD"),
    ("Verde", "#107C10"),
    ("Turquesa", "#038387"),
    ("Morado", "#8764B8"),
    ("Rosa", "#C239B3"),
    ("Rojo", "#C42B1C"),
    ("Naranja", "#CA5010"),
    ("Amarillo", "#986F0B"),
    ("Marrón", "#8E562E"),
    ("Gris", "#5C5C5C"),
];

impl Default for UserSettings {
    fn default() -> Self {
        let signature = Signature::default();
        Self {
            accounts: Vec::new(),
            default_signature_name: signature.name.clone(),
            signatures: vec![signature],
            templates: Vec::new(),
            rules: Vec::new(),
            auto_replies: Default::default(),
            background_sync: true,
            keep_running: true,
            keep_running_explained: false,
            html_view: true,
            spellcheck: true,
            selection_color: DEFAULT_SELECTION_COLOR.to_string(),
            undo_send_seconds: 5,
            swipe_left: SwipeAction::Delete,
            swipe_right: SwipeAction::Archive,
            gravatar_photos: false,
            notify_mail: true,
            notify_reminders: true,
            taskbar_badge: true,
            notify_sound: true,
            recent_searches: Vec::new(),
            sort_by: "date".to_string(),
            sort_reverse: false,
            compact_list: false,
            hide_folder_pane: false,
            folders_width: None,
            list_width: None,
            ribbon_tabs_only: false,
            background: "pulse".to_string(),
            background_strength: 35,
            background_through_cards: true,
            show_my_day: false,
            focused_account: String::new(),
            ai: crate::intelligence::AiSettings::default(),
            smart_inbox: Default::default(),
            calendar: CalendarSettings::default(),
            digest: Default::default(),
            scam_cleared: Vec::new(),
            briefing_daily: true,
            briefing_hour: 7,
            briefing_shown: String::new(),
        }
    }
}

impl UserSettings {
    /// Firma con la que escribe una cuenta: la suya, o la predeterminada si no tiene una propia.
    pub fn signature_for(&self, account_id: &str) -> Signature {
        let chosen = self.accounts.iter().find(|account| account.id == account_id).map(|account| account.signature.as_str());
        match chosen {
            // `Signature::default()` trae un "Saludos," de ejemplo: aqui no debe haber nada.
            Some(NO_SIGNATURE) => Signature { name: String::new(), body: String::new(), html: Arc::from(""), is_default: false },
            Some(name) if !name.is_empty() => self
                .signatures
                .iter()
                .find(|signature| signature.name == name)
                .cloned()
                .unwrap_or_else(|| self.default_signature()),
            _ => self.default_signature(),
        }
    }

    pub fn default_signature(&self) -> Signature {
        self.signatures
            .iter()
            .find(|signature| signature.name == self.default_signature_name)
            .or_else(|| self.signatures.iter().find(|signature| signature.is_default))
            .or_else(|| self.signatures.first())
            .cloned()
            .unwrap_or_default()
    }
}

impl Draft {
    pub fn is_dirty(&self) -> bool {
        !self.to.trim().is_empty()
            || !self.cc.trim().is_empty()
            || !self.bcc.trim().is_empty()
            || !self.subject.trim().is_empty()
            || !self.body.trim().is_empty()
            || self.has_inline_image()
            || !self.attachments.is_empty()
    }

    /// Un cuerpo con solo una imagen no tiene texto, pero tampoco esta vacio.
    pub fn has_inline_image(&self) -> bool {
        self.body_html.contains("<img")
    }

    fn recipients(&self) -> Vec<String> {
        [&self.to, &self.cc, &self.bcc].into_iter().flat_map(|field| parse_recipients(field)).collect()
    }

    /// Exige al menos un destinatario (en Para, CC o CCO) y que todos sean validos.
    pub fn recipient_valid(&self) -> bool {
        !self.recipients().is_empty() && self.invalid_recipients().is_empty()
    }

    pub fn invalid_recipients(&self) -> Vec<String> {
        self.recipients()
            .into_iter()
            .filter(|recipient| !is_valid_address(recipient_address(recipient)))
            .collect()
    }

    pub fn subject_valid(&self) -> bool {
        !self.subject.trim().is_empty()
    }

    /// Lo que conviene avisar antes de enviar, o `None` si esta completo.
    pub fn send_problem(&self) -> Option<SendProblem> {
        if self.recipients().is_empty() {
            return Some(if self.subject_valid() { SendProblem::NoRecipient } else { SendProblem::NoRecipientNorSubject });
        }
        let invalid = self.invalid_recipients();
        if !invalid.is_empty() {
            return Some(SendProblem::InvalidRecipients(invalid));
        }
        (!self.subject_valid()).then_some(SendProblem::NoSubject)
    }
}

/// Motivo del aviso emergente al pulsar Enviar.
#[derive(Clone, Debug, PartialEq)]
pub enum SendProblem {
    NoRecipient,
    NoRecipientNorSubject,
    InvalidRecipients(Vec<String>),
    NoSubject,
    MissingAttachment,
}

impl SendProblem {
    pub fn title(&self) -> &'static str {
        match self {
            Self::NoRecipient => "Falta el destinatario",
            Self::NoRecipientNorSubject => "Faltan el destinatario y el asunto",
            Self::InvalidRecipients(_) => "Revisa los destinatarios",
            Self::NoSubject => "Falta el asunto",
            Self::MissingAttachment => "¿Falta un adjunto?",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::NoRecipient => "Escribe al menos una dirección en Para, CC o CCO.".to_string(),
            Self::NoRecipientNorSubject => {
                "Escribe al menos una dirección en Para, CC o CCO, y un asunto para el mensaje.".to_string()
            }
            Self::InvalidRecipients(list) => format!("Estas direcciones no son válidas: {}", list.join("; ")),
            Self::NoSubject => "El mensaje no tiene asunto. ¿Quieres enviarlo de todos modos?".to_string(),
            Self::MissingAttachment => "El texto menciona un adjunto. ¿Quieres enviar el mensaje así?".into(),
        }
    }

    /// Sin asunto se puede enviar; sin destinatario valido, no.
    pub fn can_force(&self) -> bool {
        matches!(self, Self::NoSubject | Self::MissingAttachment)
    }
}

/// Divide una lista de destinatarios por comas o punto y coma, respetando comillas y `<...>`.
pub fn parse_recipients(value: &str) -> Vec<String> {
    let mut recipients = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut in_angle = false;

    for ch in value.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            '<' if !in_quotes => {
                in_angle = true;
                current.push(ch);
            }
            '>' if !in_quotes => {
                in_angle = false;
                current.push(ch);
            }
            ',' | ';' if !in_quotes && !in_angle => {
                recipients.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    recipients.push(current);

    recipients
        .into_iter()
        .map(|recipient| recipient.trim().to_string())
        .filter(|recipient| !recipient.is_empty())
        .collect()
}

/// Extrae `a@b.c` de `Nombre <a@b.c>`.
pub fn recipient_address(recipient: &str) -> &str {
    let recipient = recipient.trim();
    match (recipient.rfind('<'), recipient.rfind('>')) {
        (Some(start), Some(end)) if start < end => recipient[start + 1..end].trim(),
        _ => recipient,
    }
}

/// Extrae `Nombre` de `"Nombre" <a@b.c>`; vacio si no hay nombre.
pub fn recipient_name(recipient: &str) -> &str {
    let recipient = recipient.trim();
    match recipient.rfind('<') {
        Some(start) => recipient[..start].trim().trim_matches('"').trim(),
        None => "",
    }
}

pub fn is_valid_address(address: &str) -> bool {
    let address = address.trim();
    if address.chars().any(char::is_whitespace) {
        return false;
    }
    let mut parts = address.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_recipients_handles_names_quotes_and_separators() {
        let parsed = parse_recipients("Ana <ana@a.com>, \"Ruiz, Marta\" <m@b.es>; pepe@c.org ,");
        assert_eq!(
            parsed,
            vec!["Ana <ana@a.com>", "\"Ruiz, Marta\" <m@b.es>", "pepe@c.org"]
        );
        assert_eq!(recipient_address(&parsed[1]), "m@b.es");
        assert_eq!(recipient_name(&parsed[1]), "Ruiz, Marta");
        assert_eq!(recipient_name(&parsed[2]), "");
    }

    #[test]
    fn draft_requires_valid_recipients_in_every_field() {
        let mut draft = Draft {
            to: "a@b.com, c@d.es".to_string(),
            subject: "Hola".to_string(),
            ..Draft::default()
        };
        assert!(draft.recipient_valid());
        draft.cc = "no-es-correo".to_string();
        assert!(!draft.recipient_valid());
        draft.cc = String::new();
        draft.to = "a@b".to_string();
        assert!(!draft.recipient_valid());
    }

    #[test]
    fn missing_fields_are_named_before_sending() {
        let mut draft = Draft::default();
        assert_eq!(draft.send_problem(), Some(SendProblem::NoRecipientNorSubject));
        draft.subject = "Hola".to_string();
        assert_eq!(draft.send_problem(), Some(SendProblem::NoRecipient));
        draft.to = "a@b.com; mal".to_string();
        let problem = draft.send_problem().expect("aviso");
        assert!(problem.text().ends_with(": mal") && !problem.can_force());
        draft.to = String::new();
        draft.bcc = "a@b.com".to_string();
        assert_eq!(draft.send_problem(), None, "basta con CCO");
        draft.subject = "  ".to_string();
        assert!(draft.send_problem().expect("aviso").can_force());
    }

    #[test]
    fn imap_account_needs_servers_and_address() {
        let mut account = MailAccount {
            email: "a@b.com".to_string(),
            imap_host: "imap.b.com".to_string(),
            smtp_host: "smtp.b.com".to_string(),
            ..MailAccount::default()
        };
        assert!(account.validate().is_ok());
        assert_eq!(account.login_name(), "a@b.com");
        account.imap_host.clear();
        assert!(account.validate().is_err());
    }

    #[test]
    fn microsoft_account_only_needs_client_id() {
        let account = MailAccount {
            provider: AccountProvider::Microsoft365,
            microsoft_client_id: "abc".to_string(),
            ..MailAccount::default()
        };
        assert!(account.validate().is_ok());
    }

    #[test]
    fn settings_from_older_versions_keep_accounts() {
        // Formato de la version anterior: sin background_sync ni remember_credentials.
        let old = r#"{"accounts":[{"id":"account-1","display_name":"","email":"a@b.com",
            "provider":"ImapSmtp","imap_host":"i","imap_port":993,"smtp_host":"s","smtp_port":465,
            "username":"","microsoft_tenant":"common","microsoft_client_id":""}],
            "signatures":[],"default_signature_name":"x"}"#;
        let settings: UserSettings = serde_json::from_str(old).expect("settings antiguos");
        assert_eq!(settings.accounts[0].smtp_port, 465);
        assert!(settings.background_sync);
        assert!(settings.html_view, "las instalaciones anteriores pasan a ver HTML");
    }
}
