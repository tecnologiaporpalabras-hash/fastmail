//! Estado de la app y operaciones en segundo plano.
//!
//! La interfaz solo dibuja una copia del estado y llama a estas funciones. La red y el disco van
//! en hilos propios, que modifican el estado con `mutate`, de modo que la UI nunca se bloquea.

pub mod activity;
pub mod ai;
pub mod briefing;
pub mod calendar;
pub mod digest;
pub mod event_edit;
pub mod ics;
pub mod toast_actions;
mod background;
pub mod mail_search;
pub mod moves;
pub mod smart;
pub mod semantic;
pub mod interest;
pub mod later;
pub mod templates;
mod rule_words;
pub mod rules;
pub mod scam;
pub mod spam;
pub mod auto_reply;
pub mod threads;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_reactor::AsyncSetState;

use crate::connectors::{self, graph};
pub use calendar::{
    calendar_step, calendar_today, load_calendar, open_calendar_day, refresh_calendar, select_calendar_day, select_event,
    set_calendar_mode, toggle_calendar_tasks,
};
use crate::model::{
    AccountProvider, AppPage, CalendarEvent, ContactCard, Draft, FolderRole, GraphCursor, MailAccount, MailFolder,
    MailMessage, MessageBody, SendProblem, Signature, SwipeAction, TaskItem, TaskList, UserSettings,
};
use crate::planner::{self, CalendarMode};
use crate::notify;
use crate::presets;
use crate::services::{self, PAGE_SIZE, normalize_newlines};
use crate::storage;

/// El HTML ocupa mucho mas que el texto, y volver a pedir un mensaje apenas cuesta.
const MAX_BODIES_IN_MEMORY: usize = 20;
/// Tope de una imagen pegada en el cuerpo. Un archivo mayor debe ir como adjunto.
const MAX_INSERTED_IMAGE_BYTES: u64 = 3 * 1024 * 1024;
/// Una firma viaja en cada correo: una imagen de varios MB deberia ser un adjunto.
const MAX_SIGNATURE_IMAGE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SIGNATURE_BYTES: usize = 4 * 1024 * 1024;
static CACHE_WRITE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub severity: Severity,
    pub text: String,
}

impl Notice {
    pub fn new(severity: Severity, text: impl Into<String>) -> Self {
        Self { severity, text: text.into() }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountMail {
    pub folders: Vec<MailFolder>,
    pub messages: Vec<MailMessage>,
    pub graph_cursors: HashMap<String, GraphCursor>,
    pub pending_moves: Vec<storage::mail_db::moves::PendingMove>,
    pub syncing: bool,
    pub synced_once: bool,
    /// Cuando termino bien la ultima sincronizacion.
    pub synced_at: Option<i64>,
    pub loading_more: bool,
    /// Los datos de la cuenta cambiaron durante una sincronizacion: hay que repetirla al acabar.
    pub resync_pending: bool,
    /// Ultimo fallo de sincronizacion: se sigue mostrando lo que hay en cache.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BodyState {
    Loading,
    /// Compartido: el estado se copia en cada render y un HTML puede ocupar varios MB.
    Loaded(Arc<MessageBody>),
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposeState {
    pub open: bool,
    pub sending: bool,
    /// Envio en espera: hasta este momento aun se puede deshacer.
    pub undo_deadline: Option<Instant>,
    pub draft: Draft,
    pub confirm_discard: bool,
    /// Lo que falta para enviar, en el aviso emergente.
    pub send_problem: Option<SendProblem>,
    pub send_dialog: bool,
    /// Respuesta o reenvio a la espera de confirmar que reemplace el borrador actual.
    pub pending_replacement: Option<Draft>,
    /// Sube cuando el borrador se sustituye desde fuera del editor, que entonces debe recargarse.
    pub generation: u64,
    pub ribbon_tab: RibbonTab,
    pub show_bcc: bool,
    /// Vinculo que se esta escribiendo en la fila del ribbon.
    pub link_prompt: Option<String>,
    pub pending_insert: Option<String>,
    pub format: EditorFormat,
    pub font: String,
    pub font_size: String,
    /// La redaccion esta en su propia ventana y la principal sigue mostrando el lector.
    pub popped: bool,
    /// Lo que va antes de la direccion que se esta escribiendo, para que elegir una sugerencia
    /// solo sustituya esa ultima direccion.
    pub address_anchor: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RibbonTab {
    #[default]
    Message,
    Insert,
    Options,
    TextFormat,
}

/// Pestana de la cinta de Correo. Archivo abre la vista de cuentas que tapa la lista y el lector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MailTab {
    File,
    #[default]
    Home,
    SendReceive,
    View,
    Help,
}

/// Pestana del panel del buscador.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchTab {
    #[default]
    All,
    Mail,
    Files,
    Contacts,
}

/// Dialogos de la pestana Ayuda.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpDialog {
    Help,
    News,
    About,
}

const RECENT_SEARCHES: usize = 6;

/// Formato en el cursor del editor, para resaltar los botones N, K y S.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditorFormat {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountForm {
    pub account: MailAccount,
    pub imap_port: String,
    pub smtp_port: String,
    pub password: String,
    /// Solo si el servidor CalDAV no usa la del correo.
    pub caldav_password: String,
    pub is_new: bool,
    pub testing: bool,
    pub confirm_delete: bool,
    pub status: Option<Notice>,
    /// Tipo de cuenta pedido al crear el formulario: se recupera si el email deja de ser de un
    /// proveedor conocido.
    pub chosen_provider: AccountProvider,
    /// La cuenta se acaba de guardar: el resultado de su sincronizacion se muestra en el formulario.
    pub awaiting_first_sync: bool,
    /// Se esta eligiendo proveedor para una cuenta nueva: aun no hay formulario que rellenar.
    pub picking: bool,
    /// Servidores fijados al elegir Gmail o iCloud: el email no los cambia, porque puede ser de un
    /// dominio propio alojado alli.
    pub pinned_hosts: bool,
}

impl AccountForm {
    fn for_account(account: MailAccount, is_new: bool) -> Self {
        Self {
            imap_port: account.imap_port.to_string(),
            smtp_port: account.smtp_port.to_string(),
            chosen_provider: account.provider,
            account,
            is_new,
            ..Self::default()
        }
    }

    /// Cuenta con los puertos del formulario, o un error si no son numeros validos.
    fn resolved_account(&self) -> Result<MailAccount, String> {
        let mut account = self.account.clone();
        account.display_name = account.display_name.trim().to_string();
        account.email = account.email.trim().to_string();
        account.username = account.username.trim().to_string();
        account.imap_host = account.imap_host.trim().to_string();
        account.smtp_host = account.smtp_host.trim().to_string();
        account.caldav_url = account.caldav_url.trim().to_string();
        account.caldav_username = account.caldav_username.trim().to_string();
        if account.uses_caldav() {
            connectors::caldav::server_for(&account)?;
        }
        if account.provider == AccountProvider::ImapSmtp {
            account.imap_port = self
                .imap_port
                .trim()
                .parse()
                .map_err(|_| "El puerto IMAP debe ser un número entre 1 y 65535.".to_string())?;
            account.smtp_port = self
                .smtp_port
                .trim()
                .parse()
                .map_err(|_| "El puerto SMTP debe ser un número entre 1 y 65535.".to_string())?;
        }
        account.validate()?;
        Ok(account)
    }
}

/// Inicio de sesion en curso en el navegador.
#[derive(Clone, Debug, PartialEq)]
pub struct WebLogin {
    pub account_id: String,
    pub provider: &'static str,
    pub url: String,
}

/// Opciones de la pantalla de anadir cuenta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddAccountKind {
    Gmail,
    Icloud,
    Outlook,
    Microsoft365,
    /// Buzon comun de una empresa (info@, ventas@...) al que se entra con la cuenta propia.
    SharedMailbox,
    Other,
}

/// El inicio de sesion de Google solo se ofrece a sus usuarios de prueba: mientras Google no
/// verifique la app, Gmail entra por IMAP con contrasena de aplicacion. Se activa con
/// `FLUENT_MAIL_GOOGLE_SIGN_IN=1` (y el Client ID integrado).
pub fn google_sign_in_enabled() -> bool {
    std::env::var("FLUENT_MAIL_GOOGLE_SIGN_IN").is_ok_and(|value| value.trim() == "1")
        && connectors::oauth::has_builtin_client(AccountProvider::Gmail)
}

/// Tareas y contactos de una cuenta. Se piden al abrir su pantalla y no se guardan en disco.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountPim {
    pub loading: bool,
    pub loaded: bool,
    /// La sesion es anterior a estos permisos: hay que volver a iniciarla.
    pub needs_consent: bool,
    pub error: Option<String>,
    pub lists: Vec<TaskList>,
    pub tasks: Vec<TaskItem>,
    /// Compartidos: el estado se copia en cada cambio y puede haber miles.
    pub contacts: Arc<Vec<ContactCard>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountRename {
    pub account_id: String,
    pub text: String,
}

/// Lo que se ve en Tareas: como en Todoist, las proximas por fecha, las de hoy o una lista.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TaskView {
    #[default]
    Upcoming,
    Today,
    List { account_id: String, list_id: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskTarget {
    pub account_id: String,
    pub list_id: String,
    pub label: String,
}

const MAX_VISIBLE_CONTACTS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppState {
    pub page: AppPage,
    /// La ventana principal esta escondida y la app sigue junto al reloj.
    pub hidden: bool,
    /// Se inicia con Windows. Lo dice Windows, no los ajustes.
    pub starts_with_windows: bool,
    pub settings: UserSettings,
    pub selected_account_id: String,
    pub selected_folder_id: String,
    pub unified_inbox: bool,
    pub mail: HashMap<String, AccountMail>,
    pub sent_activity: HashMap<String, Arc<HashMap<String, u8>>>,
    pub collapsed_account_ids: Vec<String>,
    pub selected_message_id: Option<String>,
    /// Correo que se abrio solo al quitar el anterior. Sigue sin leer hasta pasar a otro, como en Outlook.
    pub opened_by_removal: Option<(String, String)>,
    pub thread_open: bool,
    pub thread_lookup: Option<threads::ThreadLookup>,
    pub external_mail: Option<Arc<(MailMessage, MessageBody)>>,
    pub bodies: HashMap<String, BodyState>,
    /// Mensajes en los que se han permitido las imagenes remotas, solo durante esta sesion.
    pub show_images_for: Vec<String>,
    /// Comprobacion de estafas de los correos abiertos, por la misma clave que `bodies`.
    pub scam: HashMap<String, scam::Check>,
    pub query: String,
    pub mail_tab: MailTab,
    /// Con solo las pestanas a la vista, la cinta esta desplegada tras pulsar una.
    pub ribbon_peek: bool,
    /// Carpetas abiertas por encima de la lista, cuando no caben en su columna.
    pub folders_open: bool,
    /// Panel del buscador desplegado bajo la barra de titulo.
    pub search_open: bool,
    pub search_tab: SearchTab,
    pub indexed_search: Option<mail_search::IndexedSearch>,
    pub server_search: Option<mail_search::ServerSearch>,
    /// Tras pulsar Intro, la lista muestra lo encontrado en todas las carpetas y cuentas (lo
    /// descargado y lo que devuelve el servidor), como Outlook. Si no, solo filtra la carpeta.
    pub search_everywhere: bool,
    pub pending_move_detail: Option<(String, i64)>,
    pub list_filter: services::ListFilter,
    /// Pospuestos, envios programados y correos que esperan respuesta.
    pub later: later::Later,
    pub rule_form: rules::RuleForm,
    /// Regla sin activar y el correo que cogeria.
    pub rule_preview: Option<rules::RulePreview>,
    /// Aviso dentro de la tarjeta de reglas, para que se vea junto a lo que se ha pulsado.
    pub rule_notice: Option<Notice>,
    /// Cuenta cuya respuesta automatica se edita en Configuración.
    pub auto_reply_account: String,
    pub auto_reply_notice: Option<Notice>,
    /// Sube cada vez que se rechaza activarlas: redibuja el interruptor apagado.
    pub auto_reply_refused: u32,
    /// Seccion abierta en Configuración.
    pub settings_section: SettingsSection,
    /// Texto del buscador de Configuración.
    pub settings_query: String,
    /// Trabajar sin conexion: no se sincroniza ni se envia hasta desactivarlo. Solo esta sesion.
    pub offline: bool,
    pub help_dialog: Option<HelpDialog>,
    /// Texto de "Buscar personas" de la cinta.
    pub people_query: String,
    pub visible_count: usize,
    pub category_filter: String,
    pub selection_mode: bool,
    /// Correos marcados en modo seleccion: cuenta y mensaje (la bandeja unificada mezcla cuentas).
    pub checked: Vec<(String, String)>,
    /// Ultimo correo marcado o abierto: Mayus+clic marca desde el hasta el pulsado.
    pub selection_anchor: Option<(String, String)>,
    pub confirm_permanent_delete: Vec<String>,
    pub confirm_delete_account_id: String,
    pub notice: Option<Notice>,
    pub compose: ComposeState,
    pub form: AccountForm,
    pub web_login: Option<WebLogin>,
    pub calendar_events: Vec<CalendarEvent>,
    pub calendar_loading: bool,
    pub calendar_notice: Option<Notice>,
    pub calendar_mode: CalendarMode,
    /// Dia de referencia de la vista. `None` es hoy.
    pub calendar_day: Option<chrono::NaiveDate>,
    /// Dias cuyos eventos ya estan en `calendar_events`, el ultimo excluido.
    pub calendar_range: Option<(chrono::NaiveDate, chrono::NaiveDate)>,
    pub selected_event: Option<String>,
    /// El calendario oculta las tareas con fecha (por defecto se ven).
    pub calendar_hide_tasks: bool,
    pub local_events: Vec<CalendarEvent>,
    /// Calendarios, conjuntos y alta rapida.
    pub cal: calendar::CalendarUi,
    pub signature_name: String,
    /// Firma en edicion, como HTML. El editor la recarga cuando sube `signature_generation`.
    pub signature_html: Arc<str>,
    pub signature_generation: u64,
    /// Se esta editando el codigo HTML en lugar del resultado.
    pub signature_source: bool,
    pub signature_notice: Option<Notice>,
    pub cache_summary: String,
    pub settings_notice: Option<Notice>,
    pub pim: HashMap<String, AccountPim>,
    pub pim_notice: Option<Notice>,
    pub new_task_title: String,
    pub task_target: usize,
    pub task_view: TaskView,
    /// Posicion en `planner::DUE_CHOICES` de la fecha de la tarea nueva.
    pub new_task_due: usize,
    pub show_completed_tasks: bool,
    pub contact_query: String,
    pub selected_contact: Option<String>,
    pub rename: Option<AccountRename>,
    pub color_picker_open: bool,
    /// Pantalla a la que volver cuando termine un inicio de sesion para dar permisos.
    pub return_page: Option<AppPage>,
    /// Tarjeta de la persona sobre la que esta el puntero, como la de Outlook.
    pub person_card: Option<PersonCard>,
    /// Foto ya resuelta de cada direccion (en minusculas); `None` si no tiene.
    pub photo_uris: HashMap<String, Option<String>>,
    pub ai: ai::AiState,
    pub digest: digest::DigestState,
    pub briefing: briefing::BriefingUi,
    pub smart: smart::SmartState,
    pub semantic: semantic::SemanticState,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PersonCard {
    pub name: String,
    pub email: String,
    pub company: String,
    pub phones: Vec<String>,
    /// Fijada con la chincheta: no se cierra al apartar el puntero.
    pub pinned: bool,
    pub copied: bool,
}

impl AppState {
    /// Foto conocida de una direccion.
    pub fn photo_for(&self, email: &str) -> Option<String> {
        self.photo_uris.get(&crate::photos::normalize_email(email)).cloned().flatten()
    }

    /// Contacto sincronizado con esa direccion, con la cuenta que lo trae.
    fn contact_with_email(&self, email: &str) -> Option<(String, ContactCard)> {
        let email = crate::photos::normalize_email(email);
        self.settings.accounts.iter().find_map(|account| {
            let pim = self.pim.get(&account.id)?;
            pim.contacts
                .iter()
                .find(|contact| contact.emails.iter().any(|known| crate::photos::normalize_email(known) == email))
                .map(|contact| (account.id.clone(), contact.clone()))
        })
    }

    fn person_card_for(&self, person: &str) -> Option<PersonCard> {
        let email = crate::model::recipient_address(person).trim().to_string();
        if !crate::model::is_valid_address(&email) {
            return None;
        }
        let mut card = PersonCard {
            name: crate::model::recipient_name(person).to_string(),
            email: email.clone(),
            ..PersonCard::default()
        };
        if let Some((_, contact)) = self.contact_with_email(&email) {
            if card.name.is_empty() {
                card.name = contact.name;
            }
            card.company = contact.company;
            card.phones = contact.phones;
        }
        if card.name.is_empty() {
            card.name = services::sender_display_name(person);
        }
        Some(card)
    }
}

impl AppState {
    pub fn calendar_day(&self) -> chrono::NaiveDate {
        self.calendar_day.unwrap_or_else(|| chrono::Local::now().date_naive())
    }

    /// Lista donde se crea la tarea nueva: la abierta o la elegida en el selector.
    pub fn new_task_target(&self) -> Option<TaskTarget> {
        let targets = self.task_targets();
        if let TaskView::List { account_id, list_id } = &self.task_view
            && let Some(target) = targets.iter().find(|target| &target.account_id == account_id && &target.list_id == list_id)
        {
            return Some(target.clone());
        }
        targets.get(self.task_target).or(targets.first()).cloned()
    }

    /// Listas en las que se puede crear una tarea, en el orden de las cuentas.
    pub fn task_targets(&self) -> Vec<TaskTarget> {
        let mut targets = Vec::new();
        for account in &self.settings.accounts {
            for list in self.pim.get(&account.id).map_or(&[][..], |pim| &pim.lists) {
                targets.push(TaskTarget {
                    account_id: account.id.clone(),
                    list_id: list.id.clone(),
                    label: format!("{} ({})", list.name, account.label()),
                });
            }
        }
        targets
    }

    /// Contactos que coinciden con la busqueda, por nombre, y cuantos hay en total: mostrarlos
    /// todos a la vez seria muy lento, porque la lista no esta virtualizada.
    pub fn visible_contacts(&self) -> (Vec<ContactCard>, usize) {
        let query = self.contact_query.trim().to_lowercase();
        let matches = |contact: &&ContactCard| {
            query.is_empty()
                || contact.name.to_lowercase().contains(&query)
                || contact.company.to_lowercase().contains(&query)
                || contact.emails.iter().any(|email| email.to_lowercase().contains(&query))
        };
        let mut found: Vec<&ContactCard> = self
            .settings
            .accounts
            .iter()
            .filter_map(|account| self.pim.get(&account.id))
            .flat_map(|pim| pim.contacts.iter())
            .filter(matches)
            .collect();
        found.sort_by_cached_key(|contact| contact_sort_key(contact));
        let total = found.len();
        (found.into_iter().take(MAX_VISIBLE_CONTACTS).cloned().collect(), total)
    }

    /// No leidos de las bandejas de entrada de todas las cuentas, para la barra de tareas.
    pub fn inbox_unread(&self) -> u32 {
        self.settings
            .accounts
            .iter()
            .filter_map(|account| self.mail.get(&account.id))
            .filter_map(|mail| Some(mail.displayed_unread(services::folder_with_role(&mail.folders, FolderRole::Inbox)?)))
            .sum()
    }

    pub fn selected_account(&self) -> Option<&MailAccount> {
        self.settings
            .accounts
            .iter()
            .find(|account| account.id == self.selected_account_id)
    }

    pub fn selected_mail(&self) -> Option<&AccountMail> {
        self.mail.get(&self.selected_account_id)
    }

    /// Un correo concreto de cualquier cuenta, para las ventanas que lo muestran aparte.
    pub fn find_message(&self, account_id: &str, message_id: &str) -> Option<&MailMessage> {
        self.mail.get(account_id)?.messages.iter().find(|message| message.id == message_id)
    }

    pub fn selected_folder(&self) -> Option<&MailFolder> {
        self.selected_mail()?
            .folders
            .iter()
            .find(|folder| folder.id == self.selected_folder_id)
    }

    /// Prioritarios/Otros solo existe en la bandeja de entrada de cuentas Microsoft.
    pub fn category_filter_active(&self) -> bool {
        self.selected_account()
            .is_some_and(|account| account.provider == AccountProvider::Microsoft365 && !account.shared_mailbox)
            && self
                .selected_folder()
                .is_some_and(|folder| folder.role == FolderRole::Inbox)
    }

    pub fn current_page(&self) -> services::MailPage {
        let Some(mail) = self.selected_mail() else {
            return services::MailPage::default();
        };
        let indexed = self.indexed_search.as_ref().filter(|search| search.query == self.query)
            .and_then(|search| search.result.as_ref().ok());
        let ids = indexed.map(|results| results.iter().filter(|hit| {
            hit.account_id == self.selected_account_id
        }).map(|hit| hit.message.id.as_str()).collect::<HashSet<_>>());
        let query = if ids.is_some() { "" } else { &self.query };
        let now = later::now_epoch();
        let snoozed_view = self.list_filter == services::ListFilter::Snoozed;
        // El filtro se aplica aqui, con el correo abierto a la vista (ver `passes_list_filter`).
        let options = services::ListOptions { filter: services::ListFilter::All, ..self.list_options() };
        let matches_index = |message: &MailMessage| self.passes_list_filter(&self.selected_account_id, message)
            && ids.as_ref().is_none_or(|ids| ids.contains(message.id.as_str()))
            && self.later.is_snoozed(&self.selected_account_id, &message.id, now) == snoozed_view;
        if self.smart_view_active() {
            let view = self.settings.smart_inbox.find(self.current_view_id()).map(|view| view.filter.clone()).unwrap_or_default();
            let account = self.selected_account();
            let keep = |message: &MailMessage| matches_index(message)
                && view.interest.is_none_or(|value| account.is_some_and(|account| self.message_interest(account, message) == value))
                && view.matches(message, self.analysis_for(&self.selected_account_id, &message.id));
            return services::page_with_options(
                &mail.messages,
                &self.selected_folder_id,
                None,
                query,
                self.visible_count,
                options,
                &keep,
            );
        }
        services::page_with_options(
            &mail.messages,
            &self.selected_folder_id,
            self.category_filter_active().then_some(self.category_filter.as_str()),
            query,
            self.visible_count,
            options,
            &matches_index,
        )
    }

    pub fn list_options(&self) -> services::ListOptions {
        services::ListOptions {
            sort: services::SortBy::from_tag(&self.settings.sort_by),
            reverse: self.settings.sort_reverse,
            filter: self.list_filter,
        }
    }

    /// Con el filtro de no leidos, abrir un correo lo marca como leido: sigue en la lista hasta pasar
    /// a otro. Si desapareciera al abrirlo, se perderia el sitio.
    fn passes_list_filter(&self, account_id: &str, message: &MailMessage) -> bool {
        self.list_filter.accepts(message)
            || (self.list_filter == services::ListFilter::Unread
                && self.selected_account_id == account_id
                && self.selected_message_id.as_deref() == Some(message.id.as_str()))
    }

    pub fn unified_page(&self) -> (Vec<(&str, &MailMessage)>, usize) {
        let query = self.query.trim().to_lowercase();
        let indexed = self.indexed_search.as_ref().filter(|search| search.query == self.query)
            .and_then(|search| search.result.as_ref().ok());
        let ids = indexed.map(|results| results.iter().map(|hit| {
            (hit.account_id.as_str(), hit.message.id.as_str())
        }).collect::<HashSet<_>>());
        let mut rows = Vec::new();
        let view = self.smart_view_active().then(|| self.settings.smart_inbox.find(self.current_view_id())).flatten();
        let now = later::now_epoch();
        let snoozed_view = self.list_filter == services::ListFilter::Snoozed;
        for account in &self.settings.accounts {
            let Some(mail) = self.mail.get(&account.id) else { continue };
            let Some(inbox) = services::folder_with_role(&mail.folders, FolderRole::Inbox) else { continue };
            rows.extend(mail.messages.iter()
                .filter(|message| message.display_folder() == inbox.id && self.passes_list_filter(&account.id, message))
                .filter(|message| self.later.is_snoozed(&account.id, &message.id, now) == snoozed_view)
                .filter(|message| view.is_none_or(|view| {
                    view.filter.interest.is_none_or(|value| self.message_interest(account, message) == value)
                        && view.filter.matches(message, self.analysis_for(&account.id, &message.id))
                }))
                .filter(|message| ids.as_ref().map_or_else(
                    || message.matches_query(&query),
                    |ids| ids.contains(&(account.id.as_str(), message.id.as_str())),
                ))
                .map(|message| (account.id.as_str(), message)));
        }
        services::sort_mail_rows(&mut rows, self.list_options());
        let total = rows.len();
        rows.truncate(self.visible_count);
        (rows, total)
    }

    pub fn selected_message(&self) -> Option<&MailMessage> {
        let id = self.selected_message_id.as_ref()?;
        self.selected_mail()?.messages.iter().find(|message| &message.id == id)
    }

    pub fn selected_thread(&self) -> Vec<&MailMessage> {
        let Some(mail) = self.selected_mail() else { return Vec::new() };
        let Some(id) = &self.selected_message_id else { return Vec::new() };
        let Some(index) = mail.messages.iter().position(|message| &message.id == id) else { return Vec::new() };
        let threads = services::threading::ThreadIndex::new(&mail.messages);
        let related = threads.related(index).iter().map(|&index| &mail.messages[index]);
        let provider = self.selected_account().map(|account| account.provider);
        services::threading::unique_messages(&mail.messages[index], related, provider)
    }

    pub fn selected_body_key(&self) -> Option<String> {
        Some(body_key(&self.selected_account_id, self.selected_message_id.as_ref()?))
    }

    pub fn selected_body(&self) -> Option<&BodyState> {
        self.bodies.get(&self.selected_body_key()?)
    }

    /// Cuenta desde la que se enviara el borrador.
    pub fn sending_account(&self) -> Option<&MailAccount> {
        let id = &self.compose.draft.from_account_id;
        if id.is_empty() {
            return (self.settings.accounts.len() <= 1 || (!self.unified_inbox && !has_user_content(self)))
                .then(|| self.selected_account()).flatten();
        }
        self.settings.accounts.iter().find(|account| &account.id == id)
    }

    pub fn loaded_in_folder(&self) -> usize {
        self.selected_mail()
            .map(|mail| {
                mail.messages
                    .iter()
                    .filter(|message| message.folder_id == self.selected_folder_id && !message.found_by_search)
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn server_has_more(&self) -> bool {
        if self.unified_inbox {
            return self.mail.values().any(|mail| inbox_page_target(mail).is_some());
        }
        self.selected_folder()
            .is_some_and(|folder| self.loaded_in_folder() < folder.total as usize)
    }

    fn select_account_inner(&mut self, account_id: &str) {
        self.unified_inbox = false;
        self.selected_account_id = account_id.to_string();
        self.selected_folder_id = self
            .mail
            .get(account_id)
            .and_then(|mail| services::folder_with_role(&mail.folders, FolderRole::Inbox))
            .map(|folder| folder.id.clone())
            .unwrap_or_default();
        self.reset_list_view();
    }

    fn reset_list_view(&mut self) {
        self.external_mail = None;
        self.visible_count = PAGE_SIZE;
        self.selected_message_id = None;
        self.opened_by_removal = None;
        self.folders_open = false;
        // Otra carpeta u otra vista: la seleccion no viaja con ella.
        self.selection_mode = false;
        self.selection_anchor = None;
        self.checked.clear();
        self.query.clear();
        self.indexed_search = None;
        self.server_search = None;
        self.search_everywhere = false;
        self.category_filter = "focused".to_string();
    }

    /// Marca mensajes y mantiene el contador de la carpeta. Devuelve los que cambiaron.
    fn apply_read(&mut self, account_id: &str, ids: &[String], read: bool) -> Vec<MailMessage> {
        let Some(mail) = self.mail.get_mut(account_id) else {
            return Vec::new();
        };
        let mut changed = Vec::new();
        for message in mail.messages.iter_mut().filter(|message| ids.contains(&message.id)) {
            if message.unread == read {
                message.unread = !read;
                changed.push(message.clone());
                if let Some(folder) = mail.folders.iter_mut().find(|folder| folder.id == message.folder_id) {
                    folder.unread = if read {
                        folder.unread.saturating_sub(1)
                    } else {
                        folder.unread + 1
                    };
                }
            }
        }
        changed
    }

    /// Saca mensajes de la lista local y mueve la seleccion al siguiente. Devuelve los quitados.
    fn take_messages(&mut self, account_id: &str, ids: &[String]) -> Vec<MailMessage> {
        let visible_account = self.selected_account_id == account_id;
        let next_selected = visible_account.then(|| self.next_row_after(ids)).flatten();
        let Some(mail) = self.mail.get_mut(account_id) else {
            return Vec::new();
        };
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut mail.messages)
            .into_iter()
            .partition(|message| ids.contains(&message.id));
        mail.messages = kept;
        for message in &removed {
            if let Some(folder) = mail.folders.iter_mut().find(|folder| folder.id == message.folder_id) {
                folder.total = folder.total.saturating_sub(1);
                if message.unread {
                    folder.unread = folder.unread.saturating_sub(1);
                }
            }
        }
        self.checked.retain(|(account, id)| account != account_id || !ids.contains(id));
        if visible_account {
            if self.selected_message_id.as_ref().is_some_and(|id| ids.contains(id)) {
                self.open_after_removal(next_selected);
            }
        }
        removed
    }

    /// Devuelve a la lista los mensajes que no se pudieron procesar, con sus contadores.
    fn restore_messages(&mut self, account_id: &str, messages: Vec<MailMessage>) {
        let Some(mail) = self.mail.get_mut(account_id) else {
            return;
        };
        for message in messages {
            if mail.messages.iter().any(|item| item.id == message.id) {
                continue;
            }
            if let Some(folder) = mail.folders.iter_mut().find(|folder| folder.id == message.folder_id) {
                folder.total += 1;
                if message.unread {
                    folder.unread += 1;
                }
            }
            mail.messages.push(message);
        }
        services::sort_newest_first(&mut mail.messages);
    }

    /// La lista muestra lo encontrado en todas las cuentas y carpetas.
    pub fn showing_search_results(&self) -> bool {
        self.search_everywhere && !self.query.trim().is_empty()
    }

    /// Filas de la lista en su orden, sin repetir: lo que se ve es lo que recorren las flechas y lo
    /// que decide que correo se abre al quitar otro.
    pub fn visible_rows(&self) -> Vec<(String, String)> {
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        let mut push = |account: &str, message: &MailMessage| {
            let row = (account.to_string(), message.id.clone());
            if seen.insert(row.clone()) {
                rows.push(row);
            }
        };
        if self.showing_search_results() {
            mail_search::everywhere_results(self).into_iter().for_each(|(account, message)| push(account, message));
        } else if self.unified_inbox {
            self.unified_page().0.into_iter().for_each(|(account, message)| push(account, message));
        } else {
            self.current_page().messages.iter().for_each(|message| push(&self.selected_account_id, message));
        }
        rows
    }

    fn selected_row(&self) -> Option<(String, String)> {
        Some((self.selected_account_id.clone(), self.selected_message_id.clone()?))
    }

    /// Deja abierto un correo de la lista, aunque sea de otra cuenta o carpeta.
    fn select_row(&mut self, account_id: &str, message_id: &str) -> bool {
        let Some(folder) = self.find_message(account_id, message_id).map(|message| message.display_folder().to_string()) else {
            return false;
        };
        self.selected_account_id = account_id.to_string();
        self.selected_folder_id = folder;
        self.selected_message_id = Some(message_id.to_string());
        true
    }

    /// Fila siguiente al correo abierto, o la anterior si era el ultimo, sin contar las que se quitan.
    fn next_row_after(&self, removed: &[String]) -> Option<(String, String)> {
        let current = self.selected_row()?;
        let rows = self.visible_rows();
        let position = rows.iter().position(|row| *row == current)?;
        rows[position + 1..]
            .iter()
            .chain(rows[..position].iter().rev())
            // Un resultado que solo esta en el servidor hay que traerlo antes: no se abre solo.
            .find(|(account, id)| {
                !(*account == current.0 && removed.contains(id)) && self.find_message(account, id).is_some()
            })
            .cloned()
    }

    /// En la bandeja unificada y en los resultados, el siguiente puede ser de otra cuenta.
    fn open_after_removal(&mut self, next: Option<(String, String)>) {
        self.selected_message_id = None;
        self.opened_by_removal = next.filter(|(account, message)| self.select_row(account, message));
    }

    /// Fila a la que lleva una flecha. Sin correo abierto, la primera.
    fn row_by_step(&self, step: isize) -> Option<(String, String)> {
        let rows = self.visible_rows();
        let position = self.selected_row().and_then(|current| rows.iter().position(|row| *row == current));
        let target = match position {
            Some(position) => position.checked_add_signed(step)?,
            None => 0,
        };
        rows.get(target).cloned()
    }

    /// Hace sitio para otro cuerpo sin tocar el que se esta leyendo ni los que estan llegando:
    /// vaciarlo todo dejaba el lector en blanco.
    fn make_room_for_body(&mut self) {
        if self.bodies.len() < MAX_BODIES_IN_MEMORY {
            return;
        }
        let reading = self.selected_body_key();
        self.bodies.retain(|key, body| matches!(body, BodyState::Loading) || reading.as_ref() == Some(key));
    }

    fn apply_page(&mut self, account_id: &str, folder_id: &str, offset: u32, page: connectors::MessagePage) {
        let Some(mail) = self.mail.get_mut(account_id) else {
            return;
        };
        if offset == 0 && page.messages.len() as u32 == page.total {
            mail.messages.retain(|message| message.folder_id != folder_id);
        }
        services::merge_page(&mut mail.messages, folder_id, offset, page.messages);
        let total = page.total;
        let unread = mail
            .folders
            .iter()
            .find(|folder| folder.id == folder_id)
            .map(|folder| services::unread_from_messages(folder, &mail.messages))
            .unwrap_or(0);
        if let Some(folder) = mail.folders.iter_mut().find(|folder| folder.id == folder_id) {
            folder.total = total;
            // Si solo se conoce lo cargado, el contador no puede bajar de lo que se ve.
            folder.unread = folder.unread.max(unread);
        }
        if let Some(account) = self.settings.accounts.iter().find(|account| account.id == account_id) {
            mail.project_moves(account);
        }
        // El mensaje abierto puede haber desaparecido del servidor.
        if account_id == self.selected_account_id
            && let Some(selected) = &self.selected_message_id
            && self.mail.get(account_id).is_some_and(|mail| {
                !mail.messages.iter().any(|message| &message.id == selected)
            })
        {
            self.selected_message_id = None;
        }
    }

    /// Los contadores de la carpeta ya vienen del servidor: aqui solo cambian los correos.
    fn apply_older(&mut self, account_id: &str, changes: connectors::OlderChanges) {
        let Some(mail) = self.mail.get_mut(account_id) else { return };
        for message in &mut mail.messages {
            if let Some((_, unread)) = changes.unread.iter().find(|(id, _)| *id == message.id) {
                message.unread = *unread;
            }
        }
        mail.messages.retain(|message| message.pending_folder_id.is_some() || !changes.gone.contains(&message.id));
        if self.selected_account_id == account_id
            && self.selected_message_id.as_ref().is_some_and(|id| changes.gone.contains(id))
        {
            self.selected_message_id = None;
        }
    }

    /// Tras guardar una cuenta, dice en el formulario si de verdad se ha podido conectar.
    fn report_first_sync(&mut self, account_id: &str, result: &Result<(), String>) {
        if !self.form.awaiting_first_sync || self.form.account.id != account_id {
            return;
        }
        self.form.awaiting_first_sync = false;
        let folder_count = self.mail.get(account_id).map(|mail| mail.folders.len()).unwrap_or(0);
        self.form.status = Some(match result {
            Ok(()) => Notice::new(
                Severity::Success,
                format!("Cuenta guardada y conectada. Carpetas encontradas: {folder_count}."),
            ),
            Err(error) => Notice::new(
                Severity::Error,
                format!("La cuenta se ha guardado, pero no se pudo conectar: {error}"),
            ),
        });
    }

    fn apply_folders(&mut self, account_id: &str, folders: Vec<MailFolder>) {
        let Some(mail) = self.mail.get_mut(account_id) else {
            return;
        };
        mail.folders = folders;
        let folder_ids: Vec<String> = mail.folders.iter().map(|folder| folder.id.clone()).collect();
        mail.messages.retain(|message| folder_ids.contains(&message.folder_id));
        mail.graph_cursors.retain(|id, _| folder_ids.contains(id));
        if let Some(account) = self.settings.accounts.iter().find(|account| account.id == account_id) {
            mail.project_moves(account);
        }
        let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)
            .or_else(|| mail.folders.first())
            .map(|folder| folder.id.clone());
        if account_id == self.selected_account_id && !folder_ids.contains(&self.selected_folder_id) {
            self.selected_folder_id = inbox.unwrap_or_default();
        }
    }
}

pub fn body_key(account_id: &str, message_id: &str) -> String {
    format!("{account_id}\u{1}{message_id}")
}

static STATE: OnceLock<Mutex<AppState>> = OnceLock::new();
static VERSION: AtomicU64 = AtomicU64::new(0);
static NOTIFIER: OnceLock<Mutex<Option<AsyncSetState<u64>>>> = OnceLock::new();
/// Ventanas secundarias (redaccion, correos aparte) que tambien se redibujan con cada cambio.
static LISTENERS: OnceLock<Mutex<Vec<(u64, AsyncSetState<u64>)>>> = OnceLock::new();
static NEXT_LISTENER: AtomicU64 = AtomicU64::new(1);

fn listeners() -> MutexGuard<'static, Vec<(u64, AsyncSetState<u64>)>> {
    LISTENERS.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Conecta una ventana secundaria con el estado. Devuelve la clave para desconectarla al cerrarse.
pub fn add_listener(setter: AsyncSetState<u64>) -> u64 {
    let id = NEXT_LISTENER.fetch_add(1, Ordering::SeqCst);
    listeners().push((id, setter));
    id
}

pub fn remove_listener(id: u64) {
    listeners().retain(|(item, _)| *item != id);
}

pub fn version() -> u64 {
    VERSION.load(Ordering::SeqCst)
}

fn state() -> MutexGuard<'static, AppState> {
    STATE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn snapshot() -> AppState {
    state().clone()
}

/// Lectura puntual del estado desde la interfaz, para acciones que dependen de el.
pub fn read_state<R>(reader: impl FnOnce(&AppState) -> R) -> R {
    read(reader)
}

fn read<R>(reader: impl FnOnce(&AppState) -> R) -> R {
    reader(&state())
}

/// Cambia el estado y pide un nuevo render. Se puede llamar desde cualquier hilo.
fn mutate<R>(change: impl FnOnce(&mut AppState) -> R) -> R {
    let result = change(&mut state());
    notify();
    result
}

/// Vuelve a dibujar sin cambiar el estado (p. ej. para recuperarse de un fallo de render).
pub fn request_redraw() {
    notify();
}

fn notify() {
    let version = VERSION.fetch_add(1, Ordering::SeqCst) + 1;
    let notifier = NOTIFIER
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(notifier) = notifier.as_ref() {
        notifier.call(version);
    }
    drop(notifier);
    let others: Vec<AsyncSetState<u64>> = listeners().iter().map(|(_, setter)| setter.clone()).collect();
    for setter in others {
        setter.call(version);
    }
}

/// Conecta el estado con el render raiz. Solo la primera llamada tiene efecto.
pub fn install_notifier(setter: AsyncSetState<u64>) {
    let mut notifier = NOTIFIER
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if notifier.is_none() {
        *notifier = Some(setter);
        drop(notifier);
        notify();
    }
}

/// Lanza una operacion en segundo plano. Un panico se muestra como aviso y no tumba la app.
fn spawn(name: &str, job: impl FnOnce() + Send + 'static) {
    let name_for_log = name.to_string();
    let spawned = thread::Builder::new().name(format!("fluent-mail-{name}")).spawn(move || {
        if catch_unwind(AssertUnwindSafe(job)).is_err() {
            storage::log_fault("background", name_for_log.as_str());
            mutate(|state| {
                // Sin esto, un fallo dejaria "Enviar" o "Actualizar" bloqueados hasta reiniciar.
                state.compose.sending = false;
                state.form.testing = false;
                state.form.awaiting_first_sync = false;
                state.calendar_loading = false;
                state.cal.working = false;
                if let Some(editor) = &mut state.cal.editor {
                    editor.saving = false;
                }
                state.briefing.loading = false;
                state.ai.testing = false;
                if name_for_log.starts_with("ai-") && name_for_log != "ai-test" {
                    state.ai.request_running = false;
                    state.ai.rewrite = None;
                    state.ai.replies.retain(|_, reply| !matches!(reply, ai::WritingState::Loading));
                    state.ai.insights.retain(|_, insight| !matches!(insight, ai::InsightState::Loading));
                }
                state.smart.processing = false;
                for pim in state.pim.values_mut() {
                    pim.loading = false;
                }
                for mail in state.mail.values_mut() {
                    mail.syncing = false;
                    mail.loading_more = false;
                }
                state.notice = Some(Notice::new(
                    Severity::Error,
                    "Una operación en segundo plano falló de forma inesperada.",
                ));
            });
        }
    });
    if let Err(error) = spawned {
        mutate(|state| {
            state.notice = Some(Notice::new(Severity::Error, format!("No se pudo iniciar la operación: {error}")));
        });
    }
}

fn account_by_id(account_id: &str) -> Option<MailAccount> {
    read(|state| state.settings.accounts.iter().find(|account| account.id == account_id).cloned())
}

/// Carga ajustes, caches y borrador antes de la primera pantalla, y arranca la sincronizacion.
pub fn start() {
    spawn("clear-previews", storage::clear_attachment_previews);
    ai::load();
    let mut settings = storage::load_user_settings();
    settings.smart_inbox = std::mem::take(&mut settings.smart_inbox).with_defaults();
    let signature = settings.default_signature();
    let mut mail = HashMap::new();
    let mut sent_activity = HashMap::new();
    if !settings.accounts.is_empty() && let Err(error) = storage::mail_db::moves::recover() {
        storage::log_fault("pending-moves", &error);
    }
    for account in &settings.accounts {
        let cache = storage::load_mail_cache(&account.id);
        let mut account_mail = AccountMail {
            folders: cache.folders, messages: cache.messages, graph_cursors: cache.graph_cursors, ..AccountMail::default()
        };
        moves::load(account, &mut account_mail);
        mail.insert(account.id.clone(), account_mail);
        match storage::mail_db::sent_actions(&account.id) {
            Ok(actions) if !actions.is_empty() => { sent_activity.insert(account.id.clone(), Arc::new(actions)); }
            Err(error) => storage::log_fault("message-activity", &error),
            _ => {}
        }
    }
    let account_ids: Vec<String> = settings.accounts.iter().map(|account| account.id.clone()).collect();
    let first_account = settings.accounts.first().cloned();
    let draft = storage::load_draft();
    let later = later::load();
    // Antes de la primera pantalla: despues podria borrar lo que se acaba de soltar. Los envios
    // programados guardan sus adjuntos en la misma carpeta.
    let mut in_use = draft.clone();
    in_use.attachments.extend(later.scheduled.iter().flat_map(|item| item.draft.attachments.iter().cloned()));
    storage::clear_unused_draft_files(&in_use);

    mutate(|state| {
        state.mail = mail;
        state.sent_activity = sent_activity;
        state.settings = settings;
        state.signature_html = crate::html::signature_html(&signature).into();
        state.signature_name = signature.name;
        state.compose.draft = draft;
        state.later = later;
        trim_editor_text(state);
        state.form = match first_account {
            Some(account) => AccountForm::for_account(account, false),
            None => picker_form(),
        };
        state.visible_count = PAGE_SIZE;
        state.category_filter = "focused".to_string();
        if let Some(first) = account_ids.first() {
            state.select_account_inner(first);
        }
    });
    for account_id in &account_ids {
        if let Ok(queued) = storage::mail_db::pending_reads(account_id) {
            mutate(|state| {
                for item in queued {
                    state.apply_read(account_id, &[item.message.id], item.read);
                }
            });
        }
    }
    // Con la cache ya en el estado: la bandeja inteligente se ve antes de sincronizar.
    smart::load();
    semantic::schedule_all();
    digest::start();

    for account_id in &account_ids {
        sync_account(account_id);
    }
    background::start();
    later::start();
    briefing::start();
    start_reminders();
    if read(|state| state.settings.show_my_day) {
        load_calendar();
        load_tasks_and_contacts();
    }
}

const REMINDER_CHECK_EVERY: Duration = Duration::from_secs(30);
/// Citas y tareas se piden de nuevo cada cierto tiempo; entre medias se comprueba lo ya traido.
const REMINDER_REFRESH_EVERY: Duration = Duration::from_secs(10 * 60);

/// Avisa de las citas 15 minutos antes y, una vez al dia, de las tareas que vencen.
fn start_reminders() {
    spawn("reminders", || {
        let mut events: Vec<CalendarEvent> = Vec::new();
        let mut tasks: Vec<TaskItem> = Vec::new();
        let mut fetched_at: Option<std::time::Instant> = None;
        let mut notified: HashSet<String> = HashSet::new();
        let mut tasks_day: Option<chrono::NaiveDate> = None;
        loop {
            let (enabled, accounts, local_events) = read(|state| {
                (state.settings.notify_reminders, state.settings.accounts.clone(), state.local_events.clone())
            });
            if enabled {
                let now = chrono::Local::now();
                if fetched_at.is_none_or(|at| at.elapsed() >= REMINDER_REFRESH_EVERY) {
                    fetched_at = Some(std::time::Instant::now());
                    let today = now.date_naive();
                    let tomorrow = today + chrono::Duration::days(2);
                    events.clear();
                    tasks.clear();
                    for account in &accounts {
                        if connectors::supports_calendar(account) {
                            events.extend(connectors::calendar_range(account, today, tomorrow).map(|(_, items)| items).unwrap_or_default());
                        }
                        if connectors::supports_tasks(account)
                            && let Ok((_, items)) = connectors::list_tasks(account)
                        {
                            tasks.extend(items);
                        }
                    }
                }
                let mut all = events.clone();
                all.extend(local_events);
                let epoch = now.timestamp();
                for event in notify::due_events(&all, epoch, &notified) {
                    notified.insert(notify::event_key(event));
                    notify::show(notify::event_toast(event, epoch));
                }
                let today = now.date_naive();
                if tasks_day != Some(today) && chrono::Timelike::hour(&now) >= notify::TASKS_HOUR {
                    tasks_day = Some(today);
                    if let Some(toast) = notify::tasks_toast(&notify::due_tasks(&tasks, today), today) {
                        notify::show(toast);
                    }
                }
            }
            thread::sleep(REMINDER_CHECK_EVERY);
        }
    });
}

fn save_cache_for(account_id: &str) {
    {
        let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = write_cache_snapshot(account_id) {
            storage::log_fault("mail-cache", &error);
        }
    }
    smart::schedule(account_id);
    semantic::schedule(account_id);
    mail_search::schedule(read(|state| state.query.clone()));
}

fn write_cache_snapshot(account_id: &str) -> Result<(), String> {
    let saved = read(|state| {
        state
            .mail
            .get(account_id)
            .map(|mail| storage::MailCache {
                folders: mail.folders.clone(),
                messages: mail.messages.iter().filter(|message| !message.offline_move_placeholder).cloned().collect(),
                graph_cursors: mail.graph_cursors.clone(),
            })
    });
    if let Some(cache) = saved {
        storage::save_mail_cache(account_id, &cache)?;
    }
    Ok(())
}

/// Actualiza carpetas y mensajes de la carpeta visible (o de la bandeja de entrada).
pub fn sync_account(account_id: &str) {
    if read(|state| state.offline) {
        return;
    }
    let Some(account) = account_by_id(account_id) else {
        return;
    };
    let already_syncing = mutate(|state| {
        let mail = state.mail.entry(account.id.clone()).or_default();
        if mail.loading_more {
            mail.resync_pending = true;
            return true;
        }
        std::mem::replace(&mut mail.syncing, true)
    });
    if already_syncing {
        return;
    }

    spawn("sync", move || {
        let result = sync_account_blocking(&account);
        let repeat = mutate(|state| {
            let repeat = state.mail.get_mut(&account.id).is_some_and(|mail| {
                mail.syncing = false;
                mail.synced_once = true;
                mail.error = result.clone().err();
                if result.is_ok() {
                    mail.synced_at = Some(chrono::Utc::now().timestamp());
                }
                std::mem::take(&mut mail.resync_pending)
            });
            if !repeat {
                state.report_first_sync(&account.id, &result);
            }
            repeat
        });
        if result.is_ok() {
            save_cache_for(&account.id);
            rules::after_sync(&account.id);
            spam::after_sync(&account.id);
            auto_reply::after_sync(&account.id);
        }
        if repeat {
            sync_account(&account.id);
        } else {
            digest::refresh_if_due();
        }
    });
}

/// Sincroniza con los datos actuales de la cuenta aunque haya otra sincronizacion en curso.
fn sync_with_new_settings(account_id: &str) {
    let in_progress = mutate(|state| {
        state.mail.get_mut(account_id).is_some_and(|mail| {
            mail.resync_pending = mail.syncing;
            mail.syncing
        })
    });
    if !in_progress {
        sync_account(account_id);
    }
}

fn sync_account_blocking(account: &MailAccount) -> Result<(), String> {
    if let Err(error) = send_pending_reads(account) {
        storage::log_fault("pending-read", &error);
        mutate(|state| {
            state.notice = Some(Notice::new(Severity::Warning, format!("Cambios de lectura pendientes en {}: {error}", account.label())));
        });
    }
    let folders = connectors::list_folders(account)?;
    mutate(|state| state.apply_folders(&account.id, folders));
    let destinations = moves::replay(account)?;

    let folder = read(|state| {
        let mail = state.mail.get(&account.id)?;
        let wanted = (!state.unified_inbox && account.id == state.selected_account_id)
            .then(|| mail.folders.iter().find(|folder| folder.id == state.selected_folder_id))
            .flatten();
        wanted
            .or_else(|| services::folder_with_role(&mail.folders, FolderRole::Inbox))
            .or_else(|| mail.folders.first())
            .cloned()
    });
    let Some(folder) = folder else {
        return Ok(());
    };
    fetch_first_page(account, &folder)?;
    // Aunque se este viendo otra carpeta, la bandeja de entrada se sigue mirando para avisar.
    let inbox = read(|state| {
        let mail = state.mail.get(&account.id)?;
        services::folder_with_role(&mail.folders, FolderRole::Inbox).filter(|inbox| inbox.id != folder.id).cloned()
    });
    if let Some(inbox) = inbox
        && read(|state| state.settings.notify_mail || state.settings.background_sync)
    {
        fetch_first_page(account, &inbox)?;
    }
    if let Err(error) = refresh_older_inbox(account) {
        storage::log_fault("older-mail", &error);
    }
    let sent = read(|state| {
        if !state.settings.smart_inbox.enabled || account.provider == AccountProvider::Gmail {
            return None;
        }
        let mail = state.mail.get(&account.id)?;
        services::folder_with_role(&mail.folders, FolderRole::Sent).filter(|sent| sent.id != folder.id).cloned()
    });
    if let Some(sent) = sent
        && let Err(error) = fetch_first_page(account, &sent)
    {
        storage::log_fault("sent-thread-sync", &error);
    }
    for destination in destinations.into_iter().filter(|destination| destination.id != folder.id) {
        if let Err(error) = fetch_first_page(account, &destination) {
            storage::log_fault("move-destination-sync", &error);
        }
    }
    Ok(())
}

/// La primera pagina solo trae lo mas reciente: sin esto, un correo antiguo leido o borrado desde
/// otro sitio seguiria contando aqui como pendiente.
fn refresh_older_inbox(account: &MailAccount) -> Result<(), String> {
    let Some((inbox, older)) = read(|state| {
        let mail = state.mail.get(&account.id)?;
        let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?.clone();
        let mut messages: Vec<&MailMessage> = mail.messages.iter()
            .filter(|message| message.folder_id == inbox.id && message.pending_folder_id.is_none() && !message.offline_move_placeholder)
            .collect();
        messages.sort_by_key(|message| std::cmp::Reverse(message.date_epoch));
        Some((inbox, messages.into_iter().skip(PAGE_SIZE).cloned().collect::<Vec<_>>()))
    }) else {
        return Ok(());
    };
    if older.is_empty() {
        return Ok(());
    }
    let changes = connectors::refresh_older(account, &inbox, &older)?;
    if changes != connectors::OlderChanges::default() {
        mutate(|state| state.apply_older(&account.id, changes));
    }
    Ok(())
}

fn send_pending_reads(account: &MailAccount) -> Result<(), String> {
    let mut error = None;
    for item in storage::mail_db::pending_reads(&account.id)? {
        if read(|state| state.offline || !state.mail.contains_key(&account.id)) {
            break;
        }
        match connectors::set_read(account, &item.message, item.read) {
            Ok(()) => storage::mail_db::acknowledge_read(&account.id, &item)?,
            Err(message) => error = Some(message),
        }
    }
    error.map_or(Ok(()), Err)
}

/// Descarga la primera pagina de una carpeta y, si es la bandeja de entrada, avisa de lo nuevo.
fn fetch_first_page(account: &MailAccount, folder: &MailFolder) -> Result<(), String> {
    let (cached, cursor) = read(|state| {
        state.mail.get(&account.id).map(|mail| {
            let messages: Vec<_> = mail.messages.iter().filter(|message| message.folder_id == folder.id).cloned().collect();
            (messages, mail.graph_cursors.get(&folder.id).cloned())
        }).unwrap_or_default()
    });
    if account.provider == AccountProvider::Microsoft365 {
        let cursor = cursor.or_else(|| {
            let mut dates: Vec<_> = cached.iter()
                .filter_map(|message| (message.date_epoch > 0 && !message.found_by_search).then_some(message.date_epoch))
                .collect();
            dates.sort_unstable_by_key(|date| std::cmp::Reverse(*date));
            let floor_epoch = *dates.iter().take(PAGE_SIZE).last()?;
            Some(GraphCursor { link: String::new(), floor_epoch })
        });
        if let Some(cursor) = cursor {
            match graph::fetch_delta(account, folder, &cursor, &cached) {
                Ok(Some(delta)) => {
                    let arrived = arrived_mail(account, folder, &cached, &delta.updated);
                    mutate(|state| state.apply_graph_delta(&account.id, &folder.id, delta));
                    toast_actions::announce_mail(account, arrived);
                    return Ok(());
                }
                Ok(None) => {}
                Err(error) => {
                    storage::log_fault("graph-delta", &error);
                }
            }
        }
    }

    let page = match account.provider {
        AccountProvider::ImapSmtp => connectors::refresh_imap(account, folder, PAGE_SIZE as u32, &cached)?,
        _ => connectors::fetch_messages(account, folder, 0, PAGE_SIZE as u32)?,
    };
    let arrived = arrived_mail(account, folder, &cached, &page.messages);
    mutate(|state| {
        if let Some(mail) = state.mail.get_mut(&account.id) {
            mail.graph_cursors.remove(&folder.id);
        }
        state.apply_page(&account.id, &folder.id, 0, page);
    });
    toast_actions::announce_mail(account, arrived);
    Ok(())
}

/// Correos recien llegados a la bandeja de entrada de los que hay que avisar.
fn arrived_mail(account: &MailAccount, folder: &MailFolder, cached: &[MailMessage], fresh: &[MailMessage]) -> Vec<MailMessage> {
    if folder.role != FolderRole::Inbox || !read(|state| state.settings.notify_mail && state.mail.contains_key(&account.id)) {
        return Vec::new();
    }
    let known = cached.iter().map(|message| message.id.clone()).collect();
    let newest = cached.iter().map(|message| message.date_epoch).max().unwrap_or(0);
    notify::new_mail(&known, newest, fresh).into_iter().cloned().collect()
}

/// Si el codigo no se ve en el asunto ni en el extracto (IMAP no lo da), se mira en el cuerpo.
fn verification_code(account: &MailAccount, message: &MailMessage) -> Option<String> {
    crate::codes::in_summary(message).or_else(|| match connectors::fetch_body(account, message) {
        Ok(body) => crate::codes::find(&message.subject, &body.text),
        Err(error) => {
            storage::log_fault("codigo-aviso", &error);
            None
        }
    })
}

impl AppState {
    fn apply_graph_delta(&mut self, account_id: &str, folder_id: &str, delta: graph::MessageDelta) {
        let Some(mail) = self.mail.get_mut(account_id) else { return };
        let mut updated: HashMap<_, _> = delta.updated.into_iter().map(|message| (message.id.clone(), message)).collect();
        mail.messages.retain_mut(|message| {
            if message.folder_id == folder_id && delta.removed.contains(&message.id) {
                return false;
            }
            if let Some(mut replacement) = updated.remove(&message.id) {
                replacement.found_by_search = message.found_by_search;
                *message = replacement;
            }
            true
        });
        mail.messages.extend(updated.into_values());
        services::sort_newest_first(&mut mail.messages);
        mail.graph_cursors.insert(folder_id.to_string(), delta.cursor);
        if let Some(account) = self.settings.accounts.iter().find(|account| account.id == account_id) {
            mail.project_moves(account);
        }
        if self.selected_account_id == account_id
            && self.selected_message_id.as_ref().is_some_and(|id| delta.removed.contains(id))
        {
            self.selected_message_id = None;
        }
    }
}

pub fn refresh_selected() {
    if read(|state| state.unified_inbox) {
        sync_all();
        return;
    }
    let account_id = read(|state| state.selected_account_id.clone());
    sync_account(&account_id);
}

pub fn select_account(account_id: &str) {
    mutate(|state| {
        state.select_account_inner(account_id);
        state.notice = None;
    });
    let needs_sync = read(|state| {
        state.mail.get(account_id).is_none_or(|mail| !mail.synced_once && !mail.syncing)
    });
    if needs_sync {
        sync_account(account_id);
    }
}

pub fn toggle_account_collapsed(account_id: &str) {
    mutate(|state| {
        if state.collapsed_account_ids.iter().any(|id| id == account_id) {
            state.collapsed_account_ids.retain(|id| id != account_id);
        } else {
            state.collapsed_account_ids.push(account_id.to_string());
        }
    });
}

pub fn select_folder(account_id: &str, folder_id: &str) {
    mutate(|state| {
        state.unified_inbox = false;
        if state.selected_account_id != account_id {
            state.selected_account_id = account_id.to_string();
        }
        state.selected_folder_id = folder_id.to_string();
        state.reset_list_view();
        state.notice = None;
    });
    sync_with_new_settings(account_id);
}

fn fetch_selected_folder(offset: u32) {
    let target = read(|state| Some((state.selected_account()?.clone(), state.selected_folder()?.clone())));
    if let Some((account, folder)) = target {
        fetch_folder_page(account, folder, offset);
    }
}

fn fetch_folder_page(account: MailAccount, folder: MailFolder, offset: u32) {
    let can_start = mutate(|state| {
        if state.offline {
            return Some(false);
        }
        let mail = state.mail.get_mut(&account.id)?;
        if mail.syncing || mail.loading_more {
            return Some(false);
        }
        mail.loading_more = true;
        Some(true)
    });
    if can_start != Some(true) {
        return;
    }
    spawn("fetch-folder", move || {
        let result = connectors::fetch_messages(&account, &folder, offset, PAGE_SIZE as u32);
        let succeeded = result.is_ok();
        let resync = mutate(|state| {
            match result {
                Ok(page) => {
                    state.apply_page(&account.id, &folder.id, offset, page);
                    if let Some(mail) = state.mail.get_mut(&account.id) {
                        mail.error = None;
                    }
                }
                Err(error) => {
                    if let Some(mail) = state.mail.get_mut(&account.id) {
                        mail.error = Some(error);
                    }
                }
            }
            state.mail.get_mut(&account.id).is_some_and(|mail| {
                mail.loading_more = false;
                std::mem::take(&mut mail.resync_pending)
            })
        });
        if succeeded {
            save_cache_for(&account.id);
        }
        if resync {
            sync_account(&account.id);
        }
    });
}

/// Muestra mas de lo ya cargado y, al agotarlo, pide al servidor la pagina siguiente.
pub fn load_more() {
    if read(|state| state.unified_inbox) {
        let targets = mutate(|state| {
            let (_, total) = state.unified_page();
            state.visible_count += PAGE_SIZE;
            if state.visible_count <= total || state.offline {
                return Vec::new();
            }
            state.settings.accounts.iter().filter_map(|account| {
                let (folder, loaded) = inbox_page_target(state.mail.get(&account.id)?)?;
                Some((account.clone(), folder.clone(), loaded))
            }).collect()
        });
        for (account, folder, loaded) in targets {
            fetch_folder_page(account, folder, loaded);
        }
        return;
    }
    let (loaded, should_fetch) = mutate(|state| {
        let total = state.current_page().total_matches;
        state.visible_count += PAGE_SIZE;
        let loaded = state.loaded_in_folder();
        (loaded, !state.unified_inbox && state.visible_count > total && state.server_has_more())
    });
    if should_fetch {
        fetch_selected_folder(loaded as u32);
    }
}

/// El final de la lista descubre la siguiente página. El botón permite reintentar
/// cuando una página remota no aporta coincidencias para el filtro actual.
pub fn load_more_near_end() {
    let can_continue = read(|state| {
        if state.page != AppPage::Mail {
            return false;
        }
        let (total, busy) = if state.unified_inbox {
            (state.unified_page().1, state.mail.values().any(|mail| mail.syncing || mail.loading_more))
        } else {
            (state.current_page().total_matches, state.selected_mail().is_some_and(|mail| mail.syncing || mail.loading_more))
        };
        state.visible_count < total || (!busy && !state.offline && state.server_has_more())
    });
    if can_continue {
        load_more();
    }
}

fn inbox_page_target(mail: &AccountMail) -> Option<(&MailFolder, u32)> {
    let folder = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
    let loaded = mail.messages.iter().filter(|message| message.folder_id == folder.id && !message.found_by_search).count() as u32;
    (loaded < folder.total).then_some((folder, loaded))
}

pub fn set_query(query: String) {
    mutate(|state| {
        if state.query != query {
            state.indexed_search = None;
            state.server_search = None;
        }
        if query.trim().is_empty() {
            state.search_everywhere = false;
        }
        state.query = query.clone();
        state.visible_count = PAGE_SIZE;
    });
    mail_search::schedule(query);
}

/// Buscador de la barra de titulo: busca en el correo aunque se este en otra pantalla.
pub fn search(query: String) {
    let leaving = read(|state| state.page != AppPage::Mail && !query.trim().is_empty());
    set_query(query);
    if leaving {
        set_page(AppPage::Mail);
    }
}

pub fn set_mail_tab(tab: MailTab) {
    mutate(|state| state.mail_tab = tab);
}

/// Pulsar una pestana. Si la cinta esta recogida, la despliega; pulsar la misma otra vez la recoge.
pub fn press_mail_tab(tab: MailTab) {
    mutate(|state| {
        if state.settings.ribbon_tabs_only {
            state.ribbon_peek = tab != MailTab::File && !(state.ribbon_peek && state.mail_tab == tab);
        }
        state.mail_tab = tab;
    });
}

pub fn set_ribbon_tabs_only(tabs_only: bool) {
    if read(|state| state.settings.ribbon_tabs_only) == tabs_only {
        return;
    }
    save_settings_after(|state| {
        state.settings.ribbon_tabs_only = tabs_only;
        state.ribbon_peek = false;
    });
}

pub fn toggle_folders_overlay() {
    mutate(|state| state.folders_open = !state.folders_open);
}

// ---------- Panel del buscador ----------

pub fn open_search() {
    mutate(|state| state.search_open = true);
}

pub fn close_search() {
    mutate(|state| state.search_open = false);
}

pub fn set_search_tab(tab: SearchTab) {
    mutate(|state| {
        state.search_tab = tab;
        state.search_open = true;
    });
}

/// Al escribir se despliega el panel con los resultados.
pub fn type_search(query: String) {
    // El cuadro tambien avisa cuando es la app la que cambia el texto: eso no abre el panel.
    let typed = read(|state| state.query != query);
    if !typed {
        return;
    }
    let open = !query.trim().is_empty();
    search(query);
    if open {
        open_search();
    }
}

/// Intro en el buscador: queda en las recientes y la lista muestra lo encontrado en todo el correo;
/// a la vez se pregunta a los servidores de tus cuentas por lo que no esta descargado.
pub fn submit_search(query: String) {
    save_settings_after(|state| services::remember_search(&mut state.settings.recent_searches, &query, RECENT_SEARCHES));
    search(query.clone());
    let everywhere = !query.trim().is_empty();
    mutate(|state| {
        state.search_open = false;
        state.search_everywhere = everywhere;
        state.selection_mode = false;
        state.checked.clear();
        if state.search_tab == SearchTab::Contacts {
            state.search_tab = SearchTab::All;
        }
        if state.page != AppPage::Mail {
            state.page = AppPage::Mail;
        }
    });
    if everywhere {
        mail_search::start_server_search();
    }
}

/// Cambia la lista entre los resultados de todo el correo y solo la carpeta abierta.
pub fn set_search_everywhere(everywhere: bool) {
    let start = mutate(|state| {
        if state.query.trim().is_empty() || state.search_everywhere == everywhere {
            return false;
        }
        state.search_everywhere = everywhere;
        state.visible_count = PAGE_SIZE;
        everywhere && state.server_search.as_ref().is_none_or(|search| search.query != state.query)
    });
    if start {
        mail_search::start_server_search();
    }
}

/// Abre un correo encontrado, aunque este en otra cuenta o carpeta.
pub fn open_search_result(account_id: String, folder_id: String, message_id: String) {
    let folder_id = read(|state| state.find_message(&account_id, &message_id).map(|message| message.display_folder().to_string()))
        .unwrap_or(folder_id);
    let query = read(|state| state.query.clone());
    save_settings_after(|state| services::remember_search(&mut state.settings.recent_searches, &query, RECENT_SEARCHES));
    mutate(|state| {
        state.search_open = false;
        state.selection_mode = false;
        state.page = AppPage::Mail;
        state.mail_tab = if state.mail_tab == MailTab::File { MailTab::Home } else { state.mail_tab };
    });
    let moved = read(|state| state.selected_account_id != account_id || state.selected_folder_id != folder_id);
    if moved {
        select_folder(&account_id, &folder_id);
        // La busqueda se queda: la lista muestra lo encontrado en esa carpeta.
        set_query(query);
    }
    open_message(&message_id);
}

pub fn open_server_search_result(request_id: u64, account_id: &str, message_id: &str) {
    let opened = mutate(|state| {
        let search = state.server_search.as_ref()?;
        if search.id != request_id || !state.settings.accounts.iter().any(|account| account.id == account_id) {
            return None;
        }
        let hit = search.hits.iter().find(|hit| hit.account_id == account_id && hit.message.id == message_id)?;
        let query = search.query.clone();
        let message = hit.message.clone();
        if state.offline && state.find_message(account_id, message_id).is_none() {
            return None;
        }
        remember_server_message(state, account_id, message);
        state.search_open = false;
        state.selection_mode = false;
        state.unified_inbox = false;
        state.page = AppPage::Mail;
        state.mail_tab = MailTab::Home;
        state.selected_account_id = account_id.to_string();
        state.selected_folder_id = state.find_message(account_id, message_id)?.display_folder().to_string();
        let search = state.server_search.take();
        state.reset_list_view();
        state.query = query.clone();
        state.server_search = search;
        Some((query, !state.offline))
    });
    let Some((query, online)) = opened else { return };
    save_settings_after(|state| services::remember_search(&mut state.settings.recent_searches, &query, RECENT_SEARCHES));
    mail_search::schedule(query);
    if online {
        let account_id = account_id.to_string();
        spawn("cache-search-message", move || save_cache_for(&account_id));
    }
    open_message(message_id);
}

fn remember_server_message(state: &mut AppState, account_id: &str, message: MailMessage) {
    let mail = state.mail.entry(account_id.to_string()).or_default();
    if mail.messages.iter().any(|old| old.id == message.id) {
        return;
    }
    mail.insert_server_header(message);
    services::sort_newest_first(&mut mail.messages);
}

impl AccountMail {
    fn insert_server_header(&mut self, mut message: MailMessage) {
        if !self.folders.iter().any(|folder| folder.id == message.folder_id) {
            self.folders.push(MailFolder {
                id: message.folder_id.clone(),
                name: "Carpeta del servidor".into(),
                ..MailFolder::default()
            });
        }
        message.found_by_search = true;
        self.messages.push(message);
    }
}

pub fn toggle_thread() {
    let open = mutate(|state| {
        state.thread_open = !state.thread_open;
        state.thread_open
    });
    if open {
        threads::load(false);
    }
}

pub fn open_thread_message(account_id: &str, message_id: &str) {
    let folder = read(|state| state.find_message(account_id, message_id).map(|message| message.display_folder().to_string()));
    let Some(folder) = folder else { return };
    if read(|state| state.selected_account_id != account_id || state.selected_folder_id != folder) {
        select_folder(account_id, &folder);
    }
    open_message(message_id);
}

pub fn open_contact_result(contact_id: String) {
    let query = read(|state| state.query.clone());
    mutate(|state| {
        state.search_open = false;
        state.contact_query = query;
        state.selected_contact = Some(contact_id);
    });
    set_page(AppPage::Contacts);
}

/// "Buscar personas" de la cinta: abre Contactos con esa busqueda.
pub fn set_people_query(query: String) {
    mutate(|state| state.people_query = query);
}

pub fn search_people(query: String) {
    mutate(|state| {
        state.contact_query = query;
        state.people_query.clear();
    });
    set_page(AppPage::Contacts);
}

// ---------- Cinta de Correo ----------

pub fn set_list_filter(filter: services::ListFilter) {
    mutate(|state| {
        state.list_filter = filter;
        state.visible_count = PAGE_SIZE;
    });
}

pub fn set_sort(sort: services::SortBy) {
    save_settings_after(|state| state.settings.sort_by = sort.tag().to_string());
}

pub fn toggle_sort_reverse() {
    save_settings_after(|state| state.settings.sort_reverse = !state.settings.sort_reverse);
}

pub fn toggle_compact_list() {
    save_settings_after(|state| state.settings.compact_list = !state.settings.compact_list);
}

pub fn show_folder_pane(shown: bool) {
    if read(|state| state.settings.hide_folder_pane) == shown {
        save_settings_after(|state| state.settings.hide_folder_pane = !shown);
    }
}

pub fn toggle_folder_pane() {
    save_settings_after(|state| state.settings.hide_folder_pane = !state.settings.hide_folder_pane);
}

/// Ancho elegido para una tarjeta del correo. `None` vuelve al original.
pub fn set_pane_width(pane: crate::layout::Pane, width: Option<f64>) {
    save_settings_after(|state| match pane {
        crate::layout::Pane::Folders => state.settings.folders_width = width,
        crate::layout::Pane::List => state.settings.list_width = width,
    });
}

/// Mueve a cualquier carpeta de la cuenta, como el boton Mover de Outlook.
pub fn move_to_folder(ids: Vec<String>, folder_id: String) {
    let target = read(|state| state.selected_mail()?.folders.iter().find(|folder| folder.id == folder_id).cloned());
    let Some(target) = target else {
        return;
    };
    if read(|state| state.selected_folder_id == target.id) || ids.is_empty() {
        return;
    }
    move_messages(ids, target, "movido(s)");
}

/// Enviar y recibir todas las carpetas: sincroniza todas las cuentas a la vez.
pub fn sync_all() {
    if read(|state| state.offline) {
        set_notice(Severity::Warning, "Estás trabajando sin conexión. Desactívalo en Enviar y recibir para sincronizar.");
        return;
    }
    let ids = read(|state| state.settings.accounts.iter().map(|account| account.id.clone()).collect::<Vec<_>>());
    for id in ids {
        sync_account(&id);
    }
}

pub fn toggle_offline() {
    let offline = mutate(|state| {
        state.offline = !state.offline;
        if state.offline {
            state.server_search = None;
            if state.thread_lookup.as_ref().is_some_and(|lookup| lookup.status == threads::ThreadStatus::Loading) {
                state.thread_lookup = None;
            }
        }
        state.offline
    });
    if offline {
        set_notice(Severity::Info, "Trabajando sin conexión: no se sincroniza ni se envía correo.");
    } else {
        mutate(|state| state.notice = None);
        sync_all();
    }
}

/// Estado de cada cuenta, para "Mostrar progreso".
pub fn sync_progress(state: &AppState) -> String {
    if state.offline {
        return "Trabajando sin conexión.".to_string();
    }
    let lines: Vec<String> = state
        .settings
        .accounts
        .iter()
        .map(|account| {
            let mail = state.mail.get(&account.id);
            let status = match mail {
                Some(mail) if mail.syncing => "sincronizando...".to_string(),
                Some(mail) if mail.error.is_some() => format!("error: {}", mail.error.clone().unwrap_or_default()),
                Some(mail) if mail.synced_once => "al día".to_string(),
                _ => "pendiente".to_string(),
            };
            format!("{}: {status}", account.label())
        })
        .collect();
    if lines.is_empty() { "No hay cuentas.".to_string() } else { lines.join("\n") }
}

/// Guardar como: el mensaje abierto en un .html de Descargas, que abre cualquier navegador.
pub fn save_message_as() {
    let target = read(|state| {
        let message = state.selected_message()?.clone();
        match state.selected_body()? {
            BodyState::Loaded(body) => Some((message, body.clone())),
            _ => None,
        }
    });
    let Some((message, body)) = target else {
        set_notice(Severity::Warning, "Abre un mensaje y espera a que cargue para guardarlo.");
        return;
    };
    let content = crate::html::saved_message_document(&message, &body);
    let name = format!("{}.html", if message.subject.trim().is_empty() { "Mensaje" } else { message.subject.trim() });
    match storage::save_attachment_to_downloads(&name, content.as_bytes()) {
        Ok(path) => set_notice(Severity::Success, format!("Guardado en {}", path.display())),
        Err(error) => set_notice(Severity::Error, format!("No se pudo guardar el mensaje: {error}")),
    }
}

pub fn export_eml() {
    let target = read(|state| {
        if state.offline {
            return None;
        }
        Some((state.selected_account()?.clone(), state.selected_message()?.clone()))
    });
    let Some((account, message)) = target else {
        set_notice(Severity::Warning, "Abre un mensaje con conexión para exportarlo en formato EML.");
        return;
    };
    spawn("export-mail", move || {
        let name = format!("{}.eml", if message.subject.trim().is_empty() { "Mensaje" } else { message.subject.trim() });
        match connectors::fetch_raw(&account, &message).and_then(|contents| storage::save_attachment_to_downloads(&name, &contents)) {
            Ok(path) => set_notice(Severity::Success, format!("Correo exportado a {}", path.display())),
            Err(error) => set_notice(Severity::Error, format!("No se pudo exportar el correo: {error}")),
        }
    });
}

pub fn pick_eml() {
    spawn("open-eml", || {
        if let Some(path) = rfd::FileDialog::new().set_title("Abrir correo EML").add_filter("Correo electrónico", &["eml"]).pick_file() {
            open_eml(path);
        }
    });
}

/// Enseña un correo guardado en un archivo.
pub fn open_eml(path: PathBuf) {
    spawn("read-eml", move || {
        let parsed = (|| {
            use std::io::Read as _;
            const MAX_EML_BYTES: u64 = 64 * 1024 * 1024;
            let mut raw = Vec::new();
            let input = std::fs::File::open(&path).map_err(|error| error.to_string())?;
            input.take(MAX_EML_BYTES + 1).read_to_end(&mut raw).map_err(|error| error.to_string())?;
            if raw.len() as u64 > MAX_EML_BYTES {
                return Err("El archivo supera el límite de 64 MB del lector EML.".into());
            }
            connectors::read_eml(&raw)
        })();
        match parsed {
            Ok(mail) => mutate(|state| {
                state.selected_message_id = None;
                state.external_mail = Some(Arc::new(mail));
                state.page = AppPage::Mail;
                state.mail_tab = MailTab::Home;
                if !state.compose.popped {
                    state.compose.open = false;
                }
            }),
            Err(error) => set_notice(Severity::Error, format!("No se pudo abrir el archivo: {error}")),
        }
    });
}

pub fn close_eml() {
    mutate(|state| state.external_mail = None);
}

pub fn export_settings() {
    let settings = read(|state| state.settings.clone());
    spawn("export-settings", move || {
        let Some(path) = rfd::FileDialog::new().set_title("Exportar configuración de Pulse Mail")
            .set_file_name("pulse-mail-config.json").add_filter("Configuración JSON", &["json"]).save_file()
        else { return };
        let notice = match storage::export_user_settings(&path, settings) {
            Ok(()) => Notice::new(Severity::Success, format!("Configuración guardada en {}", path.display())),
            Err(error) => Notice::new(Severity::Error, format!("No se pudo exportar la configuración: {error}")),
        };
        mutate(|state| state.settings_notice = Some(notice));
    });
}

/// Guardar datos adjuntos: todos los del mensaje abierto, en Descargas.
pub fn save_all_attachments() {
    let target = read(|state| {
        let account = state.selected_account()?.clone();
        let message = state.selected_message()?.clone();
        match state.selected_body()? {
            BodyState::Loaded(body) => Some((account, message, body.attachments.clone())),
            _ => None,
        }
    });
    let Some((account, message, attachments)) = target else {
        set_notice(Severity::Warning, "Abre un mensaje con datos adjuntos para guardarlos.");
        return;
    };
    if attachments.is_empty() {
        set_notice(Severity::Info, "Este mensaje no tiene datos adjuntos.");
        return;
    }
    set_notice(Severity::Info, format!("Guardando {} archivo(s)...", attachments.len()));
    spawn("attachments", move || {
        let mut saved = 0;
        let mut failed = Vec::new();
        for attachment in &attachments {
            let result = connectors::download_attachment(&account, &message, &attachment.id)
                .and_then(|contents| storage::save_attachment_to_downloads(&attachment.name, &contents));
            match result {
                Ok(_) => saved += 1,
                Err(_) => failed.push(attachment.name.clone()),
            }
        }
        if failed.is_empty() {
            set_notice(Severity::Success, format!("{saved} archivo(s) guardado(s) en Descargas."));
        } else {
            set_notice(Severity::Warning, format!("Guardados {saved}. No se pudieron guardar: {}", failed.join(", ")));
        }
    });
}

pub fn open_data_folder() {
    let _ = std::process::Command::new("explorer.exe").arg(storage::data_dir()).spawn();
}

/// Abre direcciones que no son web (la Store, Opinion de Windows) con su aplicacion.
pub fn open_uri(uri: &str) {
    if let Err(error) = std::process::Command::new("explorer.exe").arg(uri).spawn() {
        set_notice(Severity::Error, format!("No se pudo abrir: {error}"));
    }
}

pub fn show_help_dialog(dialog: Option<HelpDialog>) {
    mutate(|state| state.help_dialog = dialog);
}

// ---------- Tarjeta de contacto ----------

/// Cada entrada o salida del puntero invalida los temporizadores anteriores.
static PERSON_HOVER: AtomicU64 = AtomicU64::new(0);
const PERSON_CARD_OPEN_DELAY: Duration = Duration::from_millis(450);
const PERSON_CARD_CLOSE_DELAY: Duration = Duration::from_millis(400);

fn after_hover_delay(delay: Duration, action: impl FnOnce() + Send + 'static) {
    let generation = PERSON_HOVER.fetch_add(1, Ordering::SeqCst) + 1;
    spawn("person-card", move || {
        thread::sleep(delay);
        if PERSON_HOVER.load(Ordering::SeqCst) == generation {
            action();
        }
    });
}

/// El puntero llega al nombre de una persona: su tarjeta se abre si se queda un momento.
pub fn hover_person(person: String) {
    after_hover_delay(PERSON_CARD_OPEN_DELAY, move || open_person_card(&person));
}

/// El puntero sale del nombre o de la tarjeta: se cierra si no vuelve enseguida.
pub fn leave_person() {
    after_hover_delay(PERSON_CARD_CLOSE_DELAY, || {
        mutate(|state| {
            if state.person_card.as_ref().is_some_and(|card| !card.pinned) {
                state.person_card = None;
            }
        });
    });
}

/// El puntero entra en la tarjeta abierta: se cancela su cierre.
pub fn keep_person_card() {
    PERSON_HOVER.fetch_add(1, Ordering::SeqCst);
}

/// Abre ya la tarjeta, por ejemplo al tocar el nombre.
pub fn open_person_card(person: &str) {
    PERSON_HOVER.fetch_add(1, Ordering::SeqCst);
    let Some(card) = read(|state| state.person_card_for(person)) else {
        return;
    };
    let email = card.email.clone();
    let pinned = read(|state| state.person_card.as_ref().is_some_and(|open| open.pinned && open.email == email));
    mutate(|state| state.person_card = Some(PersonCard { pinned, ..card }));
    resolve_photo(email);
}

pub fn close_person_card() {
    PERSON_HOVER.fetch_add(1, Ordering::SeqCst);
    mutate(|state| state.person_card = None);
}

pub fn toggle_person_card_pin() {
    mutate(|state| {
        if let Some(card) = &mut state.person_card {
            card.pinned = !card.pinned;
        }
    });
}

pub fn email_person(email: String) {
    close_person_card();
    compose_to(&email);
}

pub fn copy_person_address(email: String) {
    let copied = crate::webhost::copy_text(&email);
    mutate(|state| {
        if let Some(card) = &mut state.person_card {
            card.copied = copied;
        }
    });
}

/// Muestra los correos de esa persona en la carpeta abierta.
pub fn search_person(email: String) {
    close_person_card();
    set_query(email);
}

pub fn message_sender_address(account_id: &str, message_id: &str) -> Option<String> {
    read(|state| state.find_message(account_id, message_id)
        .map(|message| crate::model::recipient_address(&message.sender).to_string()))
}

pub fn show_inbox_digest() {
    if !read(|state| state.compose.open) {
        mutate(|state| {
            state.selected_message_id = None;
            state.external_mail = None;
            state.selection_mode = false;
            state.checked.clear();
        });
        digest::refresh_if_due();
    }
}

/// Busca la foto una sola vez por direccion: la guardada, la de su contacto de Microsoft y, si
/// esta activado, la de Gravatar.
fn resolve_photo(email: String) {
    let key = crate::photos::normalize_email(&email);
    if read(|state| state.photo_uris.contains_key(&key)) {
        return;
    }
    if let Some(uri) = crate::photos::cached(&key) {
        mutate(|state| state.photo_uris.insert(key, Some(uri)));
        return;
    }
    let (contact, gravatar) = read(|state| {
        let contact = state.contact_with_email(&key).and_then(|(account_id, contact)| {
            let account = state.settings.accounts.iter().find(|account| account.id == account_id)?;
            Some((account.clone(), contact.id))
        });
        (contact, state.settings.gravatar_photos)
    });
    // Mientras se busca, no se vuelve a pedir.
    mutate(|state| state.photo_uris.insert(key.clone(), None));
    spawn("person-photo", move || {
        let from_contact = contact.and_then(|(account, contact_id)| {
            connectors::contact_photo(&account, &contact_id)
                .ok()
                .flatten()
                .and_then(|bytes| crate::photos::store(&key, &bytes).ok())
        });
        let uri = from_contact.or_else(|| if gravatar { crate::photos::gravatar_url(&key) } else { None });
        if uri.is_some() {
            mutate(|state| state.photo_uris.insert(key, uri));
        }
    });
}

pub fn set_notify_mail(enabled: bool) {
    save_settings_after(|state| state.settings.notify_mail = enabled);
}

pub fn set_keep_running(enabled: bool) {
    save_settings_after(|state| state.settings.keep_running = enabled);
}

pub fn set_hidden(hidden: bool) {
    if read(|state| state.hidden) != hidden {
        mutate(|state| state.hidden = hidden);
    }
}

/// La primera vez que se cierra la ventana se cuenta que la app sigue y como salir.
pub fn explain_background() {
    if read(|state| state.settings.keep_running_explained) {
        return;
    }
    save_settings_after(|state| state.settings.keep_running_explained = true);
    notify::show(notify::Toast {
        title: "Pulse Mail sigue abierto".to_string(),
        lines: vec![
            "Seguirá avisándote del correo y las citas desde el icono junto al reloj.".to_string(),
            "Para salir, clic derecho en el icono. Se cambia en Configuración › General.".to_string(),
        ],
        tag: "segundo-plano".to_string(),
        group: "ayuda",
        sound: "ms-winsoundevent:Notification.Default",
        ..notify::Toast::default()
    });
}

/// Pregunta a Windows si la app se inicia con el: se puede cambiar tambien desde fuera.
pub fn check_startup() {
    spawn("startup-state", || {
        let enabled = crate::startup::is_enabled();
        if read(|state| state.starts_with_windows) != enabled {
            mutate(|state| state.starts_with_windows = enabled);
        }
    });
}

pub fn set_start_with_windows(enabled: bool) {
    // El interruptor tambien llama al recibir su valor.
    if read(|state| state.starts_with_windows) == enabled {
        return;
    }
    mutate(|state| state.starts_with_windows = enabled);
    spawn("startup-change", move || {
        if let Err(error) = crate::startup::set_enabled(enabled) {
            mutate(|state| {
                state.starts_with_windows = !enabled;
                state.settings_notice = Some(Notice::new(Severity::Warning, error));
            });
        }
    });
}

pub fn set_notify_reminders(enabled: bool) {
    save_settings_after(|state| state.settings.notify_reminders = enabled);
}

pub fn set_taskbar_badge(enabled: bool) {
    save_settings_after(|state| state.settings.taskbar_badge = enabled);
}

pub fn set_notify_sound(enabled: bool) {
    save_settings_after(|state| state.settings.notify_sound = enabled);
}

pub fn set_compact_list(enabled: bool) {
    save_settings_after(|state| state.settings.compact_list = enabled);
}

/// Cambia el fondo de la ventana. Vacio: sin imagen.
pub fn set_background(background: &str) {
    let previous = read(|state| state.settings.background.clone());
    if previous == background {
        return;
    }
    save_settings_after(|state| state.settings.background = background.to_string());
    crate::backdrop::forget(&previous);
}

pub fn set_background_strength(percent: f64) {
    let percent = percent.round().clamp(5.0, 100.0) as u32;
    if read(|state| state.settings.background_strength) != percent {
        save_settings_after(|state| state.settings.background_strength = percent);
    }
}

pub fn set_background_through_cards(enabled: bool) {
    save_settings_after(|state| state.settings.background_through_cards = enabled);
}

pub fn pick_background() {
    let dialog = crate::native::owned_file_dialog(
        rfd::FileDialog::new().set_title("Elegir imagen de fondo").add_filter("Imágenes", LOGO_FORMATS),
    );
    spawn("pick-background", move || {
        let Some(file) = dialog.pick_file() else { return };
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos());
        let result = logo_extension(&file)
            .ok_or_else(|| "Elige una imagen PNG, JPG, GIF, BMP o WebP.".to_string())
            .and_then(|extension| {
                validate_logo(&file)?;
                crate::backdrop::import(&file, &extension, stamp)
            });
        match result {
            Ok(background) => set_background(&background),
            Err(error) => mutate(|state| state.settings_notice = Some(Notice::new(Severity::Warning, error))),
        }
    });
}

pub fn set_gravatar_photos(enabled: bool) {
    save_settings_after(|state| {
        state.settings.gravatar_photos = enabled;
        // Con la opcion cambiada, cada direccion se vuelve a resolver.
        state.photo_uris.clear();
    });
}

pub fn set_category_filter(category: &str) {
    mutate(|state| {
        state.category_filter = category.to_string();
        state.visible_count = PAGE_SIZE;
        state.selected_message_id = None;
    });
}

pub fn toggle_selection_mode() {
    mutate(|state| {
        state.selection_mode = !state.selection_mode;
        state.checked.clear();
        state.selection_anchor = None;
    });
}

/// Entra en modo seleccion; el correo abierto, si lo hay, queda marcado como en Outlook.
fn start_selection(state: &mut AppState) {
    if !state.selection_mode {
        state.selection_mode = true;
        state.checked.clear();
        if let Some(row) = state.selected_row() {
            state.selection_anchor = Some(row.clone());
            state.checked.push(row);
        }
    }
}

/// Ctrl+clic: marca o desmarca un correo.
pub fn toggle_check(account_id: &str, message_id: &str) {
    mutate(|state| {
        start_selection(state);
        let row = (account_id.to_string(), message_id.to_string());
        if let Some(index) = state.checked.iter().position(|item| *item == row) {
            state.checked.remove(index);
        } else {
            state.checked.push(row.clone());
        }
        state.selection_anchor = Some(row);
    });
}

/// Mayus+clic: marca todos los correos entre el ultimo marcado (o el abierto) y el pulsado.
pub fn check_range(account_id: &str, message_id: &str) {
    mutate(|state| {
        let row = (account_id.to_string(), message_id.to_string());
        let anchor = state.selection_anchor.clone().or_else(|| state.selected_row());
        start_selection(state);
        let rows = state.visible_rows();
        for item in rows_between(&rows, anchor.as_ref(), &row) {
            if !state.checked.contains(item) {
                state.checked.push(item.clone());
            }
        }
    });
}

/// Filas de `anchor` a `row`, en cualquier sentido. Sin ancla (o si ya no esta), solo `row`.
fn rows_between<'a>(rows: &'a [(String, String)], anchor: Option<&(String, String)>, row: &(String, String)) -> &'a [(String, String)] {
    let Some(end) = rows.iter().position(|item| item == row) else { return &[] };
    let start = anchor.and_then(|anchor| rows.iter().position(|item| item == anchor)).unwrap_or(end);
    &rows[start.min(end)..=start.max(end)]
}

/// Pulsar el titulo de un dia: marca todos sus correos, o los desmarca si ya lo estaban.
pub fn check_group(rows: Vec<(String, String)>) {
    mutate(|state| {
        start_selection(state);
        if rows.iter().all(|row| state.checked.contains(row)) {
            state.checked.retain(|row| !rows.contains(row));
        } else {
            for row in rows {
                if !state.checked.contains(&row) {
                    state.checked.push(row);
                }
            }
        }
    });
}

/// Marcados agrupados por cuenta, en el orden en que se marcaron.
fn checked_by_account() -> Vec<(MailAccount, Vec<String>)> {
    read(|state| {
        let mut groups: Vec<(MailAccount, Vec<String>)> = Vec::new();
        for (account_id, id) in &state.checked {
            let Some(account) = state.settings.accounts.iter().find(|account| account.id == *account_id) else { continue };
            match groups.iter_mut().find(|(group, _)| group.id == account.id) {
                Some((_, ids)) => ids.push(id.clone()),
                None => groups.push((account.clone(), vec![id.clone()])),
            }
        }
        groups
    })
}

/// Lleva los marcados de cada cuenta a su carpeta con ese papel (Archivo, Papelera, No deseado).
/// Tras actuar sobre los marcados se sale del modo seleccion, como en Outlook.
fn end_selection() {
    mutate(|state| {
        state.selection_mode = false;
        state.selection_anchor = None;
        state.checked.clear();
    });
}

fn move_checked(role: FolderRole, done: &'static str) -> usize {
    let mut missing = 0;
    let groups = checked_by_account();
    end_selection();
    for (account, ids) in groups {
        let target = read(|state| {
            let mail = state.mail.get(&account.id)?;
            let target = services::folder_with_role(&mail.folders, role)?.clone();
            let ids: Vec<String> = ids.iter().filter(|id| {
                mail.messages.iter().any(|message| message.id == **id && message.display_folder() != target.id)
            }).cloned().collect();
            Some((target, ids))
        });
        match target {
            Some((target, ids)) if !ids.is_empty() => move_in_account(account, ids, target, done),
            Some(_) => {}
            None => missing += 1,
        }
    }
    missing
}

pub fn archive_checked() {
    if move_checked(FolderRole::Archive, "archivado(s)") > 0 {
        set_notice(Severity::Warning, "Alguna cuenta no tiene carpeta de archivo: sus correos siguen donde estaban.");
    }
}

/// A la papelera; los que ya estaban en ella se borran del todo, como con un solo correo.
pub fn delete_checked() {
    let in_trash: Vec<String> = read(|state| {
        let Some(mail) = state.selected_mail() else { return Vec::new() };
        let trash = services::folder_with_role(&mail.folders, FolderRole::Trash).map(|folder| folder.id.clone());
        if trash.as_deref() != Some(state.selected_folder_id.as_str()) || state.unified_inbox {
            return Vec::new();
        }
        state.checked.iter().filter(|(account, _)| *account == state.selected_account_id).map(|(_, id)| id.clone()).collect()
    });
    if !in_trash.is_empty() {
        end_selection();
        delete_messages(in_trash);
        return;
    }
    if move_checked(FolderRole::Trash, "enviado(s) a la papelera") > 0 {
        set_notice(Severity::Warning, "Alguna cuenta no tiene papelera: sus correos siguen donde estaban.");
    }
}

pub fn junk_checked() {
    if move_checked(FolderRole::Junk, "llevado(s) a No deseado") > 0 {
        set_notice(Severity::Warning, "Alguna cuenta no tiene carpeta de correo no deseado.");
    }
}

/// `None`: si alguno esta sin leer se marcan todos como leidos; si no, como no leidos.
pub fn read_checked(flag: Option<bool>) {
    forget_removal_mark();
    let groups = checked_by_account();
    let flag = flag.unwrap_or_else(|| read(|state| groups.iter().any(|(account, ids)| {
        state.mail.get(&account.id).is_some_and(|mail| mail.messages.iter().any(|message| message.unread && ids.contains(&message.id)))
    })));
    end_selection();
    for (account, ids) in groups {
        set_account_messages_read(&account.id, ids, flag);
    }
}

/// Clic en un mensaje: lo marca en modo seleccion; si no, lo abre.
/// Ultima fila pulsada, para reconocer el doble clic (Reactor no publica DoubleTapped).
static LAST_TAP: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// Pulsar una fila. Devuelve la cuenta y el correo si ha sido un doble clic, para abrirlo aparte.
/// `shift` y `control` vienen del propio evento del clic: leer el teclado despues llega tarde.
pub fn activate_message(account_id: &str, message_id: &str, shift: bool, control: bool) -> Option<(String, String)> {
    match (shift, control) {
        (true, _) => {
            check_range(account_id, message_id);
            return None;
        }
        (false, true) => {
            toggle_check(account_id, message_id);
            return None;
        }
        _ => {}
    }
    if read(|state| state.selection_mode) {
        toggle_check(account_id, message_id);
        return None;
    }
    mail_search::bring_result(account_id, message_id);
    if !select_row_account(account_id, message_id) {
        return None;
    }
    let key = body_key(account_id, message_id);
    let double = {
        let mut last = LAST_TAP.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        let double = last
            .as_ref()
            .is_some_and(|(id, at)| id == &key && now.duration_since(*at) <= double_click_time());
        *last = if double { None } else { Some((key, now)) };
        double
    };
    if double {
        return Some((account_id.to_string(), message_id.to_string()));
    }
    open_message(message_id);
    None
}

fn select_row_account(account_id: &str, message_id: &str) -> bool {
    if read(|state| state.selected_account_id == account_id
        && state.find_message(account_id, message_id).is_some_and(|message| message.display_folder() == state.selected_folder_id))
    {
        return true;
    }
    mutate(|state| {
        if !state.unified_inbox && !state.search_everywhere {
            return false;
        }
        // Se abre en el mismo cambio: soltar antes el anterior hacia parpadear el resumen y volvia
        // a montar el motor del lector.
        state.select_row(account_id, message_id)
    })
}

fn double_click_time() -> Duration {
    // SAFETY: funcion sin parametros que solo lee la configuracion del usuario.
    let millis = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    Duration::from_millis(u64::from(if millis == 0 { 500 } else { millis }))
}

fn open_message(message_id: &str) {
    let (unread, left_behind) = mutate(|state| {
        let left_behind = state.opened_by_removal.take();
        state.external_mail = None;
        state.selected_message_id = Some(message_id.to_string());
        state.notice = None;
        // Con la redaccion en su ventana, leer otro correo no la cierra.
        if !state.compose.popped {
            state.compose.open = false;
        }
        (state.selected_message().is_some_and(|message| message.unread), left_behind)
    });
    // El que se abrio solo al borrar otro ya se ha visto: cuenta como leido al dejarlo.
    if let Some((account_id, seen)) = left_behind
        && seen != message_id
        && read(|state| state.find_message(&account_id, &seen).is_some_and(|message| message.unread))
    {
        set_account_messages_read(&account_id, vec![seen], true);
    }
    if unread {
        set_messages_read(vec![message_id.to_string()], true);
    }
    load_selected_body();
}

/// Correo anterior o siguiente de la lista, con las flechas o Ctrl+, y Ctrl+. como en Outlook.
pub fn step_message(step: isize) {
    let busy = read(|state| {
        state.page != AppPage::Mail
            || state.mail_tab == MailTab::File
            || state.selection_mode
            || state.search_open
            || (state.compose.open && !state.compose.popped)
    });
    if busy {
        return;
    }
    let Some((account_id, message_id)) = read(|state| state.row_by_step(step)) else { return };
    mail_search::bring_result(&account_id, &message_id);
    if select_row_account(&account_id, &message_id) {
        open_message(&message_id);
        crate::native::show_message_row(&account_id, &message_id);
        load_more_if_last_row();
    }
}

/// Al llegar con el teclado al final de la lista se traen los siguientes, como al desplazarla.
fn load_more_if_last_row() {
    let last = read(|state| state.visible_rows().last() == state.selected_row().as_ref());
    if last {
        load_more_near_end();
    }
}

/// Descarga el cuerpo del mensaje seleccionado si aun no se tiene.
fn load_selected_body() {
    let Some((account_id, message_id)) =
        read(|state| Some((state.selected_account_id.clone(), state.selected_message_id.clone()?)))
    else {
        return;
    };
    show_cached_body(&account_id, &message_id);
    ensure_body(&account_id, &message_id);
    prepare_next_body(account_id, message_id);
}

/// Lo ya descargado se lee en el acto: pasar por "cargando" dejaba el lector en blanco un instante
/// en cada cambio de correo.
fn show_cached_body(account_id: &str, message_id: &str) {
    let key = body_key(account_id, message_id);
    if read(|state| matches!(state.bodies.get(&key), Some(BodyState::Loaded(_) | BodyState::Loading))) {
        return;
    }
    // Si no se puede ahora mismo, `ensure_body` lo hace en segundo plano.
    let fresh = |body: &MessageBody| !body.may_hide_invitation() || read(|state| state.offline);
    if let Some(body) = storage::mail_db::load_body_now(account_id, message_id).filter(fresh) {
        let check = mutate(|state| {
            state.make_room_for_body();
            state.bodies.insert(key, BodyState::Loaded(Arc::new(body)));
            scam::prepare(state, account_id, message_id)
        });
        if check {
            scam::start(account_id, message_id);
        }
    }
}

/// Tras un momento en un correo se va trayendo el siguiente, para que al pasar a el ya este.
/// No lo marca como leido.
fn prepare_next_body(account_id: String, message_id: String) {
    after_hover_delay(Duration::from_millis(700), move || {
        let next = read(|state| {
            let here = state.selected_row().is_some_and(|(account, id)| account == account_id && id == message_id);
            if !here || state.offline || state.bodies.len() + 1 >= MAX_BODIES_IN_MEMORY {
                return None;
            }
            state.row_by_step(1)
        });
        if let Some((account, id)) = next {
            ensure_body(&account, &id);
        }
    });
}

/// Descarga el cuerpo de un correo de cualquier cuenta si aun no se tiene.
pub fn ensure_body(account_id: &str, message_id: &str) {
    let Some((account, message, key)) = mutate(|state| {
        let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
        let message = state.find_message(account_id, message_id)?.clone();
        let key = body_key(&account.id, &message.id);
        if matches!(state.bodies.get(&key), Some(BodyState::Loaded(_) | BodyState::Loading)) {
            return None;
        }
        state.make_room_for_body();
        state.bodies.insert(key.clone(), BodyState::Loading);
        Some((account, message, key))
    }) else {
        return;
    };

    spawn("fetch-body", move || {
        let cached = storage::mail_db::load_body(&account.id, &message.id).unwrap_or_else(|error| {
            storage::log_fault("mail-cache-body", &error);
            None
        });
        // Uno guardado antes de entender las invitaciones se baja otra vez, si se puede.
        let (cached, old) = match cached {
            Some(body) if body.may_hide_invitation() => (None, Some(body)),
            cached => (cached, None),
        };
        let result = if let Some(body) = cached {
            Ok(body)
        } else if read(|state| state.offline) {
            Err("Este mensaje todavía no se ha descargado. Conéctate para leerlo completo.".into())
        } else {
            connectors::fetch_body(&account, &message).inspect(|body| cache_body(&account.id, &message.id, body))
        };
        let result = result.or_else(|error| old.ok_or(error));
        let check = mutate(|state| {
            if state.find_message(&account.id, &message.id).is_none() {
                state.bodies.remove(&key);
                return false;
            }
            let loaded = result.is_ok();
            state.bodies.insert(
                key,
                match result {
                    Ok(body) => BodyState::Loaded(Arc::new(body)),
                    Err(error) => BodyState::Failed(error),
                },
            );
            loaded && scam::prepare(state, &account.id, &message.id)
        });
        if check {
            scam::start(&account.id, &message.id);
        }
    });
}

/// Guarda en disco un cuerpo recien descargado.
fn cache_body(account_id: &str, message_id: &str, body: &MessageBody) {
    let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if read(|state| state.find_message(account_id, message_id).is_none()) {
        return;
    }
    let saved = storage::mail_db::save_body(account_id, message_id, body).and_then(|exists| {
        if !exists {
            write_cache_snapshot(account_id)?;
            storage::mail_db::save_body(account_id, message_id, body)?;
        }
        Ok(())
    });
    if let Err(error) = saved {
        storage::log_fault("mail-cache-body", &error);
    } else {
        semantic::schedule(account_id);
    }
}

fn set_messages_read(ids: Vec<String>, read_flag: bool) {
    let account_id = read(|state| state.selected_account_id.clone());
    set_account_messages_read(&account_id, ids, read_flag);
}

fn set_account_messages_read(account_id: &str, ids: Vec<String>, read_flag: bool) {
    let writer = MAIL_WRITER.get_or_init(start_mail_writer);
    mutate(|state| {
        if !state.settings.accounts.iter().any(|account| account.id == account_id) {
            return;
        }
        let ids: Vec<_> = ids.into_iter().filter(|id| {
            state.mail.get(account_id).is_none_or(|mail| !mail.pending_moves.iter().any(|item| {
                item.message.id == *id && item.status == storage::mail_db::moves::MoveStatus::Sending
            }))
        }).collect();
        let changed = state.apply_read(account_id, &ids, read_flag);
        if !changed.is_empty()
            && writer.send(MailWrite::Read(account_id.to_string(), changed, read_flag)).is_err()
        {
            state.apply_read(account_id, &ids, !read_flag);
            state.notice = Some(Notice::new(Severity::Error, "No se pudo iniciar el guardado del estado de lectura."));
        }
    });
}

/// Si se ha elegido a mano que siga sin leer, pasar a otro correo no lo cambia.
fn forget_removal_mark() {
    if read(|state| state.opened_by_removal.is_some()) {
        mutate(|state| state.opened_by_removal = None);
    }
}

enum MailWrite {
    Read(String, Vec<MailMessage>, bool),
    Move(MailAccount, Vec<String>, MailFolder),
    CancelMove(String, i64),
    Flush(mpsc::Sender<()>),
}

static MAIL_WRITER: OnceLock<mpsc::Sender<MailWrite>> = OnceLock::new();

pub fn flush_mail_changes() {
    if let Some(writer) = MAIL_WRITER.get() {
        let (reply, completed) = mpsc::channel();
        if writer.send(MailWrite::Flush(reply)).is_ok() {
            let _ = completed.recv_timeout(Duration::from_secs(3));
        }
    }
}

fn start_mail_writer() -> mpsc::Sender<MailWrite> {
    let (writer, pending) = mpsc::channel::<MailWrite>();
    spawn("mail-writer", move || {
        while let Ok(change) = pending.recv() {
            let (account_id, changed, read_flag) = match change {
                MailWrite::Read(account_id, changed, read_flag) => (account_id, changed, read_flag),
                MailWrite::Move(account, ids, target) => {
                    moves::stage(&account, &ids, &target);
                    continue;
                }
                MailWrite::CancelMove(account, sequence) => {
                    moves::cancel(&account, sequence);
                    continue;
                }
                MailWrite::Flush(reply) => {
                    let _ = reply.send(());
                    continue;
                }
            };
            let result = {
                let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if !read(|state| state.mail.contains_key(&account_id)) {
                    continue;
                }
                storage::mail_db::queue_reads(&account_id, &changed, read_flag)
            };
            if let Err(error) = result {
                let ids: Vec<String> = changed.into_iter().map(|message| message.id).collect();
                mutate(|state| {
                    state.apply_read(&account_id, &ids, !read_flag);
                    state.notice = Some(Notice::new(Severity::Error, format!("No se pudo guardar el cambio de lectura: {error}")));
                });
            } else if read(|state| state.offline) {
                save_cache_for(&account_id);
            } else {
                sync_with_new_settings(&account_id);
            }
        }
    });
    writer
}

/// Si alguno esta sin leer, marca todos como leidos; si no, todos como no leidos.
pub fn toggle_read(ids: Vec<String>) {
    forget_removal_mark();
    let any_unread = read(|state| {
        state
            .selected_mail()
            .is_some_and(|mail| mail.messages.iter().any(|message| message.unread && ids.contains(&message.id)))
    });
    set_messages_read(ids, any_unread);
}

/// Marca para seguimiento, como la bandera de Outlook: si alguno no la tiene se marcan todos;
/// si ya la tienen todos, se quita. Se ve al momento y se guarda en el servidor en segundo plano.
pub fn toggle_flag(ids: Vec<String>) {
    let changed = mutate(|state| {
        let account = state.selected_account()?.clone();
        let mail = state.mail.get_mut(&account.id)?;
        // Un correo con un movimiento pendiente aun no tiene su id definitivo en el servidor.
        let targets: Vec<&mut MailMessage> = mail
            .messages
            .iter_mut()
            .filter(|message| ids.contains(&message.id) && message.pending_folder_id.is_none())
            .collect();
        if targets.is_empty() {
            return None;
        }
        let flag = targets.iter().any(|message| !message.flagged);
        let mut changed = Vec::new();
        for message in targets {
            if message.flagged != flag {
                message.flagged = flag;
                changed.push(message.clone());
            }
        }
        Some((account, changed, flag))
    });
    let Some((account, changed, flag)) = changed else {
        set_notice(Severity::Warning, "Ese correo se está moviendo: márcalo cuando termine.");
        return;
    };
    if changed.is_empty() {
        return;
    }
    if read(|state| state.offline) {
        // Sin cola de cambios para las marcas: mejor no mostrar una que el servidor no tendra.
        mutate(|state| {
            if let Some(mail) = state.mail.get_mut(&account.id) {
                for item in mail.messages.iter_mut().filter(|item| changed.iter().any(|message| message.id == item.id)) {
                    item.flagged = !flag;
                }
            }
            state.notice = Some(Notice::new(Severity::Warning, "Sin conexión: vuelve a marcarlo cuando estés conectado."));
        });
        return;
    }
    spawn("set-flag", move || {
        let failed: Vec<(MailMessage, String)> = changed
            .into_iter()
            .filter_map(|message| connectors::set_flagged(&account, &message, flag).err().map(|error| (message, error)))
            .collect();
        if let Some((_, error)) = failed.first() {
            let error = error.clone();
            mutate(|state| {
                if let Some(mail) = state.mail.get_mut(&account.id) {
                    for (message, _) in &failed {
                        if let Some(item) = mail.messages.iter_mut().find(|item| item.id == message.id) {
                            item.flagged = !flag;
                        }
                    }
                }
                state.notice = Some(Notice::new(Severity::Error, format!("No se pudo cambiar la marca: {error}")));
            });
        }
        // Con lo que de verdad quedo en el servidor, para que al reabrir se vea igual.
        let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = write_cache_snapshot(&account.id) {
            storage::log_fault("flag-cache", &error);
        }
    });
}

fn set_notice(severity: Severity, text: impl Into<String>) {
    let notice = Notice::new(severity, text);
    let shown = notice.clone();
    mutate(|state| state.notice = Some(notice));
    // Lo que ha salido bien no hace falta cerrarlo a mano; avisos y errores esperan.
    if severity == Severity::Success {
        after_hover_delay(Duration::from_secs(6), move || {
            if read(|state| state.notice.as_ref() == Some(&shown)) {
                dismiss_notice();
            }
        });
    }
}

pub fn dismiss_notice() {
    mutate(|state| state.notice = None);
}

pub fn archive_messages(ids: Vec<String>) {
    let target = read(|state| {
        let folders = &state.selected_mail()?.folders;
        services::folder_with_role(folders, FolderRole::Archive).cloned()
    });
    let Some(target) = target else {
        set_notice(Severity::Warning, "Esta cuenta no tiene carpeta de archivo.");
        return;
    };
    if read(|state| state.selected_folder_id == target.id) {
        set_notice(Severity::Info, "Estos mensajes ya están en el archivo.");
        return;
    }
    move_messages(ids, target, "archivado(s)");
}

/// Lleva a la papelera. Desde la papelera, o sin ella, pide confirmar el borrado definitivo.
pub fn delete_messages(ids: Vec<String>) {
    let (trash, current_folder) = read(|state| {
        (
            state
                .selected_mail()
                .and_then(|mail| services::folder_with_role(&mail.folders, FolderRole::Trash).cloned()),
            state.selected_folder_id.clone(),
        )
    });
    match trash {
        Some(trash) if trash.id != current_folder => move_messages(ids, trash, "enviado(s) a la papelera"),
        _ => mutate(|state| {
            if has_pending_move(state, &state.selected_account_id, &ids) {
                state.notice = Some(Notice::new(Severity::Warning, "Revisa los movimientos pendientes antes de borrar definitivamente."));
            } else {
                state.confirm_delete_account_id = state.selected_account_id.clone();
                state.confirm_permanent_delete = ids;
            }
        }),
    }
}

fn move_messages(ids: Vec<String>, target: MailFolder, done: &'static str) {
    if let Some(account) = read(|state| state.selected_account().cloned()) {
        move_in_account(account, ids, target, done);
    }
}

/// Como `move_messages`, en cualquier cuenta y no solo en la que se esta viendo.
fn move_in_account(account: MailAccount, ids: Vec<String>, target: MailFolder, done: &'static str) {
    // Llevar a No deseado, o sacar de ahi a la bandeja, ensena al filtro.
    if let Some(spam) = read(|state| spam::on_move(state, &account.id, &ids, &target)) {
        spam::learn(&account.id, &ids, spam);
    }
    if read(|state| state.offline || has_pending_move(state, &account.id, &ids)) {
        if MAIL_WRITER.get_or_init(start_mail_writer).send(MailWrite::Move(account, ids, target)).is_err() {
            set_notice(Severity::Error, "No se pudo iniciar el guardado del movimiento.");
        }
        return;
    }
    let removed = mutate(|state| state.take_messages(&account.id, &ids));
    // El siguiente mensaje pasa a verse en el lector: necesita su cuerpo.
    load_selected_body();
    spawn("move", move || {
        let mut failed = None;
        let mut moved = 0;
        for message in &removed {
            match connectors::move_message(&account, message, &target) {
                Ok(()) => moved += 1,
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        finish_bulk(&account, removed, moved, failed, done);
    });
}

fn has_pending_move(state: &AppState, account_id: &str, ids: &[String]) -> bool {
    state.mail.get(account_id).is_some_and(|mail| {
        mail.pending_moves.iter().any(|item| ids.contains(&item.message.id))
    })
}

pub fn show_pending_move(account: String, sequence: i64) {
    mutate(|state| state.pending_move_detail = Some((account, sequence)));
}

pub fn close_pending_move(remove: bool) {
    let item = mutate(|state| state.pending_move_detail.take());
    if remove && let Some((account, sequence)) = item
        && MAIL_WRITER.get_or_init(start_mail_writer).send(MailWrite::CancelMove(account, sequence)).is_err()
    {
        set_notice(Severity::Error, "No se pudo quitar el movimiento pendiente.");
    }
}

/// Tras un fallo, lo no procesado vuelve a la lista aunque no haya conexion para recargarla.
fn finish_bulk(
    account: &MailAccount,
    mut messages: Vec<MailMessage>,
    done_count: usize,
    failed: Option<String>,
    done: &str,
) {
    match failed {
        Some(error) => {
            let pending = messages.split_off(done_count.min(messages.len()));
            mutate(|state| {
                state.restore_messages(&account.id, pending);
                state.notice = Some(Notice::new(
                    Severity::Error,
                    format!("{done_count} mensaje(s) {done}; el resto falló: {error}"),
                ));
            });
            sync_account(&account.id);
        }
        None => {
            set_notice(Severity::Success, format!("{done_count} mensaje(s) {done}."));
            save_cache_for(&account.id);
        }
    }
}

pub fn close_permanent_delete(confirmed: bool) {
    let (account_id, ids) = mutate(|state| (
        std::mem::take(&mut state.confirm_delete_account_id),
        std::mem::take(&mut state.confirm_permanent_delete),
    ));
    if !confirmed || ids.is_empty() {
        return;
    }
    if read(|state| state.offline) {
        set_notice(Severity::Warning, "Conéctate para eliminar mensajes definitivamente.");
        return;
    }
    if read(|state| has_pending_move(state, &account_id, &ids)) {
        set_notice(Severity::Warning, "Revisa los movimientos pendientes antes de borrar definitivamente.");
        return;
    }
    let Some((account, removed)) = mutate(|state| {
        let account = state.settings.accounts.iter().find(|account| account.id == account_id)?.clone();
        let removed = state.take_messages(&account.id, &ids);
        Some((account, removed))
    }) else {
        return;
    };
    load_selected_body();
    spawn("delete", move || {
        let mut failed = None;
        let mut deleted = 0;
        for message in &removed {
            match connectors::delete_permanently(&account, message) {
                Ok(()) => deleted += 1,
                Err(error) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        finish_bulk(&account, removed, deleted, failed, "eliminado(s) definitivamente");
    });
}

pub fn save_attachment(attachment: AttachmentRef) {
    let Some((account, message)) = attachment.source() else {
        return;
    };
    let name = attachment.name;
    set_notice(Severity::Info, format!("Descargando {name}..."));
    spawn("attachment", move || {
        let result = connectors::download_attachment(&account, &message, &attachment.id)
            .and_then(|contents| storage::save_attachment_to_downloads(&name, &contents));
        match result {
            Ok(path) => set_notice(Severity::Success, format!("Guardado en {}", path.display())),
            Err(error) => set_notice(Severity::Error, format!("No se pudo guardar {name}: {error}")),
        }
    });
}

/// Abre el adjunto con su aplicacion (Fotos, el visor de PDF, Word...) sin guardarlo en Descargas.
pub fn open_attachment(attachment: AttachmentRef) {
    let name = attachment.name.clone();
    if storage::is_risky_attachment(&name) {
        set_notice(
            Severity::Warning,
            format!("Por seguridad, {name} no se abre desde el correo. Guárdalo y ábrelo solo si confías en quien lo envía."),
        );
        return;
    }
    set_notice(Severity::Info, format!("Abriendo {name}..."));
    spawn("attachment-preview", move || {
        let result = attachment
            .local_file()
            .and_then(|path| {
                // El Explorador abre el archivo con la aplicacion predeterminada de su tipo.
                std::process::Command::new("explorer.exe")
                    .arg(&path)
                    .spawn()
                    .map(drop)
                    .map_err(|error| error.to_string())
            });
        match result {
            Ok(()) => mutate(|state| {
                if state.notice.as_ref().is_some_and(|notice| notice.severity == Severity::Info) {
                    state.notice = None;
                }
            }),
            Err(error) => set_notice(Severity::Error, format!("No se pudo abrir {name}: {error}")),
        }
    });
}

/// Firma de la cuenta que envia el borrador (o de la que se esta viendo, si aun no tiene).
fn default_signature(state: &AppState) -> Signature {
    let account = match state.compose.draft.from_account_id.as_str() {
        "" => state.selected_account_id.as_str(),
        id => id,
    };
    state.settings.signature_for(account)
}

/// RichEdit siempre termina su texto con `\r`, y un control nuevo anade el suyo al recibirlo.
/// Se quita solo cuando el editor se va a recrear: mientras se escribe, recortarlo moveria el cursor.
fn trim_editor_text(state: &mut AppState) {
    let trimmed = state.compose.draft.body.trim_end_matches('\r').len();
    state.compose.draft.body.truncate(trimmed);
}

/// Abre el redactor conservando el borrador guardado; uno vacio empieza con la firma.
pub fn start_compose() {
    mutate(|state| {
        // Un correo nuevo sale de la cuenta que se esta viendo, no de la del borrador anterior.
        if !state.compose.open {
            if !has_user_content(state) {
                if !state.unified_inbox || state.settings.accounts.len() <= 1 {
                    state.compose.draft.from_account_id = state.selected_account_id.clone();
                } else {
                    state.compose.draft.from_account_id.clear();
                }
                state.compose.draft.reply_to_remote_id.clear();
                state.compose.draft.source_account_id.clear();
                state.compose.draft.origin = None;
                state.compose.draft.in_reply_to.clear();
                state.compose.draft.references.clear();
                // El recordatorio era del correo anterior, no de este.
                state.compose.draft.remind_days = 0;
            } else if state.compose.draft.from_account_id.is_empty() {
                // El remitente de los borradores antiguos no se guardaba. No reaprovechar
                // un identificador de respuesta cuyo buzón original no podemos conocer.
                state.compose.draft.reply_to_remote_id.clear();
            }
        }
        trim_editor_text(state);
        if !state.compose.draft.is_dirty() {
            let signature = default_signature(state);
            if !signature.is_empty() {
                state.compose.draft.body = format!("\n\n{}", signature.body.trim_end());
                state.compose.draft.body_html = services::new_message_html(&signature);
                state.compose.generation += 1;
            }
        }
        state.compose.open = true;
        state.notice = None;
    });
}

pub fn start_reply(reply_all: bool) {
    let draft = read(|state| reply_draft(state, reply_all));
    open_prefilled(draft);
}

fn reply_draft(state: &AppState, reply_all: bool) -> Option<Draft> {
    let message = state.selected_message()?;
    let own = state.selected_account()?.from_address();
    let body = match state.selected_body() {
        Some(BodyState::Loaded(body)) => Some(body.as_ref()),
        _ => None,
    };
    let signature = state.settings.signature_for(&state.selected_account_id);
    let mut draft = services::build_reply(message, body, own, &signature, reply_all);
    draft.from_account_id = state.selected_account_id.clone();
    draft.source_account_id = state.selected_account_id.clone();
    draft.origin = activity::draft_origin(message, crate::model::MailAction::Reply);
    Some(draft)
}

pub fn start_forward() {
    let prepared = read(|state| {
        let message = state.selected_message()?;
        let body = match state.selected_body() {
            Some(BodyState::Loaded(body)) => Some(body.as_ref()),
            _ => None,
        };
        let signature = state.settings.signature_for(&state.selected_account_id);
        let mut draft = services::build_forward(message, body, &signature);
        draft.from_account_id = state.selected_account_id.clone();
        draft.source_account_id = state.selected_account_id.clone();
        draft.origin = activity::draft_origin(message, crate::model::MailAction::Forward);
        // Reenviar es mandar el correo tal cual: con sus adjuntos (los incrustados ya van en el HTML).
        let attachments: Vec<AttachmentRef> = body
            .map(|body| {
                body.attachments
                    .iter()
                    .map(|attachment| AttachmentRef {
                        account_id: state.selected_account_id.clone(),
                        message_id: message.id.clone(),
                        id: attachment.id.clone(),
                        name: attachment.name.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some((draft, attachments))
    });
    let Some((draft, attachments)) = prepared else {
        return;
    };
    let origin = draft.origin.clone();
    open_prefilled(Some(draft));
    // Sin origen no hay forma segura de saber cual es el borrador del reenvio.
    if !attachments.is_empty() && origin.is_some() {
        attach_forwarded(origin, attachments);
    }
}

/// Descarga los adjuntos del correo reenviado y los anade al borrador de ese reenvio, este abierto
/// o esperando a que se confirme reemplazar el anterior. Si entretanto se ha cambiado de borrador,
/// no se tocan.
fn attach_forwarded(origin: Option<crate::model::DraftOrigin>, attachments: Vec<AttachmentRef>) {
    let count = attachments.len();
    set_notice(
        Severity::Info,
        if count == 1 { format!("Adjuntando {}…", attachments[0].name) } else { format!("Adjuntando {count} archivos del correo original…") },
    );
    spawn("forward-attachments", move || {
        let mut files = Vec::new();
        let mut failed = Vec::new();
        for attachment in &attachments {
            match attachment.local_file().and_then(|path| storage::keep_for_draft(&path)) {
                Ok(path) => files.push(path.display().to_string()),
                Err(error) => failed.push(format!("{} ({error})", attachment.name)),
            }
        }
        let mut attached = false;
        mutate(|state| {
            let add = |draft: &mut Draft| {
                for file in &files {
                    if !draft.attachments.contains(file) {
                        draft.attachments.push(file.clone());
                    }
                }
            };
            let compose = &mut state.compose;
            if compose.draft.origin == origin {
                add(&mut compose.draft);
                storage::save_draft_deferred(compose.draft.clone());
                attached = true;
            } else if let Some(pending) = compose.pending_replacement.as_mut().filter(|pending| pending.origin == origin) {
                add(pending);
                attached = true;
            }
            if state.notice.as_ref().is_some_and(|notice| notice.severity == Severity::Info) {
                state.notice = None;
            }
        });
        if !failed.is_empty() {
            set_notice(Severity::Warning, format!("No se pudieron adjuntar: {}. Añádelos a mano si los necesitas.", failed.join(", ")));
        } else if !attached && !files.is_empty() {
            set_notice(Severity::Info, "El borrador cambió antes de terminar: los adjuntos del reenvío no se añadieron.");
        }
    });
}

fn open_prefilled(draft: Option<Draft>) {
    let Some(draft) = draft else {
        return;
    };
    mutate(|state| {
        if state.compose.sending {
            return;
        }
        if has_user_content(state) {
            state.compose.pending_replacement = Some(draft);
        } else {
            storage::save_draft_deferred(draft.clone());
            state.compose.draft = draft;
            state.compose.generation += 1;
            state.compose.open = true;
        }
    });
}

pub fn set_settings_error(error: String) {
    mutate(|state| state.settings_notice = Some(Notice::new(Severity::Error, error)));
}

/// Un borrador que solo contiene la firma no merece preguntar antes de reemplazarlo.
fn has_user_content(state: &AppState) -> bool {
    let draft = &state.compose.draft;
    let signature = default_signature(state);
    draft.is_dirty()
        && !(draft.to.trim().is_empty()
            && draft.cc.trim().is_empty()
            && draft.bcc.trim().is_empty()
            && draft.subject.trim().is_empty()
            && draft.attachments.is_empty()
            && (draft.body_html == services::new_message_html(&signature)
                || (!draft.has_inline_image()
                    && normalize_newlines(&draft.body).trim() == signature.body.trim())))
}

pub fn close_replacement_dialog(replace: bool) {
    mutate(|state| {
        let pending = state.compose.pending_replacement.take();
        if replace && let Some(draft) = pending {
            storage::save_draft_deferred(draft.clone());
            state.compose.draft = draft;
            state.compose.generation += 1;
            state.compose.open = true;
        }
    });
}

pub fn update_draft(change: impl FnOnce(&mut Draft)) {
    mutate(|state| {
        change(&mut state.compose.draft);
        storage::save_draft_deferred(state.compose.draft.clone());
    });
}

pub fn pick_attachments() {
    spawn("pick-attachments", || {
        let files = rfd::FileDialog::new().set_title("Adjuntar archivos").pick_files();
        if let Some(files) = files {
            add_to_draft(files);
        }
    });
}

fn add_to_draft(files: Vec<PathBuf>) {
    update_draft(|draft| {
        for file in files {
            let path = file.display().to_string();
            if !draft.attachments.contains(&path) {
                draft.attachments.push(path);
            }
        }
    });
}

/// Por donde llega un archivo soltado. El mismo gesto puede llegar por la ventana (con su ruta) y por
/// el editor (con sus datos): solo cuenta el primero.
#[derive(Clone, Copy, PartialEq)]
enum DropSource {
    Window,
    Editor,
}

fn first_drop(source: DropSource, name: &str, size: u64) -> bool {
    static RECENT: Mutex<Vec<(DropSource, String, u64, Instant)>> = Mutex::new(Vec::new());
    let mut recent = RECENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    recent.retain(|(_, _, _, when)| when.elapsed() < Duration::from_secs(3));
    let repeated = recent.iter().any(|(other, item, bytes, _)| *other != source && item == name && *bytes == size);
    if !repeated {
        recent.push((source, name.to_string(), size, Instant::now()));
    }
    !repeated
}

/// Archivos soltados desde el Explorador o desde otro correo. Se puede llamar desde cualquier hilo.
pub fn drop_files(paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    spawn("drop-files", move || {
        let mut files = Vec::new();
        let mut rejected = Vec::new();
        for path in &paths {
            let path = Path::new(path);
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_string();
            match std::fs::metadata(path) {
                Ok(data) if data.is_file() => {
                    if first_drop(DropSource::Window, &name, data.len()) {
                        match storage::keep_for_draft(path) {
                            Ok(file) => files.push(file),
                            Err(error) => rejected.push(format!("{name} ({error})")),
                        }
                    }
                }
                Ok(_) => rejected.push(format!("{name} (es una carpeta)")),
                Err(error) => rejected.push(format!("{name} ({error})")),
            }
        }
        if !files.is_empty() {
            add_to_draft(files);
        }
        if !rejected.is_empty() {
            set_notice(Severity::Warning, format!("No se pudo adjuntar: {}", rejected.join("; ")));
        }
    });
}

/// Archivo soltado dentro del editor, que lo entrega como datos en base64.
pub fn drop_data(name: String, data: String) {
    spawn("drop-data", move || {
        use base64::Engine;
        let result = base64::engine::general_purpose::STANDARD
            .decode(data.as_bytes())
            .map_err(|error| error.to_string())
            .and_then(|contents| {
                if !first_drop(DropSource::Editor, &name, contents.len() as u64) {
                    return Ok(None);
                }
                storage::save_draft_file(&name, &contents).map(Some)
            });
        match result {
            Ok(Some(path)) => add_to_draft(vec![path]),
            Ok(None) => {}
            Err(error) => set_notice(Severity::Error, format!("No se pudo adjuntar {name}: {error}")),
        }
    });
}

pub fn drop_rejected(name: &str, too_big: bool) {
    let reason = if too_big { "supera los 25 MB" } else { "es una carpeta o no se puede leer" };
    set_notice(Severity::Warning, format!("No se pudo adjuntar {name}: {reason}."));
}

/// Adjunto de un correo recibido.
#[derive(Clone, Debug, PartialEq)]
pub struct AttachmentRef {
    pub account_id: String,
    pub message_id: String,
    pub id: String,
    pub name: String,
}

impl AttachmentRef {
    pub fn key(&self) -> String {
        format!("{}\u{1}{}\u{1}{}", self.account_id, self.message_id, self.id)
    }

    fn source(&self) -> Option<(MailAccount, MailMessage)> {
        read(|state| {
            let account = state.settings.accounts.iter().find(|account| account.id == self.account_id)?.clone();
            Some((account, state.find_message(&self.account_id, &self.message_id)?.clone()))
        })
    }

    /// Copia local del adjunto; se descarga si aun no se habia abierto. Tarda: nunca en el hilo de la
    /// interfaz.
    fn local_file(&self) -> Result<PathBuf, String> {
        // Si la copia se ha modificado con otra aplicacion, ya no es el adjunto recibido.
        static READY: Mutex<Vec<(PathBuf, u64, Option<SystemTime>)>> = Mutex::new(Vec::new());
        let stamp = |path: &Path| std::fs::metadata(path).ok().map(|data| (data.len(), data.modified().ok()));
        let expected = storage::preview_path(&self.key(), &self.name);
        let intact = {
            let ready = READY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            ready.iter().any(|(path, size, when)| *path == expected && stamp(path) == Some((*size, *when)))
        };
        if intact {
            return Ok(expected);
        }
        let (account, message) = self.source().ok_or("el mensaje ya no está disponible")?;
        let contents = connectors::download_attachment(&account, &message, &self.id)?;
        let path = storage::save_attachment_for_preview(&self.key(), &self.name, &contents)?;
        if let Some((size, when)) = stamp(&path) {
            let mut ready = READY.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            ready.retain(|(item, _, _)| *item != path);
            ready.push((path.clone(), size, when));
        }
        Ok(path)
    }
}

/// Prepara en segundo plano el archivo que se esta arrastrando.
pub fn prepare_attachment(
    attachment: AttachmentRef,
    ready: impl FnOnce(Result<PathBuf, String>) + Send + 'static,
) {
    spawn("drag-attachment", move || {
        let result = attachment.local_file();
        if let Err(error) = &result {
            set_notice(Severity::Error, format!("No se pudo preparar {}: {error}", attachment.name));
        }
        ready(result);
    });
}

// ---------- Barra de cuentas, colores y Mi dia ----------

pub fn set_account_color(account_id: &str, color: &str) {
    let (account_id, color) = (account_id.to_string(), color.to_string());
    save_settings_after(move |state| {
        if let Some(account) = state.settings.accounts.iter_mut().find(|account| account.id == account_id) {
            account.color = color;
        }
    });
}

const MAX_LOGO_BYTES: u64 = 20 * 1024 * 1024;
const LOGO_FORMATS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp"];

pub fn account_logos_dir() -> std::path::PathBuf {
    storage::data_dir().join("account-logos")
}

/// Copia local de la imagen elegida por el usuario.
pub fn account_logo_path(account: &MailAccount) -> Option<PathBuf> {
    let path = logo_path(&account.logo)?;
    path.is_file().then(|| std::path::absolute(path).ok()).flatten()
}

fn logo_path(name: &str) -> Option<PathBuf> {
    (!name.is_empty() && !name.contains(['/', '\\', ':']) && logo_extension(Path::new(name)).is_some())
        .then(|| account_logos_dir().join(name))
}

/// Nombre del archivo del logo: lleva la hora para que la imagen nueva no salga de la cache.
fn logo_file_name(account_id: &str, extension: &str, stamp: u128) -> String {
    let safe: String = account_id.chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_').collect();
    format!("{safe}-{stamp}.{extension}")
}

fn logo_extension(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    LOGO_FORMATS.contains(&extension.as_str()).then_some(extension)
}

fn remove_logo_file(name: &str) {
    if let Some(path) = logo_path(name) {
        let _ = std::fs::remove_file(path);
    }
}

/// Elige una imagen como logo de la cuenta; se guarda una copia en la carpeta de datos.
pub fn pick_account_logo(account_id: &str) {
    let account_id = account_id.to_string();
    let dialog = crate::native::owned_file_dialog(
        rfd::FileDialog::new()
            .set_title("Cambiar imagen de la cuenta")
            .add_filter("Imágenes", LOGO_FORMATS),
    );
    spawn("pick-logo", move || {
        let Some(file) = dialog.pick_file() else {
            return;
        };
        match save_account_logo(&account_id, &file) {
            Ok(name) => update_account_logo(&account_id, name),
            Err(error) => set_notice(Severity::Warning, error),
        }
    });
}

fn save_account_logo(account_id: &str, file: &Path) -> Result<String, String> {
    use std::fs::{File, OpenOptions};
    use std::io::Read;

    let extension = logo_extension(file).ok_or("Elige una imagen PNG, JPG, GIF, BMP o WebP.")?;
    let read_error = |error| format!("No se pudo leer la imagen: {error}");
    let save_error = |error| format!("No se pudo guardar la imagen: {error}");
    let mut bytes = Vec::new();
    File::open(file).map_err(read_error)?.take(MAX_LOGO_BYTES + 1)
        .read_to_end(&mut bytes).map_err(read_error)?;
    if bytes.len() as u64 > MAX_LOGO_BYTES {
        return Err("La imagen supera los 20 MB. Elige una imagen más pequeña.".into());
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos());
    let name = logo_file_name(account_id, &extension, stamp);
    let directory = std::path::absolute(account_logos_dir()).map_err(save_error)?;
    std::fs::create_dir_all(&directory).map_err(save_error)?;
    let path = directory.join(&name);
    let mut target = OpenOptions::new().write(true).create_new(true).open(&path).map_err(save_error)?;
    let result = std::io::Write::write_all(&mut target, &bytes).map_err(save_error);
    drop(target);
    let result = result.and_then(|()| validate_logo(&path));
    if let Err(error) = result {
        remove_logo_file(&name);
        return Err(error);
    }
    Ok(name)
}

fn validate_logo(path: &Path) -> Result<(), String> {
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Storage::FileAccessMode;

    let invalid = "Windows no pudo abrir la imagen. Prueba con un PNG o JPG válido.";
    let file = crate::native::storage_file(path).ok_or(invalid)?.resolve().map_err(|_| invalid)?;
    let decoder = file.OpenAsync(FileAccessMode::Read).and_then(|op| op.join())
        .and_then(|stream| BitmapDecoder::CreateAsync(&stream)).and_then(|op| op.join())
        .map_err(|_| invalid)?;
    let width = decoder.PixelWidth().map_err(|_| invalid)?;
    let height = decoder.PixelHeight().map_err(|_| invalid)?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 40_000_000 {
        return Err("Elige una imagen de hasta 40 megapíxeles.".into());
    }
    Ok(())
}

fn update_account_logo(account_id: &str, name: String) {
    let result = mutate(|state| {
        let mut settings = state.settings.clone();
        let Some(account) = settings.accounts.iter_mut().find(|account| account.id == account_id) else {
            return Err("Esta cuenta ya no está disponible.".to_string());
        };
        let previous = std::mem::replace(&mut account.logo, name.clone());
        persist_settings(&settings)?;
        state.settings = settings;
        if state.form.account.id == account_id {
            state.form.account.logo.clone_from(&name);
        }
        Ok(previous)
    });
    match result {
        Ok(previous) => remove_logo_file(&previous),
        Err(error) => {
            remove_logo_file(&name);
            set_notice(Severity::Warning, format!("No se pudo cambiar la imagen de la cuenta. {error}"));
        }
    }
}

/// Vuelve a las iniciales con el color de la cuenta.
pub fn clear_account_logo(account_id: &str) {
    update_account_logo(account_id, String::new());
}

/// Barra de cuentas: una cuenta muestra solo sus carpetas; vacio, todas.
pub fn focus_account(account_id: &str) {
    let id = account_id.to_string();
    save_settings_after(|state| state.settings.focused_account = id);
    if account_id.is_empty() {
        show_unified_inbox();
    } else if read(|state| state.unified_inbox || state.selected_account_id != account_id) {
        select_account(account_id);
    }
}

pub fn show_unified_inbox() {
    mutate(|state| {
        state.reset_list_view();
        state.unified_inbox = true;
        state.selection_mode = false;
        state.notice = None;
    });
    if !read(|state| state.offline) {
        sync_all();
    }
}

pub fn toggle_my_day() {
    set_my_day(!read(|state| state.settings.show_my_day));
}

/// Con valor, no alternando: los interruptores avisan tambien al crearse y lo cambiarian solos.
pub fn set_my_day(shown: bool) {
    if read(|state| state.settings.show_my_day) == shown {
        return;
    }
    save_settings_after(|state| state.settings.show_my_day = shown);
    if shown {
        load_calendar();
        load_tasks_and_contacts();
    }
}

/// Correo que se esta arrastrando y el texto con el que viaja.
static DRAGGED_MESSAGE: Mutex<Option<(String, String, String)>> = Mutex::new(None);

/// Apunta el correo que empieza a arrastrarse y devuelve el texto que lleva.
pub fn begin_message_drag(account_id: String, message_id: String, subject: &str) -> String {
    let text = if subject.trim().is_empty() { "(Sin asunto)".to_string() } else { subject.trim().to_string() };
    *DRAGGED_MESSAGE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((account_id, message_id, text.clone()));
    text
}

/// Si lo que pasa por encima es el correo arrastrado desde la lista.
pub fn is_dragging_message() -> bool {
    DRAGGED_MESSAGE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).is_some()
}

/// Soltar en la agenda: el texto debe ser el del correo arrastrado.
pub fn drop_message_on(day: chrono::NaiveDate, text: Option<String>) {
    let dragged = DRAGGED_MESSAGE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
    match dragged {
        Some((account_id, message_id, expected)) if text.as_deref().is_none_or(|text| text == expected) => {
            schedule_message(&account_id, &message_id, day);
        }
        _ => {}
    }
}

/// Agendar: el correo pasa a ser una tarea con fecha en la lista de su cuenta, que se ve en el
/// calendario y en Mi dia. Los eventos necesitarian permiso de escritura en el calendario.
pub fn schedule_message(account_id: &str, message_id: &str, day: chrono::NaiveDate) {
    let job = read(|state| {
        let message = state.find_message(account_id, message_id)?.clone();
        let capable = |account: &&MailAccount| connectors::supports_tasks(account);
        let account = state
            .settings
            .accounts
            .iter()
            .filter(capable)
            .find(|account| account.id == account_id)
            .or_else(|| state.settings.accounts.iter().find(capable))?
            .clone();
        let list = state.pim.get(&account.id).and_then(|pim| pim.lists.first()).map(|list| list.id.clone());
        Some((account, message, list))
    });
    let Some((account, message, list)) = job else {
        set_notice(Severity::Warning, "Para agendar correos hace falta una cuenta con tareas. Elige dónde guardarlas en Configuración › Cuentas.");
        return;
    };
    let title = if message.subject.trim().is_empty() { "(Sin asunto)".to_string() } else { message.subject.trim().to_string() };
    let when = planner::short_date(day);
    set_notice(Severity::Info, format!("Agendando «{title}» para el {when}..."));
    spawn("schedule-message", move || {
        let list = match list {
            Some(list) => Ok(list),
            None => connectors::list_tasks(&account)
                .and_then(|(lists, _)| lists.first().map(|list| list.id.clone()).ok_or_else(|| "no hay ninguna lista de tareas".to_string())),
        };
        match list.and_then(|list| connectors::add_task(&account, &list, &title, Some(day))) {
            Ok(task) => {
                mutate(|state| state.pim.entry(account.id.clone()).or_default().tasks.insert(0, task));
                set_notice(Severity::Success, format!("«{title}» agendado para el {when} en tus tareas."));
            }
            Err(error) => set_notice(Severity::Error, format!("No se pudo agendar: {error}")),
        }
    });
}

/// Reacciona con un emoji al correo abierto, con el formato de reacciones de Gmail.
pub fn send_reaction(emoji: &str) {
    let job = read(|state| {
        let account = state.selected_account()?.clone();
        let message = state.selected_message()?.clone();
        let folders = state.mail.get(&account.id).map(|mail| mail.folders.clone()).unwrap_or_default();
        Some((account, message, folders))
    });
    let Some((account, message, folders)) = job else {
        return;
    };
    if let Some(problem) = services::reaction_problem(account.provider, account.from_address(), &message) {
        set_notice(Severity::Warning, problem);
        return;
    }
    let empty = Signature { name: String::new(), body: String::new(), html: "".into(), is_default: false };
    let mut draft = services::build_reply(&message, None, account.from_address(), &empty, true);
    draft.reaction = emoji.to_string();
    draft.body = format!("Ha reaccionado con {emoji} a tu mensaje.");
    draft.body_html.clear();
    let emoji = emoji.to_string();
    spawn("reaction", move || match connectors::send(&account, &draft, &folders) {
        Ok(_) => set_notice(Severity::Success, format!("Reacción {emoji} enviada.")),
        Err(error) => set_notice(Severity::Error, format!("No se pudo enviar la reacción: {error}")),
    });
}

/// Anade el adjunto de un correo al que se esta escribiendo, o a uno nuevo si no hay ninguno.
pub fn attach_to_draft(attachment: AttachmentRef) {
    if !read(|state| state.compose.open) {
        start_compose();
    }
    set_notice(Severity::Info, format!("Añadiendo {} al correo...", attachment.name));
    spawn("attach-to-draft", move || {
        match attachment.local_file().and_then(|path| storage::keep_for_draft(&path)) {
            Ok(path) => {
                add_to_draft(vec![path]);
                set_notice(Severity::Success, format!("{} está adjunto en tu correo.", attachment.name));
            }
            Err(error) => set_notice(Severity::Error, format!("No se pudo adjuntar {}: {error}", attachment.name)),
        }
    });
}

pub fn request_discard() {
    mutate(|state| {
        if has_user_content(state) {
            state.compose.confirm_discard = true;
        } else {
            clear_compose(state);
        }
    });
}

fn clear_compose(state: &mut AppState) {
    // Descartar durante la espera de deshacer cancela el envio.
    if state.compose.undo_deadline.take().is_some() {
        SEND_TICKET.fetch_add(1, Ordering::SeqCst);
        state.compose.sending = false;
    }
    state.compose.draft = Draft::default();
    state.compose.open = false;
    state.compose.confirm_discard = false;
    state.compose.send_dialog = false;
    state.compose.generation += 1;
    state.compose.show_bcc = false;
    state.compose.link_prompt = None;
    state.compose.format = EditorFormat::default();
    storage::clear_draft_deferred();
}

pub fn close_discard_dialog(discard: bool) {
    mutate(|state| {
        if discard {
            clear_compose(state);
        } else {
            state.compose.confirm_discard = false;
        }
    });
}

/// Enviar: si falta algo, se avisa en la ventana donde se escribe.
pub fn send_draft() {
    let problem = mutate(|state| {
        let problem = state.compose.draft.send_problem().or_else(|| {
            services::mentions_missing_attachment(&state.compose.draft).then_some(SendProblem::MissingAttachment)
        });
        state.compose.send_dialog = problem.is_some();
        if problem.is_some() {
            state.compose.send_problem = problem;
        }
        state.compose.send_dialog
    });
    if !problem {
        send_now();
    }
}

pub fn close_send_dialog(send_anyway: bool) {
    // El motivo se conserva: borrarlo cambiaria el texto del aviso mientras se cierra.
    let force = mutate(|state| {
        std::mem::take(&mut state.compose.send_dialog)
            && state.compose.send_problem.as_ref().is_some_and(SendProblem::can_force)
    });
    if send_anyway && force {
        send_now();
    }
}

fn send_now() {
    if read(|state| state.offline) {
        set_notice(Severity::Warning, "Estás trabajando sin conexión. Desactívalo en Enviar y recibir para enviar.");
        return;
    }
    let target = mutate(|state| {
        if state.compose.sending {
            return None;
        }
        let account = state.sending_account()?.clone();
        let folders = state.mail.get(&account.id).map(|mail| mail.folders.clone()).unwrap_or_default();
        state.compose.sending = true;
        Some((account, state.compose.draft.clone(), folders))
    });
    let Some((account, draft, folders)) = target else {
        if !read(|state| state.compose.sending) {
            set_notice(Severity::Warning, "Elige una cuenta disponible en el campo De para poder enviar.");
        }
        return;
    };
    let delay = read(|state| state.settings.undo_send_seconds).min(30);
    let ticket = SEND_TICKET.fetch_add(1, Ordering::SeqCst) + 1;
    if delay > 0 {
        mutate(|state| {
            state.compose.undo_deadline = Some(Instant::now() + Duration::from_secs(u64::from(delay)));
            state.notice = Some(Notice::new(Severity::Info, format!("Se enviará en {delay} s. Pulsa Deshacer si quieres revisarlo.")));
        });
    }
    spawn("send", move || {
        // Espera para deshacer. Si se cierra la app ahora, el borrador sigue guardado sin enviar.
        let deadline = Instant::now() + Duration::from_secs(u64::from(delay));
        while Instant::now() < deadline {
            if SEND_TICKET.load(Ordering::SeqCst) != ticket {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        // Lo retocado durante la espera tambien sale (el remitente ya no se puede cambiar).
        let latest = mutate(|state| {
            if SEND_TICKET.load(Ordering::SeqCst) != ticket {
                return None;
            }
            state.compose.undo_deadline = None;
            if state.notice.as_ref().is_some_and(|notice| notice.severity == Severity::Info) {
                state.notice = Some(Notice::new(Severity::Info, "Enviando…"));
            }
            Some(state.compose.draft.clone())
        });
        let Some(latest) = latest else { return };
        let draft = if delay > 0 && latest.from_account_id == draft.from_account_id && latest.send_problem().is_none() { latest } else { draft };
        let result = connectors::send(&account, &draft, &folders);
        let sent = result.is_ok();
        if sent {
            later::remember_sent(&draft);
        }
        let activity = sent.then(|| activity::linked_draft(&draft)).flatten();
        if let Some((source, origin)) = &activity
            && let Err(error) = storage::mail_db::remember_sent_action(source, &origin.message_key, origin.action)
        {
            storage::log_fault("message-activity", &error);
        }
        mutate(|state| {
            state.compose.sending = false;
            match result {
                Ok(warning) => {
                    if let Some((source, origin)) = activity {
                        let actions = state.sent_activity.entry(source.to_string()).or_default();
                        *Arc::make_mut(actions).entry(origin.message_key).or_default() |= origin.action.bit();
                    }
                    clear_compose(state);
                    state.notice = Some(match warning {
                        Some(warning) => Notice::new(Severity::Warning, format!("Mensaje enviado. {warning}")),
                        None => Notice::new(Severity::Success, format!("Mensaje enviado desde {}.", account.from_address())),
                    });
                }
                // El redactor sigue abierto con todo su contenido para reintentar.
                Err(error) => {
                    state.notice = Some(Notice::new(Severity::Error, format!("No se pudo enviar: {error}")));
                }
            }
        });
        if sent {
            sync_account(&account.id);
        }
    });
}

/// Cada envio lleva un numero; deshacer lo cambia y el envio en espera ya no sale.
static SEND_TICKET: AtomicU64 = AtomicU64::new(0);

/// Detiene el envio en espera: el redactor sigue abierto con todo su contenido.
pub fn undo_send() {
    mutate(|state| {
        if state.compose.undo_deadline.take().is_none() {
            return;
        }
        SEND_TICKET.fetch_add(1, Ordering::SeqCst);
        state.compose.sending = false;
        state.compose.open = true;
        state.notice = Some(Notice::new(Severity::Info, "Envío deshecho. El correo sigue aquí para que lo revises."));
    });
}

pub fn set_undo_send_seconds(seconds: u32) {
    save_settings_after(|state| state.settings.undo_send_seconds = seconds);
}

fn new_account_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    format!("account-{millis}")
}

fn new_account(provider: AccountProvider) -> MailAccount {
    MailAccount {
        id: new_account_id(),
        provider,
        ..MailAccount::default()
    }
}

/// Secciones de Configuración, con su indice a la izquierda como en la Configuración de Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSection {
    Accounts,
    #[default]
    General,
    Appearance,
    Notifications,
    Sending,
    Rules,
    SmartInbox,
    Ai,
    Privacy,
    About,
}

impl SettingsSection {
    pub const ALL: [Self; 10] = [
        Self::Accounts,
        Self::General,
        Self::Appearance,
        Self::Notifications,
        Self::Sending,
        Self::Rules,
        Self::SmartInbox,
        Self::Ai,
        Self::Privacy,
        Self::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Accounts => "Cuentas",
            Self::General => "General",
            Self::Appearance => "Apariencia",
            Self::Notifications => "Notificaciones",
            Self::Sending => "Envío y respuestas",
            Self::Rules => "Reglas",
            Self::SmartInbox => "Bandeja inteligente",
            Self::Ai => "Inteligencia artificial",
            Self::Privacy => "Privacidad y datos",
            Self::About => "Acerca de",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Self::Accounts => "\u{E77B}",
            Self::General => "\u{E713}",
            Self::Appearance => "\u{E790}",
            Self::Notifications => "\u{EA8F}",
            Self::Sending => "\u{E724}",
            Self::Rules => "\u{E71C}",
            Self::SmartInbox => "\u{E734}",
            Self::Ai => "\u{E945}",
            Self::Privacy => "\u{E72E}",
            Self::About => "\u{E946}",
        }
    }

    /// Lo que hay dentro de cada seccion, para el buscador de Configuración. Sin tildes.
    fn contents(self) -> &'static str {
        match self {
            Self::Accounts => "correo añadir eliminar contraseña servidor imap smtp gmail outlook microsoft icloud buzon compartido imagen color iniciar sesion calendario tareas caldav google nextcloud fastmail",
            Self::General => "sincronizar cada cinco minutos html ortografia idioma deslizar gestos atajos teclado",
            Self::Appearance => "fondo imagen color seleccion tarjetas cinta pestañas lista compacta carpetas mi dia visibilidad",
            Self::Notifications => "avisos sonido citas recordatorios tareas numero barra de tareas globo",
            Self::Sending => "deshacer envio respuesta automatica fuera de la oficina vacaciones firma plantillas",
            Self::Rules => "regla mover archivar bloquear remitente no deseado",
            Self::SmartInbox => "vistas prioridad interesantes clasificar categorias significado",
            Self::Ai => "ia modelo proveedor deepseek resumen respuestas npu intelligence clave",
            Self::Privacy => "imagenes remotas gravatar fotos cache limpiar exportar carpeta de datos",
            Self::About => "version novedades ayuda arranque",
        }
    }

    /// Todas las palabras escritas estan en el nombre o en el contenido, sin mirar tildes.
    pub fn matches(self, query: &str) -> bool {
        let plain = |text: &str| -> String {
            text.to_lowercase()
                .chars()
                .map(|ch| match ch { 'á' => 'a', 'é' => 'e', 'í' => 'i', 'ó' => 'o', 'ú' | 'ü' => 'u', other => other })
                .collect()
        };
        let text = plain(&format!("{} {}", self.label(), self.contents()));
        plain(query).split_whitespace().all(|word| text.contains(word))
    }
}

pub fn set_settings_section(section: SettingsSection) {
    if read(|state| state.settings_section != section) {
        mutate(|state| state.settings_section = section);
    }
}

/// Al buscar, se abre la primera seccion que coincide.
pub fn search_settings(query: String) {
    mutate(|state| {
        if !query.trim().is_empty()
            && !state.settings_section.matches(&query)
            && let Some(first) = SettingsSection::ALL.into_iter().find(|section| section.matches(&query))
        {
            state.settings_section = first;
        }
        state.settings_query = query;
    });
}

/// Abre Configuración en esa seccion.
pub fn open_settings(section: SettingsSection) {
    set_settings_section(section);
    set_page(AppPage::Settings);
}

pub fn set_page(page: AppPage) {
    if read(|state| state.page == page) {
        return;
    }
    mutate(|state| {
        state.page = page;
        trim_editor_text(state);
    });
    match page {
        AppPage::Settings => {
            refresh_cache_summary();
            check_startup();
        }
        AppPage::Calendar | AppPage::Tasks | AppPage::Contacts => {
            if page == AppPage::Calendar {
                load_calendar();
            }
            let missing = read(|state| {
                state.settings.accounts.iter().any(|account| {
                    (connectors::supports_tasks(account) || connectors::supports_contacts(account))
                        && !state.pim.get(&account.id).is_some_and(|pim| pim.loaded)
                })
            });
            if missing {
                load_tasks_and_contacts();
            }
        }
        _ => {}
    }
}

fn picker_form() -> AccountForm {
    AccountForm { picking: true, ..AccountForm::for_account(new_account(AccountProvider::ImapSmtp), true) }
}

/// Abre la pantalla de elegir proveedor.
pub fn begin_add_account() {
    mutate(|state| {
        state.form = picker_form();
        state.page = AppPage::Settings;
        state.settings_section = SettingsSection::Accounts;
    });
}

/// Vuelve de elegir proveedor a la cuenta seleccionada, si la hay.
pub fn cancel_add_account() {
    mutate(|state| {
        if let Some(account) = state.settings.accounts.first().cloned() {
            state.form = AccountForm::for_account(account, false);
        }
    });
}

/// Formulario IMAP con los servidores de un proveedor que exige contrasena de aplicacion.
fn app_password_form(imap_host: &str) -> AccountForm {
    let mut account = new_account(AccountProvider::ImapSmtp);
    if let Some(preset) = presets::PRESETS.iter().find(|preset| preset.imap_host == imap_host) {
        account.imap_host = preset.imap_host.to_string();
        account.imap_port = preset.imap_port;
        account.smtp_host = preset.smtp_host.to_string();
        account.smtp_port = preset.smtp_port;
    }
    AccountForm { pinned_hosts: true, ..AccountForm::for_account(account, true) }
}

/// Persona que se propone para entrar en un buzon compartido: la ultima que entro o, si es nuevo, la
/// cuenta de Microsoft ya configurada del mismo dominio.
pub fn shared_login_candidate(accounts: &[MailAccount], shared: &MailAccount) -> String {
    if !shared.username.trim().is_empty() {
        return shared.username.trim().to_string();
    }
    let domain = |email: &str| email.trim().rsplit_once('@').map(|(_, domain)| domain.to_lowercase()).unwrap_or_default();
    let wanted = domain(&shared.email);
    accounts
        .iter()
        .find(|item| item.provider == AccountProvider::Microsoft365 && !item.shared_mailbox && !wanted.is_empty() && domain(&item.email) == wanted)
        .map(|item| item.email.trim().to_string())
        .unwrap_or_default()
}

/// Formulario de un buzon compartido: solo hace falta su direccion.
fn shared_mailbox_form(email: String) -> AccountForm {
    let mut account = new_account(AccountProvider::Microsoft365);
    account.shared_mailbox = true;
    account.microsoft_tenant = "organizations".to_string();
    account.email = email;
    // `pinned_hosts`: escribir la direccion no debe cambiar el tipo de cuenta.
    AccountForm { pinned_hosts: true, ..AccountForm::for_account(account, true) }
}

/// Con la app registrada basta iniciar sesion. Si no lo esta, se ofrece lo que si puede funcionar.
pub fn add_account(kind: AddAccountKind) {
    if kind == AddAccountKind::SharedMailbox {
        let form = shared_mailbox_form(String::new());
        mutate(|state| {
            state.form = form;
            state.page = AppPage::Settings;
            state.settings_section = SettingsSection::Accounts;
        });
        return;
    }
    let host = match kind {
        AddAccountKind::Gmail if !google_sign_in_enabled() => Some(presets::GMAIL_IMAP_HOST),
        AddAccountKind::Icloud => Some(presets::ICLOUD_IMAP_HOST),
        _ => None,
    };
    if let Some(host) = host {
        let form = app_password_form(host);
        mutate(|state| {
            state.form = form;
            state.page = AppPage::Settings;
            state.settings_section = SettingsSection::Accounts;
        });
        return;
    }
    let provider = match kind {
        AddAccountKind::Gmail => AccountProvider::Gmail,
        AddAccountKind::Outlook | AddAccountKind::Microsoft365 | AddAccountKind::SharedMailbox => AccountProvider::Microsoft365,
        AddAccountKind::Other | AddAccountKind::Icloud => AccountProvider::ImapSmtp,
    };
    let mut account = new_account(provider);
    account.microsoft_tenant = match kind {
        AddAccountKind::Outlook => "consumers",
        AddAccountKind::Microsoft365 => "organizations",
        _ => "common",
    }
    .to_string();
    if connectors::oauth::has_builtin_client(provider) {
        start_web_login(account);
        return;
    }
    match kind {
        AddAccountKind::Other | AddAccountKind::Icloud => form_new(provider),
        AddAccountKind::Gmail => {
            let form = app_password_form(presets::GMAIL_IMAP_HOST);
            mutate(|state| state.form = form);
        }
        AddAccountKind::Outlook | AddAccountKind::Microsoft365 | AddAccountKind::SharedMailbox => mutate(|state| {
            state.form = AccountForm::for_account(account, true);
            state.form.status = Some(Notice::new(
                Severity::Info,
                "Esta versión aún no incluye un Client ID de Microsoft. Escribe el de tu registro en Microsoft Entra.",
            ));
        }),
    }
}

/// Abre en el navegador la pagina del proveedor donde se crea la contrasena de aplicacion.
pub fn open_app_password_page(url: &'static str) {
    if let Err(error) = connectors::oauth::open_in_browser(url) {
        set_form_status(Severity::Error, error);
    }
}

pub fn form_new(provider: AccountProvider) {
    mutate(|state| {
        state.form = AccountForm::for_account(new_account(provider), true);
        state.page = AppPage::Settings;
        state.settings_section = SettingsSection::Accounts;
    });
}

pub fn form_edit(account: MailAccount) {
    mutate(|state| state.form = AccountForm::for_account(account, false));
}

pub fn update_form(change: impl FnOnce(&mut AccountForm)) {
    mutate(|state| change(&mut state.form));
}

/// Al escribir el email de una cuenta nueva se proponen servidor y tipo de cuenta.
pub fn form_set_email(email: String) {
    mutate(|state| {
        let form = &mut state.form;
        form.account.email = email;
        if form.is_new && !form.pinned_hosts {
            let hosts_before = (form.account.imap_host.clone(), form.account.smtp_host.clone());
            presets::sync_with_email(&mut form.account, form.chosen_provider);
            // Un puerto escrito a mano solo se toca si cambia su servidor.
            if form.account.imap_host != hosts_before.0 {
                form.imap_port = form.account.imap_port.to_string();
            }
            if form.account.smtp_host != hosts_before.1 {
                form.smtp_port = form.account.smtp_port.to_string();
            }
        }
    });
}

fn set_form_status(severity: Severity, text: impl Into<String>) {
    let text = text.into();
    mutate(|state| state.form.status = Some(Notice::new(severity, text)));
}

/// La contrasena propia de CalDAV, que puede faltar: entonces vale la del correo. Va antes que las
/// demas credenciales, porque estas vacian el disco cuando no se quiere recordar nada.
fn apply_caldav_password(account: &MailAccount, typed: &str) -> Result<(), String> {
    let password = match typed {
        "" => connectors::own_caldav_password(account)?.unwrap_or_default(),
        typed => typed.to_string(),
    };
    if password.is_empty() {
        return Ok(());
    }
    connectors::remember_session_caldav_password(&account.id, &password);
    if account.remember_credentials { storage::save_caldav_password(&account.id, &password) } else { Ok(()) }
}

fn apply_credentials(account: &MailAccount, password: &str) -> String {
    if account.provider != AccountProvider::ImapSmtp {
        if !account.remember_credentials {
            // El token sigue valido durante esta sesion aunque deje de estar en disco.
            if let Ok(token) = connectors::refresh_token_for(account) {
                let _ = connectors::store_refresh_token(account, &token);
            }
            let _ = storage::clear_account_secrets(&account.id);
        } else if let Ok(token) = connectors::refresh_token_for(account) {
            let _ = storage::save_microsoft_refresh_token(&account.id, &token);
        }
        return String::new();
    }

    if !password.is_empty() {
        connectors::remember_session_password(&account.id, password);
    }
    if account.remember_credentials {
        // Sin escribir nada, se guarda la de esta sesion por si antes no se queria recordar.
        let to_save = if password.is_empty() {
            match connectors::password_for(account) {
                Ok(existing) => existing,
                Err(_) => return String::new(),
            }
        } else {
            password.to_string()
        };
        return match storage::save_imap_smtp_password(&account.id, &to_save) {
            Ok(()) => " Contraseña cifrada con tu usuario de Windows.".to_string(),
            Err(error) => format!(" No se pudo guardar la contraseña: {error}."),
        };
    }
    if let Ok(existing) = connectors::password_for(account) {
        connectors::remember_session_password(&account.id, &existing);
    }
    match storage::clear_account_secrets(&account.id) {
        Ok(()) => " La contraseña se olvidará al cerrar la app.".to_string(),
        Err(error) => format!(" No se pudo borrar la contraseña guardada: {error}."),
    }
}

fn persist_settings(settings: &UserSettings) -> Result<(), String> {
    storage::save_user_settings(settings)
}

/// Valida y guarda el formulario. Devuelve la cuenta guardada.
fn save_form_inner() -> Result<(MailAccount, String), String> {
    let (mut account, password, caldav_password) = read(|state| -> Result<_, String> {
        let account = state.form.resolved_account()?;
        let password = presets::normalize_password(&account, &state.form.password);
        Ok((account, password, state.form.caldav_password.trim().to_string()))
    })?;
    apply_caldav_password(&account, &caldav_password)?;
    let note = apply_credentials(&account, &password);
    let mut services_changed = !caldav_password.is_empty() || (!password.is_empty() && account.provider == AccountProvider::ImapSmtp);
    let settings = mutate(|state| {
        match state.settings.accounts.iter_mut().find(|item| item.id == account.id) {
            Some(existing) => {
                services_changed |= !existing.same_services(&account);
                account.logo.clone_from(&existing.logo);
                *existing = account.clone();
            }
            None => {
                services_changed = true;
                state.settings.accounts.push(account.clone());
            }
        }
        state.mail.entry(account.id.clone()).or_default();
        if state.selected_account_id.is_empty() {
            state.select_account_inner(&account.id);
        }
        state.form.is_new = false;
        state.form.password.clear();
        state.form.caldav_password.clear();
        state.form.account = account.clone();
        state.settings.clone()
    });
    persist_settings(&settings)?;
    connectors::forget_connections(&account.id);
    if services_changed {
        reload_services(&account);
    }
    Ok((account, note))
}

/// Las tareas o el calendario de la cuenta vienen ahora de otro sitio: se olvida lo que se veia.
fn reload_services(account: &MailAccount) {
    let (had_tasks, had_calendar) = mutate(|state| {
        let had_calendar = state.calendar_range.is_some();
        state.calendar_events.retain(|event| event.account_id != account.id);
        state.cal.calendars.retain(|calendar| calendar.account_id != account.id);
        state.cal.needs_access.retain(|id| *id != account.id);
        let known = state.pim.remove(&account.id).is_some();
        // Con las de otras cuentas ya a la vista, las de esta no deben esperar a cambiar de pagina.
        (known || !state.pim.is_empty(), had_calendar)
    });
    if had_tasks {
        load_tasks_and_contacts();
    }
    if had_calendar {
        refresh_calendar();
    }
}

pub fn save_form() {
    match save_form_inner() {
        Ok((account, note)) => {
            let needs_login = account.provider != AccountProvider::ImapSmtp
                && !connectors::has_credentials(&account);
            let message = if needs_login {
                format!("Cuenta guardada. Ahora pulsa Iniciar sesión.{note}")
            } else {
                format!("Cuenta guardada.{note}")
            };
            mutate(|state| {
                state.form.status = Some(Notice::new(Severity::Success, message));
                state.form.awaiting_first_sync = !needs_login;
            });
            if !needs_login {
                sync_with_new_settings(&account.id);
            }
        }
        Err(error) => set_form_status(Severity::Error, error),
    }
}

fn form_password_or_stored(account: &MailAccount, typed: &str) -> Result<String, String> {
    let typed = presets::normalize_password(account, typed);
    if typed.is_empty() {
        connectors::password_for(account)
    } else {
        Ok(typed)
    }
}

/// Prueba lo escrito en el formulario, con la contrasena escrita o la ya guardada.
pub fn test_form(test_smtp: bool) {
    let prepared = read(|state| -> Result<_, String> {
        let account = state.form.resolved_account()?;
        let password = form_password_or_stored(&account, &state.form.password)?;
        Ok((account, password))
    });
    let (account, password) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            set_form_status(Severity::Error, error);
            return;
        }
    };
    mutate(|state| {
        state.form.testing = true;
        state.form.status = Some(Notice::new(Severity::Info, "Probando la conexión..."));
    });
    spawn("test-account", move || {
        let result = if test_smtp {
            connectors::test_smtp(&account, &password)
        } else {
            connectors::test_imap(&account, &password)
        };
        mutate(|state| {
            state.form.testing = false;
            state.form.status = Some(match result {
                Ok(message) => Notice::new(Severity::Success, message),
                Err(error) => Notice::new(Severity::Error, error),
            });
        });
    });
}

/// Prueba el servidor CalDAV escrito en el formulario.
pub fn test_caldav_form() {
    let prepared = read(|state| -> Result<_, String> {
        let account = state.form.resolved_account()?;
        let password = match state.form.caldav_password.trim() {
            "" => match connectors::own_caldav_password(&account)? {
                Some(password) => password,
                None if account.provider == AccountProvider::ImapSmtp => form_password_or_stored(&account, &state.form.password)?,
                None => return Err("Escribe la contraseña del servidor CalDAV.".to_string()),
            },
            typed => typed.to_string(),
        };
        Ok((account, password))
    });
    let (account, password) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return set_form_status(Severity::Error, error),
    };
    mutate(|state| {
        state.form.testing = true;
        state.form.status = Some(Notice::new(Severity::Info, "Probando el servidor CalDAV..."));
    });
    spawn("test-caldav", move || {
        let result = connectors::test_caldav(&account, &password);
        mutate(|state| {
            state.form.testing = false;
            state.form.status = Some(match result {
                Ok(message) => Notice::new(Severity::Success, message),
                Err(error) => Notice::new(Severity::Error, error),
            });
        });
    });
}

pub fn request_delete_account() {
    update_form(|form| form.confirm_delete = true);
}

pub fn close_delete_account_dialog(confirmed: bool) {
    let account_id = mutate(|state| {
        state.form.confirm_delete = false;
        state.form.account.id.clone()
    });
    if confirmed {
        delete_account(&account_id);
    }
}

fn delete_account(account_id: &str) {
    let (settings, logo) = mutate(|state| {
        let logo = state.settings.accounts.iter().find(|account| account.id == account_id)
            .map(|account| account.logo.clone()).unwrap_or_default();
        state.settings.accounts.retain(|account| account.id != account_id);
        state.mail.remove(account_id);
        state.sent_activity.remove(account_id);
        state.pim.remove(account_id);
        state.calendar_events.retain(|event| event.account_id != account_id);
        state.cal.calendars.retain(|calendar| calendar.account_id != account_id);
        state.cal.needs_access.retain(|id| id != account_id);
        state.settings.digest.remove(account_id);
        state.bodies.retain(|key, _| !key.starts_with(&format!("{account_id}\u{1}")));
        state.scam.retain(|key, _| !key.starts_with(&format!("{account_id}\u{1}")));
        if state.selected_account_id == account_id {
            let next = state.settings.accounts.first().map(|account| account.id.clone()).unwrap_or_default();
            state.select_account_inner(&next);
        }
        state.form = match state.settings.accounts.first() {
            Some(account) => AccountForm::for_account(account.clone(), false),
            None => picker_form(),
        };
        (state.settings.clone(), logo)
    });
    remove_logo_file(&logo);
    connectors::forget_connections(account_id);
    connectors::forget_session_secrets(account_id);
    let results = [
        persist_settings(&settings),
        storage::clear_account_secrets(account_id),
        {
            let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            storage::clear_mail_cache(account_id)
        },
        smart::forget_account(account_id),
        connectors::local_tasks::forget_account(account_id),
    ];
    match results.into_iter().find_map(Result::err) {
        Some(error) => set_form_status(Severity::Error, format!("La cuenta se quitó, pero: {error}")),
        None => set_form_status(Severity::Success, "Cuenta eliminada con sus credenciales y su caché."),
    }
}

/// Inicia sesion desde el formulario de una cuenta ya creada o con su Client ID recien escrito.
pub fn start_sign_in() {
    // Un buzon compartido nuevo no se guarda hasta comprobar que se puede abrir.
    if read(|state| state.form.is_new && state.form.account.shared_mailbox) {
        match read(|state| state.form.resolved_account()) {
            Ok(account) if read(|state| shared_already_added(&state.settings.accounts, &account)) => {
                set_form_status(Severity::Warning, format!("{} ya está añadido.", account.email));
            }
            Ok(mut account) => {
                account.username = read(|state| shared_login_candidate(&state.settings.accounts, &account));
                start_web_login(account);
            }
            Err(error) => set_form_status(Severity::Error, error),
        }
        return;
    }
    match save_form_inner() {
        Ok((account, _)) => start_web_login(account),
        Err(error) => set_form_status(Severity::Error, error),
    }
}

fn shared_already_added(accounts: &[MailAccount], account: &MailAccount) -> bool {
    accounts
        .iter()
        .any(|item| item.shared_mailbox && item.id != account.id && item.email.trim().eq_ignore_ascii_case(account.email.trim()))
}

/// Abre el navegador y espera en segundo plano a que el usuario se identifique.
fn start_web_login(account: MailAccount) {
    let provider = if account.provider == AccountProvider::Gmail { "Google" } else { "Microsoft" };
    let started = mutate(|state| {
        if state.web_login.is_some() {
            return false;
        }
        state.web_login = Some(WebLogin { account_id: account.id.clone(), provider, url: String::new() });
        state.return_page = None;
        state.form.status = None;
        state.form.picking = false;
        state.page = AppPage::Settings;
        state.settings_section = SettingsSection::Accounts;
        true
    });
    if !started {
        return;
    }
    spawn("web-login", move || {
        let is_active = || read(|state| state.web_login.as_ref().is_some_and(|login| login.account_id == account.id));
        let outcome = connectors::oauth::sign_in(&account, is_active, |url| {
            mutate(|state| {
                if let Some(login) = &mut state.web_login {
                    login.url = url.to_string();
                }
            });
            connectors::oauth::open_in_browser(url)
        });
        let was_active = mutate(|state| {
            let active = state.web_login.as_ref().is_some_and(|login| login.account_id == account.id);
            if active {
                state.web_login = None;
            }
            active
        });
        match outcome {
            Ok(Some(token)) if was_active => {
                if let Err(error) = finish_web_login(&account, &token) {
                    login_failed(&account, error);
                }
            }
            Err(error) => login_failed(&account, error),
            Ok(_) => login_failed_quietly(&account),
        }
    });
}

/// Una cuenta que no llego a crearse devuelve a la eleccion de proveedor.
fn login_failed_quietly(account: &MailAccount) {
    mutate(|state| {
        if !state.settings.accounts.iter().any(|item| item.id == account.id) {
            state.form = if account.shared_mailbox {
                // Conserva la direccion escrita para poder reintentarlo.
                AccountForm { pinned_hosts: true, ..AccountForm::for_account(account.clone(), true) }
            } else {
                picker_form()
            };
        }
    });
}

fn login_failed(account: &MailAccount, error: String) {
    login_failed_quietly(account);
    set_form_status(Severity::Error, presets::with_hint(account, error));
}

/// Cuenta que corresponde a este inicio de sesion: la misma si ya existia, para no duplicarla.
fn account_for_login(
    accounts: &[MailAccount],
    candidate: &MailAccount,
    profile: &graph::Profile,
) -> (MailAccount, bool) {
    if candidate.shared_mailbox {
        // Quien entra es una persona; la cuenta es el buzon. Puede convivir con la de esa persona.
        let is_new = !accounts.iter().any(|item| item.id == candidate.id);
        let mut account = candidate.clone();
        account.username = profile.address.trim().to_string();
        return (account, is_new);
    }
    let same_mailbox = |item: &&MailAccount| {
        item.id == candidate.id
            || (!item.shared_mailbox
                && item.provider == candidate.provider
                && item.email.eq_ignore_ascii_case(profile.address.trim()))
    };
    let (mut account, is_new) = match accounts.iter().find(same_mailbox) {
        Some(existing) => (existing.clone(), false),
        None => (candidate.clone(), true),
    };
    if account.email.trim().is_empty() {
        account.email = profile.address.trim().to_string();
    }
    if account.display_name.trim().is_empty() {
        account.display_name = profile.display_name.trim().to_string();
    }
    (account, is_new)
}

fn finish_web_login(candidate: &MailAccount, token: &connectors::oauth::Token) -> Result<(), String> {
    let profile = connectors::fetch_profile(candidate, &token.access_token)?;
    if candidate.shared_mailbox {
        connectors::check_shared_mailbox(candidate, &token.access_token)?;
    }
    let (account, is_new) = read(|state| account_for_login(&state.settings.accounts, candidate, &profile));
    if token.refresh_token.is_empty() && !connectors::has_credentials(&account) {
        return Err("El proveedor no ha permitido mantener la sesión abierta. Vuelve a intentarlo.".to_string());
    }
    connectors::forget_connections(&account.id);
    connectors::store_refresh_token(&account, &token.refresh_token)?;
    connectors::oauth::remember(&account, token);
    let settings = mutate(|state| {
        match state.settings.accounts.iter_mut().find(|item| item.id == account.id) {
            Some(existing) => *existing = account.clone(),
            None => state.settings.accounts.push(account.clone()),
        }
        state.mail.entry(account.id.clone()).or_default();
        if is_new || state.selected_account_id.is_empty() {
            state.select_account_inner(&account.id);
        }
        state.form = AccountForm::for_account(account.clone(), false);
        let signed_in = if account.shared_mailbox {
            format!("Buzón compartido {} conectado con la cuenta {}.", account.email, account.username)
        } else {
            format!("Sesión iniciada como {}.", account.from_address())
        };
        state.form.status = Some(Notice::new(Severity::Success, signed_in));
        if is_new {
            state.page = AppPage::Mail;
        }
        state.settings.clone()
    });
    persist_settings(&settings)?;
    sync_with_new_settings(&account.id);
    // Puede ser la primera vez que se permite leer su calendario.
    if connectors::supports_calendar(&account) {
        mutate(|state| state.cal.needs_access.retain(|id| *id != account.id));
        refresh_calendar();
    }
    let reload = mutate(|state| {
        if let Some(page) = state.return_page.take() {
            state.page = page;
        }
        state.pim.contains_key(&account.id)
    });
    if reload {
        load_tasks_and_contacts();
    }
    Ok(())
}

pub fn cancel_web_login() {
    mutate(|state| {
        state.web_login = None;
        state.return_page = None;
    });
}

/// Por si se cerro la pestana del navegador antes de terminar.
pub fn reopen_web_login() {
    let Some(url) = read(|state| state.web_login.as_ref().map(|login| login.url.clone())) else {
        return;
    };
    if let Err(error) = connectors::oauth::open_in_browser(&url) {
        set_form_status(Severity::Error, error);
    }
}

pub fn set_signature_name(value: String) {
    mutate(|state| state.signature_name = value);
}

/// Contenido en edicion, sin recargar el editor: es el propio editor quien lo envia.
pub fn set_signature_html(value: String) {
    mutate(|state| state.signature_html = value.into());
}

/// Contenido que no ha salido del editor (portapapeles): hay que mostrarselo.
fn replace_signature_html(value: String) {
    mutate(|state| {
        state.signature_html = value.into();
        state.signature_generation += 1;
    });
}

pub fn set_signature_source(enabled: bool) {
    mutate(|state| {
        if state.signature_source != enabled {
            state.signature_source = enabled;
            state.signature_generation += 1;
        }
    });
}

/// Pasa a editar una firma ya guardada.
pub fn edit_signature(name: &str) {
    mutate(|state| {
        if let Some(signature) = state.settings.signatures.iter().find(|item| item.name == name) {
            state.signature_name = signature.name.clone();
            state.signature_html = crate::html::signature_html(signature).into();
            state.signature_generation += 1;
            state.signature_notice = None;
        }
    });
}

pub fn new_signature() {
    mutate(|state| {
        state.signature_name = String::new();
        state.signature_html = Arc::from("");
        state.signature_generation += 1;
        state.signature_notice = None;
    });
}

/// Trae la imagen de una firma: de la web o del disco, que es donde Word deja las que se copian.
fn load_signature_image(source: &str) -> Result<(String, Vec<u8>), String> {
    let extension_mime = |path: &str| -> Option<String> {
        let clean = path.split(['?', '#']).next().unwrap_or(path);
        let extension = clean.rsplit('.').next()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "png" | "gif" | "webp" | "bmp" => format!("image/{extension}"),
            "jpg" | "jpeg" => "image/jpeg".to_string(),
            "svg" => "image/svg+xml".to_string(),
            _ => return None,
        })
    };
    if let Some(path) = crate::html::path_from_file_url(source) {
        let mime = extension_mime(&path).ok_or_else(|| "no es una imagen".to_string())?;
        let size = std::fs::metadata(&path).map_err(|error| error.to_string())?.len();
        if size > MAX_SIGNATURE_IMAGE_BYTES {
            return Err("ocupa más de 2 MB".to_string());
        }
        return Ok((mime, std::fs::read(&path).map_err(|error| error.to_string())?));
    }
    let mut response = graph::https_agent().get(source).call().map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("el servidor respondió {}", response.status().as_u16()));
    }
    let declared = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or(value).trim().to_ascii_lowercase())
        .filter(|value| value.starts_with("image/"));
    let mime = declared.or_else(|| extension_mime(source)).ok_or_else(|| "no es una imagen".to_string())?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_SIGNATURE_IMAGE_BYTES)
        .read_to_vec()
        .map_err(|error| error.to_string())?;
    Ok((mime, bytes))
}

/// Incrusta las imagenes externas: asi la firma se ve al redactar, llega sin depender de que el
/// destinatario permita imagenes remotas y no se rompe si el archivo original desaparece. Devuelve
/// tambien las que no se pudieron traer, que se quedan como estaban.
fn embed_signature_images(html: &str) -> (String, Vec<String>) {
    use base64::Engine as _;
    let mut failed = Vec::new();
    let embedded = crate::html::replace_image_sources(html, |source| {
        let lower = source.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file:///")) {
            if !lower.starts_with("data:") {
                failed.push(format!("{source}: no se puede localizar"));
            }
            return None;
        }
        match load_signature_image(source) {
            Ok((mime, bytes)) => Some(format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )),
            Err(error) => {
                failed.push(format!("{source}: {error}"));
                None
            }
        }
    });
    (embedded, failed)
}

fn images_warning(failed: &[String]) -> String {
    if failed.is_empty() {
        return String::new();
    }
    format!(" No se pudo incorporar: {}.", failed.join("; "))
}

/// Firma copiada de Word, Outlook o una web, con su HTML original: el pegado normal del editor puede
/// perder imagenes locales. Las imagenes se leen ya, porque Word borra pronto sus copias temporales.
pub fn paste_signature_html(raw: Vec<u8>) {
    let Some(fragment) = crate::html::fragment_from_clipboard(&raw) else {
        mutate(|state| {
            state.signature_notice = Some(Notice::new(
                Severity::Warning,
                "El portapapeles no contiene HTML. Copia la firma con formato y vuelve a pulsar.",
            ));
        });
        return;
    };
    mutate(|state| state.signature_notice = Some(Notice::new(Severity::Info, "Incorporando la firma...")));
    spawn("paste-signature", move || {
        let (embedded, failed) = embed_signature_images(&fragment);
        replace_signature_html(embedded);
        let severity = if failed.is_empty() { Severity::Success } else { Severity::Warning };
        let text = format!("Firma pegada. Revisa el resultado y pulsa Guardar firma.{}", images_warning(&failed));
        mutate(|state| state.signature_notice = Some(Notice::new(severity, text)));
    });
}

/// Crea la firma o, si ya hay una con ese nombre, la actualiza.
pub fn save_signature() {
    let (name, html) = mutate(|state| {
        let name = match state.signature_name.trim() {
            "" => "Firma personal".to_string(),
            value => value.to_string(),
        };
        state.signature_name = name.clone();
        state.signature_notice = Some(Notice::new(Severity::Info, "Guardando la firma..."));
        (name, state.signature_html.clone())
    });
    spawn("save-signature", move || {
        let clean = crate::html::clean_fragment(&html);
        let (embedded, failed) = embed_signature_images(&clean);
        if embedded.len() > MAX_SIGNATURE_BYTES {
            mutate(|state| {
                state.signature_notice = Some(Notice::new(
                    Severity::Error,
                    "La firma ocupa más de 4 MB con sus imágenes. Usa imágenes más pequeñas.",
                ));
            });
            return;
        }
        let body = mail_parser::decoders::html::html_to_text(&embedded).trim().to_string();
        let shared: Arc<str> = embedded.into();
        let settings = mutate(|state| {
            state.signature_html = shared.clone();
            state.signature_generation += 1;
            match state.settings.signatures.iter_mut().find(|item| item.name == name) {
                Some(existing) => {
                    existing.body = body;
                    existing.html = shared;
                }
                None => state.settings.signatures.push(Signature { name, body, html: shared, is_default: false }),
            }
            if state.settings.signatures.len() == 1 {
                state.settings.default_signature_name = state.signature_name.clone();
            }
            state.settings.clone()
        });
        report_signature_saved(&settings, &format!("Firma guardada.{}", images_warning(&failed)));
    });
}

pub fn set_default_signature() {
    let settings = mutate(|state| {
        let name = state.signature_name.trim().to_string();
        if state.settings.signatures.iter().any(|item| item.name == name) {
            state.settings.default_signature_name = name;
        }
        state.settings.clone()
    });
    report_signature_saved(&settings, "Se usará esta firma en los correos nuevos.");
}

pub fn delete_signature() {
    let settings = mutate(|state| {
        let name = state.signature_name.trim().to_string();
        state.settings.signatures.retain(|item| item.name != name);
        if state.settings.default_signature_name == name {
            state.settings.default_signature_name =
                state.settings.signatures.first().map(|item| item.name.clone()).unwrap_or_default();
        }
        let next = state.settings.default_signature();
        state.signature_html = crate::html::signature_html(&next).into();
        state.signature_generation += 1;
        state.signature_name = next.name;
        state.settings.clone()
    });
    report_signature_saved(&settings, "Firma eliminada.");
}

fn report_signature_saved(settings: &UserSettings, done: &str) {
    let severity = if done.contains("No se pudo") { Severity::Warning } else { Severity::Success };
    let notice = match persist_settings(settings) {
        Ok(()) => Notice::new(severity, done),
        Err(error) => Notice::new(Severity::Error, format!("No se pudo guardar: {error}")),
    };
    mutate(|state| state.signature_notice = Some(notice));
}

// ---------- Tareas y contactos ----------

fn contact_sort_key(contact: &ContactCard) -> String {
    if contact.name.trim().is_empty() {
        contact.emails.first().map_or(String::new(), |email| email.to_lowercase())
    } else {
        contact.name.to_lowercase()
    }
}

pub fn load_tasks_and_contacts() {
    let accounts: Vec<MailAccount> = read(|state| {
        state
            .settings
            .accounts
            .iter()
            .filter(|account| connectors::supports_tasks(account) || connectors::supports_contacts(account))
            .cloned()
            .collect()
    });
    for account in accounts {
        let started = mutate(|state| {
            let pim = state.pim.entry(account.id.clone()).or_default();
            if pim.loading {
                return false;
            }
            pim.loading = true;
            pim.error = None;
            true
        });
        if !started {
            continue;
        }
        spawn("tasks-contacts", move || {
            let tasks = if connectors::supports_tasks(&account) { connectors::list_tasks(&account) } else { Ok(Default::default()) };
            let contacts = if connectors::supports_contacts(&account) { connectors::list_contacts(&account) } else { Ok(Vec::new()) };
            mutate(|state| {
                // Si entretanto la cuenta se ha quitado o guarda sus tareas en otro sitio, esto ya no vale.
                let current = state.settings.accounts.iter().find(|item| item.id == account.id);
                if current.is_none_or(|item| !item.same_services(&account)) {
                    return;
                }
                let pim = state.pim.entry(account.id.clone()).or_default();
                pim.loading = false;
                pim.loaded = true;
                let consent = |result: Option<&String>| result.is_some_and(|error| error.contains(connectors::oauth::NEEDS_CONSENT));
                pim.needs_consent = consent(tasks.as_ref().err()) || consent(contacts.as_ref().err());
                pim.error = None;
                if !pim.needs_consent {
                    pim.error = tasks.as_ref().err().or(contacts.as_ref().err()).cloned();
                }
                if let Ok((lists, items)) = tasks {
                    pim.lists = lists;
                    pim.tasks = items;
                }
                if let Ok(items) = contacts {
                    pim.contacts = Arc::new(items);
                }
            });
        });
    }
}

/// Vuelve a iniciar sesion para aceptar los permisos nuevos, sin tocar el correo de la cuenta.
pub fn request_pim_access(account_id: &str) {
    let Some(account) = read(|state| state.settings.accounts.iter().find(|item| item.id == account_id).cloned()) else {
        return;
    };
    let page = read(|state| state.page);
    start_web_login(account);
    mutate(|state| state.return_page = Some(page));
}

pub fn set_new_task_title(title: String) {
    mutate(|state| state.new_task_title = title);
}

pub fn set_task_target(index: i32) {
    mutate(|state| state.task_target = index.max(0) as usize);
}

pub fn toggle_show_completed_tasks() {
    mutate(|state| state.show_completed_tasks = !state.show_completed_tasks);
}

pub fn set_contact_query(query: String) {
    mutate(|state| state.contact_query = query);
}

pub fn select_contact(id: String) {
    mutate(|state| state.selected_contact = Some(id));
}

pub fn set_task_view(view: TaskView) {
    mutate(|state| {
        // En Hoy, lo natural es que la tarea nueva sea para hoy.
        state.new_task_due = usize::from(view == TaskView::Today);
        state.task_view = view;
    });
}

pub fn set_new_task_due(index: i32) {
    mutate(|state| state.new_task_due = (index.max(0) as usize).min(planner::DUE_CHOICES.len() - 1));
}

pub fn add_task() {
    let job = mutate(|state| {
        let title = state.new_task_title.trim().to_string();
        let target = state.new_task_target()?;
        if title.is_empty() {
            return None;
        }
        let due = planner::due_from_choice(state.new_task_due, chrono::Local::now().date_naive());
        state.new_task_title.clear();
        state.pim_notice = None;
        let account = state.settings.accounts.iter().find(|account| account.id == target.account_id).cloned()?;
        Some((account, target.list_id, title, due))
    });
    let Some((account, list_id, title, due)) = job else {
        return;
    };
    spawn("add-task", move || match connectors::add_task(&account, &list_id, &title, due) {
        Ok(task) => mutate(|state| state.pim.entry(account.id.clone()).or_default().tasks.insert(0, task)),
        Err(error) => mutate(|state| {
            state.new_task_title = title;
            state.pim_notice = Some(Notice::new(Severity::Error, error));
        }),
    });
}

fn set_task_state(state: &mut AppState, account_id: &str, task_id: &str, completed: bool) {
    if let Some(task) = state
        .pim
        .get_mut(account_id)
        .and_then(|pim| pim.tasks.iter_mut().find(|task| task.id == task_id))
    {
        task.completed = completed;
    }
}

pub fn toggle_task(account_id: &str, task: &TaskItem) {
    let completed = !task.completed;
    let Some(account) = mutate(|state| {
        set_task_state(state, account_id, &task.id, completed);
        state.settings.accounts.iter().find(|account| account.id == account_id).cloned()
    }) else {
        return;
    };
    let task = task.clone();
    spawn("toggle-task", move || {
        if let Err(error) = connectors::set_task_completed(&account, &task, completed) {
            mutate(|state| {
                set_task_state(state, &account.id, &task.id, task.completed);
                state.pim_notice = Some(Notice::new(Severity::Error, error));
            });
        }
    });
}

pub fn delete_task(account_id: &str, task: &TaskItem) {
    let Some(account) = mutate(|state| {
        if let Some(pim) = state.pim.get_mut(account_id) {
            pim.tasks.retain(|item| item.id != task.id);
        }
        state.settings.accounts.iter().find(|account| account.id == account_id).cloned()
    }) else {
        return;
    };
    let task = task.clone();
    spawn("delete-task", move || {
        if let Err(error) = connectors::delete_task(&account, &task) {
            mutate(|state| {
                state.pim.entry(account.id.clone()).or_default().tasks.insert(0, task);
                state.pim_notice = Some(Notice::new(Severity::Error, error));
            });
        }
    });
}

/// Abre un correo nuevo para un contacto, sin perder lo que ya hubiera en el borrador.
pub fn compose_to(address: &str) {
    start_compose();
    mutate(|state| {
        let draft = &mut state.compose.draft;
        if draft.to.trim().is_empty() {
            draft.to = address.to_string();
        } else {
            draft.to = format!("{}, {address}", draft.to.trim_end());
        }
        state.page = AppPage::Mail;
    });
}

// ---------- Organizar cuentas y apariencia ----------

fn save_settings_after(change: impl FnOnce(&mut AppState)) {
    let settings = mutate(|state| {
        change(state);
        state.settings.clone()
    });
    if let Err(error) = persist_settings(&settings) {
        mutate(|state| state.settings_notice = Some(Notice::new(Severity::Error, error)));
    }
}

/// Mueve una cuenta en la lista. Devuelve si ha cambiado algo.
fn shift_account(accounts: &mut [MailAccount], account_id: &str, delta: isize) -> bool {
    let Some(from) = accounts.iter().position(|account| account.id == account_id) else {
        return false;
    };
    match from.checked_add_signed(delta) {
        Some(to) if to < accounts.len() => {
            accounts.swap(from, to);
            true
        }
        _ => false,
    }
}

pub fn move_account(account_id: &str, delta: isize) {
    save_settings_after(|state| {
        shift_account(&mut state.settings.accounts, account_id, delta);
    });
}

pub fn begin_rename(account_id: &str) {
    mutate(|state| {
        let text = state.settings.accounts.iter().find(|account| account.id == account_id).map(MailAccount::label);
        state.rename = text.map(|text| AccountRename { account_id: account_id.to_string(), text });
    });
}

pub fn set_rename_text(text: String) {
    mutate(|state| {
        if let Some(rename) = &mut state.rename {
            rename.text = text;
        }
    });
}

pub fn cancel_rename() {
    mutate(|state| state.rename = None);
}

/// Solo cambia el nombre del panel. Dejarlo vacio devuelve el nombre de la cuenta.
pub fn commit_rename() {
    save_settings_after(|state| {
        let Some(rename) = state.rename.take() else {
            return;
        };
        let alias = rename.text.trim().to_string();
        if let Some(account) = state.settings.accounts.iter_mut().find(|account| account.id == rename.account_id) {
            account.alias = alias.clone();
        }
        if state.form.account.id == rename.account_id {
            state.form.account.alias = alias;
        }
    });
}

pub fn set_selection_color(color: String) {
    if services::parse_hex_color(&color).is_some() {
        save_settings_after(|state| state.settings.selection_color = color);
    }
}

pub fn toggle_color_picker() {
    mutate(|state| state.color_picker_open = !state.color_picker_open);
}

pub fn set_swipe_action(left: bool, action: SwipeAction) {
    save_settings_after(|state| {
        if left {
            state.settings.swipe_left = action;
        } else {
            state.settings.swipe_right = action;
        }
    });
}

pub fn swipe_message(account_id: &str, message_id: &str, action: SwipeAction) {
    if action == SwipeAction::None {
        return;
    }
    let reading = read(AppState::selected_row);
    if !select_row_account(account_id, message_id) {
        return;
    }
    let ids = vec![message_id.to_string()];
    match action {
        SwipeAction::None => {}
        SwipeAction::Delete => delete_messages(ids),
        SwipeAction::Archive => archive_messages(ids),
        SwipeAction::ToggleRead => toggle_read(ids),
        SwipeAction::Flag => toggle_flag(ids),
    }
    keep_reading(reading, message_id);
}

/// Lo que se hace desde una fila no cambia el correo que se esta leyendo, aunque la fila sea de
/// otra cuenta (bandeja unificada y resultados).
fn keep_reading(reading: Option<(String, String)>, acted_on: &str) {
    if reading.as_ref().is_some_and(|(_, id)| id == acted_on) || read(AppState::selected_row) == reading {
        return;
    }
    mutate(|state| {
        state.opened_by_removal = None;
        if !reading.is_some_and(|(account, id)| state.select_row(&account, &id)) {
            state.selected_message_id = None;
        }
    });
}

pub fn move_row(account_id: &str, message_id: &str, folder_id: String) {
    let reading = read(AppState::selected_row);
    if select_row_account(account_id, message_id) {
        move_to_folder(vec![message_id.to_string()], folder_id);
        keep_reading(reading, message_id);
    }
}

pub fn set_spellcheck(enabled: bool) {
    let settings = mutate(|state| {
        state.settings.spellcheck = enabled;
        state.settings.clone()
    });
    if let Err(error) = persist_settings(&settings) {
        mutate(|state| state.settings_notice = Some(Notice::new(Severity::Error, error)));
    }
}

pub fn set_html_view(enabled: bool) {
    let settings = mutate(|state| {
        state.settings.html_view = enabled;
        // El editor nativo solo sabe de texto: lo escrito con formato quedaria desfasado.
        state.compose.draft.body_html.clear();
        state.compose.generation += 1;
        state.settings.clone()
    });
    if let Err(error) = persist_settings(&settings) {
        mutate(|state| state.settings_notice = Some(Notice::new(Severity::Error, error)));
    }
}

// ---------- Lector y redactor HTML ----------

/// Pide un render: el motor HTML se sincroniza con el estado al dibujar.
pub fn refresh_view() {
    notify();
}

/// Abre un correo en su ventana: lo marca como leido y pide su cuerpo.
pub fn open_message_window(account_id: &str, message_id: &str) {
    let unread = read(|state| state.find_message(account_id, message_id).is_some_and(|message| message.unread));
    if unread {
        set_account_messages_read(account_id, vec![message_id.to_string()], true);
    }
    ensure_body(account_id, message_id);
}

/// Saca la redaccion a su ventana o la devuelve a la principal.
pub fn set_compose_popped(popped: bool) {
    mutate(|state| {
        state.compose.popped = popped && state.compose.open;
        // Con la redaccion aparte se puede cambiar de cuenta en la principal: el remitente se queda fijo.
        if state.compose.popped && !state.unified_inbox && state.compose.draft.from_account_id.is_empty() && !has_user_content(state) {
            state.compose.draft.from_account_id = state.selected_account_id.clone();
        }
    });
}

/// La ventana de redaccion se cerro con su X: el borrador queda guardado y se recupera con "Nuevo correo".
pub fn compose_window_closed() {
    mutate(|state| {
        if state.compose.popped {
            state.compose.popped = false;
            state.compose.open = false;
        }
    });
}

/// Responder o reenviar desde un correo abierto aparte: se selecciona y la respuesta sale en su ventana.
pub fn reply_from_window(account_id: &str, message_id: &str, action: &str) {
    if !select_from_window(account_id, message_id) {
        return;
    }
    match action {
        "reply" => start_reply(false),
        "reply_all" => start_reply(true),
        _ => start_forward(),
    }
}

/// Selecciona en la principal el correo de una ventana aparte, para actuar sobre el.
pub fn select_from_window(account_id: &str, message_id: &str) -> bool {
    mutate(|state| {
        if let Some(message) = state.find_message(account_id, message_id) {
            state.selected_folder_id = message.display_folder().to_string();
            state.selected_account_id = account_id.to_string();
            state.selected_message_id = Some(message_id.to_string());
            true
        } else {
            false
        }
    })
}

fn recipient_field<'a>(draft: &'a mut Draft, field: &str) -> &'a mut String {
    match field {
        "cc" => &mut draft.cc,
        "bcc" => &mut draft.bcc,
        _ => &mut draft.to,
    }
}

/// Escribir en Para, CC o CCO.
pub fn type_recipients(field: &'static str, value: String) {
    mutate(|state| {
        let cut = value.rfind([';', ',']).map(|index| index + 1).unwrap_or(0);
        state.compose.address_anchor = value[..cut].to_string();
        *recipient_field(&mut state.compose.draft, field) = value;
        storage::save_draft_deferred(state.compose.draft.clone());
    });
}

/// Elegir una direccion sugerida: sustituye la que se estaba escribiendo y deja "; " para la siguiente.
pub fn choose_recipient(field: &'static str, item: String) {
    if item.trim().is_empty() {
        return;
    }
    mutate(|state| {
        let anchor = state.compose.address_anchor.trim_end().to_string();
        let value = if anchor.is_empty() { format!("{item}; ") } else { format!("{anchor} {item}; ") };
        *recipient_field(&mut state.compose.draft, field) = value;
        storage::save_draft_deferred(state.compose.draft.clone());
    });
}

pub fn allow_remote_images_for(key: &str) {
    mutate(|state| {
        if !state.show_images_for.iter().any(|item| item == key) {
            state.show_images_for.push(key.to_string());
        }
    });
}

pub fn allow_remote_images() {
    mutate(|state| {
        if let Some(key) = state.selected_body_key()
            && !state.show_images_for.contains(&key)
        {
            state.show_images_for.push(key);
        }
    });
}

/// Enlace pulsado en el correo `key`, que puede tener los enlaces desactivados por el aviso de
/// estafas. Se abre fuera y solo si es web o correo.
pub fn open_link_from(key: &str, uri: &str, label: &str) {
    match scam::link_refusal(key) {
        Some(reason) => set_notice(Severity::Warning, reason),
        None => open_link_with_label(uri, label),
    }
}

fn open_link_with_label(uri: &str, label: &str) {
    let lower = uri.to_ascii_lowercase();
    if lower.starts_with("mailto:") {
        if let Some(mailto) = crate::activation::parse_mailto(uri) {
            compose_mailto(mailto);
        }
    } else if let Ok(address) = uri.parse::<ureq::http::Uri>()
        && matches!(address.scheme_str(), Some("http" | "https"))
        && address.host().is_some()
    {
        if crate::html::external_link_warning(&address, label)
            .is_some_and(|warning| !crate::native::confirm_external_link(&warning))
        {
            return;
        }
        if let Err(error) = crate::native::open_external_link(uri) {
            set_notice(Severity::Error, error);
        }
    }
}

/// Correo nuevo con lo que trae un enlace. Si ya habia uno a medias, pregunta antes.
pub fn compose_mailto(mailto: crate::activation::Mailto) {
    let draft = read(|state| {
        let signature = state.settings.signature_for(&state.selected_account_id);
        Draft {
            from_account_id: state.selected_account_id.clone(),
            to: mailto.to.clone(),
            cc: mailto.cc.clone(),
            bcc: mailto.bcc.clone(),
            subject: mailto.subject.clone(),
            body: format!("{}\n\n{}", mailto.body.trim_end(), signature.body.trim_end()),
            body_html: if mailto.body.trim().is_empty() {
                services::new_message_html(&signature)
            } else {
                format!("{}{}", crate::html::text_to_editable(mailto.body.trim_end()), services::new_message_html(&signature))
            },
            ..Draft::default()
        }
    });
    mutate(|state| {
        state.page = AppPage::Mail;
        state.external_mail = None;
    });
    open_prefilled(Some(draft));
}

pub fn set_editor_format(bold: bool, italic: bool, underline: bool) {
    let format = EditorFormat { bold, italic, underline };
    if read(|state| state.compose.format != format) {
        mutate(|state| state.compose.format = format);
    }
}

/// Cambiar de cuenta rompe el enlace con el original en Exchange, que solo existe en la otra.
pub fn set_from_account(account_id: &str) {
    mutate(|state| {
        let account = state.settings.accounts.iter().find(|item| item.id == account_id);
        if let Some(account) = account
            && state.compose.draft.from_account_id != account.id
        {
            let previous = default_signature(state);
            let next = state.settings.signature_for(account_id);
            state.compose.draft.from_account_id = account.id.clone();
            state.compose.draft.reply_to_remote_id.clear();
            if swap_signature(&mut state.compose.draft, &previous, &next) {
                state.compose.generation += 1;
            }
            storage::save_draft_deferred(state.compose.draft.clone());
        }
    });
}

/// Cambia la firma del borrador por la de otra cuenta, como Outlook al cambiar el remitente.
/// Solo toca el bloque de firma: lo escrito y lo citado se quedan como estan.
fn swap_signature(draft: &mut Draft, previous: &Signature, next: &Signature) -> bool {
    if previous.name == next.name && previous.html == next.html && previous.body == next.body {
        return false;
    }
    let mut changed = false;
    let block = if next.is_empty() { "<div id=\"fm-signature\"></div>".to_string() } else { crate::html::signature_block(next) };
    if let Some(html) = crate::html::replace_signature_block(&draft.body_html, &block) {
        draft.body_html = html;
        changed = true;
    }
    let old_text = previous.body.trim_end();
    if !old_text.is_empty()
        && let Some(position) = draft.body.find(old_text)
    {
        draft.body.replace_range(position..position + old_text.len(), next.body.trim_end());
        changed = true;
    }
    changed
}

pub fn set_account_signature(account_id: &str, signature: String) {
    save_settings_after(|state| {
        if let Some(account) = state.settings.accounts.iter_mut().find(|account| account.id == account_id) {
            account.signature = signature;
        }
    });
}

/// Mensajes a los que afecta un atajo: los marcados en modo seleccion o el abierto.
pub fn shortcut_targets(state: &AppState) -> Vec<String> {
    if state.selection_mode && !state.checked.is_empty() {
        return state.checked.iter().filter(|(account, _)| *account == state.selected_account_id).map(|(_, id)| id.clone()).collect();
    }
    state.selected_message_id.iter().cloned().collect()
}

/// Atajos del correo, tanto desde la ventana como desde dentro de un mensaje. `key` en minusculas.
pub fn handle_key(key: &str, shift: bool) {
    // Con el briefing delante, Supr borraria un correo que no se ve.
    if read(|state| state.briefing.open) {
        return;
    }
    let targets = read(shortcut_targets);
    // Con varios marcados, de una o de varias cuentas.
    if read(|state| state.selection_mode && !state.checked.is_empty() && state.query.is_empty() && state.people_query.is_empty()) {
        match key {
            "delete" => return delete_checked(),
            "q" => return read_checked(Some(true)),
            "u" => return read_checked(Some(false)),
            _ => {}
        }
    }
    match key {
        "delete" if !targets.is_empty() => {
            // Con texto en el buscador, Supr edita esa busqueda: no debe borrar un correo.
            if read(|state| state.query.is_empty() && state.people_query.is_empty()) {
                delete_messages(targets);
            }
        }
        "n" => start_compose(),
        "r" if !targets.is_empty() => start_reply(shift),
        "f" if !targets.is_empty() => start_forward(),
        "q" if !targets.is_empty() => set_messages_read(targets, true),
        "u" if !targets.is_empty() => {
            forget_removal_mark();
            set_messages_read(targets, false);
        }
        "next" => step_message(1),
        "previous" => step_message(-1),
        "insert" if !targets.is_empty() => toggle_flag(targets),
        "f5" => refresh_selected(),
        _ => {}
    }
}

pub fn update_compose(change: impl FnOnce(&mut ComposeState)) {
    mutate(|state| change(&mut state.compose));
}

pub fn take_pending_insert() -> Option<String> {
    read(|state| state.compose.pending_insert.is_some())
        .then(|| state().compose.pending_insert.take())
        .flatten()
}

/// Inserta una imagen en el cuerpo, incrustada: se abre el selector fuera del hilo de la interfaz.
pub fn pick_inline_image() {
    spawn("pick-image", || {
        let file = rfd::FileDialog::new()
            .set_title("Insertar imagen")
            .add_filter("Imágenes", &["png", "jpg", "jpeg", "gif", "webp"])
            .pick_file();
        let Some(file) = file else {
            return;
        };
        let inserted = image_tag(&file);
        mutate(|state| match inserted {
            Ok(tag) => state.compose.pending_insert = Some(tag),
            Err(error) => {
                state.notice = Some(Notice::new(Severity::Warning, error.clone()));
                state.signature_notice = Some(Notice::new(Severity::Warning, error));
            }
        });
    });
}

fn image_tag(path: &std::path::Path) -> Result<String, String> {
    use base64::Engine as _;
    let size = std::fs::metadata(path).map_err(|error| error.to_string())?.len();
    if size > MAX_INSERTED_IMAGE_BYTES {
        return Err("La imagen supera los 3 MB. Envíala como archivo adjunto.".to_string());
    }
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("png").to_ascii_lowercase();
    let subtype = if extension == "jpg" { "jpeg".to_string() } else { extension };
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("<img src=\"data:image/{subtype};base64,{encoded}\" alt=\"\">"))
}

pub fn set_background_sync(enabled: bool) {
    let settings = mutate(|state| {
        state.settings.background_sync = enabled;
        state.settings.clone()
    });
    if let Err(error) = persist_settings(&settings) {
        mutate(|state| state.settings_notice = Some(Notice::new(Severity::Error, error)));
    }
}

pub fn refresh_cache_summary() {
    let accounts = read(|state| state.settings.accounts.clone());
    spawn("cache-summary", move || {
        let lines: Vec<String> = accounts
            .iter()
            .map(|account| {
                let info = storage::load_mail_cache_info(&account.id);
                format!(
                    "{}: {} mensaje(s). {}",
                    account.label(),
                    info.message_count,
                    cache_age_label(info.saved_at_epoch_secs)
                )
            })
            .collect();
        let summary = if lines.is_empty() {
            "No hay cuentas con caché local.".to_string()
        } else {
            lines.join("\n")
        };
        mutate(|state| state.cache_summary = summary);
    });
}

fn cache_age_label(saved_at_epoch_secs: Option<u64>) -> String {
    let Some(saved) = saved_at_epoch_secs else {
        return "Sin caché todavía.".to_string();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(saved);
    let elapsed = now.saturating_sub(saved);
    if elapsed < 60 {
        "Actualizada hace menos de un minuto.".to_string()
    } else if elapsed < 3_600 {
        format!("Actualizada hace {} min.", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("Actualizada hace {} h.", elapsed / 3_600)
    } else {
        format!("Actualizada hace {} días.", elapsed / 86_400)
    }
}

pub fn clear_all_caches() {
    crate::photos::clear();
    let result = {
        let _writer = CACHE_WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        mutate(|state| {
            state.photo_uris.clear();
            state.bodies.clear();
        });
        storage::clear_all_mail_caches()
    };
    let notice = match result {
        Ok(()) => Notice::new(Severity::Success, "Caché local eliminada. Se reconstruirá al sincronizar."),
        Err(error) => Notice::new(Severity::Error, format!("No se pudo limpiar la caché: {error}")),
    };
    mutate(|state| {
        state.settings_notice = Some(notice.clone());
        state.notice = Some(notice);
    });
    refresh_cache_summary();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_account_signs_with_its_own_signature_and_switching_sender_swaps_it() {
        let firma = |name: &str| Signature { name: name.into(), body: format!("-- {name}"), html: format!("<b>{name}</b>").into(), is_default: false };
        let mut settings = UserSettings { signatures: vec![firma("Ibdes"), firma("TPP")], default_signature_name: "Ibdes".into(), ..UserSettings::default() };
        settings.accounts = vec![
            MailAccount { id: "a".into(), ..MailAccount::default() },
            MailAccount { id: "b".into(), signature: "TPP".into(), ..MailAccount::default() },
            MailAccount { id: "c".into(), signature: crate::model::NO_SIGNATURE.into(), ..MailAccount::default() },
        ];
        assert_eq!(settings.signature_for("a").name, "Ibdes");
        assert_eq!(settings.signature_for("b").name, "TPP");
        assert!(settings.signature_for("c").is_empty());

        let mut draft = Draft {
            body: "Hola\n\n-- Ibdes".into(),
            body_html: format!("<div>Hola</div>{}<blockquote>cita</blockquote>", services::new_message_html(&firma("Ibdes"))),
            ..Draft::default()
        };
        assert!(swap_signature(&mut draft, &settings.signature_for("a"), &settings.signature_for("b")));
        assert_eq!(draft.body, "Hola\n\n-- TPP");
        assert!(draft.body_html.contains("<b>TPP</b>") && !draft.body_html.contains("Ibdes"));
        assert!(draft.body_html.contains("<blockquote>cita</blockquote>"));
        // Sin firma queda el hueco, y al volver a una cuenta con firma se rellena.
        assert!(swap_signature(&mut draft, &settings.signature_for("b"), &settings.signature_for("c")));
        assert!(!draft.body_html.contains("TPP"));
        assert!(swap_signature(&mut draft, &settings.signature_for("c"), &settings.signature_for("a")));
        assert!(draft.body_html.contains("<b>Ibdes</b>"));
    }

    #[test]
    fn restored_draft_uses_its_saved_sender_even_if_another_account_is_selected() {
        let draft = Draft { from_account_id: "work".into(), subject: "Reunión".into(), ..Draft::default() };
        let serialized = serde_json::to_string(&draft).unwrap();
        let mut state = AppState { selected_account_id: "personal".into(), ..AppState::default() };
        state.settings.accounts = vec![
            MailAccount { id: "personal".into(), email: "personal@example.test".into(), ..MailAccount::default() },
            MailAccount { id: "work".into(), email: "work@example.test".into(), ..MailAccount::default() },
        ];
        state.compose.draft = serde_json::from_str(&serialized).unwrap();
        assert_eq!(state.sending_account().unwrap().id, "work");
        state.settings.accounts.pop();
        assert!(state.sending_account().is_none());
    }

    #[test]
    fn storing_a_remote_search_hit_does_not_skip_unloaded_folder_pages() {
        let mut state = AppState { selected_account_id: "work".into(), selected_folder_id: "inbox".into(), ..AppState::default() };
        let folder = MailFolder { id: "inbox".into(), total: 3, role: FolderRole::Inbox, ..MailFolder::default() };
        let newest = MailMessage { id: "newest".into(), folder_id: folder.id.clone(), date_epoch: 3, ..MailMessage::default() };
        let old = MailMessage { id: "old".into(), folder_id: folder.id.clone(), date_epoch: 1, ..MailMessage::default() };
        let middle = MailMessage { id: "middle".into(), folder_id: folder.id.clone(), date_epoch: 2, ..MailMessage::default() };
        state.mail.insert("work".into(), AccountMail { folders: vec![folder], messages: vec![newest], ..AccountMail::default() });

        remember_server_message(&mut state, "work", old.clone());
        assert_eq!(state.loaded_in_folder(), 1);
        assert!(state.find_message("work", "old").unwrap().found_by_search);
        state.apply_page("work", "inbox", 1, connectors::MessagePage { total: 3, messages: vec![middle, old] });
        assert_eq!(state.loaded_in_folder(), 3);
        assert!(!state.find_message("work", "old").unwrap().found_by_search);
        assert_eq!(state.selected_mail().unwrap().messages.len(), 3);
    }

    #[test]
    fn logo_names_are_safe_and_images_only() {
        assert_eq!(logo_file_name("a/b..c", "png", 7), "abc-7.png");
        assert_eq!(logo_extension(std::path::Path::new(r"C:\x\Logo.JPG")).as_deref(), Some("jpg"));
        assert_eq!(logo_extension(std::path::Path::new(r"C:\x\virus.exe")), None);
        let account = MailAccount { logo: r"..\fuera.png".into(), ..MailAccount::default() };
        assert_eq!(account_logo_path(&account), None);
        assert!(logo_path("demo.png:alternate.jpg").is_none());
    }

    #[test]
    fn account_logo_checks_image_data_even_with_an_allowed_extension() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("Pulse Mail #{stamp} prueba á.bmp"));
        // BMP de 1 × 1, con una fila BGR de 24 bits y un byte de relleno.
        let mut bmp = [0_u8; 58];
        bmp[..2].copy_from_slice(b"BM");
        for (offset, value) in [(2, 58_u32), (10, 54), (14, 40), (18, 1), (22, 1), (34, 4)] {
            bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bmp[26] = 1;
        bmp[28] = 24;
        std::fs::write(&path, bmp).unwrap();
        let good = validate_logo(&path);
        std::fs::write(&path, b"contenido sin imagen").unwrap();
        let bad = validate_logo(&path);
        std::fs::remove_file(path).unwrap();
        assert!(good.is_ok(), "{good:?}");
        assert!(bad.is_err());
    }

    #[test]
    fn person_cards_use_the_synced_contact_when_there_is_one() {
        let mut state = state_with_contacts();
        state.pim.get_mut("m").unwrap().contacts = Arc::new(vec![ContactCard {
            id: "c1".to_string(),
            name: "Zoe Martín".to_string(),
            company: "ACME".to_string(),
            emails: vec!["Z@Example.com".to_string()],
            phones: vec!["+34 600 000 000".to_string()],
        }]);

        let known = state.person_card_for("z@example.com").unwrap();
        assert_eq!((known.name.as_str(), known.company.as_str()), ("Zoe Martín", "ACME"));
        assert_eq!(known.phones, vec!["+34 600 000 000".to_string()]);
        // El nombre del correo manda sobre el del contacto.
        assert_eq!(state.person_card_for("Zoe M. <z@example.com>").unwrap().name, "Zoe M.");

        let stranger = state.person_card_for("\"Luis Gil\" <luis@ejemplo.es>").unwrap();
        assert_eq!((stranger.name.as_str(), stranger.email.as_str()), ("Luis Gil", "luis@ejemplo.es"));
        assert!(stranger.company.is_empty() && stranger.phones.is_empty());
        assert_eq!(state.person_card_for("sin.nombre@ejemplo.es").unwrap().name, "sin.nombre");
        assert_eq!(state.person_card_for("Remitente desconocido"), None);
    }

    #[test]
    fn photos_are_looked_up_without_case_or_spaces() {
        let mut state = AppState::default();
        state.photo_uris.insert("ana@ejemplo.es".to_string(), Some("file:///foto.jpg".to_string()));
        state.photo_uris.insert("luis@ejemplo.es".to_string(), None);
        assert_eq!(state.photo_for(" Ana@Ejemplo.ES ").as_deref(), Some("file:///foto.jpg"));
        assert_eq!(state.photo_for("luis@ejemplo.es"), None);
        assert_eq!(state.photo_for("otro@ejemplo.es"), None);
    }

    #[test]
    fn gmail_and_icloud_forms_come_with_their_servers_pinned() {
        let gmail = app_password_form(presets::GMAIL_IMAP_HOST);
        assert!(gmail.pinned_hosts && gmail.is_new);
        assert_eq!(gmail.account.provider, AccountProvider::ImapSmtp);
        assert_eq!(
            (gmail.account.smtp_host.as_str(), gmail.imap_port.as_str(), gmail.smtp_port.as_str()),
            ("smtp.gmail.com", "993", "587")
        );
        let icloud = app_password_form(presets::ICLOUD_IMAP_HOST);
        assert_eq!(icloud.account.imap_host, "imap.mail.me.com");
        assert_eq!(icloud.account.smtp_host, "smtp.mail.me.com");
        assert_eq!(presets::app_password_guide(&icloud.account), Some(&presets::ICLOUD_GUIDE));
    }

    #[test]
    fn accounts_move_up_and_down_and_stop_at_the_ends() {
        let account = |id: &str| MailAccount { id: id.to_string(), ..MailAccount::default() };
        let mut accounts = vec![account("a"), account("b"), account("c")];
        let order = |accounts: &[MailAccount]| accounts.iter().map(|item| item.id.clone()).collect::<Vec<_>>().join("");
        assert!(shift_account(&mut accounts, "c", -1));
        assert_eq!(order(&accounts), "acb");
        assert!(shift_account(&mut accounts, "a", 1));
        assert_eq!(order(&accounts), "cab");
        assert!(!shift_account(&mut accounts, "c", -1));
        assert!(!shift_account(&mut accounts, "b", 1));
        assert!(!shift_account(&mut accounts, "no existe", 1));
        assert_eq!(order(&accounts), "cab");
    }

    #[test]
    fn an_alias_changes_the_panel_but_not_the_sender() {
        let mut account = MailAccount {
            display_name: "Ana Ruiz".to_string(),
            email: "ana@example.com".to_string(),
            ..MailAccount::default()
        };
        account.alias = "Trabajo".to_string();
        assert_eq!(account.label(), "Trabajo");
        assert_eq!(account.display_name, "Ana Ruiz");
        assert_eq!(account.from_address(), "ana@example.com");
        account.alias = "  ".to_string();
        assert_eq!(account.label(), "Ana Ruiz");
    }

    fn state_with_contacts() -> AppState {
        let contact = |name: &str, company: &str, email: &str| ContactCard {
            id: name.to_string(),
            name: name.to_string(),
            company: company.to_string(),
            emails: vec![email.to_string()],
            ..ContactCard::default()
        };
        let mut state = AppState::default();
        state.settings.accounts.push(MailAccount { id: "m".to_string(), ..MailAccount::default() });
        state.pim.insert(
            "m".to_string(),
            AccountPim {
                lists: vec![TaskList { id: "l".to_string(), name: "Tareas".to_string() }],
                contacts: Arc::new(vec![
                    contact("zoe", "ACME", "z@example.com"),
                    contact("Ana", "", "a@example.com"),
                    contact("", "", "b@example.com"),
                ]),
                ..AccountPim::default()
            },
        );
        state
    }

    #[test]
    fn contacts_are_sorted_and_searched_across_fields() {
        let mut state = state_with_contacts();
        let names = |state: &AppState| state.visible_contacts().0.iter().map(|item| item.emails[0].clone()).collect::<Vec<_>>();
        assert_eq!(names(&state), ["a@example.com", "b@example.com", "z@example.com"]);
        state.contact_query = "acme".to_string();
        assert_eq!(names(&state), ["z@example.com"]);
        state.contact_query = "B@EXAMPLE".to_string();
        assert_eq!(names(&state), ["b@example.com"]);
    }

    #[test]
    fn contacts_shown_at_once_are_limited_but_counted() {
        let mut state = state_with_contacts();
        let many: Vec<ContactCard> = (0..MAX_VISIBLE_CONTACTS + 5)
            .map(|index| ContactCard { name: format!("c{index}"), ..ContactCard::default() })
            .collect();
        state.pim.get_mut("m").expect("cuenta").contacts = Arc::new(many);
        let (shown, total) = state.visible_contacts();
        assert_eq!(shown.len(), MAX_VISIBLE_CONTACTS);
        assert_eq!(total, MAX_VISIBLE_CONTACTS + 5);
    }

    #[test]
    fn task_targets_name_the_list_and_its_account() {
        let targets = state_with_contacts().task_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].list_id, "l");
        assert!(targets[0].label.starts_with("Tareas ("));
    }

    #[test]
    fn signing_in_again_reuses_the_account_of_that_mailbox() {
        let existing = MailAccount {
            id: "vieja".to_string(),
            email: "Ana@Gmail.com".to_string(),
            provider: AccountProvider::Gmail,
            ..MailAccount::default()
        };
        let candidate = MailAccount { id: "nueva".to_string(), provider: AccountProvider::Gmail, ..MailAccount::default() };
        let profile = graph::Profile { display_name: "Ana".to_string(), address: "ana@gmail.com".to_string() };

        let (account, is_new) = account_for_login(std::slice::from_ref(&existing), &candidate, &profile);
        assert_eq!((account.id.as_str(), is_new), ("vieja", false));
        assert_eq!(account.display_name, "Ana");

        let other = graph::Profile { display_name: "Eva".to_string(), address: "eva@gmail.com".to_string() };
        let (account, is_new) = account_for_login(std::slice::from_ref(&existing), &candidate, &other);
        assert_eq!((account.id.as_str(), account.email.as_str(), is_new), ("nueva", "eva@gmail.com", true));

        // La misma direccion en otro tipo de cuenta (Gmail por contrasena) sigue siendo otra cuenta.
        let imap = MailAccount { provider: AccountProvider::ImapSmtp, ..existing };
        assert!(account_for_login(&[imap], &candidate, &profile).1);

        // El buzon compartido no se confunde con la cuenta de la persona que entra.
        let person = MailAccount {
            id: "persona".to_string(),
            email: profile.address.clone(),
            provider: AccountProvider::Microsoft365,
            ..MailAccount::default()
        };
        let shared = MailAccount {
            id: "compartido".to_string(),
            email: "info@example.com".to_string(),
            provider: AccountProvider::Microsoft365,
            shared_mailbox: true,
            ..MailAccount::default()
        };
        let (account, is_new) = account_for_login(std::slice::from_ref(&person), &shared, &profile);
        assert!(is_new);
        assert_eq!((account.id.as_str(), account.email.as_str()), ("compartido", "info@example.com"));
        assert_eq!(account.username, profile.address.trim());
        assert!(!account_for_login(std::slice::from_ref(&shared), &shared, &profile).1);
        assert!(shared_already_added(std::slice::from_ref(&shared), &MailAccount { id: "otro".to_string(), ..shared.clone() }));
        assert!(!shared_already_added(std::slice::from_ref(&person), &shared));
        let colleague = MailAccount { email: "ana@Example.com".to_string(), ..person };
        assert_eq!(shared_login_candidate(std::slice::from_ref(&colleague), &shared), "ana@Example.com");
        let outside = MailAccount { email: "ana@outlook.com".to_string(), ..colleague };
        assert_eq!(shared_login_candidate(&[outside], &shared), "");
    }

    fn message(id: &str, folder: &str, unread: bool, epoch: i64) -> MailMessage {
        MailMessage {
            id: id.to_string(),
            remote_id: id.to_string(),
            folder_id: folder.to_string(),
            unread,
            date_epoch: epoch,
            ..MailMessage::default()
        }
    }

    fn folder(id: &str, role: FolderRole, unread: u32, total: u32) -> MailFolder {
        MailFolder { id: id.to_string(), name: id.to_string(), role, unread, total }
    }

    fn state_with_mail() -> AppState {
        let account = MailAccount {
            id: "a".to_string(),
            email: "yo@b.com".to_string(),
            ..MailAccount::default()
        };
        let mut state = AppState {
            settings: UserSettings { accounts: vec![account], ..UserSettings::default() },
            visible_count: PAGE_SIZE,
            ..AppState::default()
        };
        state.mail.insert(
            "a".to_string(),
            AccountMail {
                folders: vec![folder("INBOX", FolderRole::Inbox, 2, 3), folder("Trash", FolderRole::Trash, 0, 0)],
                messages: vec![message("1", "INBOX", true, 3), message("2", "INBOX", true, 2), message("3", "INBOX", false, 1)],
                ..AccountMail::default()
            },
        );
        state.select_account_inner("a");
        state
    }

    #[test]
    fn selecting_account_opens_its_inbox() {
        let state = state_with_mail();
        assert_eq!(state.selected_folder_id, "INBOX");
        assert_eq!(state.current_page().total_matches, 3);
    }

    #[test]
    fn imap_accounts_show_every_message_without_category_filter() {
        // Antes los mensajes reales quedaban ocultos por no ser "focused" ni "other".
        let mut state = state_with_mail();
        state.category_filter = "focused".to_string();
        assert!(!state.category_filter_active());
        assert_eq!(state.current_page().messages.len(), 3);
    }

    #[test]
    fn microsoft_inbox_filters_by_category() {
        let mut state = state_with_mail();
        // Con la bandeja inteligente, sus pestanas sustituyen a Prioritarios/Otros.
        state.settings.smart_inbox.enabled = false;
        state.settings.accounts[0].provider = AccountProvider::Microsoft365;
        state.category_filter = "other".to_string();
        assert!(state.category_filter_active());
        assert_eq!(state.current_page().total_matches, 0);
    }

    #[test]
    fn shift_click_takes_every_row_between_anchor_and_click() {
        let row = |account: &str, id: &str| (account.to_string(), id.to_string());
        let rows = vec![row("a", "1"), row("b", "1"), row("a", "2"), row("a", "3")];
        assert_eq!(rows_between(&rows, Some(&row("a", "3")), &row("b", "1")), &rows[1..4], "hacia arriba");
        assert_eq!(rows_between(&rows, Some(&row("a", "1")), &row("a", "2")), &rows[0..3], "entre cuentas");
        assert_eq!(rows_between(&rows, None, &row("a", "2")), &rows[2..3]);
        assert_eq!(rows_between(&rows, Some(&row("z", "9")), &row("a", "2")), &rows[2..3], "ancla perdida");
        assert!(rows_between(&rows, None, &row("z", "9")).is_empty());
    }

    #[test]
    fn smart_views_filter_the_inbox_without_moving_messages() {
        use crate::intelligence::rules::Category;
        use crate::intelligence::smart_inbox::SmartEmailAnalysis;
        let mut state = state_with_mail();
        assert!(state.smart_view_active());
        let invoice = SmartEmailAnalysis { categories: vec![Category::Facturas], ..Default::default() };
        let mut account = std::collections::HashMap::new();
        account.insert("1".to_string(), invoice);
        Arc::make_mut(&mut state.smart.analyses).insert("a".to_string(), Arc::new(account));
        state.settings.smart_inbox.outlook_tabs = false;
        assert_eq!(state.current_page().total_matches, 3, "Todos");
        state.smart.view = "documents".to_string();
        let page = state.current_page();
        assert_eq!(page.total_matches, 1);
        assert_eq!(page.messages[0].id, "1");
        assert_eq!(state.selected_mail().unwrap().messages.len(), 3, "nada se mueve");
    }

    #[test]
    fn read_changes_keep_folder_counter_and_ignore_no_ops() {
        let mut state = state_with_mail();
        let changed = state.apply_read("a", &["1".to_string(), "3".to_string()], true);
        assert_eq!(changed.len(), 1, "el 3 ya estaba leído");
        assert_eq!(state.selected_folder().expect("carpeta").unread, 1);
        state.apply_read("a", &["1".to_string()], false);
        assert_eq!(state.selected_folder().expect("carpeta").unread, 2);
    }

    #[test]
    fn removing_selected_message_moves_selection_to_next() {
        let mut state = state_with_mail();
        state.selected_message_id = Some("1".to_string());
        let removed = state.take_messages("a", &["1".to_string()]);
        assert_eq!(removed.len(), 1);
        assert_eq!(state.selected_message_id.as_deref(), Some("2"));
        let inbox = state.selected_folder().expect("carpeta");
        assert_eq!((inbox.total, inbox.unread), (2, 1));
    }

    #[test]
    fn removing_last_message_selects_previous() {
        let mut state = state_with_mail();
        state.selected_message_id = Some("3".to_string());
        state.take_messages("a", &["3".to_string()]);
        assert_eq!(state.selected_message_id.as_deref(), Some("2"));
    }

    #[test]
    fn unified_inbox_opens_the_next_row_even_from_another_account() {
        let mut state = state_with_mail();
        state.settings.accounts.push(MailAccount { id: "b".into(), ..MailAccount::default() });
        let mut other = state.mail["a"].clone();
        // Entre el 2 y el 1 de la primera cuenta.
        other.messages = vec![MailMessage { date_epoch: 2, ..message("9", "INBOX", true, 2) }];
        state.mail.insert("b".into(), other);
        state.unified_inbox = true;
        let rows = state.visible_rows();
        let open = rows.iter().position(|(_, id)| id == "9").unwrap() - 1;
        let (account, id) = rows[open].clone();
        assert!(state.select_row(&account, &id));
        state.take_messages(&account, &[id]);
        assert_eq!(state.selected_row(), Some(("b".to_string(), "9".to_string())));
        assert_eq!(state.opened_by_removal, state.selected_row(), "se abre sin marcarlo como leído");
    }

    #[test]
    fn arrows_follow_the_visible_order_and_stop_at_the_ends() {
        let mut state = state_with_mail();
        state.selected_message_id = None;
        let id = |row: Option<(String, String)>| row.map(|(_, id)| id);
        assert_eq!(id(state.row_by_step(1)).as_deref(), Some("1"), "sin correo abierto, el primero");
        state.selected_message_id = Some("1".into());
        assert_eq!(id(state.row_by_step(1)).as_deref(), Some("2"));
        assert_eq!(state.row_by_step(-1), None);
        state.selected_message_id = Some("3".into());
        assert_eq!(state.row_by_step(1), None);
        state.settings.sort_reverse = true;
        assert_eq!(id(state.row_by_step(1)).as_deref(), Some("2"));
    }

    #[test]
    fn a_message_opened_under_the_unread_filter_stays_until_leaving_it() {
        let mut state = state_with_mail();
        state.list_filter = services::ListFilter::Unread;
        state.selected_message_id = Some("1".into());
        state.apply_read("a", &["1".to_string()], true);
        assert_eq!(state.visible_rows().len(), 2, "el abierto y el que sigue sin leer");
        assert_eq!(state.row_by_step(1).map(|(_, id)| id).as_deref(), Some("2"));
        state.selected_message_id = Some("2".into());
        assert_eq!(state.visible_rows().len(), 1);
    }

    #[test]
    fn making_room_keeps_the_open_body_and_the_ones_on_their_way() {
        let mut state = state_with_mail();
        state.selected_message_id = Some("1".into());
        let open = state.selected_body_key().unwrap();
        for index in 0..MAX_BODIES_IN_MEMORY {
            state.bodies.insert(format!("otro-{index}"), BodyState::Failed(String::new()));
        }
        state.bodies.insert(open.clone(), BodyState::Failed("abierto".into()));
        state.bodies.insert("llegando".into(), BodyState::Loading);
        state.make_room_for_body();
        assert_eq!(state.bodies.len(), 2);
        assert!(state.bodies.contains_key(&open) && state.bodies.contains_key("llegando"));
    }

    #[test]
    fn failed_move_puts_messages_back_in_order_with_their_counters() {
        let mut state = state_with_mail();
        let removed = state.take_messages("a", &["1".to_string(), "2".to_string()]);
        let inbox = state.selected_folder().expect("carpeta");
        assert_eq!((inbox.total, inbox.unread), (1, 0));

        state.restore_messages("a", removed);
        let order: Vec<String> = state.current_page().messages.iter().map(|item| item.id.clone()).collect();
        assert_eq!(order, ["1", "2", "3"], "del más reciente al más antiguo");
        let inbox = state.selected_folder().expect("carpeta");
        assert_eq!((inbox.total, inbox.unread), (3, 2));

        // Una recarga que ya los trajo de vuelta no debe duplicarlos.
        state.restore_messages("a", vec![message("1", "INBOX", true, 3)]);
        assert_eq!(state.current_page().total_matches, 3);
        assert_eq!(state.selected_folder().expect("carpeta").total, 3);
    }

    #[test]
    fn saved_account_reports_the_real_connection_result() {
        let mut state = state_with_mail();
        state.form = AccountForm::for_account(state.settings.accounts[0].clone(), false);

        state.report_first_sync("a", &Ok(()));
        assert_eq!(state.form.status, None, "una sincronización normal no toca el formulario");

        state.form.awaiting_first_sync = true;
        state.report_first_sync("otra", &Err("mal".to_string()));
        assert!(state.form.awaiting_first_sync, "el fallo de otra cuenta no cuenta");

        state.report_first_sync("a", &Err("contraseña rechazada".to_string()));
        let status = state.form.status.clone().expect("aviso");
        assert_eq!(status.severity, Severity::Error);
        assert!(status.text.contains("contraseña rechazada"));
        assert!(!state.form.awaiting_first_sync);

        state.form.awaiting_first_sync = true;
        state.report_first_sync("a", &Ok(()));
        let status = state.form.status.clone().expect("aviso");
        assert_eq!(status.severity, Severity::Success);
        assert!(status.text.contains('2'), "dos carpetas: {}", status.text);
    }

    #[test]
    fn server_page_updates_totals_and_drops_vanished_selection() {
        let mut state = state_with_mail();
        state.selected_message_id = Some("2".to_string());
        state.apply_page("a", "INBOX", 0, connectors::MessagePage {
            messages: vec![message("9", "INBOX", true, 9), message("8", "INBOX", false, 1)],
            total: 120,
        });
        assert!(state.server_has_more());
        assert_eq!(state.selected_folder().expect("carpeta").total, 120);
        assert_eq!(state.selected_message_id, None, "el 2 cae dentro de la ventana y ya no está");
    }

    #[test]
    fn refreshing_first_page_keeps_older_loaded_messages_and_selection() {
        let mut state = state_with_mail();
        state.selected_message_id = Some("3".to_string());
        state.apply_page("a", "INBOX", 0, connectors::MessagePage {
            messages: vec![message("1", "INBOX", false, 3), message("2", "INBOX", false, 2)],
            total: 3,
        });
        assert_eq!(state.selected_message_id.as_deref(), Some("3"));
        assert_eq!(state.current_page().total_matches, 3);
    }

    #[test]
    fn removed_folder_falls_back_to_inbox_and_drops_its_messages() {
        let mut state = state_with_mail();
        state.selected_folder_id = "Trash".to_string();
        state.mail.get_mut("a").expect("cuenta").messages.push(message("t", "Trash", false, 1));
        state.apply_folders("a", vec![folder("INBOX", FolderRole::Inbox, 0, 3)]);
        assert_eq!(state.selected_folder_id, "INBOX");
        assert!(state.selected_mail().expect("cuenta").messages.iter().all(|item| item.folder_id == "INBOX"));
    }

    #[test]
    fn switching_accounts_does_not_mix_messages() {
        let mut state = state_with_mail();
        state.settings.accounts.push(MailAccount { id: "b".to_string(), ..MailAccount::default() });
        state.mail.insert("b".to_string(), AccountMail {
            folders: vec![folder("Entrada", FolderRole::Inbox, 0, 1)],
            messages: vec![message("x", "Entrada", false, 1)],
            ..AccountMail::default()
        });
        state.selected_message_id = Some("1".to_string());
        state.select_account_inner("b");
        assert_eq!(state.selected_folder_id, "Entrada");
        assert_eq!(state.selected_message_id, None);
        let page = state.current_page();
        assert_eq!(page.messages.len(), 1);
        assert_eq!(page.messages[0].id, "x");
    }

    #[test]
    fn form_rejects_bad_ports_and_trims_values() {
        let mut form = AccountForm::for_account(
            MailAccount {
                email: " yo@b.com ".to_string(),
                imap_host: " imap.b.com ".to_string(),
                smtp_host: "smtp.b.com".to_string(),
                ..MailAccount::default()
            },
            true,
        );
        let account = form.resolved_account().expect("válida");
        assert_eq!(account.email, "yo@b.com");
        assert_eq!(account.imap_host, "imap.b.com");
        form.imap_port = "abc".to_string();
        assert!(form.resolved_account().unwrap_err().contains("IMAP"));
        form.imap_port = "70000".to_string();
        assert!(form.resolved_account().is_err());
    }

    #[test]
    fn reopening_the_editor_does_not_grow_the_text() {
        let mut state = state_with_mail();
        state.compose.draft.body = "hola\rmundo\r\r".to_string();
        trim_editor_text(&mut state);
        assert_eq!(state.compose.draft.body, "hola\rmundo");
    }

    #[test]
    fn signature_only_draft_is_not_user_content() {
        let mut state = state_with_mail();
        state.compose.draft.body = format!("\r\n\r\n{}", state.settings.default_signature().body);
        assert!(!has_user_content(&state));
        state.compose.draft.subject = "Hola".to_string();
        assert!(has_user_content(&state));
    }
}
