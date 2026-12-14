//! SmartInboxEngine: analisis de cada correo en dimensiones independientes (temas, estado de la
//! conversacion y prioridad). Puro: no conoce la interfaz, el disco ni el proveedor de correo.
//!
//! Etapas (ver docs/AI_ROADMAP.md):
//! - A, reglas: cabeceras, remitente, asunto y etiquetas del servidor. Implementada.
//! - B, embeddings locales. Pendiente.
//! - C, modelo generativo solo para lo dudoso. Pendiente (hoy, «Resumir» a mano).
//! - D, preferencias y correcciones del usuario. Implementada: preferencias por remitente o dominio.
//!
//! Nada de aqui mueve, archiva ni marca mensajes: solo produce metadatos internos.

pub mod signals;
pub mod interest;
pub mod views;

use serde::{Deserialize, Serialize};

use super::rules::{self, Category};
use crate::model::{MailMessage, recipient_address};

/// Cambia cuando cambian las reglas: los analisis de otra version se rehacen.
pub const CLASSIFIER_VERSION: &str = "rules-2";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStatus {
    RequiresReply,
    RequiresAction,
    /// Lo envie yo y falta la respuesta. Necesita la conversacion completa (etapa C).
    AwaitingReply,
    /// Hay que mirarlo: un presupuesto o factura, o un correo sin senales claras.
    #[default]
    PendingReview,
    InformationalOnly,
    Resolved,
}

impl ConversationStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::RequiresReply => "Requiere respuesta",
            Self::RequiresAction => "Requiere acción",
            Self::AwaitingReply => "Esperando respuesta",
            Self::PendingReview => "Pendiente de revisión",
            Self::InformationalOnly => "Solo informativo",
            Self::Resolved => "Resuelto",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}

impl Priority {
    pub const ALL: [Priority; 4] = [Self::Urgent, Self::High, Self::Normal, Self::Low];

    pub fn label(self) -> &'static str {
        match self {
            Self::Urgent => "Urgente",
            Self::High => "Alta",
            Self::Normal => "Normal",
            Self::Low => "Baja",
        }
    }

    /// Importancia a partir de la puntuacion. «Urgente» no sale de aqui: es urgencia (un plazo
    /// inminente o una preferencia explicita), no importancia, y la palabra «urgente» no basta.
    fn from_score(score: i32) -> Self {
        match score {
            70.. => Self::High,
            35.. => Self::Normal,
            _ => Self::Low,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    #[default]
    Rules,
    LocalMl,
    LocalLlm,
    CloudLlm,
    /// Corregido a mano.
    User,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub message_id: String,
    /// Texto literal del mensaje (asunto o cabecera) que justifica la decision.
    pub quote: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionItem {
    pub text: String,
    pub due: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartEmailAnalysis {
    pub message_id: String,
    pub thread_id: Option<String>,
    pub account_id: String,
    pub categories: Vec<Category>,
    pub status: ConversationStatus,
    pub priority: Priority,
    /// 0-100. Orientativa: no es una probabilidad calibrada.
    pub priority_score: i32,
    pub requires_reply: bool,
    pub requires_action: bool,
    pub awaiting_reply: bool,
    pub summary: Option<String>,
    /// Motivos, en el orden en que se aplicaron.
    pub reasons: Vec<String>,
    /// 0-1. Orientativa: el clasificador aun no esta calibrado con datos reales.
    pub confidence: f32,
    pub deadline: Option<String>,
    pub action_items: Vec<ActionItem>,
    pub evidence: Vec<Evidence>,
    pub source: Source,
    pub classifier_version: String,
    pub analyzed_at: i64,
    pub manually_overridden: bool,
    /// Huella de lo que se analizo: si no cambia, no se reprocesa.
    pub content_hash: u64,
}

impl SmartEmailAnalysis {
    pub fn reason(&self) -> String {
        self.reasons.join(" ")
    }

    pub fn has(&self, category: Category) -> bool {
        self.categories.contains(&category)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferenceScope {
    #[default]
    Sender,
    Domain,
}

/// Preferencia aprendida de una correccion. Se puede ver, cambiar y borrar en Configuracion.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preference {
    pub id: i64,
    /// Cuenta a la que se aplica; vacio es a todas.
    pub account_id: String,
    pub scope: PreferenceScope,
    /// Direccion o dominio, en minusculas.
    pub value: String,
    pub category: Option<Category>,
    pub priority: Option<Priority>,
    pub vip: bool,
    /// Nunca requiere respuesta (avisos, confirmaciones automaticas que no lo parecen).
    pub no_reply: bool,
    pub auto_archive: Option<AutoArchive>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoArchive {
    pub after_epoch: i64,
    pub mailbox: String,
}

impl Preference {
    pub fn describe(&self) -> String {
        let who = match self.scope {
            PreferenceScope::Sender => self.value.clone(),
            PreferenceScope::Domain => format!("@{}", self.value),
        };
        let mut parts = Vec::new();
        if self.vip {
            parts.push("VIP".to_string());
        }
        if let Some(category) = self.category {
            parts.push(format!("siempre {}", category.label()));
        }
        if let Some(priority) = self.priority {
            parts.push(format!("prioridad {}", priority.label().to_lowercase()));
        }
        if self.no_reply {
            parts.push("no requiere respuesta".into());
        }
        if self.auto_archive.is_some() {
            parts.push("autoarchivar correo nuevo".into());
        }
        format!("{who}: {}", parts.join(", "))
    }

    pub(crate) fn applies(&self, account_id: &str, address: &str, domain: &str) -> bool {
        (self.account_id.is_empty() || self.account_id == account_id)
            && match self.scope {
                PreferenceScope::Sender => self.value == address,
                PreferenceScope::Domain => !domain.is_empty() && (self.value == domain || domain.ends_with(&format!(".{}", self.value))),
            }
    }
}

/// Lo que el motor necesita saber, aparte del mensaje.
#[derive(Clone, Debug, Default)]
pub struct EngineContext {
    pub account_id: String,
    /// Direcciones propias de la cuenta, en minusculas.
    pub my_addresses: Vec<String>,
    pub preferences: Vec<Preference>,
    /// Sube con cada cambio de preferencias, para invalidar los analisis anteriores.
    pub preferences_revision: u64,
    pub now_epoch: i64,
    pub replies: std::collections::HashMap<String, String>,
}

fn split_address(sender: &str) -> (String, String, String) {
    let address = recipient_address(sender).to_lowercase();
    let (local, domain) = address.rsplit_once('@').map(|(l, d)| (l.to_string(), d.to_string())).unwrap_or_default();
    (address, local, domain)
}

/// FNV-1a: estable entre versiones de Rust (no como `DefaultHasher`), y basta para detectar cambios.
fn fnv(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for part in parts {
        for byte in part.as_bytes().iter().chain([0u8].iter()) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

pub fn content_hash(message: &MailMessage, context: &EngineContext) -> u64 {
    let flags = format!(
        "{}{}{}{}{}",
        message.list_unsubscribe as u8, message.auto_submitted as u8, message.bulk as u8, message.has_attachments as u8,
        context.preferences_revision
    );
    let labels = message.labels.join(",");
    fn_hash_with_version(&[
        &message.sender, &message.to, &message.cc, &message.subject, &message.preview, &message.list_id,
        &message.category, &message.references, &message.in_reply_to, &message.conversation_id, &labels, &flags,
        context.replies.get(&message.id).map_or("", String::as_str),
    ])
}

fn fn_hash_with_version(parts: &[&str]) -> u64 {
    let mut all = parts.to_vec();
    all.push(CLASSIFIER_VERSION);
    fnv(&all)
}

/// Etapas A y D. Siempre devuelve un analisis: si no hay senales claras, «Pendiente de revision»
/// con confianza baja. Nunca esconde un correo por no entenderlo.
pub fn analyze(message: &MailMessage, context: &EngineContext) -> SmartEmailAnalysis {
    let (address, local, domain) = split_address(&message.sender);
    let mut categories: Vec<Category> = Vec::new();
    let mut reasons: Vec<String> = Vec::new();
    let mut evidence: Vec<Evidence> = Vec::new();
    let mut confidence: f32 = 0.0;
    let mut add = |category: Category, conf: f32, reason: String, quote: Option<String>, categories: &mut Vec<Category>| {
        if !categories.contains(&category) {
            categories.push(category);
        }
        confidence = confidence.max(conf);
        reasons.push(reason);
        if let Some(quote) = quote {
            evidence.push(Evidence { message_id: message.id.clone(), quote });
        }
    };

    // Etiquetas del propio servidor (Gmail ya clasifica con su modelo).
    for label in &message.labels {
        let category = match label.as_str() {
            "CATEGORY_PROMOTIONS" => Some(Category::Publicidad),
            "CATEGORY_SOCIAL" | "CATEGORY_UPDATES" => Some(Category::Notificaciones),
            "CATEGORY_FORUMS" => Some(Category::Newsletters),
            _ => None,
        };
        if let Some(category) = category {
            add(category, 0.85, format!("Gmail la etiqueta como {label}."), None, &mut categories);
        }
    }
    // Cabeceras de correo masivo o automatico.
    if message.auto_submitted {
        add(Category::Notificaciones, 0.9, "Enviado automáticamente (Auto-Submitted).".into(), Some("Auto-Submitted".into()), &mut categories);
    }
    if message.list_unsubscribe || !message.list_id.is_empty() || message.bulk {
        let quote = if message.list_id.is_empty() { "List-Unsubscribe".to_string() } else { format!("List-Id: {}", message.list_id) };
        add(Category::Newsletters, 0.8, "Es un envío a una lista (cabeceras de baja o de lista).".into(), Some(quote), &mut categories);
    }
    // Remitente.
    if signals::domain_in(&domain, &signals::SOCIAL_DOMAINS) {
        add(Category::Notificaciones, 0.85, format!("Aviso de una red social ({domain})."), Some(address.clone()), &mut categories);
    } else if signals::domain_in(&domain, &signals::NEWSLETTER_DOMAINS) {
        add(Category::Newsletters, 0.85, format!("Enviado con una plataforma de boletines ({domain})."), Some(address.clone()), &mut categories);
    }
    if signals::PROMO_PREFIXES.contains(&local.as_str()) {
        add(Category::Publicidad, 0.7, format!("Remitente comercial ({local}@)."), Some(address.clone()), &mut categories);
    } else if signals::UPDATE_PREFIXES.contains(&local.as_str()) || rules::is_no_reply_sender(&address).is_some() {
        add(Category::Notificaciones, 0.8, format!("Remitente automático ({local}@)."), Some(address.clone()), &mut categories);
    }
    // Asunto y vista previa.
    for found in rules::content_matches(message) {
        add(found.category, found.confidence, found.reason, Some(message.subject.clone()), &mut categories);
    }

    let automated = categories.iter().any(|category| category.is_automated());
    let mut source = Source::Rules;

    // Etapa D: preferencias. La de remitente gana a la de dominio.
    let mut matching: Vec<&Preference> = context
        .preferences
        .iter()
        .filter(|preference| preference.applies(&context.account_id, &address, &domain))
        .collect();
    matching.sort_by_key(|preference| preference.scope == PreferenceScope::Sender);
    let mut vip = false;
    let mut no_reply = false;
    let mut forced_priority = None;
    for preference in &matching {
        if let Some(category) = preference.category {
            categories = vec![category];
            confidence = 1.0;
            reasons.push(format!("Tu preferencia: {}.", preference.describe()));
            source = Source::User;
        }
        vip |= preference.vip;
        no_reply |= preference.no_reply;
        if preference.priority.is_some() {
            forced_priority = preference.priority;
        }
    }
    if vip {
        reasons.push("Remitente VIP.".into());
    }

    // Destinatario directo, pregunta y conversacion activa.
    let mine = |field: &str| crate::model::parse_recipients(field).iter().any(|address| {
        context.my_addresses.iter().any(|me| recipient_address(address).eq_ignore_ascii_case(me))
    });
    let direct = mine(&message.to);
    let only_cc = !direct && mine(&message.cc);
    let text = format!("{} {}", message.subject, message.preview);
    let question = text.contains('?') || text.contains('¿');
    let subject_lower = message.subject.to_lowercase();
    let active_thread = !message.references.is_empty() || !message.in_reply_to.is_empty()
        || subject_lower.starts_with("re:") || subject_lower.starts_with("rv:");

    let automated = automated && !vip && categories.iter().any(|category| category.is_automated());
    let status = if automated || no_reply {
        ConversationStatus::InformationalOnly
    } else if let Some(sent) = context.replies.get(&message.id) {
        reasons.push("Ya hay una respuesta posterior en Enviados.".into());
        evidence.push(Evidence { message_id: sent.clone(), quote: "Respuesta en Enviados".into() });
        ConversationStatus::Resolved
    } else if question && (direct || vip) {
        reasons.push("Te hacen una pregunta directamente.".into());
        confidence = confidence.max(0.6);
        ConversationStatus::RequiresReply
    } else if categories.iter().any(|category| {
        matches!(category, Category::Presupuestos | Category::Facturas | Category::Licitaciones | Category::Documentacion)
    }) {
        ConversationStatus::PendingReview
    } else {
        if categories.is_empty() {
            reasons.push("Sin señales claras: revísalo o analízalo con IA.".into());
        }
        ConversationStatus::PendingReview
    };

    // Prioridad. Las palabras «urgente» o «importante» no puntuan: se usan para enganar.
    let mut score = 50;
    if vip {
        score += 30;
    }
    if direct {
        score += 10;
    } else if only_cc {
        score -= 5;
    }
    if status == ConversationStatus::RequiresReply {
        score += 10;
    }
    if active_thread && !automated {
        score += 5;
    }
    if message.labels.iter().any(|label| label == "IMPORTANT") {
        score += 10;
        reasons.push("Gmail lo marca como importante.".into());
    }
    match message.category.as_str() {
        "focused" => score += 5,
        "other" => {
            score -= 15;
            reasons.push("Microsoft lo clasifica en Otros.".into());
        }
        _ => {}
    }
    if automated {
        score -= 30;
    }
    if categories.contains(&Category::Publicidad) && !vip {
        score -= 10;
    }
    if context.now_epoch > 0 && message.date_epoch > 0 && context.now_epoch - message.date_epoch > 14 * 86_400 {
        score -= 10;
    }
    let score = score.clamp(0, 100);
    let priority = forced_priority.unwrap_or_else(|| Priority::from_score(score));

    if categories.is_empty() {
        categories.push(Category::Otros);
        confidence = confidence.max(0.3);
    }

    SmartEmailAnalysis {
        message_id: message.id.clone(),
        thread_id: (!message.conversation_id.is_empty()).then(|| message.conversation_id.clone()),
        account_id: context.account_id.clone(),
        categories,
        status,
        priority,
        priority_score: score,
        requires_reply: status == ConversationStatus::RequiresReply,
        requires_action: status == ConversationStatus::RequiresAction,
        awaiting_reply: status == ConversationStatus::AwaitingReply,
        summary: None,
        reasons,
        confidence,
        deadline: None,
        action_items: Vec::new(),
        evidence,
        source,
        classifier_version: CLASSIFIER_VERSION.into(),
        analyzed_at: context.now_epoch,
        manually_overridden: false,
        content_hash: content_hash(message, context),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> EngineContext {
        EngineContext {
            account_id: "a".into(),
            my_addresses: vec!["yo@empresa.es".into()],
            now_epoch: 1_800_000_000,
            ..Default::default()
        }
    }

    fn message(sender: &str, subject: &str) -> MailMessage {
        MailMessage {
            id: "m1".into(),
            sender: sender.into(),
            to: "Yo <yo@empresa.es>".into(),
            subject: subject.into(),
            date_epoch: 1_800_000_000,
            ..Default::default()
        }
    }

    #[test]
    fn newsletter_headers_make_it_informational_and_low() {
        let mut news = message("Boletín <hola@tienda.es>", "Novedades de diciembre");
        news.list_unsubscribe = true;
        news.list_id = "novedades.tienda.es".into();
        let analysis = analyze(&news, &context());
        assert_eq!(analysis.categories, vec![Category::Newsletters]);
        assert_eq!(analysis.status, ConversationStatus::InformationalOnly);
        assert_eq!(analysis.priority, Priority::Low);
        assert!(analysis.evidence.iter().any(|item| item.quote.contains("List-Id")));
    }

    #[test]
    fn an_invoice_from_a_robot_has_two_topics() {
        let analysis = analyze(&message("no-reply@proveedor.es", "Factura F-118 disponible"), &context());
        assert!(analysis.has(Category::Facturas) && analysis.has(Category::Notificaciones));
        assert_eq!(analysis.status, ConversationStatus::InformationalOnly);
    }

    #[test]
    fn direct_question_requires_reply() {
        let mut mail = message("Ana <ana@cliente.es>", "¿Podemos vernos el jueves?");
        mail.references = "<x@y>".into();
        let analysis = analyze(&mail, &context());
        assert_eq!(analysis.status, ConversationStatus::RequiresReply);
        assert!(analysis.requires_reply);
        assert_eq!(analysis.categories, vec![Category::Otros]);
        assert!(analysis.priority >= Priority::Normal);
    }

    #[test]
    fn the_word_urgent_does_not_raise_priority() {
        let calm = analyze(&message("x@y.es", "Informe mensual"), &context());
        let shouty = analyze(&message("x@y.es", "URGENTE IMPORTANTE Informe mensual"), &context());
        assert_eq!(calm.priority_score, shouty.priority_score);
        assert_ne!(shouty.priority, Priority::Urgent);
    }

    #[test]
    fn unclear_mail_is_kept_for_review_not_hidden() {
        let analysis = analyze(&message("x@y.es", "Hola"), &context());
        assert_eq!(analysis.status, ConversationStatus::PendingReview);
        assert!(analysis.confidence < 0.5);
    }

    #[test]
    fn preferences_override_and_change_the_hash() {
        let mail = message("Marta <marta@acme.com>", "Novedades");
        let before = analyze(&mail, &context());
        let mut ctx = context();
        ctx.preferences.push(Preference {
            scope: PreferenceScope::Domain,
            value: "acme.com".into(),
            category: Some(Category::Clientes),
            vip: true,
            ..Default::default()
        });
        ctx.preferences_revision = 1;
        let after = analyze(&mail, &ctx);
        assert_eq!(after.categories, vec![Category::Clientes]);
        assert_eq!(after.source, Source::User);
        assert_eq!(after.priority, Priority::High);
        assert_ne!(before.content_hash, after.content_hash);
    }

    #[test]
    fn vip_newsletter_is_not_buried() {
        let mut mail = message("jefa@empresa.es", "Resumen semanal");
        mail.list_unsubscribe = true;
        let mut ctx = context();
        ctx.preferences.push(Preference { scope: PreferenceScope::Sender, value: "jefa@empresa.es".into(), vip: true, ..Default::default() });
        let analysis = analyze(&mail, &ctx);
        assert_ne!(analysis.status, ConversationStatus::InformationalOnly);
    }

    #[test]
    fn preferences_are_scoped_by_account() {
        let mut ctx = context();
        ctx.preferences.push(Preference {
            account_id: "otra".into(),
            scope: PreferenceScope::Sender,
            value: "x@y.es".into(),
            category: Some(Category::Proveedores),
            ..Default::default()
        });
        assert_eq!(analyze(&message("x@y.es", "Hola"), &ctx).categories, vec![Category::Otros]);
    }

    #[test]
    fn subdomains_of_social_networks_count() {
        let analysis = analyze(&message("LinkedIn <messages-noreply@mail.linkedin.com>", "Tienes 3 invitaciones"), &context());
        assert!(analysis.has(Category::Notificaciones));
    }
}
