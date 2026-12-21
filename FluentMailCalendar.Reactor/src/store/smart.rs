//! Bandeja inteligente: analiza la bandeja de entrada tras cada sincronizacion y guarda el
//! resultado. Solo metadatos de la app: no mueve, archiva ni marca nada en el servidor.
//!
//! Un unico hilo de trabajo procesa las cuentas pendientes de una en una (concurrencia 1). Es
//! idempotente: un mensaje cuyo contenido, reglas y preferencias no han cambiado no se vuelve a
//! analizar, y una correccion manual nunca se pisa.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::{AppState, Notice, Severity, mutate, read, save_settings_after, spawn};
use crate::intelligence::rules::Category;
use crate::intelligence::smart_inbox::{
    self, EngineContext, Preference, PreferenceScope, Priority, SmartEmailAnalysis, Source,
};
use crate::model::{FolderRole, recipient_address};
use crate::{services, smart_db, storage};

pub type AccountAnalyses = Arc<HashMap<String, SmartEmailAnalysis>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SmartState {
    /// Por cuenta y mensaje. `Arc` para que copiar el estado en cada render no cueste.
    pub analyses: Arc<HashMap<String, AccountAnalyses>>,
    pub preferences: Arc<Vec<Preference>>,
    pub preferences_revision: u64,
    pub preferences_loaded: bool,
    pub feedback: HashMap<String, super::interest::Feedback>,
    pub predictions: HashMap<String, super::interest::Predictions>,
    pub archive_prompt: Option<super::interest::ArchivePrompt>,
    /// Vista elegida del Split Inbox; vacio es «Todos».
    pub view: String,
    pub processing: bool,
    pub notice: Option<Notice>,
}

impl AppState {
    /// El Split Inbox sustituye a Prioritarios/Otros en la bandeja de entrada.
    pub fn smart_view_active(&self) -> bool {
        self.settings.smart_inbox.enabled
            && (self.unified_inbox || self.selected_folder().is_some_and(|folder| folder.role == FolderRole::Inbox))
    }

    pub fn analysis_for(&self, account_id: &str, message_id: &str) -> Option<&SmartEmailAnalysis> {
        let analysis = self.smart.analyses.get(account_id)?.get(message_id)?;
        (analysis.source != Source::LocalMl || super::semantic::enabled_for(&self.settings.smart_inbox, account_id))
            .then_some(analysis)
    }

    pub fn selected_analysis(&self) -> Option<&SmartEmailAnalysis> {
        self.analysis_for(&self.selected_account_id, self.selected_message_id.as_deref()?)
    }

    pub fn current_view_id(&self) -> &str {
        if self.settings.smart_inbox.outlook_tabs {
            return self.settings.smart_inbox.resolve(&self.smart.view);
        }
        if self.smart.view.is_empty() {
            if self.settings.smart_inbox.start_with_interesting
                && self.settings.smart_inbox.find("interesting").is_some_and(|view| !view.hidden)
            { "interesting" } else { "all" }
        } else { &self.smart.view }
    }
}

static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
static RUNNING: AtomicBool = AtomicBool::new(false);
static LOADED_ACCOUNTS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Al arrancar: preferencias y luego cada cuenta.
pub fn load() {
    spawn("smart-load", || {
        match smart_db::load_preferences() {
            Ok((preferences, revision)) => mutate(|state| {
                state.smart.preferences = Arc::new(preferences);
                state.smart.preferences_revision = revision;
                state.smart.preferences_loaded = true;
            }),
            Err(error) => {
                storage::log_fault("smart-inbox", &error);
                mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)));
                return;
            }
        }
        let accounts: Vec<String> = read(|state| state.settings.accounts.iter().map(|account| account.id.clone()).collect());
        for account in accounts {
            schedule(&account);
        }
    });
}

/// Pide analizar la bandeja de entrada de una cuenta. Se llama tras sincronizar o cargar mas.
pub fn schedule(account_id: &str) {
    if !read(|state| state.settings.smart_inbox.enabled) {
        return;
    }
    {
        let mut pending = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !pending.iter().any(|id| id == account_id) {
            pending.push(account_id.to_string());
        }
    }
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    mutate(|state| state.smart.processing = true);
    spawn("smart-inbox", || {
        /// Suelta el indicador aunque el analisis falle con un panic.
        struct Release;
        impl Drop for Release {
            fn drop(&mut self) {
                RUNNING.store(false, Ordering::SeqCst);
            }
        }
        let release = Release;
        loop {
            let next = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pop();
            let Some(account_id) = next else {
                break;
            };
            if let Err(error) = process_account(&account_id) {
                storage::log_fault("smart-inbox", &error);
                mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, format!("Bandeja inteligente: {error}"))));
            }
        }
        drop(release);
        mutate(|state| state.smart.processing = false);
        // Pudo llegar trabajo entre vaciar la cola y soltar el indicador.
        let leftover = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).first().cloned();
        if let Some(account_id) = leftover {
            schedule(&account_id);
        }
    });
}

fn ensure_loaded(account_id: &str) -> Result<(), String> {
    let first_time = {
        let mut loaded = LOADED_ACCOUNTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loaded.get_or_insert_with(HashSet::new).insert(account_id.to_string())
    };
    if first_time {
        let stored = smart_db::load_analyses(account_id)?;
        let feedback = smart_db::interest(account_id)?;
        mutate(|state| {
            Arc::make_mut(&mut state.smart.analyses).insert(account_id.to_string(), Arc::new(stored));
            state.smart.feedback.entry(account_id.to_string()).or_insert_with(|| Arc::new(feedback));
        });
    }
    Ok(())
}

pub(super) fn process_account(account_id: &str) -> Result<(), String> {
    ensure_loaded(account_id)?;
    let snapshot = read(|state| {
        if !state.settings.smart_inbox.enabled {
            return None;
        }
        let account = state.settings.accounts.iter().find(|account| account.id == account_id)?;
        let mail = state.mail.get(account_id)?;
        let inbox = services::folder_with_role(&mail.folders, FolderRole::Inbox)?;
        let messages: Vec<_> = mail.messages.iter().filter(|message| message.folder_id == inbox.id).cloned().collect();
        let replies = services::folder_with_role(&mail.folders, FolderRole::Sent).map(|sent| {
            reply_evidence(&mail.messages, &inbox.id, &sent.id)
        }).unwrap_or_default();
        let mut my_addresses = vec![account.from_address().to_lowercase(), account.email.trim().to_lowercase()];
        my_addresses.retain(|address| !address.is_empty());
        let context = EngineContext {
            account_id: account_id.to_string(),
            my_addresses,
            preferences: state.smart.preferences.as_ref().clone(),
            preferences_revision: state.smart.preferences_revision,
            now_epoch: chrono::Local::now().timestamp(),
            replies,
        };
        Some((messages, context, state.smart.analyses.get(account_id).cloned().unwrap_or_default(),
            super::semantic::enabled_for(&state.settings.smart_inbox, account_id)))
    });
    let Some((messages, context, existing, local)) = snapshot else {
        return Ok(());
    };

    let suggestions = if local {
        storage::mail_db::semantic::categories(account_id)?
    } else {
        HashMap::new()
    };
    let hash = |message: &crate::model::MailMessage| {
        let base = smart_inbox::content_hash(message, &context);
        suggestions.get(&message.id).map_or(base, |category| {
            base ^ (0x4e50_5530_2600_0000u64 | *category as u64)
        })
    };
    let fresh: Vec<SmartEmailAnalysis> = messages
        .iter()
        .filter(|message| match existing.get(&message.id) {
            Some(previous) if previous.manually_overridden => false,
            Some(previous) => previous.content_hash != hash(message),
            None => true,
        })
        .map(|message| {
            let mut analysis = smart_inbox::analyze(message, &context);
            analysis.content_hash = hash(message);
            if analysis.source == Source::Rules && analysis.categories == [Category::Otros]
                && let Some(category) = suggestions.get(&message.id)
            {
                analysis.categories = vec![*category];
                analysis.source = Source::LocalMl;
                analysis.classifier_version = crate::intelligence::npu::MODEL.into();
                analysis.reasons.retain(|reason| !reason.starts_with("Sin señales claras"));
                analysis.reasons.push("Tema sugerido por similitud semántica en MiniLM-v2.".into());
            }
            analysis
        })
        .collect();
    if !fresh.is_empty() {
        smart_db::save_analyses(&fresh)?;
        mutate(|state| {
            let analyses = Arc::make_mut(&mut state.smart.analyses);
            let account = Arc::make_mut(analyses.entry(account_id.to_string()).or_default());
            for analysis in fresh {
                if !account.get(&analysis.message_id).is_some_and(|existing| existing.manually_overridden) {
                    account.insert(analysis.message_id.clone(), analysis);
                }
            }
        });
    }
    super::interest::evaluate(account_id, &messages)?;
    super::moves::stage_automatic(account_id)?;
    Ok(())
}

fn reply_evidence(messages: &[crate::model::MailMessage], inbox: &str, sent: &str) -> HashMap<String, String> {
    let threads = services::threading::ThreadIndex::new(messages);
    let mut latest = HashMap::<usize, &crate::model::MailMessage>::new();
    for (index, message) in messages.iter().enumerate() {
        if message.folder_id == sent && !message.auto_submitted && message.date_epoch > 0 {
            let group = threads.related(index)[0];
            let previous = latest.entry(group).or_insert(message);
            if previous.date_epoch < message.date_epoch {
                *previous = message;
            }
        }
    }
    messages.iter().enumerate().filter(|(_, message)| message.folder_id == inbox)
        .filter_map(|(index, message)| {
            let reply = latest.get(&threads.related(index)[0])?;
            (reply.date_epoch > message.date_epoch && reply.remote_id != message.remote_id)
                .then(|| (message.id.clone(), reply.id.clone()))
        }).collect()
}

pub(super) fn schedule_all() {
    let accounts: Vec<String> = read(|state| state.settings.accounts.iter().map(|account| account.id.clone()).collect());
    for account in accounts {
        schedule(&account);
    }
}

// ---------- Vistas ----------

pub fn set_view(id: &str) {
    mutate(|state| {
        state.smart.view = id.to_string();
        state.visible_count = services::PAGE_SIZE;
    });
}

pub fn set_outlook_tabs(enabled: bool) {
    if read(|state| state.settings.smart_inbox.outlook_tabs == enabled) {
        return;
    }
    save_settings_after(|state| {
        state.settings.smart_inbox.outlook_tabs = enabled;
        state.smart.view.clear();
        state.visible_count = services::PAGE_SIZE;
    });
}

/// Color de la etiqueta de un tema; `swatch` es un id de `tag_colors::SWATCHES`.
pub fn set_tag_color(category: Category, swatch: &str) {
    use crate::tag_colors::{SWATCHES, default_for, index_for};
    // El desplegable avisa tambien al mostrarse: solo se guarda un cambio de verdad.
    if read(|state| SWATCHES[index_for(&state.settings.smart_inbox.tag_colors, category)].0 == swatch) {
        return;
    }
    save_settings_after(|state| {
        let colors = &mut state.settings.smart_inbox.tag_colors;
        if default_for(category) == swatch {
            colors.remove(category.key());
        } else {
            colors.insert(category.key().to_string(), swatch.to_string());
        }
    });
}

/// Vuelve a los colores de por defecto.
pub fn reset_tag_colors() {
    save_settings_after(|state| state.settings.smart_inbox.tag_colors.clear());
}

pub fn set_enabled(enabled: bool) {
    save_settings_after(|state| state.settings.smart_inbox.enabled = enabled);
    if enabled {
        schedule_all();
    } else {
        spawn("autoarchive-revoke", super::moves::prune_unapproved);
    }
}

/// Fija el valor de la casilla, no lo alterna: WinUI tambien avisa al marcarla por codigo, y
/// alternar ahi era un bucle sin fin al abrir Configuracion.
pub fn set_view_visible(id: String, visible: bool) {
    let unchanged = read(|state| {
        state.settings.smart_inbox.find(&id).is_none_or(|view| view.id == "all" || view.hidden == !visible)
    });
    if unchanged {
        return;
    }
    save_settings_after(|state| {
        if let Some(view) = state.settings.smart_inbox.views.iter_mut().find(|view| view.id == id) {
            view.hidden = !visible;
        }
        if !visible && state.smart.view == id {
            state.smart.view.clear();
        }
    });
}

pub fn move_view(id: String, delta: isize) {
    save_settings_after(|state| {
        let views = &mut state.settings.smart_inbox.views;
        if let Some(from) = views.iter().position(|view| view.id == id)
            && let Some(to) = from.checked_add_signed(delta).filter(|to| *to < views.len())
        {
            views.swap(from, to);
        }
    });
}

pub fn rename_view(id: String, name: String) {
    if read(|state| state.settings.smart_inbox.find(&id).is_none_or(|view| view.name == name)) {
        return;
    }
    save_settings_after(|state| {
        if let Some(view) = state.settings.smart_inbox.views.iter_mut().find(|view| view.id == id) {
            view.name = name;
        }
    });
}

pub fn add_view() {
    use smart_inbox::views::{SmartView, ViewFilter};

    save_settings_after(|state| {
        let next = (1..).find(|index| state.settings.smart_inbox.find(&format!("custom-{index}")).is_none())
            .expect("hay un identificador disponible");
        state.settings.smart_inbox.views.push(SmartView {
            id: format!("custom-{next}"),
            name: format!("Vista personalizada {next}"),
            filter: ViewFilter::default(),
            hidden: false,
        });
    });
}

pub fn update_custom_view(id: &str, change: impl FnOnce(&mut smart_inbox::views::ViewFilter)) {
    if !id.starts_with("custom-") {
        return;
    }
    let Some(mut updated) = read(|state| state.settings.smart_inbox.find(id).map(|view| view.filter.clone())) else {
        return;
    };
    change(&mut updated);
    if read(|state| state.settings.smart_inbox.find(id).is_none_or(|view| view.filter == updated)) {
        return;
    }
    save_settings_after(|state| {
        if let Some(view) = state.settings.smart_inbox.views.iter_mut().find(|view| view.id == id) {
            view.filter = updated;
        }
    });
}

pub fn remove_custom_view(id: &str) {
    if !id.starts_with("custom-") {
        return;
    }
    save_settings_after(|state| {
        state.settings.smart_inbox.views.retain(|view| view.id != id);
        if state.smart.view == id {
            state.smart.view.clear();
        }
    });
}

// ---------- Correcciones ----------

fn selected_message_info() -> Option<(String, String, String)> {
    read(|state| {
        let message = state.selected_message()?;
        Some((state.selected_account_id.clone(), message.id.clone(), message.sender.clone()))
    })
}

/// Cambia el tema de este mensaje. Queda como correccion manual: el analisis automatico ya no lo toca.
pub fn correct_category(category: Category) {
    let Some((account_id, message_id, _)) = selected_message_info() else {
        return;
    };
    let corrected = read(|state| {
        let mut analysis = state.analysis_for(&account_id, &message_id).cloned().unwrap_or_else(|| SmartEmailAnalysis {
            account_id: account_id.clone(),
            message_id: message_id.clone(),
            ..Default::default()
        });
        analysis.categories = vec![category];
        analysis.source = Source::User;
        analysis.manually_overridden = true;
        analysis.confidence = 1.0;
        analysis.reasons = vec![format!("Corregido a mano: {}.", category.label())];
        analysis.analyzed_at = chrono::Local::now().timestamp();
        analysis
    });
    store_correction(corrected);
}

pub fn correct_priority(priority: Priority) {
    let Some((account_id, message_id, _)) = selected_message_info() else {
        return;
    };
    let Some(mut corrected) = read(|state| state.analysis_for(&account_id, &message_id).cloned()) else {
        return;
    };
    corrected.priority = priority;
    corrected.source = Source::User;
    corrected.manually_overridden = true;
    corrected.reasons.push(format!("Prioridad corregida a mano: {}.", priority.label()));
    store_correction(corrected);
}

fn store_correction(corrected: SmartEmailAnalysis) {
    let result = smart_db::save_analyses(std::slice::from_ref(&corrected));
    mutate(|state| match result {
        Ok(()) => {
            let analyses = Arc::make_mut(&mut state.smart.analyses);
            let account = Arc::make_mut(analyses.entry(corrected.account_id.clone()).or_default());
            account.insert(corrected.message_id.clone(), corrected);
        }
        Err(error) => state.smart.notice = Some(Notice::new(Severity::Error, error)),
    });
}

/// Deshace la correccion de este mensaje y lo vuelve a analizar.
pub fn reset_correction() {
    let Some((account_id, message_id, _)) = selected_message_info() else {
        return;
    };
    if let Err(error) = smart_db::clear_override(&account_id, &message_id) {
        mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)));
        return;
    }
    mutate(|state| {
        let analyses = Arc::make_mut(&mut state.smart.analyses);
        if let Some(account) = analyses.get_mut(&account_id) {
            Arc::make_mut(account).remove(&message_id);
        }
    });
    schedule(&account_id);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SenderRule {
    Vip,
    NoReply,
    Category(Category),
}

/// Aprende una preferencia del remitente (o de su dominio) del mensaje abierto, en esta cuenta,
/// y reanaliza: lo ya recibido de esa persona cambia al momento.
pub fn prefer_sender(rule: SenderRule, whole_domain: bool) {
    let Some((account_id, _, sender)) = selected_message_info() else {
        return;
    };
    let address = recipient_address(&sender).to_lowercase();
    let (scope, value) = match (whole_domain, address.rsplit_once('@')) {
        (true, Some((_, domain))) => (PreferenceScope::Domain, domain.to_string()),
        _ => (PreferenceScope::Sender, address),
    };
    if value.is_empty() {
        return;
    }
    let mut preference = Preference { account_id, scope, value, ..Default::default() };
    match rule {
        SenderRule::Vip => preference.vip = true,
        SenderRule::NoReply => preference.no_reply = true,
        SenderRule::Category(category) => preference.category = Some(category),
    }
    if let Err(error) = smart_db::upsert_preference(&preference) {
        mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)));
        return;
    }
    reload_preferences();
}

pub fn delete_preference(id: i64) {
    if let Err(error) = smart_db::delete_preference(id) {
        mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error)));
        return;
    }
    reload_preferences();
}

/// Borra preferencias y correcciones de todas las cuentas.
pub fn forget_everything() {
    let result = smart_db::forget_everything();
    mutate(|state| {
        state.smart.notice = Some(match &result {
            Ok(()) => Notice::new(Severity::Success, "Se ha borrado lo aprendido. La bandeja se vuelve a analizar."),
            Err(error) => Notice::new(Severity::Error, error.clone()),
        });
        if result.is_ok() {
            state.smart.analyses = Arc::default();
            state.smart.feedback.clear();
            state.smart.predictions.clear();
        }
    });
    if result.is_ok() {
        *LOADED_ACCOUNTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        reload_preferences();
    }
}

pub(super) fn reload_preferences() {
    match smart_db::load_preferences() {
        Ok((preferences, revision)) => {
            mutate(|state| {
                state.smart.preferences = Arc::new(preferences);
                state.smart.preferences_revision = revision;
                state.smart.preferences_loaded = true;
            });
            schedule_all();
            spawn("autoarchive-revoke", super::moves::prune_unapproved);
        }
        Err(error) => mutate(|state| state.smart.notice = Some(Notice::new(Severity::Error, error))),
    }
}

/// Al quitar una cuenta.
pub fn forget_account(account_id: &str) -> Result<(), String> {
    PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|id| id != account_id);
    if let Some(loaded) = LOADED_ACCOUNTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_mut() {
        loaded.remove(account_id);
    }
    mutate(|state| {
        Arc::make_mut(&mut state.smart.analyses).remove(account_id);
        state.smart.feedback.remove(account_id);
        state.smart.predictions.remove(account_id);
    });
    smart_db::forget_account(account_id)
}

/// Contador de cada vista visible: mensajes sin leer de la bandeja de entrada que coinciden.
pub fn view_counts(state: &AppState) -> Vec<(String, String, usize)> {
    let inbox: Vec<_> = state.settings.accounts.iter()
        .filter(|account| state.unified_inbox || account.id == state.selected_account_id)
        .flat_map(|account| {
            let Some(mail) = state.mail.get(&account.id) else { return Vec::new() };
            let Some(folder) = services::folder_with_role(&mail.folders, FolderRole::Inbox) else { return Vec::new() };
            mail.messages.iter().filter(|message| message.unread && message.display_folder() == folder.id)
                .map(|message| (account, message, state.message_interest(account, message))).collect()
        }).collect();
    state
        .settings
        .smart_inbox
        .visible()
        .map(|(view, name)| {
            let count = inbox
                .iter()
                .filter(|(account, message, interest)| view.filter.interest.is_none_or(|value| value == *interest)
                    && view.filter.matches(message, state.analysis_for(&account.id, &message.id)))
                .count();
            (view.id.clone(), name.to_string(), count)
        })
        .collect()
}
