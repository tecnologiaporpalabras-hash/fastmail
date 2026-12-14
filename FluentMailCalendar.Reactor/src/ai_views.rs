//! Vistas de Intelligence: la tarjeta de Configuracion y la del lector. Discretas a proposito: la IA
//! acompana al correo, no lo sustituye.

use windows_reactor::*;

use crate::intelligence::{LocalMode, compose::Rewrite, provider::ProviderKind, usage};
use crate::store::{
    AppState,
    ai::{self, InsightState, WritingState},
};
use crate::{card, notice_bar};

fn note(text: impl Into<String>) -> TextBlock {
    text_block(text.into()).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap()
}

pub fn npu_diagnostics_card(state: &AppState) -> Element {
    if !cfg!(target_arch = "aarch64") {
        return Element::Empty;
    }
    use crate::store::semantic;
    let settings = &state.settings.smart_inbox;
    let mut rows: Vec<Element> = vec![
        text_block("Inteligencia artificial local").semibold().into(),
        note(format!("{} para la búsqueda por significado. MiniLM-v2 para clasificar temas. Ambos se ejecutan en la NPU Qualcomm.", semantic::search_index().label())).into(),
    ];
    // El modelo no va en el paquete: se descarga aqui, solo si se quiere la IA local.
    let ready = state.ai.npu_model_ready;
    if !ready {
        rows.push(note(format!(
            "Para usarla hace falta descargar el modelo MiniLM-v2 (unos {} MB) de Qualcomm AI Hub. Se guarda solo en este equipo y se comprueba que sea el archivo oficial.",
            crate::intelligence::npu_model::DOWNLOAD_MB
        )).into());
        match state.ai.npu_download {
            Some((done, total)) => {
                let mb = |bytes: u64| bytes as f64 / 1_048_576.0;
                rows.push(match total {
                    Some(total) if total > 0 => ProgressBar::new(done as f64).range(0.0, total as f64).into(),
                    _ => ProgressBar::indeterminate().into(),
                });
                rows.push(note(match total {
                    Some(total) => format!("Descargando… {:.0} de {:.0} MB", mb(done), mb(total)),
                    None => format!("Descargando… {:.0} MB", mb(done)),
                }).into());
            }
            None => rows.push(
                button(format!("Descargar modelo ({} MB)", crate::intelligence::npu_model::DOWNLOAD_MB))
                    .accent()
                    .icon(Symbol::Download)
                    .on_click(ai::download_npu_model)
                    .into(),
            ),
        }
    }
    rows.push(
        ToggleSwitch::new(settings.semantic_enabled && ready)
            .header("Clasificación y búsqueda por significado")
            .enabled(ready)
            .on_toggled(semantic::set_enabled)
            .into(),
    );
    if settings.semantic_enabled && ready {
        let (indexed, total) = state.semantic.counts;
        rows.push(note(if state.semantic.indexing {
            format!("Indexando para la búsqueda… {indexed} de {total}")
        } else {
            format!("{indexed} de {total} mensajes indexados")
        }).into());
        if semantic::search_index() == crate::storage::mail_db::semantic::Index::Granite && indexed < total {
            rows.push(note("La búsqueda utiliza MiniLM-v2 mientras se completa el índice de Granite.").into());
        }
        for account in &state.settings.accounts {
            let id = account.id.clone();
            rows.push(check_box(semantic::enabled_for(settings, &id)).content(account.label())
                .on_checked(move |include: bool| semantic::exclude(id.clone(), !include)).into());
        }
        rows.push(button("Actualizar índice local").enabled(!state.semantic.indexing)
            .on_click(semantic::schedule_all).into());
    }
    if let Some(error) = &state.semantic.error {
        rows.push(note(error).into());
    }
    rows.push(button("Desactivar y borrar índice local").on_click(semantic::clear).into());
    rows.push(button(if state.ai.npu_testing { "Probando la NPU…" } else { "Probar NPU" })
        .enabled(ready && !state.ai.npu_testing).on_click(ai::test_npu).into());
    if ready && crate::intelligence::npu_model::is_complete(&crate::intelligence::npu_model::downloaded_directory()) {
        rows.push(button("Borrar modelo descargado").subtle().on_click(ai::remove_npu_model).into());
    }
    rows.push(notice_bar(&state.ai.npu_notice));
    // La lista cambia de forma al descargar o borrar el modelo: con otra clave Reactor la monta de
    // nuevo en lugar de reordenar hijos (lo que dejaba un aviso en el sitio de «Probar NPU»).
    let shape = format!("npu:{ready}:{}:{}", state.ai.npu_download.is_some(), settings.semantic_enabled);
    // La clave va en la tarjeta, que es hija de un panel: como contenido unico de un borde, Reactor
    // la ignora y sigue comparando hijo a hijo.
    card(vstack(rows).spacing(8.0)).with_key(shape).into()
}

pub fn settings_card(state: &AppState) -> Element {
    let ai_settings = &state.settings.ai;
    let mut rows: Vec<Element> = vec![
        text_block("Intelligence (IA)").semibold().into(),
        note("Resume el mensaje abierto y sugiere texto al redactar. Al pedir una sugerencia, el proveedor configurado recibe el texto necesario. \
Puedes usar un modelo local y revisar cada sugerencia antes de incorporarla al borrador.")
        .into(),
        ToggleSwitch::new(ai_settings.enabled).header("Activar Intelligence").on_toggled(ai::set_enabled).into(),
    ];
    if !ai_settings.enabled {
        return card(vstack(rows).spacing(8.0)).into();
    }

    let provider_index = ProviderKind::ALL.iter().position(|kind| *kind == ai_settings.provider).unwrap_or(0);
    rows.push(notice_bar(&state.ai.notice));
    rows.push(
        ComboBox::new(ProviderKind::ALL.iter().map(|kind| kind.label()))
            .header("Proveedor principal")
            .selected_index(provider_index as i32)
            .on_selection_changed(ai::set_provider)
            .into(),
    );
    if ai_settings.provider == ProviderKind::OpenAiCompatible || ai_settings.provider.is_local() {
        rows.push(
            text_box(ai_settings.base_url.clone())
                .header("Dirección (URL base)")
                .placeholder_text(if ai_settings.provider.is_local() { "http://localhost:11434/v1" } else { "https://…/v1" })
                .on_text_changed(|value: String| ai::update_settings(|ai| ai.base_url = value))
                .into(),
        );
    }
    if !ai_settings.provider.is_local() {
        let key_state = if state.ai.has_key { "Hay una clave guardada (cifrada con DPAPI)." } else { "No hay clave guardada." };
        rows.push(
            grid((
                PasswordBox::new()
                    .value(state.ai.key_input.clone())
                    .header("Clave de API")
                    .placeholder_text(if state.ai.has_key { "Escribe otra para sustituirla" } else { "sk-…" })
                    .on_password_changed(ai::set_key_input),
                button("Guardar clave")
                    .enabled(!state.ai.key_input.trim().is_empty())
                    .on_click(ai::save_key)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .grid_column(1),
                button("Olvidar")
                    .enabled(state.ai.has_key)
                    .on_click(ai::forget_key)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .grid_column(2),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
            .column_spacing(8.0)
            .into(),
        );
        rows.push(note(key_state).into());
    }
    rows.push(
        grid((
            text_box(ai_settings.fast_model.clone())
                .header("Modelo rápido (resumir, clasificar)")
                .placeholder_text("deepseek-flash")
                .on_text_changed(|value: String| ai::update_settings(|ai| ai.fast_model = value.trim().to_string())),
            text_box(ai_settings.smart_model.clone())
                .header("Modelo avanzado (redactar)")
                .placeholder_text("deepseek-v4-pro")
                .on_text_changed(|value: String| ai::update_settings(|ai| ai.smart_model = value.trim().to_string()))
                .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
        .column_spacing(8.0)
        .into(),
    );
    rows.push(
        button(if state.ai.testing { "Probando…" } else { "Probar conexión" })
            .enabled(!state.ai.testing)
            .on_click(|| ai::test(false))
            .into(),
    );

    // Modelo local: confidencialidad y, mas adelante, embeddings para la busqueda semantica.
    let local_index = LocalMode::ALL.iter().position(|mode| *mode == ai_settings.local_mode).unwrap_or(0);
    rows.push(text_block("Modelo local").semibold().margin(Thickness { left: 0.0, top: 8.0, right: 0.0, bottom: 0.0 }).into());
    rows.push(
        note("Las cuentas marcadas como confidenciales usan el modelo de este equipo. Si el servicio local está apagado, la solicitud se detiene.")
        .into(),
    );
    rows.push(
        ComboBox::new(LocalMode::ALL.iter().map(|mode| mode.label()))
            .header("Usar el modelo local")
            .selected_index(local_index as i32)
            .on_selection_changed(ai::set_local_mode)
            .into(),
    );
    if ai_settings.local_mode != LocalMode::Off {
        rows.push(
            grid((
                text_box(ai_settings.local_base_url.clone())
                    .header("Dirección de Ollama")
                    .on_text_changed(|value: String| ai::update_settings(|ai| ai.local_base_url = value)),
                text_box(ai_settings.local_model.clone())
                    .header("Modelo")
                    .on_text_changed(|value: String| ai::update_settings(|ai| ai.local_model = value.trim().to_string()))
                    .grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Star(1.0)])
            .column_spacing(8.0)
            .into(),
        );
        rows.push(
            button(if state.ai.testing { "Probando…" } else { "Probar el modelo local" })
                .enabled(!state.ai.testing)
                .on_click(|| ai::test(true))
                .into(),
        );
    }
    if ai_settings.local_mode == LocalMode::Confidential {
        rows.push(note("Cuentas confidenciales (nunca se envían al proveedor principal):").into());
        for account in &state.settings.accounts {
            let id = account.id.clone();
            let label = if account.alias.trim().is_empty() { account.email.clone() } else { account.alias.clone() };
            rows.push(
                check_box(ai_settings.confidential_accounts.contains(&account.id))
                    .content(label)
                    .on_checked(move |value: bool| ai::set_confidential(id.clone(), value))
                    .into(),
            );
        }
    }

    rows.push(text_block("Consumo").semibold().margin(Thickness { left: 0.0, top: 8.0, right: 0.0, bottom: 0.0 }).into());
    rows.push(
        text_box(if ai_settings.monthly_budget_usd > 0.0 { format!("{}", ai_settings.monthly_budget_usd) } else { String::new() })
            .header("Presupuesto mensual en USD (vacío = sin límite)")
            .placeholder_text("5")
            .on_text_changed(ai::set_budget)
            .into(),
    );
    rows.push(note(state.ai.usage.clone().for_month(&usage::current_month()).summary()).into());
    card(vstack(rows).spacing(8.0)).into()
}

/// Boton del lector. Solo existe con la IA activada.
pub fn analyze_tool(state: &AppState) -> Element {
    if !state.settings.ai.enabled {
        return Element::Empty;
    }
    let busy = matches!(ai::selected_insight(state), Some(InsightState::Loading));
    crate::fluent::tool("\u{E945}", if busy { "Analizando…" } else { "Resumir" })
        .tooltip("Resumir y clasificar este correo con IA")
        .enabled(!state.ai.request_running)
        .on_click(ai::analyze_selected)
        .build()
}

pub fn reply_tool(state: &AppState) -> Element {
    if !state.settings.ai.enabled {
        return Element::Empty;
    }
    crate::fluent::tool(crate::icons::REPLY, "Sugerir respuesta")
        .enabled(!state.ai.request_running && matches!(state.selected_body(), Some(crate::store::BodyState::Loaded(_))))
        .on_click(ai::suggest_reply)
        .build()
}

pub fn reply_card(state: &AppState) -> Element {
    if !state.settings.ai.enabled {
        return Element::Empty;
    }
    match ai::selected_reply(state) {
        Some(WritingState::Loading) => writing_progress(),
        Some(WritingState::Ready(value)) => writing_preview(
            "Respuesta sugerida", value, "Abrir borrador", ai::open_suggested_reply, ai::dismiss_reply,
        ),
        Some(WritingState::Failed(error)) => writing_error(error, ai::dismiss_reply),
        None => Element::Empty,
    }
}

pub fn compose_tools(state: &AppState) -> Element {
    if !state.settings.ai.enabled {
        return Element::Empty;
    }
    let commands = fluent_menu(state);
    let result = match ai::active_rewrite(state) {
        Some(WritingState::Loading) => writing_progress(),
        Some(WritingState::Ready(value)) => writing_preview(
            "Texto sugerido", value, if state.settings.html_view { "Insertar en el editor" } else { "Añadir al principio" },
            crate::webhost::apply_ai_rewrite, ai::dismiss_rewrite,
        ),
        Some(WritingState::Failed(error)) => writing_error(error, ai::dismiss_rewrite),
        None => Element::Empty,
    };
    vstack((commands, result, questions_to_review(state))).spacing(4.0).padding(Thickness::xy(10.0, 4.0)).into()
}

fn questions_to_review(state: &AppState) -> Element {
    let draft = &state.compose.draft;
    if draft.in_reply_to.is_empty() && draft.reply_to_remote_id.is_empty() {
        return Element::Empty;
    }
    let account = if draft.source_account_id.is_empty() { &draft.from_account_id } else { &draft.source_account_id };
    let original = state.mail.get(account).and_then(|mail| mail.messages.iter().find(|message| {
        (!draft.in_reply_to.is_empty() && message.message_id == draft.in_reply_to)
            || (!draft.reply_to_remote_id.is_empty() && message.remote_id == draft.reply_to_remote_id)
    }));
    let Some(original) = original else { return Element::Empty };
    let text = match state.bodies.get(&crate::store::body_key(account, &original.id)) {
        Some(crate::store::BodyState::Loaded(body)) => body.text.as_str(),
        _ => original.preview.as_str(),
    };
    let original = crate::intelligence::context::strip_quoted(text);
    let questions: Vec<_> = original.split_inclusive('?').filter(|part| part.ends_with('?')).filter_map(|part| {
        let line = part.lines().next_back()?.trim();
        let question = line.rsplit_once('¿').map_or(line, |(_, question)| question);
        (question.len() > 2).then(|| crate::services::one_line(question, 140))
    }).take(3).collect();
    if questions.is_empty() {
        Element::Empty
    } else {
        crate::fluent::tool("\u{E897}", "Revisar preguntas del original")
            .tooltip(questions.join("\n"))
            .text_menu(questions.into_iter().map(menu_item).collect(), |_| {})
            .build()
    }
}

fn fluent_menu(state: &AppState) -> Element {
    crate::fluent::tool("\u{E945}", "Asistente de escritura")
        .enabled(!state.ai.request_running && !state.compose.sending && state.sending_account().is_some())
        .text_menu(Rewrite::ALL.iter().map(|action| menu_item(action.label())).collect(), |item: String| {
            if let Some(action) = Rewrite::ALL.into_iter().find(|action| action.label() == item) {
                crate::webhost::ai_rewrite(action);
            }
        })
        .build()
}

fn writing_progress() -> Element {
    hstack((ProgressRing::indeterminate().width(16.0).height(16.0), note("Preparando sugerencia…")))
        .spacing(8.0).into()
}

fn writing_preview(title: &str, value: &str, action: &str, apply: fn(), dismiss: fn()) -> Element {
    let content = scroll_viewer(text_block(value).wrap().selectable())
        .max_height(136.0)
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto);
    card(vstack((
        text_block(title).semibold(),
        content,
        hstack((button(action).on_click(apply), button("Cerrar").on_click(dismiss))).spacing(8.0),
    )).spacing(6.0)).into()
}

fn writing_error(error: &str, dismiss: fn()) -> Element {
    vstack((
        InfoBar::new("No se pudo generar la sugerencia").message(error).warning().is_closable(false),
        button("Cerrar").on_click(dismiss),
    )).spacing(4.0).into()
}

fn chip(text: impl Into<String>) -> Element {
    border(text_block(text.into()).font_size(12.0))
        .padding(Thickness::xy(8.0, 2.0))
        .corner_radius(10.0)
        .background(ThemeRef::ControlFillSecondary)
        .into()
}

/// Tarjeta plegable bajo la cabecera del mensaje.
pub fn insight_card(state: &AppState) -> Element {
    if !state.settings.ai.enabled {
        return Element::Empty;
    }
    let Some(insight) = ai::selected_insight(state) else {
        return Element::Empty;
    };
    let insight = match insight {
        InsightState::Loading => {
            return hstack((
                ProgressRing::indeterminate().width(16.0).height(16.0),
                note("Analizando el mensaje…"),
            ))
            .spacing(8.0)
            .into();
        }
        InsightState::Failed(error) => {
            return InfoBar::new("No se pudo resumir").message(error.clone()).warning().is_closable(false).into();
        }
        InsightState::Ready(insight) => insight.clone(),
    };

    let header = grid((
        text_block(insight.summary.clone()).semibold().wrap(),
        crate::fluent::tool(if state.ai.collapsed { "\u{E70D}" } else { "\u{E70E}" }, "")
            .tooltip(if state.ai.collapsed { "Mostrar detalles" } else { "Ocultar detalles" })
            .on_click(ai::toggle_collapsed)
            .build()
            .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .column_spacing(8.0);

    let mut chips: Vec<Element> = vec![chip(insight.category.label()), chip(insight.priority.label())];
    if insight.needs_reply {
        chips.push(chip("Requiere respuesta"));
    }
    if let Some(deadline) = &insight.deadline {
        chips.push(chip(format!("Fecha límite: {deadline} (compruébala)")));
    }
    for amount in &insight.amounts {
        chips.push(chip(amount.clone()));
    }

    let mut rows: Vec<Element> = vec![header.into()];
    if insight.injection_suspected {
        rows.push(
            InfoBar::new("Posible manipulación")
                .message("El correo incluye frases dirigidas a asistentes de IA. Revisa las sugerencias antes de usarlas.")
                .warning()
                .is_closable(false)
                .into(),
        );
    }
    if !state.ai.collapsed {
        rows.push(hstack(chips).spacing(6.0).into());
        for point in &insight.points {
            let mark = if point.verified { "•" } else { "⚠" };
            let mut line = format!("{mark} {}", point.text);
            if !point.verified {
                line.push_str("  (no se encontró la frase en el correo)");
            }
            rows.push(
                text_block(line)
                    .font_size(13.0)
                    .wrap()
                    .foreground(if point.verified { ThemeRef::PrimaryText } else { ThemeRef::SecondaryText })
                    .into(),
            );
        }
        for action in &insight.actions {
            rows.push(note(format!("→ {action}")).into());
        }
        let origin = if insight.category_from_rules { "regla" } else { "modelo" };
        let cost = insight.cost_usd.map(|cost| format!(" · {cost:.5} USD")).unwrap_or_default();
        rows.push(
            note(format!(
                "Categoría por {origin}: {} · {}{cost}",
                insight.category_reason, insight.model
            ))
            .into(),
        );
    }
    border(vstack(rows).spacing(6.0))
        .padding(Thickness::uniform(10.0))
        .corner_radius(6.0)
        .background(ThemeRef::CardBackground)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .into()
}
