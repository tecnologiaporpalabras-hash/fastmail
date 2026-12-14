//! Split Inbox: pestanas que son consultas sobre el analisis, no carpetas. Ningun mensaje se mueve.

use serde::{Deserialize, Serialize};

use super::{ConversationStatus, Priority, SmartEmailAnalysis};
use super::interest::Interest;
use crate::intelligence::rules::Category;
use crate::model::MailMessage;

/// Filtro estructurado. Las condiciones se combinan con «y»; dentro de cada lista, con «o».
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewFilter {
    pub categories_any: Vec<Category>,
    pub statuses_any: Vec<ConversationStatus>,
    pub min_priority: Option<Priority>,
    pub unread_only: bool,
    pub interest: Option<Interest>,
}

impl ViewFilter {
    pub fn matches(&self, message: &MailMessage, analysis: Option<&SmartEmailAnalysis>) -> bool {
        if self.unread_only && !message.unread {
            return false;
        }
        let needs_analysis = !self.categories_any.is_empty() || !self.statuses_any.is_empty() || self.min_priority.is_some();
        if !needs_analysis {
            return true;
        }
        // Sin analisis aun, solo aparece en las vistas sin condiciones (Todos).
        let Some(analysis) = analysis else {
            return false;
        };
        (self.categories_any.is_empty() || self.categories_any.iter().any(|category| analysis.has(*category)))
            && (self.statuses_any.is_empty() || self.statuses_any.contains(&analysis.status))
            && self.min_priority.is_none_or(|minimum| analysis.priority >= minimum)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartView {
    pub id: String,
    pub name: String,
    pub filter: ViewFilter,
    pub hidden: bool,
}

fn view(id: &str, name: &str, filter: ViewFilter) -> SmartView {
    SmartView { id: id.into(), name: name.into(), filter, hidden: false }
}

/// Vistas iniciales. «Esperando respuesta» y «Seguimientos» no estan: necesitan la conversacion
/// completa (etapa C) y hoy saldrian siempre vacias.
pub fn default_views() -> Vec<SmartView> {
    vec![
        view("interesting", "Interesantes", ViewFilter { interest: Some(Interest::Interesting), ..Default::default() }),
        view("other", "Otros", ViewFilter { interest: Some(Interest::Other), ..Default::default() }),
        view("all", "Todos", ViewFilter::default()),
        view("priority", "Prioritarios", ViewFilter { min_priority: Some(Priority::High), ..Default::default() }),
        view(
            "reply",
            "Requieren respuesta",
            ViewFilter { statuses_any: vec![ConversationStatus::RequiresReply], ..Default::default() },
        ),
        view(
            "review",
            "Por revisar",
            ViewFilter { statuses_any: vec![ConversationStatus::PendingReview, ConversationStatus::RequiresAction], ..Default::default() },
        ),
        view("clients", "Clientes", ViewFilter { categories_any: vec![Category::Clientes], ..Default::default() }),
        view("suppliers", "Proveedores", ViewFilter { categories_any: vec![Category::Proveedores], ..Default::default() }),
        view(
            "documents",
            "Documentos",
            ViewFilter {
                categories_any: vec![
                    Category::Facturas,
                    Category::Presupuestos,
                    Category::Pedidos,
                    Category::Licitaciones,
                    Category::Documentacion,
                ],
                ..Default::default()
            },
        ),
        view("notifications", "Notificaciones", ViewFilter { categories_any: vec![Category::Notificaciones], ..Default::default() }),
        view(
            "newsletters",
            "Newsletters",
            ViewFilter { categories_any: vec![Category::Newsletters, Category::Publicidad], ..Default::default() },
        ),
    ]
}

/// Ajustes guardados en `settings.json`. Se guardan las vistas enteras para poder renombrarlas,
/// ordenarlas y ocultarlas; las nuevas vistas por defecto se anaden al cargar (`with_defaults`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SmartInboxSettings {
    pub enabled: bool,
    pub views: Vec<SmartView>,
    pub semantic_enabled: bool,
    pub semantic_excluded_accounts: Vec<String>,
    pub start_with_interesting: bool,
}

impl Default for SmartInboxSettings {
    fn default() -> Self {
        Self { enabled: true, views: default_views(), semantic_enabled: false, semantic_excluded_accounts: Vec::new(), start_with_interesting: true }
    }
}

impl SmartInboxSettings {
    /// Anade las vistas por defecto que falten (de una version nueva) sin tocar las del usuario.
    pub fn with_defaults(mut self) -> Self {
        for default in default_views() {
            if !self.views.iter().any(|view| view.id == default.id) {
                if matches!(default.id.as_str(), "interesting" | "other") {
                    let index = usize::from(default.id == "other").min(self.views.len());
                    self.views.insert(index, default);
                } else {
                    self.views.push(default);
                }
            }
        }
        if let Some(all) = self.views.iter_mut().find(|view| view.id == "all") {
            // «Todos» no se puede ocultar ni filtrar: es la salida si una vista confunde.
            all.hidden = false;
            all.filter = ViewFilter::default();
        }
        self
    }

    pub fn visible(&self) -> impl Iterator<Item = &SmartView> {
        self.views.iter().filter(|view| !view.hidden)
    }

    pub fn find(&self, id: &str) -> Option<&SmartView> {
        self.views.iter().find(|view| view.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analysis(categories: Vec<Category>, status: ConversationStatus, priority: Priority) -> SmartEmailAnalysis {
        SmartEmailAnalysis { categories, status, priority, ..Default::default() }
    }

    #[test]
    fn views_are_queries_over_the_analysis() {
        let views = default_views();
        let find = |id: &str| views.iter().find(|view| view.id == id).unwrap().filter.clone();
        let message = MailMessage::default();
        let invoice = analysis(vec![Category::Facturas, Category::Notificaciones], ConversationStatus::InformationalOnly, Priority::Low);
        assert!(find("documents").matches(&message, Some(&invoice)));
        assert!(find("notifications").matches(&message, Some(&invoice)));
        assert!(!find("priority").matches(&message, Some(&invoice)));
        assert!(find("all").matches(&message, None));
        assert!(!find("documents").matches(&message, None), "sin analisis solo sale en Todos");
        let urgent = analysis(vec![Category::Otros], ConversationStatus::RequiresReply, Priority::Urgent);
        assert!(find("priority").matches(&message, Some(&urgent)));
        assert!(find("reply").matches(&message, Some(&urgent)));
    }

    #[test]
    fn saved_settings_gain_new_defaults_and_keep_user_changes() {
        let mut saved = SmartInboxSettings { enabled: true, views: vec![view("all", "Todo", ViewFilter::default())], ..Default::default() };
        saved.views[0].hidden = true;
        saved.views.push(SmartView { id: "priority".into(), name: "Lo importante".into(), hidden: true, ..Default::default() });
        let loaded = saved.with_defaults();
        assert_eq!(loaded.find("all").unwrap().name, "Todo");
        assert!(!loaded.find("all").unwrap().hidden, "Todos no se puede ocultar");
        assert!(loaded.find("priority").unwrap().hidden);
        assert_eq!(loaded.views.len(), default_views().len());
    }
}
