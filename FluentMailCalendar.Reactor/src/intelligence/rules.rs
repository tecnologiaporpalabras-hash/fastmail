//! Clasificacion determinista. Va antes que el modelo: es instantanea, gratis y explicable, y
//! resuelve la mayoria del correo automatico. El modelo solo se usa para lo que esto no decide.

use serde::{Deserialize, Serialize};

use crate::model::MailMessage;

/// Tema del correo. Prioridad y estado de la conversacion son otras dimensiones
/// (`smart_inbox::Priority`, `smart_inbox::ConversationStatus`), y un correo puede tener varios temas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Personal,
    Trabajo,
    Clientes,
    Proveedores,
    Presupuestos,
    Pedidos,
    Facturas,
    Licitaciones,
    Documentacion,
    Reuniones,
    Notificaciones,
    Newsletters,
    Publicidad,
    #[default]
    Otros,
}

impl Category {
    pub const ALL: [Category; 14] = [
        Self::Personal,
        Self::Trabajo,
        Self::Clientes,
        Self::Proveedores,
        Self::Presupuestos,
        Self::Pedidos,
        Self::Facturas,
        Self::Licitaciones,
        Self::Documentacion,
        Self::Reuniones,
        Self::Notificaciones,
        Self::Newsletters,
        Self::Publicidad,
        Self::Otros,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Personal => "Personal",
            Self::Trabajo => "Trabajo",
            Self::Clientes => "Cliente",
            Self::Proveedores => "Proveedor",
            Self::Presupuestos => "Presupuesto",
            Self::Pedidos => "Pedido",
            Self::Facturas => "Factura",
            Self::Licitaciones => "Licitación",
            Self::Documentacion => "Documentación",
            Self::Reuniones => "Reunión",
            Self::Notificaciones => "Notificación",
            Self::Newsletters => "Newsletter",
            Self::Publicidad => "Publicidad",
            Self::Otros => "Otros",
        }
    }

    /// Identificador estable: se guarda en la base de datos y se pide al modelo en el JSON.
    pub fn key(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Trabajo => "trabajo",
            Self::Clientes => "clientes",
            Self::Proveedores => "proveedores",
            Self::Presupuestos => "presupuestos",
            Self::Pedidos => "pedidos",
            Self::Facturas => "facturas",
            Self::Licitaciones => "licitaciones",
            Self::Documentacion => "documentacion",
            Self::Reuniones => "reuniones",
            Self::Notificaciones => "notificaciones",
            Self::Newsletters => "newsletters",
            Self::Publicidad => "publicidad",
            Self::Otros => "otros",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.trim().to_lowercase();
        Self::ALL.into_iter().find(|category| category.key() == key)
    }

    /// Correo que no espera respuesta de nadie.
    pub fn is_automated(self) -> bool {
        matches!(self, Self::Notificaciones | Self::Newsletters | Self::Publicidad)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuleMatch {
    pub category: Category,
    pub confidence: f32,
    pub reason: String,
}

const NO_REPLY: [&str; 7] = ["noreply", "no-reply", "no_reply", "donotreply", "notifications@", "notificaciones@", "alerts@"];

/// Palabras del asunto por categoria. Solo el asunto: el cuerpo de un correo cualquiera puede
/// mencionar "factura" sin serlo.
const SUBJECT_RULES: [(Category, &[&str]); 7] = [
    (Category::Licitaciones, &["licitación", "licitacion", "expediente de contratación", "pliego", "contratación pública", "tender"]),
    (Category::Facturas, &["factura", "invoice", "recibo de pago", "abono n"]),
    (Category::Presupuestos, &["presupuesto", "cotización", "cotizacion", "quotation", "oferta económica"]),
    (Category::Pedidos, &["pedido", "order #", "your order", "albarán", "albaran", "confirmación de compra"]),
    (Category::Reuniones, &["invitación:", "invitation:", "convocatoria", "reunión", "meeting", "actualizado:"]),
    (Category::Newsletters, &["newsletter", "boletín", "boletin", "digest"]),
    (Category::Documentacion, &["documentación", "documentacion", "solicitud de documentos", "documentos requeridos"]),
];

const ADVERTISING: [&str; 6] = ["% de descuento", "% dto", "oferta especial", "solo hoy", "black friday", "rebajas"];

/// Todos los temas que el asunto o la vista previa delatan, no solo el primero: una factura puede
/// ser tambien de un pedido. El remitente lo mira `smart_inbox`, que conoce las cabeceras.
pub fn content_matches(message: &MailMessage) -> Vec<RuleMatch> {
    let subject = message.subject.to_lowercase();
    let preview = message.preview.to_lowercase();
    let mut found = Vec::new();
    for (category, words) in SUBJECT_RULES {
        if let Some(word) = words.iter().find(|word| subject.contains(*word)) {
            found.push(RuleMatch { category, confidence: 0.9, reason: format!("El asunto contiene «{word}».") });
        }
    }
    if let Some(word) = ADVERTISING.iter().find(|word| subject.contains(*word) || preview.contains(*word)) {
        found.push(RuleMatch { category: Category::Publicidad, confidence: 0.85, reason: format!("Contiene «{word}».") });
    }
    found
}

pub fn is_no_reply_sender(sender_lower: &str) -> Option<&'static str> {
    NO_REPLY.iter().copied().find(|word| sender_lower.contains(word))
}

pub fn classify(message: &MailMessage) -> Option<RuleMatch> {
    let subject = message.subject.to_lowercase();
    let sender = message.sender.to_lowercase();
    let preview = message.preview.to_lowercase();

    for (category, words) in SUBJECT_RULES {
        if let Some(word) = words.iter().find(|word| subject.contains(*word)) {
            return Some(RuleMatch {
                category,
                confidence: 0.9,
                reason: format!("El asunto contiene «{word}»."),
            });
        }
    }
    if let Some(word) = ADVERTISING.iter().find(|word| subject.contains(*word) || preview.contains(*word)) {
        return Some(RuleMatch { category: Category::Publicidad, confidence: 0.85, reason: format!("Contiene «{word}».") });
    }
    if preview.contains("darse de baja") || preview.contains("unsubscribe") || preview.contains("cancelar suscripción") {
        return Some(RuleMatch {
            category: Category::Newsletters,
            confidence: 0.8,
            reason: "Incluye un enlace para darse de baja.".into(),
        });
    }
    if let Some(word) = NO_REPLY.iter().find(|word| sender.contains(*word)) {
        return Some(RuleMatch {
            category: Category::Notificaciones,
            confidence: 0.85,
            reason: format!("El remitente es automático ({word})."),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(sender: &str, subject: &str, preview: &str) -> MailMessage {
        MailMessage { sender: sender.into(), subject: subject.into(), preview: preview.into(), ..Default::default() }
    }

    #[test]
    fn known_patterns_are_classified_without_a_model() {
        let cases = [
            (message("Proveedor <a@b.es>", "Factura F-2026/118", ""), Category::Facturas),
            (message("x@y.es", "RE: Presupuesto impresoras", ""), Category::Presupuestos),
            (message("x@y.es", "Invitación: Revisión trimestral", ""), Category::Reuniones),
            (message("GitHub <noreply@github.com>", "[repo] CI failed", ""), Category::Notificaciones),
            (message("tienda@x.com", "Solo hoy: 30% de descuento", ""), Category::Publicidad),
            (message("news@x.com", "Novedades", "Si no quieres recibir más, darse de baja aquí"), Category::Newsletters),
        ];
        for (message, expected) in cases {
            assert_eq!(classify(&message).map(|found| found.category), Some(expected), "{}", message.subject);
        }
    }

    #[test]
    fn personal_mail_is_left_to_the_model() {
        assert_eq!(classify(&message("Ana <ana@cliente.es>", "¿Podemos hablar mañana?", "Hola, te escribo por")), None);
    }

    #[test]
    fn category_keys_round_trip() {
        for category in Category::ALL {
            assert_eq!(Category::from_key(category.key()), Some(category));
        }
    }
}
