//! Formulario para cambiar un evento, pregunta antes de borrarlo y respuesta a las invitaciones, en
//! el calendario y en el lector de correo.

use super::*;
use crate::model::{EventAttendee, EventResponse, EventScope, Invitation};
use crate::planner;
use crate::store::calendar as cal;
use crate::store::event_edit::{self, EventEditor};

fn secondary(text: impl Into<String>) -> TextBlock {
    text_block(text).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap()
}

fn guests_text(count: usize) -> String {
    if count == 1 { "1 invitado".to_string() } else { format!("{count} invitados") }
}

fn consent_button(state: &AppState, account_id: &str) -> Element {
    if state.cal.needs_consent.as_deref() == Some(account_id) {
        button("Permitir cambiar el calendario").icon(Symbol::Permissions).automation_name("Permitir cambiar el calendario").on_click(cal::allow_calendar_writes).into()
    } else {
        Element::Empty
    }
}

/// Lo que se puede hacer con el evento elegido. Siempre los mismos huecos: Reactor los empareja por
/// posicion.
pub fn event_actions(state: &AppState, event: &CalendarEvent) -> Element {
    let idle = !state.cal.working;
    let answer: Element = if event.can_respond {
        let status = match EventResponse::from_id(&event.my_response) {
            Some(response) => format!("Has {}. Puedes cambiar de idea.", response.done()),
            None => "Te han invitado. ¿Vas a ir?".to_string(),
        };
        let note = if event.recurring { format!("{status} La respuesta vale para toda la serie.") } else { status };
        let target = event.clone();
        vstack((
            text_block(note).font_size(12.5).wrap(),
            answer_buttons(&event.my_response, idle, move |response| event_edit::respond(&target, response)),
        ))
        .spacing(6.0)
        .with_key(format!("respuesta:{}:{idle}", event.my_response))
        .into()
    } else {
        Element::Empty
    };
    let edit: Element = if state.can_edit(event) {
        let target = event.clone();
        button("Editar").icon(Symbol::Edit).automation_name("Editar").enabled(idle).on_click(move || event_edit::edit_event(&target)).into()
    } else {
        Element::Empty
    };
    let delete: Element = if state.can_delete(event) {
        let target = event.clone();
        button("Borrar").icon(Symbol::Delete).automation_name("Borrar").enabled(idle).on_click(move || event_edit::ask_delete(&target)).into()
    } else {
        Element::Empty
    };
    vstack((
        notice_bar(&state.cal.event_notice),
        consent_button(state, &event.account_id),
        answer,
        hstack((edit, delete)).spacing(8.0),
    ))
    .spacing(8.0)
    .into()
}

/// Aceptar, quizá y rechazar; lo ya contestado queda marcado y no se puede repetir.
fn answer_buttons(current: &str, enabled: bool, answer: impl Fn(EventResponse) + Clone + 'static) -> Element {
    let buttons: Vec<Element> = EventResponse::ALL
        .into_iter()
        .map(|response| {
            let chosen = current == response.id();
            let answer = answer.clone();
            let label = if chosen { format!("✓ {}", response.button()) } else { response.button().to_string() };
            let item = button(label).enabled(enabled && !chosen);
            let item = if response == EventResponse::Accept && current.is_empty() { item.accent() } else { item };
            item.on_click(move || answer(response)).into()
        })
        .collect();
    hstack(buttons).spacing(6.0).into()
}

/// Pregunta antes de borrar. En una serie se elige que parte.
pub fn delete_dialog(state: &AppState) -> Element {
    let event = state.cal.confirm_delete.as_ref();
    let series = event.is_some_and(|event| event.recurring);
    let mut text = String::new();
    if let Some(event) = event {
        text = format!("«{}» se borrará del calendario. No se puede deshacer desde Pulse Mail.", event.title);
        let count = event_edit::guest_count(event);
        if event.can_edit && !event.cancelled && count > 0 {
            text.push_str(&format!("\n\nTu calendario avisará de la anulación a {}.", guests_text(count)));
        }
    }
    ContentDialog::new(if series { "¿Borrar una cita de la serie?" } else { "¿Borrar el evento?" })
        .content(text)
        .primary_button_text(if series { "Solo esta" } else { "Borrar" })
        .secondary_button_text(if series { "Toda la serie" } else { "" })
        .close_button_text("Cancelar")
        .is_open(event.is_some())
        .on_closed(|result: ContentDialogResult| {
            event_edit::close_delete(match result {
                ContentDialogResult::Primary => Some(EventScope::One),
                ContentDialogResult::Secondary => Some(EventScope::Series),
                ContentDialogResult::None => None,
            })
        })
        .into()
}

pub fn event_form(state: &AppState, editor: &EventEditor) -> Element {
    let ready = !editor.saving;
    let event = &editor.event;
    let field = |label: &str, value: &str, set: fn(&mut EventEditor, String)| {
        text_box(value.to_string())
            .header(label)
            .enabled(ready)
            .on_text_changed(move |text: String| event_edit::update_editor(|editor| set(editor, text)))
    };
    let scope: Element = if event.recurring {
        vstack((
            check_box(editor.series)
                .content("Cambiar toda la serie")
                .enabled(ready)
                .on_checked(|on: bool| event_edit::update_editor(|editor| editor.series = on)),
            secondary(if editor.series {
                "En la serie entera se cambian el título y el lugar. La fecha y la hora, cita a cita."
            } else {
                "Solo cambiará esta cita; las demás de la serie se quedan como están."
            }),
        ))
        .spacing(2.0)
        .into()
    } else {
        Element::Empty
    };
    let when: Element = if editor.series {
        Element::Empty
    } else {
        let row = |day: TextBox, time: TextBox| -> Element {
            // El hueco de la hora no desaparece: la fila siempre tiene dos columnas.
            let time: Element = if editor.all_day { Element::Empty } else { time.into() };
            grid((day, border(time).grid_column(1)))
                .columns([GridLength::Star(3.0), GridLength::Star(2.0)])
                .column_spacing(8.0)
                .into()
        };
        vstack((
            check_box(editor.all_day)
                .content("Todo el día")
                .enabled(ready)
                .on_checked(|on: bool| event_edit::update_editor(|editor| editor.all_day = on)),
            row(
                field("Empieza", &editor.start_day, |editor, text| editor.start_day = text),
                field("Hora", &editor.start_time, |editor, text| editor.start_time = text),
            ),
            hstack((
                button("Día anterior").subtle().enabled(ready).on_click(|| event_edit::update_editor(|editor| editor.shift_days(-1))),
                button("Día siguiente").subtle().enabled(ready).on_click(|| event_edit::update_editor(|editor| editor.shift_days(1))),
            ))
            .spacing(4.0),
            row(
                field("Termina", &editor.end_day, |editor, text| editor.end_day = text),
                field("Hora", &editor.end_time, |editor, text| editor.end_time = text),
            ),
        ))
        .spacing(8.0)
        .with_key(format!("cuando:{}", editor.all_day))
        .into()
    };
    let (added, removed) = editor.guest_changes();
    let mut notices = Vec::new();
    if !added.is_empty() {
        notices.push(format!("invitará a {}", names(&added)));
    }
    if !removed.is_empty() {
        notices.push(format!("avisará de la anulación a {}", names(&removed)));
    }
    let staying = event_edit::guest_count(event).saturating_sub(removed.len());
    if staying > 0 {
        notices.push(format!("avisará del cambio a {}", guests_text(staying)));
    }
    let warning: Element = if notices.is_empty() {
        Element::Empty
    } else {
        secondary(format!("Al guardar, tu calendario {}.", notices.join(" y "))).into()
    };
    let error = editor.error.clone().map(|text| Notice::new(Severity::Error, text));
    vstack((
        text_block("Editar evento").font_size(20.0).semibold(),
        scope,
        field("Título", &editor.title, |editor, text| editor.title = text),
        border(when),
        field("Lugar", &editor.location, |editor, text| editor.location = text),
        guests_field(state, editor),
        warning,
        notice_bar(&error),
        consent_button(state, &event.account_id),
        hstack((
            button(if editor.saving { "Guardando…" } else { "Guardar" }).accent().enabled(ready).on_click(event_edit::save_edit),
            button("Cancelar").enabled(ready).on_click(event_edit::cancel_edit),
        ))
        .spacing(8.0),
    ))
    .spacing(12.0)
    .with_key(format!("editar:{}:{}", event.key(), editor.series))
    .into()
}

fn names(people: &[&EventAttendee]) -> String {
    match people {
        [one] => if one.name.is_empty() { one.email.clone() } else { one.name.clone() },
        many => guests_text(many.len()),
    }
}

/// Lista de invitados con su aspa y una caja para añadir mas.
fn guests_field(state: &AppState, editor: &EventEditor) -> Element {
    if editor.event.account_id.is_empty() {
        return Element::Empty;
    }
    let ready = !editor.saving;
    let organizer = &editor.event.organizer_email;
    let rows: Vec<Element> = editor
        .guests
        .iter()
        .map(|guest| {
            let own = guest.response == "organizer" || (!organizer.is_empty() && guest.email.eq_ignore_ascii_case(organizer));
            let label = if guest.name.is_empty() { guest.email.clone() } else { guest.name.clone() };
            let email = guest.email.clone();
            let remove: Element = if own {
                secondary("Organiza").into()
            } else {
                button("")
                    .icon(Symbol::Cancel)
                    .automation_name(format!("Quitar a {label}"))
                    .subtle()
                    .enabled(ready)
                    .on_click(move || event_edit::update_editor(|editor| editor.guests.retain(|guest| guest.email != email)))
                    .into()
            };
            grid((
                line(one_line(&label, 40)).font_size(13.0).vertical_alignment(VerticalAlignment::Center),
                border(remove).vertical_alignment(VerticalAlignment::Center).grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .tooltip(guest.email.clone())
            .with_key(format!("invitado:{}", guest.email))
            .into()
        })
        .collect();
    let set = |text: String| event_edit::update_editor(|editor| editor.new_guests = text);
    vstack((
        text_block("Invitados").font_size(14.0),
        vstack(rows).spacing(2.0),
        auto_suggest_box(editor.new_guests.clone())
            .placeholder_text("Nombre o dirección")
            .items(crate::address_suggestions(state, &editor.new_guests))
            .enabled(ready)
            .on_text_changed(set)
            .on_suggestion_chosen(|item: String| {
                event_edit::update_editor(|editor| editor.new_guests = item);
                event_edit::invite();
            })
            .on_query_submitted(|_: String| event_edit::invite()),
        button("Invitar").icon(Symbol::Add).automation_name("Invitar").enabled(ready && !editor.new_guests.trim().is_empty()).on_click(event_edit::invite),
    ))
    .spacing(6.0)
    .into()
}

/// Pregunta tras arrastrar una cita con invitados.
pub fn move_dialog(state: &AppState) -> Element {
    let job = state.cal.confirm_move.as_ref();
    let text = job.map_or_else(String::new, |job| {
        let when = if job.to.all_day { String::new() } else { format!(" a las {}", job.to.start.format("%H:%M")) };
        format!(
            "«{}» pasará al {}{when}. Tu calendario avisará del cambio a {}.{}",
            job.event.title,
            planner::short_date(job.to.start.date()),
            guests_text(event_edit::guest_count(&job.event)),
            if job.event.recurring { "\n\nEl resto de la serie sigue igual." } else { "" }
        )
    });
    ContentDialog::new("¿Mover la cita?")
        .content(text)
        .primary_button_text("Mover y avisar")
        .close_button_text("Cancelar")
        .is_open(job.is_some())
        .on_closed(|result: ContentDialogResult| event_edit::close_move(result == ContentDialogResult::Primary))
        .into()
}

/// Resultado de lo ultimo que se ha movido o importado.
pub fn banner(state: &AppState) -> Element {
    let Some(banner) = &state.cal.banner else { return Element::Empty };
    let bar = match banner.notice.severity {
        Severity::Info => InfoBar::new("").informational(),
        Severity::Success => InfoBar::new("").success(),
        Severity::Warning => InfoBar::new("").warning(),
        Severity::Error => InfoBar::new("").error(),
    };
    let undo: Element = if banner.undo.is_some() {
        button("Deshacer").on_click(event_edit::undo_move).vertical_alignment(VerticalAlignment::Center).into()
    } else {
        Element::Empty
    };
    grid((
        bar.message(banner.notice.text.clone()).is_closable(true).on_closed(event_edit::dismiss_banner),
        border(undo).grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto])
    .column_spacing(8.0)
    .with_key(format!("resultado:{}", banner.notice.text))
    .into()
}

/// Lo que trae un archivo `.ics`, antes de copiarlo.
pub fn import_card(state: &AppState) -> Element {
    const SHOWN: usize = 5;
    let Some(import) = &state.cal.import else { return Element::Empty };
    let total = import.events.len();
    let mut rows: Vec<Element> = import
        .events
        .iter()
        .take(SHOWN)
        .filter_map(|item| Some((item, item.events.first()?)))
        .map(|(item, event)| {
            let mut when = planner::agenda_label(event.start.date(), crate::pim_views::today());
            if !event.all_day {
                when.push_str(&format!(" · {}", event.start.format("%H:%M")));
            }
            if let Some(rule) = &event.recurrence {
                when.push_str(&format!(" · {}", crate::quick_add::recurrence_text(rule)));
            } else if item.loose {
                when.push_str(" · se repite");
            }
            grid((line(one_line(&event.title, 60)).font_size(13.0), line(when).font_size(12.0).foreground(ThemeRef::SecondaryText).grid_column(1)))
                .columns([GridLength::Star(1.0), GridLength::Auto])
                .column_spacing(12.0)
                .into()
        })
        .collect();
    if total > SHOWN {
        rows.push(secondary(format!("y {} más", total - SHOWN)).into());
    }
    let calendars = state.writable_calendars();
    let keys: Vec<String> = calendars.iter().map(|calendar| calendar.key()).collect();
    let labels: Vec<String> = calendars
        .iter()
        .map(|calendar| match state.settings.accounts.iter().find(|account| account.id == calendar.account_id) {
            Some(account) => format!("{} · {}", calendar.name, account.label()),
            None => calendar.name.clone(),
        })
        .collect();
    let index = keys.iter().position(|key| *key == import.target).unwrap_or(0);
    let is_caldav = calendars
        .get(index)
        .and_then(|calendar| state.settings.accounts.iter().find(|account| account.id == calendar.account_id))
        .is_some_and(|account| connectors::calendar_backend(account) == Some(connectors::Backend::CalDav));
    let mut note = "Se copian sin invitados: no se avisa a nadie. Las citas que ya estén no se repiten.".to_string();
    let loose = import.events.iter().filter(|item| item.loose).count();
    if loose > 0 && !is_caldav {
        let what = if loose == 1 { "Una serie tiene".to_string() } else { format!("{loose} series tienen") };
        note.push_str(&format!(" {what} una repetición que este calendario no admite: se copiará el próximo año, cita a cita."));
    }
    let idle = import.done.is_none();
    let action = match import.done {
        Some(done) => format!("Importando {done} de {total}…"),
        None if total == 1 => "Importar 1 cita".to_string(),
        None => format!("Importar {total} citas"),
    };
    card(
        vstack((
            text_block(format!("Importar «{}»", import.file)).semibold().wrap(),
            vstack(rows).spacing(2.0),
            ComboBox::new(labels.iter().map(String::as_str))
                .header("Calendario")
                .selected_index(index as i32)
                .enabled(idle)
                .on_selection_changed(move |selected: i32| {
                    if let Some(key) = usize::try_from(selected).ok().and_then(|index| keys.get(index)) {
                        crate::store::ics::set_target(key);
                    }
                }),
            secondary(note),
            hstack((
                button(action).accent().enabled(idle).on_click(crate::store::ics::run),
                button("Cancelar").enabled(idle).on_click(crate::store::ics::cancel),
            ))
            .spacing(8.0),
        ))
        .spacing(8.0),
    )
    .with_key(format!("importar:{}:{total}:{idle}", import.file))
    .into()
}

/// «Lunes 14 dic · 9:00 – 10:30».
pub fn invitation_when(invitation: &Invitation) -> String {
    let event = CalendarEvent {
        start_epoch: invitation.start_epoch,
        end_epoch: invitation.end_epoch,
        all_day: invitation.all_day,
        ..CalendarEvent::default()
    };
    let Some(day) = invitation.start_epoch.and_then(planner::local_date) else {
        return "Fecha no disponible".to_string();
    };
    let text = format!("{} · {}", planner::agenda_label(day, crate::pim_views::today()), planner::time_span(&event));
    if invitation.recurring { format!("{text} · se repite") } else { text }
}

/// Tarjeta del lector cuando el correo trae una cita.
pub fn invitation_card(state: &AppState, account_id: &str, message: &MailMessage) -> Element {
    let key = store::body_key(account_id, &message.id);
    let Some(BodyState::Loaded(body)) = state.bodies.get(&key) else { return Element::Empty };
    let Some(invitation) = &body.invitation else { return Element::Empty };
    let Some(account) = state.settings.accounts.iter().find(|account| account.id == account_id) else { return Element::Empty };
    let refusal = state.invitation_refusal(account, message, invitation);
    let organizer = if invitation.organizer.is_empty() || invitation.organizer.eq_ignore_ascii_case(&invitation.organizer_email) {
        invitation.organizer_email.clone()
    } else {
        format!("{} ({})", invitation.organizer, invitation.organizer_email)
    };
    let place = if invitation.location.trim().is_empty() { String::new() } else { format!(" · {}", one_line(&invitation.location, 60)) };
    let idle = !state.cal.working;
    let answer: Element = match refusal {
        Some(reason) => secondary(reason).into(),
        None => {
            let (account_id, message_id) = (account_id.to_string(), message.id.clone());
            answer_buttons(&invitation.response, idle, move |response| event_edit::answer_mail(&account_id, &message_id, response))
        }
    };
    let status = match EventResponse::from_id(&invitation.response) {
        Some(response) if refusal.is_none() => format!("Has {}. ", response.done()),
        _ => String::new(),
    };
    let title = if invitation.cancelled { format!("Cita anulada: {}", invitation.title) } else { invitation.title.clone() };
    card(
        vstack((
            grid((
                glyph(icons::CALENDAR, 16.0).vertical_alignment(VerticalAlignment::Top),
                vstack((
                    text_block(title).semibold().wrap(),
                    text_block(format!("{}{place}", invitation_when(invitation))).font_size(12.5).wrap(),
                    secondary(format!("{status}La respuesta le llega a {organizer}.")),
                ))
                .spacing(2.0)
                .grid_column(1),
            ))
            .columns([GridLength::Pixel(22.0), GridLength::Star(1.0)])
            .column_spacing(8.0),
            border(answer).margin(Thickness { left: 30.0, top: 0.0, right: 0.0, bottom: 0.0 }),
            consent_button(state, account_id),
        ))
        .spacing(8.0),
    )
    // Al contestar o al bloquearse cambian los botones: se monta de nuevo.
    .with_key(format!("invitacion:{key}:{}:{idle}:{}", invitation.response, refusal.is_some()))
    .into()
}
