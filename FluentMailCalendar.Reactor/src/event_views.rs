//! Formulario para cambiar un evento, pregunta antes de borrarlo y respuesta a las invitaciones, en
//! el calendario y en el lector de correo.

use super::*;
use crate::model::{EventResponse, EventScope, Invitation};
use crate::planner;
use crate::store::calendar as cal;
use crate::store::event_edit::{self, EventEditor};

fn secondary(text: impl Into<String>) -> TextBlock {
    text_block(text).font_size(12.0).foreground(ThemeRef::SecondaryText).wrap()
}

/// Invitados que recibiran un aviso si el evento cambia: quien lo organiza no se avisa a si mismo.
fn guests(event: &CalendarEvent) -> usize {
    event
        .attendees
        .iter()
        .filter(|person| person.kind != "resource" && person.response != "organizer" && !person.email.eq_ignore_ascii_case(&event.organizer_email))
        .count()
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
        let count = guests(event);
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
    let count = guests(event);
    let warning: Element = if count > 0 {
        secondary(format!("Al guardar, tu calendario avisará del cambio a {}.", guests_text(count))).into()
    } else {
        Element::Empty
    };
    let error = editor.error.clone().map(|text| Notice::new(Severity::Error, text));
    vstack((
        text_block("Editar evento").font_size(20.0).semibold(),
        scope,
        field("Título", &editor.title, |editor, text| editor.title = text),
        border(when),
        field("Lugar", &editor.location, |editor, text| editor.location = text),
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
