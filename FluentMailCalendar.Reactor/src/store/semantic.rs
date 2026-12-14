use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::{AppState, SearchTab, mutate, read, save_settings_after, spawn};
use crate::intelligence::{npu, rules::Category, smart_inbox::views::SmartInboxSettings};
use crate::services::mail_search::{MailSearch, SearchField};
use crate::storage::{
    self,
    mail_db::{SearchHit, semantic as db},
};
use db::Index;

const PROTOTYPES: &[(Category, &str, &str)] = &[
    (
        Category::Personal,
        "Mensaje personal de amigos o familia sobre planes, viajes y celebraciones privadas.",
        "Personal message from family or friends about plans, travel and celebrations.",
    ),
    (
        Category::Trabajo,
        "Proyecto del equipo, avances, tareas internas y decisiones de trabajo.",
        "Internal team project, progress update, tasks and work decisions.",
    ),
    (
        Category::Clientes,
        "Consulta de un cliente, seguimiento comercial, atención y servicio al comprador.",
        "Customer inquiry, sales follow-up, customer service and account support.",
    ),
    (
        Category::Proveedores,
        "Proveedor externo, acuerdos de suministro, distribución o gestión del proveedor.",
        "External supplier, supply agreement, distribution or vendor management.",
    ),
    (
        Category::Presupuestos,
        "Solicitud de presupuesto, oferta económica, cotización estimada de un servicio.",
        "Request for a quote, cost estimate, pricing proposal for a service.",
    ),
    (
        Category::Pedidos,
        "Confirmación de pedido, entrega de mercancía, número de seguimiento y envío.",
        "Purchase order confirmation, shipment tracking, delivery of ordered goods.",
    ),
    (
        Category::Facturas,
        "Factura, recibo fiscal, importe pendiente, IVA, vencimiento y pago por transferencia.",
        "Invoice, outstanding balance, VAT, due date and bank payment.",
    ),
    (
        Category::Licitaciones,
        "Concurso público, licitación, pliego de condiciones y presentación de ofertas.",
        "Public procurement tender, bid documents and submission deadline.",
    ),
    (
        Category::Documentacion,
        "Documento, informe, manual, certificado o acta compartida para consulta.",
        "Shared document, report, manual, certificate or minutes for review.",
    ),
    (
        Category::Reuniones,
        "Convocatoria de reunión, videollamada, cita y confirmación de asistencia.",
        "Meeting invite, calendar agenda, video call and RSVP.",
    ),
    (
        Category::Notificaciones,
        "Alerta automática sobre acceso, cambio de estado, aviso de seguridad o notificación.",
        "Automated account alert, status update, security notification or login notice.",
    ),
    (
        Category::Newsletters,
        "Boletín periódico, resumen de noticias o novedades para suscriptores.",
        "Periodic newsletter, digest of news and updates for subscribers.",
    ),
];
type Prototype = (Category, Vec<f32>);
static LABELS: OnceLock<Vec<Prototype>> = OnceLock::new();
static QUEUE: Mutex<(bool, VecDeque<String>)> = Mutex::new((false, VecDeque::new()));
static WRITE: Mutex<()> = Mutex::new(());
static NEXT_SEARCH: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SemanticState {
    pub indexing: bool,
    pub counts: (usize, usize),
    pub error: Option<String>,
    pub search: Option<Search>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Search {
    id: u64,
    pub query: String,
    pub pending: bool,
    pub engine: Option<&'static str>,
    pub result: Result<Arc<Vec<SearchHit>>, String>,
}

pub fn search_index() -> Index {
    if npu::granite_available() {
        Index::Granite
    } else {
        Index::MiniLm
    }
}

pub fn enabled_for(settings: &SmartInboxSettings, account: &str) -> bool {
    settings.semantic_enabled
        && !settings
            .semantic_excluded_accounts
            .iter()
            .any(|id| id == account)
}

fn account_ids(state: &AppState) -> Vec<String> {
    state
        .settings
        .accounts
        .iter()
        .filter(|account| enabled_for(&state.settings.smart_inbox, &account.id))
        .map(|account| account.id.clone())
        .collect()
}

fn allowed(state: &AppState, account: &str) -> bool {
    enabled_for(&state.settings.smart_inbox, account)
        && state
            .settings
            .accounts
            .iter()
            .any(|item| item.id == account)
}

pub fn set_enabled(enabled: bool) {
    if enabled && !cfg!(target_arch = "aarch64") {
        return;
    }
    save_settings_after(|state| {
        state.settings.smart_inbox.semantic_enabled = enabled;
        state.semantic.search = None;
        state.semantic.error = None;
    });
    if enabled {
        schedule_all();
    } else {
        super::smart::schedule_all();
        spawn("semantic-stop", || {
            if !read(|state| state.settings.smart_inbox.semantic_enabled) {
                npu::stop();
            }
        });
    }
}

pub fn exclude(account: String, excluded: bool) {
    save_settings_after(|state| {
        let items = &mut state.settings.smart_inbox.semantic_excluded_accounts;
        items.retain(|id| id != &account);
        if excluded {
            items.push(account.clone());
        }
        state.semantic.search = None;
    });
    if excluded {
        spawn("semantic-exclude", move || {
            let _guard = WRITE.lock().unwrap_or_else(|error| error.into_inner());
            if !read(|state| allowed(state, &account)) {
                let _ = db::clear(Some(&account));
            }
            super::smart::schedule(&account);
            update_counts();
        });
    } else {
        schedule(&account);
    }
    update_counts_async();
}

pub fn clear() {
    set_enabled(false);
    spawn("semantic-clear", || {
        let _guard = WRITE.lock().unwrap_or_else(|error| error.into_inner());
        if !read(|state| state.settings.smart_inbox.semantic_enabled) {
            if let Err(error) = db::clear(None) {
                mutate(|state| state.semantic.error = Some(error));
            }
            update_counts();
        }
    });
}

pub fn schedule_all() {
    let accounts = read(account_ids);
    for account in accounts {
        schedule(&account);
    }
    update_counts_async();
}

pub fn schedule(account: &str) {
    if !cfg!(target_arch = "aarch64") || !read(|state| allowed(state, account)) {
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|error| error.into_inner());
    if !queue.1.iter().any(|id| id == account) {
        queue.1.push_back(account.to_string());
    }
    if queue.0 {
        return;
    }
    queue.0 = true;
    drop(queue);
    mutate(|state| {
        state.semantic.indexing = true;
        state.semantic.error = None;
    });
    spawn("semantic-index", || {
        loop {
            let account = {
                let mut queue = QUEUE.lock().unwrap_or_else(|error| error.into_inner());
                match queue.1.pop_front() {
                    Some(account) => account,
                    None => {
                        queue.0 = false;
                        mutate(|state| state.semantic.indexing = false);
                        break;
                    }
                }
            };
            let allowed = || read(|state| allowed(state, &account));
            match index_account(&account, Index::MiniLm, allowed) {
                Ok(_) => super::smart::schedule(&account),
                Err(error) => mutate(|state| state.semantic.error = Some(error)),
            }
            if search_index() == Index::Granite
                && let Err(error) = index_account(&account, Index::Granite, allowed)
            {
                mutate(|state| state.semantic.error = Some(format!("Granite 97M: {error}")));
            }
            update_counts();
        }
    });
}

fn update_counts_async() {
    spawn("semantic-counts", update_counts);
}

fn update_counts() {
    let ids = read(account_ids);
    if ids.is_empty() {
        mutate(|state| {
            if account_ids(state).is_empty() {
                state.semantic.counts = (0, 0);
            }
        });
        return;
    }
    if let Ok(counts) = db::counts(&ids, search_index()) {
        mutate(|state| {
            if account_ids(state) == ids {
                state.semantic.counts = counts;
            }
        });
    }
}

fn prototypes() -> Result<&'static [Prototype], String> {
    if let Some(labels) = LABELS.get() {
        return Ok(labels);
    }
    let texts = PROTOTYPES
        .iter()
        .flat_map(|(_, es, en)| [es.to_string(), en.to_string()])
        .collect::<Vec<_>>();
    let vectors = npu::embed(&texts)?;
    let labels = PROTOTYPES
        .iter()
        .zip(vectors.chunks_exact(2))
        .flat_map(|((category, _, _), pair)| pair.iter().map(|vector| (*category, vector.clone())))
        .collect();
    Ok(LABELS.get_or_init(|| labels))
}

fn category_for(vector: &[f32], prototypes: &[Prototype]) -> Option<Category> {
    let mut scores = prototypes
        .chunks_exact(2)
        .map(|pair| {
            let score = |prototype: &Prototype| {
                vector
                    .iter()
                    .zip(&prototype.1)
                    .map(|(a, b)| a * b)
                    .sum::<f32>()
            };
            (pair[0].0, score(&pair[0]).max(score(&pair[1])))
        })
        .collect::<Vec<_>>();
    scores.sort_by(|left, right| right.1.total_cmp(&left.1));
    let [(category, best), (_, second), ..] = scores.as_slice() else {
        return None;
    };
    (*best >= 0.38 && best - second >= 0.045).then_some(*category)
}

fn index_account(account: &str, index: Index, allowed: impl Fn() -> bool) -> Result<usize, String> {
    let mut processed = 0;
    while allowed() {
        let documents = db::pending(account, index)?;
        if documents.is_empty() {
            break;
        }
        let prototypes = if index == Index::MiniLm {
            Some(prototypes()?)
        } else {
            None
        };
        if !allowed() {
            break;
        }
        let texts = documents
            .iter()
            .map(|item| item.text.clone())
            .collect::<Vec<_>>();
        let vectors = match index {
            Index::MiniLm => npu::embed(&texts)?,
            Index::Granite => npu::embed_granite(&texts)?,
        };
        let categories = prototypes.map(|labels| {
            vectors
                .iter()
                .map(|vector| category_for(vector, labels))
                .collect::<Vec<_>>()
        });
        let _guard = WRITE.lock().unwrap_or_else(|error| error.into_inner());
        if !allowed() {
            break;
        }
        processed += db::save(account, index, &documents, &vectors, categories.as_deref())?;
    }
    Ok(processed)
}

pub fn headless(report: &Path) -> Result<(), String> {
    if !cfg!(target_arch = "aarch64") {
        return Err("Se necesita Pulse Mail para ARM64.".into());
    }
    let mut settings = storage::load_user_settings();
    settings.smart_inbox.semantic_enabled = true;
    let accounts = settings
        .accounts
        .iter()
        .filter(|account| enabled_for(&settings.smart_inbox, &account.id))
        .map(|account| account.id.clone())
        .collect::<Vec<_>>();
    if accounts.is_empty() {
        return Err("No hay cuentas locales seleccionadas para el índice.".into());
    }
    let (preferences, revisions) = crate::smart_db::load_preferences()?;
    let caches: Vec<_> = accounts
        .iter()
        .map(|id| (id.clone(), storage::load_mail_cache(id)))
        .collect();
    mutate(|state| {
        state.settings = settings.clone();
        state.smart.preferences = Arc::new(preferences);
        state.smart.preferences_revision = revisions;
        for (id, cache) in caches {
            state.mail.insert(
                id,
                super::AccountMail {
                    folders: cache.folders,
                    messages: cache.messages,
                    ..Default::default()
                },
            );
        }
    });
    let mut processed = 0;
    let mut processed_granite = 0;
    let result = (|| {
        for account in &accounts {
            processed += index_account(account, Index::MiniLm, || true)?;
            if search_index() == Index::Granite {
                processed_granite += index_account(account, Index::Granite, || true)?;
            }
            super::smart::process_account(account)?;
        }
        let (indexed, eligible) = db::counts(&accounts, Index::MiniLm)?;
        let (granite_indexed, _) = db::counts(&accounts, Index::Granite)?;
        let suggested = accounts
            .iter()
            .map(|account| db::categories(account).map(|items| items.len()))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .sum::<usize>();
        let applied = read(|state| {
            state
                .smart
                .analyses
                .values()
                .flat_map(|account| account.values())
                .filter(|item| item.source == crate::intelligence::smart_inbox::Source::LocalMl)
                .count()
        });
        let (engine, hits) = run_search("facturas pendientes de pago")?;
        storage::save_user_settings(&settings)?;
        let result = serde_json::json!({ "accounts": accounts.len(), "indexed": indexed, "eligible": eligible,
            "new_embeddings": processed, "semantic_candidates": suggested, "semantic_classifications": applied,
            "example_query_hits": hits.len(), "model": npu::MODEL,
            "search_model": engine.map(Index::model), "granite_indexed": granite_indexed,
            "granite_new_embeddings": processed_granite });
        std::fs::write(report, result.to_string()).map_err(|error| error.to_string())
    })();
    npu::stop();
    result
}

pub fn start_search() {
    let prepared = mutate(|state| {
        if !state.settings.smart_inbox.semantic_enabled
            || !matches!(state.search_tab, SearchTab::All | SearchTab::Mail)
        {
            return None;
        }
        let query = state.query.clone();
        let id = NEXT_SEARCH.fetch_add(1, Ordering::Relaxed);
        state.semantic.search = Some(Search {
            id,
            query: query.clone(),
            pending: true,
            engine: None,
            result: Ok(Arc::default()),
        });
        Some((query, id))
    });
    let Some((raw, id)) = prepared else { return };
    spawn("semantic-search", move || {
        let result = run_search(&raw);
        mutate(|state| {
            if let Some(search) = state
                .semantic
                .search
                .as_mut()
                .filter(|search| search.id == id)
            {
                search.pending = false;
                search.result = result.map(|(engine, hits)| {
                    search.engine = engine.map(Index::label);
                    Arc::new(hits)
                });
            }
        });
    });
}

fn run_search(raw: &str) -> Result<(Option<Index>, Vec<SearchHit>), String> {
    let filters = MailSearch::parse(raw)?;
    if filters
        .terms
        .iter()
        .any(|term| term.field != SearchField::Any)
    {
        return Err("La búsqueda por significado admite texto libre, cuenta:, desde:, hasta: y adjunto:sí o no.".into());
    }
    let query: String = filters
        .terms
        .iter()
        .map(|term| term.value.as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect();
    if query.is_empty() {
        return Err("Escribe qué quieres encontrar, además de los filtros.".into());
    }
    let accounts = read(|state| {
        state
            .settings
            .accounts
            .iter()
            .filter(|account| allowed(state, &account.id) && filters.matches_account(account))
            .map(|account| account.id.clone())
            .collect::<Vec<_>>()
    });
    if accounts.is_empty() {
        return Ok((None, Vec::new()));
    }
    let preferred = search_index();
    let (indexed, eligible) = db::counts(&accounts, preferred)?;
    let (index, vector) = match preferred {
        Index::Granite if indexed > 0 && indexed == eligible => {
            match npu::embed_granite(std::slice::from_ref(&query)) {
                Ok(vector) => (Index::Granite, vector),
                Err(error) => {
                    mutate(|state| state.semantic.error = Some(format!("Granite 97M: {error}")));
                    (Index::MiniLm, npu::embed(&[query])?)
                }
            }
        }
        _ => (Index::MiniLm, npu::embed(&[query])?),
    };
    let active = read(|state| {
        accounts
            .into_iter()
            .filter(|account| allowed(state, account))
            .collect::<Vec<_>>()
    });
    db::search(&active, &filters, index, &vector[0]).map(|hits| (Some(index), hits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_category_requires_a_clear_margin() {
        let query = [1.0, 0.0];
        let prototypes = [
            (Category::Facturas, vec![0.60, 0.8]),
            (Category::Facturas, vec![0.65, 0.76]),
            (Category::Presupuestos, vec![0.62, 0.78]),
            (Category::Presupuestos, vec![0.5, 0.87]),
        ];
        assert_eq!(category_for(&query, &prototypes), None);
        let mut separated = prototypes;
        separated[2].1[0] = 0.50;
        assert_eq!(category_for(&query, &separated), Some(Category::Facturas));
    }
}
