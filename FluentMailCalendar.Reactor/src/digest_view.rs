use chrono::{DateTime, Local};
use windows_reactor::*;

use crate::fluent::icons;
use crate::intelligence::DigestSource;
use crate::model::{FolderRole, MailAccount, MailMessage};
use crate::services::{folder_with_role, format_list_date, one_line, sender_display_name};
use crate::store::digest::Metric;
use crate::store::{self, AppState, digest};

const CARD_RADIUS: f64 = 8.0;
const CONTROL_RADIUS: f64 = 4.0;
const FEATURED_MESSAGES: usize = 3;
const CHEVRON_RIGHT: &str = "\u{E76C}";
const CHEVRON_DOWN: &str = "\u{E70D}";
const CHEVRON_UP: &str = "\u{E70E}";
const SPARKLE: &str = "\u{E945}";
const BLUE_WASH: Color = Color { a: 20, r: 0x4F, g: 0x9C, b: 0xF5 };

pub fn pane(state: &AppState) -> Element {
    let now = Local::now();
    let mut replies = 0;
    let mut pending = 0;
    let accounts = state
        .settings
        .accounts
        .iter()
        .map(|account| {
            let overview = digest::account_digest(state, &account.id, now.timestamp());
            replies += overview.replies;
            pending += Metric::ALL.iter().map(|metric| overview.count(*metric)).sum::<usize>();
            account_card(state, account, overview, now)
        })
        .collect::<Vec<_>>();

    scroll_viewer(
        vstack((
            header(state, replies, pending, now),
            source_card(state),
            vstack(accounts).spacing(16.0).with_key("cuentas-resumen"),
        ))
        .spacing(12.0)
        .padding(Thickness::uniform(16.0))
        .max_width(880.0),
    )
    .into()
}

fn header(state: &AppState, replies: usize, total: usize, now: DateTime<Local>) -> Grid {
    // La hora de la cuenta que lleva mas tiempo sin sincronizar: lo demas es al menos igual de reciente.
    let updated = state
        .mail
        .values()
        .filter_map(|mail| mail.synced_at)
        .min()
        .map(|stamp| format!("Actualizado · {}", format_list_date(stamp, now)));
    let syncing = state.mail.values().any(|mail| mail.syncing);
    let update_label = if state.digest.running {
        "Generando resumen…".into()
    } else if syncing {
        "Actualizando el correo…".into()
    } else {
        updated.unwrap_or_else(|| "Bandejas de entrada".into())
    };
    let pending: Element = if replies > 0 {
        let label = if replies == 1 { "1 correo por responder".into() } else { format!("{replies} correos por responder") };
        border(hstack((
            crate::glyph(icons::REPLY, 14.0).foreground(ThemeRef::AccentText).vertical_alignment(VerticalAlignment::Center),
            caption(label).semibold().foreground(ThemeRef::AccentText).wrap(),
        )).spacing(6.0))
        .background(BLUE_WASH)
        .padding(Thickness::xy(8.0, 4.0))
        .corner_radius(10.0)
        .horizontal_alignment(HorizontalAlignment::Left)
        .into()
    } else {
        Element::Empty
    };
    grid((
        vstack((
            title("Resumen de correo")
                .heading_level(AutomationHeadingLevel::Level1)
                .wrap(),
            detail(update_label),
            pending,
        ))
        .spacing(6.0),
        border(crate::fluent::icon_tool(icons::REFRESH, "Actualizar resumen")
            .enabled(!state.digest.running && !syncing).on_click(digest::refresh_now).build())
        .vertical_alignment(VerticalAlignment::Top)
        .grid_column(2),
        hstack((
            if state.digest.undo.is_some() {
                button("Deshacer").subtle().on_click(digest::undo_clear).into()
            } else {
                Element::Empty
            },
            button("Dejar todo a cero").enabled(total > 0).on_click(|| digest::request_clear(None)),
        ))
        .spacing(4.0)
        .vertical_alignment(VerticalAlignment::Top)
        .grid_column(1),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
    .column_spacing(8.0)
    .padding(Thickness::xy(4.0, 4.0))
    .with_key("cabecera-resumen")
}

fn source_card(state: &AppState) -> Border {
    let source = state.settings.ai.digest_source;
    let index = DigestSource::ALL
        .iter()
        .position(|choice| *choice == source)
        .unwrap_or(0);
    let explanation = if source != DigestSource::SmartInbox && !state.settings.ai.enabled {
        "Activa Intelligence en Configuración para generar resúmenes con un modelo."
    } else if source == DigestSource::ConfiguredProvider {
        "El proveedor recibe los asuntos y extractos necesarios. Las cuentas confidenciales usan tu modelo local."
    } else {
        ""
    };
    let hint = if explanation.is_empty() {
        Element::Empty
    } else {
        detail(explanation)
            .margin(Thickness {
                top: 8.0,
                ..Thickness::default()
            })
            .into()
    };
    surface(
        grid((
            crate::glyph(SPARKLE, 16.0)
                .foreground(ThemeRef::AccentText)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness {
                    top: 22.0,
                    ..Thickness::default()
                }),
            vstack((
                ComboBox::new(DigestSource::ALL.iter().map(|item| item.label()))
                    .header("Fuente del resumen")
                    .automation_name("Fuente del resumen")
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .selected_index(index as i32)
                    .on_selection_changed(digest::set_source),
                border(hint).with_key("fuente-aviso"),
            ))
            .grid_column(1),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .column_spacing(12.0),
    )
    .padding(Thickness::xy(12.0, 8.0))
    .with_key("fuente-resumen")
}

fn account_card(
    state: &AppState,
    account: &MailAccount,
    overview: digest::AccountDigest<'_>,
    now: DateTime<Local>,
) -> Element {
    let label = account.label();
    let address = account.from_address();
    let image_id = account.id.clone();
    let address_line = if address.is_empty() || label == address {
        Element::Empty
    } else {
        detail(one_line(address, 80)).into()
    };
    let account_identity = grid((
        border(crate::account_badge(account, 42.0)).vertical_alignment(VerticalAlignment::Center),
        vstack((
            subtitle(one_line(&label, 64))
                .heading_level(AutomationHeadingLevel::Level2)
                .wrap(),
            address_line,
        ))
        .spacing(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(1),
        button("").subtle()
            .icon(Icon::font_family(icons::PICTURE, "Segoe Fluent Icons"))
            .automation_name(format!("Opciones de imagen de {label}"))
            .tooltip("Opciones de imagen de la cuenta")
            .menu_flyout(crate::account_image_items(account))
            .on_item_clicked(move |item: String| crate::account_image_action(&image_id, &item))
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2),
    ))
    .columns([GridLength::Auto, GridLength::Star(1.0), GridLength::Auto])
    .column_spacing(10.0)
    .padding(Thickness::xy(12.0, 10.0));
    let account_mark = crate::account_color(account);
    let account_header = border(account_identity)
        .background(Color { a: 24, ..account_mark })
        .corner_radius(CONTROL_RADIUS)
        .border_brush(Color { a: 72, ..account_mark })
        .border_thickness(Thickness { left: 3.0, ..Thickness::default() });
    let open = state.digest.open.as_ref().filter(|(id, _)| *id == account.id).map(|(_, metric)| *metric);
    let tile = |metric: Metric| metric_tile(account, metric, overview.count(metric), open == Some(metric));
    let stats = grid((
        tile(Metric::Recent),
        tile(Metric::Unread).grid_column(1),
        tile(Metric::Replies).grid_column(2),
        tile(Metric::Review).grid_column(3),
    ))
    .columns([GridLength::Star(1.0); 4])
    .column_spacing(6.0);

    let expanded = state.digest.expanded_accounts.contains(&account.id);
    let remaining = overview.items.len().saturating_sub(FEATURED_MESSAGES);
    let activity = store::activity::ActivityIndex::new(state, &account.id);
    let items = overview
        .items
        .into_iter()
        .take(if expanded { usize::MAX } else { FEATURED_MESSAGES })
        .map(|(group, message)| message_row(account, message, group, now, activity.for_message(message)))
        .collect::<Vec<_>>();
    let messages: Element = if let Some(metric) = open {
        metric_list(state, account, metric, now)
    } else if items.is_empty() {
        detail("No hay correos recientes ni pendientes entre los mensajes descargados.")
            .margin(Thickness::xy(2.0, 4.0)).into()
    } else {
        vstack((
            body_strong("Correos destacados").heading_level(AutomationHeadingLevel::Level3).wrap(),
            vstack(items).spacing(2.0),
        )).spacing(4.0).into()
    };
    let more: Element = if remaining > 0 && open.is_none() {
        let account_id = account.id.clone();
        let action = if expanded {
            "Ver menos".to_string()
        } else if remaining == 1 {
            "Ver 1 correo más".to_string()
        } else {
            format!("Ver {remaining} correos más")
        };
        button(if expanded { action.clone() } else { format!("Ver {remaining} más") })
            .subtle()
            .icon(Icon::font_family(if expanded { CHEVRON_UP } else { CHEVRON_DOWN }, "Segoe Fluent Icons"))
            .automation_name(format!("{action} · {label}"))
            .on_click(move || digest::toggle_account_messages(&account_id))
            .horizontal_alignment(HorizontalAlignment::Left)
            .into()
    } else {
        Element::Empty
    };
    let inbox: Element = state
        .mail
        .get(&account.id)
        .and_then(|mail| folder_with_role(&mail.folders, FolderRole::Inbox))
        .map_or(Element::Empty, |folder| {
            let (id, folder) = (account.id.clone(), folder.id.clone());
            button("Abrir bandeja")
                .icon(Icon::font_family(icons::FOLDER, "Segoe Fluent Icons"))
                .automation_name(format!("Abrir bandeja de {label}"))
                .on_click(move || store::select_folder(&id, &folder))
                .horizontal_alignment(HorizontalAlignment::Left)
                .into()
        });
    let footer = hstack((inbox, more)).spacing(6.0);
    let problem: Element = match state.mail.get(&account.id).and_then(|mail| mail.error.as_ref()) {
        Some(error) => InfoBar::new("Sin actualizar").message(error.clone()).warning().is_closable(false).into(),
        None => Element::Empty,
    };
    surface(
        vstack((
            account_header,
            border(problem).with_key("error-cuenta"),
            stats,
            border(generated_note(state, account)).with_key("resultado-modelo"),
            border(messages).with_key("mensajes-cuenta"),
            crate::divider(),
            footer,
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(12.0))
    .with_key(format!("resumen-{}", account.id))
    .into()
}

fn generated_note(state: &AppState, account: &MailAccount) -> Element {
    if state.settings.ai.digest_source == DigestSource::SmartInbox || !state.settings.ai.enabled {
        return Element::Empty;
    }
    match state.digest.generated.get(&account.id) {
        Some(Ok(summary)) => border(
            vstack((
                hstack((
                    crate::glyph(SPARKLE, 16.0).foreground(ThemeRef::AccentText),
                    body_strong(&summary.source),
                ))
                .spacing(8.0),
                body(&summary.text).wrap().selectable(),
            ))
            .spacing(4.0),
        )
        .background(ThemeRef::ControlFillSecondary)
        .corner_radius(CONTROL_RADIUS)
        .padding(Thickness::uniform(12.0))
        .into(),
        Some(Err(error)) => InfoBar::new("Resumen no disponible")
            .message(error.clone())
            .warning()
            .is_closable(false)
            .into(),
        None if state.digest.running => hstack((
            ProgressRing::indeterminate().width(16.0).height(16.0),
            detail("Preparando resumen…").accessibility_live_setting(AutomationLiveSetting::Polite),
        ))
        .spacing(8.0)
        .padding(Thickness::xy(4.0, 8.0))
        .into(),
        None => Element::Empty,
    }
}

fn message_row(
    account: &MailAccount,
    message: &MailMessage,
    group: &str,
    now: DateTime<Local>,
    activity: store::activity::MessageActivity,
) -> Element {
    let (icon, priority) = match group {
        "Por responder" => (icons::REPLY, true),
        "Últimas 24 h" | "Sin leer" => (icons::MAIL, false),
        _ => (icons::INFO, false),
    };
    let subject = one_line(&message.subject, 84);
    let sender = one_line(&sender_display_name(&message.sender), 36);
    let (account, folder, id) = (
        account.id.clone(),
        message.display_folder().to_string(),
        message.id.clone(),
    );
    let key = store::body_key(&account, &id);
    let mut label = format!("{subject} · {sender} · {group}");
    for (visible, status) in [(activity.answered, "Respondido"), (activity.forwarded, "Reenviado"),
        (activity.draft || activity.has_draft, "Borrador")]
    {
        if visible {
            label.push_str(" · ");
            label.push_str(status);
        }
    }
    let date = if message.date_epoch > 0 {
        format_list_date(message.date_epoch, now)
    } else {
        String::new()
    };
    let title = body(subject)
        .wrap()
        .font_weight(if message.unread { 600 } else { 400 });
    let visual = grid((
        border(crate::glyph(icon, 16.0)
            .foreground(if priority { ThemeRef::AccentText } else { ThemeRef::SecondaryText })
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center))
            .width(28.0)
            .height(28.0)
            .corner_radius(CONTROL_RADIUS)
            .background(if priority { BrushBinding::from(BLUE_WASH) } else { ThemeRef::ControlFillSecondary.into() })
            .vertical_alignment(VerticalAlignment::Center),
        vstack((title, detail(format!("{sender} · {group}"))))
            .spacing(2.0)
            .grid_column(1),
        hstack(crate::message_activity_icons(activity).chain(std::iter::once(detail(date).into())).collect::<Vec<_>>())
            .spacing(6.0)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(2),
        crate::glyph(CHEVRON_RIGHT, 10.0)
            .foreground(ThemeRef::SecondaryText)
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(3),
    ))
    .columns([
        GridLength::Auto,
        GridLength::Star(1.0),
        GridLength::Auto,
        GridLength::Auto,
    ])
    .column_spacing(8.0)
    .padding(Thickness::xy(8.0, 6.0))
    .min_height(44.0);
    let hit = button("")
        .subtle()
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .vertical_alignment(VerticalAlignment::Stretch)
        .automation_name(label.clone())
        .tooltip(label)
        .on_click(move || store::open_search_result(account.clone(), folder.clone(), id.clone()));
    grid((visual, hit)).with_key(key).into()
}

fn surface(content: impl Into<Element>) -> Border {
    border(content)
        .corner_radius(CARD_RADIUS)
        .background(ThemeRef::CardBackground)
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
}

fn detail(text: impl Into<String>) -> TextBlock {
    caption(text).foreground(ThemeRef::SecondaryText).wrap()
}

/// Un contador que se pulsa para ver sus correos.
fn metric_tile(account: &MailAccount, metric: Metric, value: usize, open: bool) -> Grid {
    let priority = metric == Metric::Replies && value > 0;
    let icon = metric_icon(metric);
    let count = subtitle(value.to_string()).foreground(if priority { ThemeRef::AccentText } else { ThemeRef::PrimaryText });
    let mark = crate::glyph(icon, 14.0)
        .foreground(if priority || open { ThemeRef::AccentText } else { ThemeRef::SecondaryText });
    let name = format!("{}: {value}. {} · {}", metric.label(), if open { "Ocultar los correos" } else { "Ver los correos" }, account.label());
    let id = account.id.clone();
    let key = format!("contador:{metric:?}:{open}:{priority}");
    grid((
        border(vstack((mark, count, detail(metric.label()))).spacing(2.0))
            .background(if priority { BrushBinding::from(BLUE_WASH) } else { ThemeRef::ControlFillSecondary.into() })
            .border_brush(if open { ThemeRef::Accent } else { ThemeRef::CardStroke })
            .border_thickness(Thickness::uniform(1.0))
            .corner_radius(CONTROL_RADIUS)
            .padding(Thickness::uniform(8.0)),
        button("")
            .subtle()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch)
            .automation_name(name.clone())
            .tooltip(name)
            .on_click(move || digest::toggle_metric(&id, metric)),
    ))
    .with_key(key)
}

fn metric_icon(metric: Metric) -> &'static str {
    match metric {
        Metric::Recent => icons::CALENDAR,
        Metric::Unread => icons::MAIL,
        Metric::Replies => icons::REPLY,
        Metric::Review => icons::SELECT,
    }
}

/// Los correos de un contador, con lo necesario para irlos quitando o dejarlo a cero.
fn metric_list(state: &AppState, account: &MailAccount, metric: Metric, now: DateTime<Local>) -> Element {
    let messages = digest::metric_messages(state, &account.id, metric, now.timestamp());
    let total = messages.len();
    let heading = body_strong(format!("{} · {total}", metric.label()))
        .heading_level(AutomationHeadingLevel::Level3)
        .vertical_alignment(VerticalAlignment::Center);
    if total == 0 {
        return vstack((heading, detail("Nada pendiente aquí."))).spacing(4.0).into();
    }
    let activity = store::activity::ActivityIndex::new(state, &account.id);
    let (remove, all) = if metric == Metric::Unread {
        ("Marcar como leído", "Marcar todos como leídos")
    } else {
        ("Quitar del resumen", "Dejar a cero")
    };
    let rows: Vec<Element> = messages
        .iter()
        .take(state.digest.shown)
        .map(|message| {
            let (id, message_id) = (account.id.clone(), message.id.clone());
            grid((
                message_row(account, message, metric.label(), now, activity.for_message(message)),
                border(crate::fluent::icon_tool("\u{E73E}", remove).on_click(move || digest::dismiss(&id, &message_id, metric)).build())
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1),
            ))
            .columns([GridLength::Star(1.0), GridLength::Auto])
            .with_key(format!("pendiente:{}", message.id))
            .into()
        })
        .collect();
    let more: Element = if total > state.digest.shown {
        button(format!("Ver más ({})", total - state.digest.shown)).subtle().on_click(digest::show_more).into()
    } else {
        Element::Empty
    };
    let scope = Some((account.id.clone(), metric));
    vstack((
        grid((
            heading,
            button(all).on_click(move || digest::request_clear(scope.clone())).grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto]),
        vstack(rows).spacing(2.0),
        more,
    ))
    .spacing(6.0)
    .into()
}

pub fn clear_dialog(state: &AppState) -> Element {
    let now = Local::now().timestamp();
    let scope = state.digest.confirm.as_ref();
    let accounts: Vec<&MailAccount> = state
        .settings
        .accounts
        .iter()
        .filter(|account| scope.is_some_and(|scope| scope.as_ref().is_none_or(|(id, _)| *id == account.id)))
        .collect();
    let mut unread = 0;
    let mut pending_download = false;
    for account in &accounts {
        let here = digest::metric_messages(state, &account.id, Metric::Unread, now).len();
        let there = state.mail.get(&account.id).and_then(|mail| folder_with_role(&mail.folders, FolderRole::Inbox)).map_or(0, |folder| folder.unread);
        unread += here;
        pending_download |= there as usize > here;
    }
    let what = match unread {
        0 => "No hay correos sin leer".to_string(),
        1 => "Se marcará 1 correo como leído, también en el servidor".to_string(),
        count => format!("Se marcarán {count} correos como leídos, también en el servidor"),
    };
    let rest = if scope.is_some_and(Option::is_none) { ", y los demás contadores de todas las cuentas empezarán de cero" } else { "" };
    let older = if pending_download { " Los correos antiguos que aún no se han descargado seguirán sin leer." } else { "" };
    ContentDialog::new(if scope.is_some_and(Option::is_none) { "¿Dejar el resumen a cero?" } else { "¿Marcar todos como leídos?" })
        .content(format!("{what}{rest}. No se borra ni se mueve ningún correo.{older}"))
        .primary_button_text(if scope.is_some_and(Option::is_none) { "Dejar a cero" } else { "Marcar como leídos" })
        .close_button_text("Cancelar")
        .is_open(scope.is_some())
        .on_closed(|result: ContentDialogResult| digest::close_clear_dialog(matches!(result, ContentDialogResult::Primary)))
        .into()
}
