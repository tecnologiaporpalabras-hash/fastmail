//! Acciones de Intelligence. La IA nunca bloquea la ventana ni la lectura: todo va en hilos, y si
//! falla solo se ve un aviso en la tarjeta.

use std::collections::HashMap;
use std::sync::Arc;

use super::{AppState, BodyState, Notice, Severity, mutate, read, save_settings_after, spawn};
use crate::intelligence::{
    self, LocalMode, Outcome, Task,
    compose::{self, Input, Rewrite},
    provider::ProviderKind,
    summary::MailInsight,
    usage::{self, MonthlyUsage},
};
use crate::storage;

#[derive(Clone, Debug, PartialEq)]
pub enum InsightState {
    Loading,
    Ready(Arc<MailInsight>),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum WritingState {
    Loading,
    Ready(String),
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiState {
    /// Resultado por mensaje (`body_key`). Solo en memoria, durante esta sesion.
    pub insights: HashMap<String, InsightState>,
    /// Clave escrita en la caja y aun sin guardar. Se borra al guardarla.
    pub key_input: String,
    pub has_key: bool,
    pub testing: bool,
    pub npu_testing: bool,
    pub npu_notice: Option<Notice>,
    /// El modelo MiniLM-v2 esta en disco (descargado o junto a la app).
    pub npu_model_ready: bool,
    /// Descarga del modelo en curso: bytes recibidos y total, si el servidor lo dice.
    pub npu_download: Option<(u64, Option<u64>)>,
    pub notice: Option<Notice>,
    pub usage: MonthlyUsage,
    pub collapsed: bool,
    pub request_running: bool,
    pub replies: HashMap<String, WritingState>,
    pub rewrite: Option<(u64, String, WritingState)>,
}

pub fn test_npu() {
    let start = mutate(|state| {
        if state.ai.npu_testing {
            return false;
        }
        state.ai.npu_testing = true;
        state.ai.npu_notice = None;
        true
    });
    if start {
        spawn("npu-diagnostics", || {
            let result = intelligence::npu::benchmark();
            mutate(|state| {
                state.ai.npu_testing = false;
                state.ai.npu_notice = Some(match result {
                    Ok(report) => Notice::new(Severity::Success, report),
                    Err(error) => Notice::new(Severity::Warning, error),
                });
            });
        });
    }
}

/// Al arrancar: si hay clave guardada (sin leerla a memoria) y lo gastado este mes.
pub fn load() {
    let has_key = storage::load_ai_api_key().map(|key| !key.is_empty()).unwrap_or(false);
    let usage = storage::load_ai_usage().for_month(&usage::current_month());
    let model_ready = intelligence::npu::model_available();
    mutate(|state| {
        state.ai.has_key = has_key;
        state.ai.usage = usage;
        state.ai.npu_model_ready = model_ready;
    });
}

/// Descarga el modelo de la NPU desde las fuentes oficiales (unos 80 MB) a la carpeta de datos.
pub fn download_npu_model() {
    let start = mutate(|state| {
        if state.ai.npu_download.is_some() {
            return false;
        }
        state.ai.npu_download = Some((0, None));
        state.ai.npu_notice = None;
        true
    });
    if !start {
        return;
    }
    spawn("npu-model", || {
        let result = intelligence::npu_model::download(&|done, total| {
            mutate(|state| state.ai.npu_download = Some((done, total)));
        });
        let ready = intelligence::npu::model_available();
        mutate(|state| {
            state.ai.npu_download = None;
            state.ai.npu_model_ready = ready;
            if ready {
                // El error de un intento anterior sin modelo ya no aplica.
                state.semantic.error = None;
            }
            state.ai.npu_notice = Some(match result {
                Ok(()) => Notice::new(Severity::Success, "Modelo descargado y comprobado. Ya puedes activar la IA local."),
                Err(error) => Notice::new(Severity::Warning, error),
            });
        });
    });
}

/// Borra el modelo descargado y apaga la clasificacion (el indice se conserva para cuando vuelva).
pub fn remove_npu_model() {
    crate::store::semantic::set_enabled(false);
    intelligence::npu::stop();
    let result = intelligence::npu_model::remove();
    let ready = intelligence::npu::model_available();
    mutate(|state| {
        state.ai.npu_model_ready = ready;
        state.ai.npu_notice = Some(match result {
            Ok(()) => Notice::new(Severity::Success, "Modelo borrado."),
            Err(error) => Notice::new(Severity::Warning, error),
        });
    });
}

pub fn set_enabled(enabled: bool) {
    save_settings_after(|state| state.settings.ai.enabled = enabled);
}

pub fn set_provider(index: i32) {
    let Some(kind) = usize::try_from(index).ok().and_then(|index| ProviderKind::ALL.get(index).copied()) else {
        return;
    };
    save_settings_after(|state| {
        let ai = &mut state.settings.ai;
        if ai.provider != kind {
            ai.provider = kind;
            ai.base_url = kind.default_base_url().into();
            if kind != ProviderKind::DeepSeek {
                ai.fast_model.clear();
                ai.smart_model.clear();
            } else {
                let defaults = intelligence::AiSettings::default();
                ai.fast_model = defaults.fast_model;
                ai.smart_model = defaults.smart_model;
            }
        }
    });
}

pub fn set_local_mode(index: i32) {
    if let Some(mode) = usize::try_from(index).ok().and_then(|index| LocalMode::ALL.get(index).copied()) {
        save_settings_after(|state| state.settings.ai.local_mode = mode);
    }
}

/// Solo guarda y repinta si algo cambia: los cuadros de texto avisan tambien cuando la interfaz
/// les pone el valor, y un repintado por aviso seria un bucle.
pub fn update_settings(change: impl FnOnce(&mut intelligence::AiSettings)) {
    let mut next = read(|state| state.settings.ai.clone());
    change(&mut next);
    if read(|state| state.settings.ai == next) {
        return;
    }
    save_settings_after(|state| state.settings.ai = next);
}

pub fn set_budget(text: String) {
    let value = text.trim().replace(',', ".");
    if value.is_empty() {
        update_settings(|ai| ai.monthly_budget_usd = 0.0);
    } else if let Ok(budget) = value.parse::<f64>() {
        if budget.is_finite() && budget >= 0.0 {
            update_settings(|ai| ai.monthly_budget_usd = budget);
        }
    }
}

/// Fija el valor que trae la casilla, no lo alterna: WinUI tambien avisa al marcarla por codigo.
pub fn set_confidential(account_id: String, confidential: bool) {
    update_settings(|ai| {
        let position = ai.confidential_accounts.iter().position(|id| *id == account_id);
        match (position, confidential) {
            (Some(position), false) => {
                ai.confidential_accounts.remove(position);
            }
            (None, true) => ai.confidential_accounts.push(account_id),
            _ => {}
        }
    });
}

pub fn set_key_input(value: String) {
    mutate(|state| state.ai.key_input = value);
}

pub fn save_key() {
    let key = mutate(|state| std::mem::take(&mut state.ai.key_input));
    if key.trim().is_empty() {
        return;
    }
    let result = storage::save_ai_api_key(&key);
    mutate(|state| {
        state.ai.notice = Some(match result {
            Ok(()) => {
                state.ai.has_key = true;
                Notice::new(Severity::Success, "Clave guardada y cifrada para tu usuario de Windows.")
            }
            Err(error) => Notice::new(Severity::Error, format!("No se pudo guardar la clave: {error}")),
        });
    });
}

pub fn forget_key() {
    let result = storage::save_ai_api_key("");
    mutate(|state| {
        state.ai.key_input.clear();
        state.ai.notice = Some(match result {
            Ok(()) => {
                state.ai.has_key = false;
                Notice::new(Severity::Info, "Clave eliminada.")
            }
            Err(error) => Notice::new(Severity::Error, error),
        });
    });
}

pub fn test(local: bool) {
    let Some(settings) = mutate(|state| {
        if state.ai.testing {
            return None;
        }
        state.ai.testing = true;
        state.ai.notice = None;
        Some(state.settings.ai.clone())
    }) else {
        return;
    };
    spawn("ai-test", move || {
        let key = storage::load_ai_api_key().unwrap_or_default();
        let result = intelligence::test_connection(&settings, &key, local);
        let wanted = if local { settings.local_model.clone() } else { settings.fast_model.clone() };
        mutate(|state| {
            state.ai.testing = false;
            state.ai.notice = Some(match result {
                Ok(report) => {
                    let mut text = format!("Conectado. {} modelos disponibles.", report.models.len());
                    if !wanted.is_empty() && !report.models.is_empty() {
                        let found = report.models.iter().any(|model| model.id == wanted || model.id.starts_with(&format!("{wanted}:")));
                        if found {
                            text.push_str(&format!(" «{wanted}» está disponible."));
                        } else {
                            let names: Vec<&str> = report.models.iter().take(8).map(|model| model.id.as_str()).collect();
                            text.push_str(&format!(" No aparece «{wanted}». Hay: {}.", names.join(", ")));
                            if local {
                                text.push_str(&format!(" Descárgalo con: ollama pull {wanted}"));
                            }
                        }
                    }
                    if let Some(balance) = report.balance {
                        text.push_str(&format!(" Saldo: {balance}."));
                    }
                    Notice::new(Severity::Success, text)
                }
                Err(error) => Notice::new(Severity::Error, error),
            });
        });
    });
}

pub fn toggle_collapsed() {
    mutate(|state| state.ai.collapsed = !state.ai.collapsed);
}

/// Resume y clasifica el mensaje abierto. Solo a peticion del usuario (nivel "Asistente").
pub fn analyze_selected() {
    let prepared = mutate(|state| {
        if !state.settings.ai.enabled || state.ai.request_running {
            return None;
        }
        let account_id = state.selected_account_id.clone();
        let message = state.selected_message()?.clone();
        let key = state.selected_body_key()?;
        let body = match state.bodies.get(&key) {
            Some(BodyState::Loaded(body)) => body.text.clone(),
            _ => {
                state.ai.insights.insert(key, InsightState::Failed("Espera a que termine de cargar el mensaje.".into()));
                return None;
            }
        };
        state.ai.insights.insert(key.clone(), InsightState::Loading);
        state.ai.collapsed = false;
        state.ai.request_running = true;
        Some((account_id, message, body, key))
    });
    let Some((account_id, message, body, key)) = prepared else {
        return;
    };
    spawn("ai-insight", move || {
        let result = run_request(Task::Insight, &account_id, "", |settings, key, spent, route_account| {
            intelligence::analyze_message(settings, key, route_account, &message, &body, spent)
        });
        mutate(|state| {
            state.ai.request_running = false;
            state.ai.insights.insert(key, match result {
                Ok(insight) => InsightState::Ready(Arc::new(insight)),
                Err(error) => InsightState::Failed(error),
            });
        });
    });
}

/// Estado de la tarjeta del mensaje abierto.
pub fn selected_insight(state: &super::AppState) -> Option<&InsightState> {
    state.ai.insights.get(&state.selected_body_key()?)
}

pub fn selected_reply(state: &AppState) -> Option<&WritingState> {
    state.ai.replies.get(&state.selected_body_key()?)
}

pub fn suggest_reply() {
    let prepared = mutate(|state| {
        if !state.settings.ai.enabled || state.ai.request_running {
            return None;
        }
        let key = state.selected_body_key()?;
        let message = state.selected_message()?.clone();
        let Some(BodyState::Loaded(body)) = state.selected_body() else {
            return None;
        };
        let body = body.clone();
        state.ai.replies.insert(key.clone(), WritingState::Loading);
        state.ai.request_running = true;
        Some((state.selected_account_id.clone(), key, message, body))
    });
    let Some((account_id, key, message, body)) = prepared else { return };
    spawn("ai-reply", move || {
        let result = run_request(Task::Compose, &account_id, "", |settings, key, spent, route_account| {
            compose::generate(settings, key, route_account, spent, Input::Reply(&message, &body.text))
        });
        mutate(|state| {
            state.ai.request_running = false;
            state.ai.replies.insert(key, writing_result(result));
        });
    });
}

pub fn open_suggested_reply() {
    let draft = read(|state| {
        if !state.settings.ai.enabled {
            return None;
        }
        let WritingState::Ready(text) = selected_reply(state)? else { return None };
        let mut draft = super::reply_draft(state, false)?;
        draft.body.insert_str(0, text);
        draft.body_html.insert_str(0, &crate::html::text_to_editable(text));
        Some(draft)
    });
    super::open_prefilled(draft);
}

pub fn dismiss_reply() {
    mutate(|state| {
        if let Some(key) = state.selected_body_key() {
            state.ai.replies.remove(&key);
        }
    });
}

pub fn active_rewrite(state: &AppState) -> Option<&WritingState> {
    let (generation, account_id, result) = state.ai.rewrite.as_ref()?;
    (state.compose.open && *generation == state.compose.generation && account_id == &state.sending_account()?.id)
        .then_some(result)
}

pub fn rewrite(action: Rewrite, selection: Option<String>) {
    let prepared = mutate(|state| {
        if !state.settings.ai.enabled || !state.compose.open || state.compose.sending || state.ai.request_running {
            return None;
        }
        let account_id = state.sending_account()?.id.clone();
        let source_account = state.compose.draft.source_account_id.clone();
        let generation = state.compose.generation;
        let text = selection.filter(|selection| !selection.trim().is_empty()).unwrap_or_else(|| {
            let body = crate::services::normalize_newlines(&state.compose.draft.body);
            let authored = intelligence::context::strip_quoted(&body);
            authored.strip_suffix(super::default_signature(state).body.trim()).unwrap_or(&authored).trim().to_string()
        });
        state.ai.rewrite = Some((generation, account_id.clone(), WritingState::Loading));
        state.ai.request_running = true;
        Some((account_id, source_account, generation, text))
    });
    let Some((account_id, source_account, generation, text)) = prepared else { return };
    spawn("ai-rewrite", move || {
        let result = run_request(Task::Compose, &account_id, &source_account, |settings, key, spent, route_account| {
            compose::generate(settings, key, route_account, spent, Input::Rewrite(action, &text))
        });
        mutate(|state| {
            state.ai.request_running = false;
            if matches!(active_rewrite(state), Some(WritingState::Loading)) {
                state.ai.rewrite = Some((generation, account_id, writing_result(result)));
            } else {
                state.ai.rewrite = None;
            }
        });
    });
}

pub fn dismiss_rewrite() {
    mutate(|state| state.ai.rewrite = None);
}

fn writing_result(result: Result<String, String>) -> WritingState {
    match result {
        Ok(text) => WritingState::Ready(text),
        Err(error) => WritingState::Failed(error),
    }
}

fn run_request<T>(
    task: Task,
    account_id: &str,
    source_account_id: &str,
    request: impl FnOnce(&intelligence::AiSettings, &str, &MonthlyUsage, &str) -> Result<Outcome<T>, String>,
) -> Result<T, String> {
    run_request_with_route(task, account_id, source_account_id, None, request)
}

pub(super) fn summarize_inbox(account: &str, expected: &intelligence::AiSettings, items: &[(String, String, String)]) -> Result<String, String> {
    run_request_with_route(Task::Insight, account, "", Some(expected), |settings, key, spent, route_account| {
        intelligence::summarize_inbox(settings, key, route_account, spent, items)
    })
}

fn run_request_with_route<T>(
    task: Task,
    account_id: &str,
    source_account_id: &str,
    digest_settings: Option<&intelligence::AiSettings>,
    request: impl FnOnce(&intelligence::AiSettings, &str, &MonthlyUsage, &str) -> Result<Outcome<T>, String>,
) -> Result<T, String> {
    let (mut settings, offline, spent) = read(|state| (state.settings.ai.clone(), state.offline, state.ai.usage.clone()));
    if let Some(expected) = digest_settings {
        if expected != &settings {
            return Err("La configuración de Intelligence cambió.".into());
        }
        if expected.digest_source == intelligence::DigestSource::LocalModel {
            settings.local_mode = LocalMode::Always;
        }
    }
    let route_account = if settings.confidential_accounts.iter().any(|id| id == source_account_id) {
        source_account_id
    } else {
        account_id
    };
    let route = intelligence::route(&settings, task, route_account);
    if offline && !route.local {
        return Err("Activa la conexión o elige un modelo local para usar Intelligence.".into());
    }
    let key = if route.local { String::new() } else { storage::load_ai_api_key()? };
    let month = usage::current_month();
    let mut spent = spent.for_month(&month);
    let outcome = request(&settings, &key, &spent, route_account)?;
    spent.record(&outcome.usage, outcome.cost_usd);
    if let Err(error) = storage::save_ai_usage(&spent) {
        storage::log_fault("ai-usage", &error);
    }
    mutate(|state| state.ai.usage = spent.for_month(&usage::current_month()));
    outcome.result
}
