//! Calendario: columna lateral con alta rapida, mini mes, lista de proximos y calendarios; vistas
//! de dia, semana, mes y año; y panel de detalle del evento elegido.

use super::*;
use crate::calendar_drag::{self, Board, Place};
use crate::model::{CalendarInfo, EventAttendee};
use crate::pim_views::{all_tasks, day_number, side_panel, tint, today};
use crate::planner::{self, AgendaItem, CalendarMode, DaySlot};
use crate::quick_add::{self, EntryKind};
use crate::store::calendar::{self as cal, QuickTarget};
use chrono::{Datelike, Duration, NaiveDate, Timelike};

const NOW_RED: Color = Color { a: 255, r: 0xD1, g: 0x34, b: 0x38 };
const WHITE: Color = Color { a: 255, r: 0xFF, g: 0xFF, b: 0xFF };
const TASK_GREEN: Color = Color { a: 255, r: 0x0E, g: 0x7A, b: 0x0D };
const LOCAL_PURPLE: Color = Color { a: 255, r: 0x87, g: 0x64, b: 0xB8 };
/// Fondo del dia elegido. Explicito: un fondo de tema no se repinta al cambiar de estado.
const SELECTED_DAY: Color = Color { a: 46, r: 0x0F, g: 0x6C, b: 0xBD };
const HOUR_LABEL_WIDTH: f64 = 52.0;
const SIDEBAR_WIDTH: f64 = 304.0;
const DETAIL_WIDTH: f64 = 340.0;
/// Hueco a la derecha de lo que se desplaza: la barra se dibuja encima del contenido.
const SCROLL_LANE: f64 = 16.0;

/// Tarea con fecha y la cuenta a la que pertenece.
type DatedTask = (String, TaskItem);

fn hex(text: &str, fallback: Color) -> Color {
    parse_hex_color(text).map_or(fallback, |(r, g, b)| Color { a: 255, r, g, b })
}

fn event_color(state: &AppState, event: &CalendarEvent) -> Color {
    if event.account_id.is_empty() {
        return LOCAL_PURPLE;
    }
    hex(&state.calendar_color(&event.account_id, &event.calendar_id), LOCAL_PURPLE)
}

fn calendar_info_color(state: &AppState, calendar: &CalendarInfo) -> Color {
    hex(&state.calendar_color(&calendar.account_id, &calendar.id), LOCAL_PURPLE)
}

fn dot(color: Color, size: f64) -> Element {
    border(Element::Empty).width(size).height(size).corner_radius(size / 2.0).background(color).into()
}

/// Tareas con fecha que se dibujan en el calendario, salvo que se hayan ocultado.
fn calendar_tasks(state: &AppState) -> Vec<DatedTask> {
    if state.calendar_hide_tasks {
        return Vec::new();
    }
    all_tasks(state).into_iter().filter(|(_, _, task)| task.due.is_some()).map(|(account, _, task)| (account, task)).collect()
}

fn tasks_on(tasks: &[DatedTask], day: NaiveDate) -> Vec<&DatedTask> {
    let mut found: Vec<&DatedTask> = tasks.iter().filter(|(_, task)| task.due == Some(day)).collect();
    found.sort_by_key(|(_, task)| task.completed);
    found
}

fn task_color(task: &TaskItem) -> Color {
    match task.due {
        Some(due) if due < today() && !task.completed => NOW_RED,
        _ => TASK_GREEN,
    }
}

/// Tarea en el calendario: circulo y titulo. Si `tappable`, el circulo la completa.
fn task_chip(account_id: &str, task: &TaskItem, tappable: bool) -> Element {
    let color = task_color(task);
    let title = line(task.title.clone()).font_size(11.5);
    let chip = border(
        grid((
            glyph(if task.completed { "\u{EC61}" } else { "\u{EA3A}" }, 12.0).foreground(color),
            if task.completed { title.foreground(ThemeRef::TertiaryText) } else { title }.grid_column(1),
        ))
        .columns([GridLength::Auto, GridLength::Star(1.0)])
        .column_spacing(5.0),
    )
    .padding(Thickness::xy(4.0, 1.0))
    .corner_radius(4.0)
    .background(tint(color, if task.completed { 12 } else { 30 }))
    .tooltip(if task.completed { format!("Tarea completada: {}", task.title) } else { format!("Tarea: {}", task.title) });
    if tappable {
        let (account, task) = (account_id.to_string(), task.clone());
        chip.on_tapped(move || store::toggle_task(&account, &task)).into()
    } else {
        chip.into()
    }
}

pub fn calendar_view(state: &AppState) -> Element {
    let events = state.visible_events();
    let tasks = calendar_tasks(state);
    let day = state.calendar_day();
    let body = match state.calendar_mode {
        CalendarMode::Month => month_grid(state, day, &events, &tasks),
        CalendarMode::Week => {
            let start = planner::monday_of(day);
            let days: Vec<NaiveDate> = (0..7).map(|offset| start + Duration::days(offset)).collect();
            time_grid(state, &days, &events, &tasks, 48.0)
        }
        CalendarMode::Day => time_grid(state, &[day], &events, &tasks, 60.0),
        CalendarMode::Year => year_grid(day, &events),
    };
    let selected = state.selected_event.as_ref().and_then(|key| events.iter().find(|event| &event.key() == key));
    let (detail, detail_width): (Element, GridLength) = match selected {
        Some(event) => (detail_panel(state, event), GridLength::Pixel(DETAIL_WIDTH)),
        None => (Element::Empty, GridLength::Pixel(0.0)),
    };
    // La vista se monta de cero al cambiar de modo o de rango: reutilizar por posicion los controles
    // de otra vista desordenaria las filas con clave.
    let (first, _) = planner::visible_range(state.calendar_mode, day);
    let view_key = format!("cal:{:?}:{first}", state.calendar_mode);
    // En una ventana estrecha el panel del mes se esconde: si no, los dias no se leian.
    let narrow = crate::layout::size() == crate::layout::Size::Narrow;
    let sidebar: Element = if narrow { Element::Empty } else { side_panel(calendar_sidebar(state, &events, &tasks)).into() };
    let view = grid((
        border(sidebar),
        grid((
            calendar_toolbar(state),
            border(vstack((notice_bar(&state.calendar_notice), access_requests(state), border(crate::event_views::banner(state)), border(crate::event_views::import_card(state)))).spacing(8.0)).grid_row(1),
            border(body).with_key(view_key).grid_row(2),
        ))
        .rows([GridLength::Auto, GridLength::Auto, GridLength::Star(1.0)])
        .padding(Thickness { left: 16.0, top: 12.0, right: 16.0, bottom: 12.0 })
        .grid_column(1),
        border(detail).grid_column(2),
    ))
    .columns([GridLength::Pixel(if narrow { 0.0 } else { SIDEBAR_WIDTH }), GridLength::Star(1.0), detail_width]);
    // El dialogo va aparte, como los del correo.
    border(grid((
        border(grid((crate::event_views::delete_dialog(state),))),
        view,
        border(grid((crate::event_views::move_dialog(state),))),
    )))
    .into()
}

/// El evento elegido o, si se esta cambiando, su formulario.
fn detail_panel(state: &AppState, event: &CalendarEvent) -> Element {
    match &state.cal.editor {
        Some(editor) if editor.event.key() == event.key() => border(scroll_viewer(
            border(crate::event_views::event_form(state, editor))
                .padding(Thickness { left: 16.0, top: 14.0, right: SCROLL_LANE + 4.0, bottom: 16.0 }),
        ))
        .background(ThemeRef::LayerFill)
        .border_brush(ThemeRef::DividerStroke)
        .border_thickness(Thickness { left: 1.0, top: 0.0, right: 0.0, bottom: 0.0 })
        .with_key(format!("formulario:{}", event.key()))
        .into(),
        _ => side_detail(state, event),
    }
}

/// Cuentas de Google que iniciaron sesion antes de que Pulse Mail leyera su calendario.
fn access_requests(state: &AppState) -> Element {
    let cards: Vec<Element> = state
        .settings
        .accounts
        .iter()
        .filter(|account| state.cal.needs_access.contains(&account.id))
        .map(|account| {
            let id = account.id.clone();
            crate::card(
                vstack((
                    text_block(account.label()).semibold(),
                    text_block("Pulse Mail ya puede mostrar tu calendario de Google. Vuelve a identificarte para permitirlo; tu correo no se ve afectado.")
                        .foreground(ThemeRef::SecondaryText)
                        .wrap(),
                    button("Permitir acceso").accent().on_click(move || store::request_pim_access(&id)),
                ))
                .spacing(8.0),
            )
            .with_key(format!("acceso:{}", account.id))
            .into()
        })
        .collect();
    vstack(cards).spacing(8.0).into()
}

fn calendar_toolbar(state: &AppState) -> Element {
    let progress: Element = if state.calendar_loading {
        ProgressRing::indeterminate().width(20.0).height(20.0).grid_column(1).into()
    } else {
        Element::Empty
    };
    let modes: Vec<Element> = CalendarMode::ALL
        .iter()
        .map(|mode| {
            let mode = *mode;
            fluent::tool("", mode.label())
                .checked(state.calendar_mode == mode)
                .on_click(move || store::set_calendar_mode(mode))
                .into()
        })
        .collect();
    let day = state.calendar_day();
    // Titulo en dos tonos: el mes en negrita y el año mas suave.
    let title: Element = match state.calendar_mode {
        CalendarMode::Month => hstack((
            line(planner::capitalize(planner::month_name(day.month()))).font_size(26.0).semibold(),
            line(day.year().to_string()).font_size(26.0).foreground(ThemeRef::SecondaryText),
        ))
        .spacing(8.0)
        .into(),
        CalendarMode::Year => line(day.year().to_string()).font_size(26.0).semibold().into(),
        // Estrecha, los dias ya se leen en la cabecera y aqui solo cabia un trozo.
        _ if crate::layout::size() == crate::layout::Size::Narrow => Element::Empty,
        _ => {
            // Con el detalle abierto la barra se estrecha: el año sobra si es el del dia mostrado.
            let mut text = planner::short_range_title(state.calendar_mode, day);
            let year = format!(" {}", day.year());
            if state.selected_event.is_some() && text.ends_with(&year) && text.matches(&year).count() == 1 {
                text.truncate(text.len() - year.len());
            }
            line(text).font_size(24.0).semibold().into()
        }
    };
    grid((
        border(title).vertical_alignment(VerticalAlignment::Center),
        progress,
        hstack((
            fluent::icon_tool(icons::PREVIOUS, "Anterior").on_click(|| store::calendar_step(-1)).build(),
            fluent::tool("", "Hoy").on_click(store::calendar_today).build(),
            fluent::icon_tool(icons::NEXT, "Siguiente").on_click(|| store::calendar_step(1)).build(),
            group_separator(),
            hstack(modes).spacing(2.0),
            group_separator(),
            {
                let shown = !state.calendar_hide_tasks;
                fluent::tool(icons::TASKS, "Tareas")
                    .tooltip(if shown { "Ocultar las tareas con fecha" } else { "Mostrar las tareas con fecha" })
                    .checked(shown)
                    .on_click(store::toggle_calendar_tasks)
                    .build()
            },
            fluent::icon_tool("\u{E8B5}", "Importar citas de un archivo .ics").on_click(crate::store::ics::pick_ics).build(),
            fluent::icon_tool(icons::SYNC, "Actualizar")
                .on_click(|| {
                    store::refresh_calendar();
                    store::load_tasks_and_contacts();
                })
                .build(),
        ))
        .spacing(2.0)
        .vertical_alignment(VerticalAlignment::Center)
        .grid_column(2),
    ))
    .columns([GridLength::Star(1.0), GridLength::Auto, GridLength::Auto])
    .column_spacing(12.0)
    .margin(Thickness { left: 0.0, top: 0.0, right: 0.0, bottom: 10.0 })
    .into()
}

// ---------- Columna lateral ----------

fn calendar_sidebar(state: &AppState, events: &[CalendarEvent], tasks: &[DatedTask]) -> Element {
    grid((
        border(quick_add_box(state)).padding(Thickness { left: 14.0, top: 14.0, right: 14.0, bottom: 8.0 }),
        scroll_viewer(
            vstack((
                mini_month(state, events, tasks),
                divider(),
                upcoming_list(state, events, tasks),
                divider(),
                calendars_section(state),
            ))
            .spacing(14.0)
            .padding(Thickness { left: 14.0, top: 6.0, right: SCROLL_LANE, bottom: 14.0 }),
        )
        .grid_row(1),
    ))
    .rows([GridLength::Auto, GridLength::Star(1.0)])
    .into()
}

/// Caja de alta rapida y, mientras se escribe, lo que se ha entendido.
fn quick_add_box(state: &AppState) -> Element {
    let input = auto_suggest_box(state.cal.quick_text.clone())
        .placeholder_text("Nuevo evento o tarea…")
        .enabled(!state.cal.creating)
        .on_text_changed(cal::set_quick_text)
        .on_query_submitted(|_: String| cal::submit_quick_add());
    let consent: Element = if state.cal.needs_consent.is_some() {
        button("Permitir cambiar el calendario").icon(Symbol::Permissions).on_click(cal::allow_calendar_writes).into()
    } else {
        Element::Empty
    };
    let preview: Element = match state.quick_entry() {
        Some(entry) => quick_preview(state, &entry),
        None if state.cal.quick_notice.is_none() => text_block(
            "Escribe como hablas: «Comida con Ana mañana a las 14 en Bilbao», «reunión cada lunes 9:00 /trabajo» o «tarea pagar la luz el viernes».",
        )
        .font_size(11.5)
        .foreground(ThemeRef::TertiaryText)
        .wrap()
        .into(),
        None => Element::Empty,
    };
    vstack((input, preview, notice_bar(&state.cal.quick_notice), consent)).spacing(8.0).into()
}

fn quick_preview(state: &AppState, entry: &quick_add::QuickEntry) -> Element {
    let target = state.quick_target(entry);
    let (target_text, target_color) = match &target {
        QuickTarget::Calendar(calendar) => {
            let account = state.settings.accounts.iter().find(|account| account.id == calendar.account_id).map(|account| account.label());
            let text = match account {
                Some(account) if state.cal.calendars.iter().filter(|item| item.name == calendar.name).count() > 1 => {
                    format!("{} · {account}", calendar.name)
                }
                _ => calendar.name.clone(),
            };
            (text, calendar_info_color(state, calendar))
        }
        QuickTarget::Local => ("Solo en esta sesión (ninguna cuenta tiene calendario)".to_string(), LOCAL_PURPLE),
        QuickTarget::TaskList(target) => (format!("Lista {}", target.label), TASK_GREEN),
        QuickTarget::Nowhere => (
            if entry.kind == EntryKind::Task { "No hay listas de tareas".to_string() } else { "Cargando calendarios…".to_string() },
            Color { a: 255, r: 0x80, g: 0x80, b: 0x80 },
        ),
    };
    let unknown_calendar: Element = match (&entry.calendar, &target) {
        (Some(hint), QuickTarget::Calendar(calendar)) if !quick_add::fold(&calendar.name).contains(&quick_add::fold(hint)) => {
            text_block(format!("No hay ningún calendario «{hint}»: se usará el predeterminado."))
                .font_size(11.0)
                .foreground(ThemeRef::SecondaryText)
                .wrap()
                .into()
        }
        _ => Element::Empty,
    };
    let row = |icon: &str, text: String| -> Element {
        grid((
            glyph(icon, 13.0).foreground(ThemeRef::SecondaryText),
            text_block(text).font_size(12.5).wrap().grid_column(1),
        ))
        .columns([GridLength::Pixel(18.0), GridLength::Star(1.0)])
        .column_spacing(6.0)
        .into()
    };
    let today = today();
    let mut rows: Vec<Element> = vec![row("\u{E823}", quick_add::when_text(entry, today))];
    if let Some(rule) = &entry.recurrence {
        rows.push(row("\u{E8EE}", quick_add::recurrence_text(rule)));
    }
    if !entry.location.is_empty() {
        rows.push(row("\u{E707}", entry.location.clone()));
    }
    let title = if entry.title.is_empty() { "(Falta el título)".to_string() } else { entry.title.clone() };
    let kind_icon = if entry.kind == EntryKind::Task { "\u{EA3A}" } else { "\u{E787}" };
    let can_create = !entry.title.trim().is_empty() && !matches!(target, QuickTarget::Nowhere) && !state.cal.creating;
    let create_label = if entry.kind == EntryKind::Task { "Añadir tarea" } else { "Crear evento" };
    border(
        vstack((
            grid((
                border(Element::Empty).width(4.0).corner_radius(2.0).background(target_color),
                vstack((
                    grid((
                        glyph(kind_icon, 14.0).foreground(target_color),
                        text_block(title).semibold().font_size(14.0).wrap().grid_column(1),
                    ))
                    .columns([GridLength::Pixel(18.0), GridLength::Star(1.0)])
                    .column_spacing(6.0),
                    vstack(rows).spacing(4.0),
                    grid((dot(target_color, 8.0), line(target_text).font_size(11.5).foreground(ThemeRef::SecondaryText).grid_column(1)))
                        .columns([GridLength::Pixel(18.0), GridLength::Star(1.0)])
                        .column_spacing(6.0),
                    unknown_calendar,
                ))
                .spacing(6.0)
                .grid_column(1),
            ))
            .columns([GridLength::Pixel(4.0), GridLength::Star(1.0)])
            .column_spacing(10.0),
            hstack((
                button(create_label).accent().enabled(can_create).on_click(cal::submit_quick_add),
                button("Cancelar").on_click(cal::cancel_quick_add),
                if state.cal.creating { ProgressRing::indeterminate().width(18.0).height(18.0).into() } else { Element::Empty },
            ))
            .spacing(8.0),
        ))
        .spacing(10.0),
    )
    .padding(Thickness::uniform(12.0))
    .corner_radius(8.0)
    .background(ThemeRef::CardBackground)
    .border_brush(ThemeRef::CardStroke)
    .border_thickness(Thickness::uniform(1.0))
    .into()
}

/// Mes pequeño con un punto por calendario con eventos ese dia (hasta tres).
fn mini_month(state: &AppState, events: &[CalendarEvent], tasks: &[DatedTask]) -> Element {
    let selected = state.calendar_day();
    let start = planner::month_grid_start(selected);
    let mut cells: Vec<Element> = planner::WEEKDAY_INITIALS
        .iter()
        .enumerate()
        .map(|(column, name)| {
            line(*name)
                .font_size(11.0)
                .foreground(ThemeRef::TertiaryText)
                .horizontal_alignment(HorizontalAlignment::Center)
                .grid_column(column as i32)
                .into()
        })
        .collect();
    for index in 0..42 {
        let day = start + Duration::days(index);
        let mut colors: Vec<Color> = Vec::new();
        for event in events.iter().filter(|event| planner::occurs_on(event, day)) {
            let color = event_color(state, event);
            if !colors.contains(&color) && colors.len() < 3 {
                colors.push(color);
            }
        }
        if colors.len() < 3 && tasks.iter().any(|(_, task)| task.due == Some(day) && !task.completed) && !colors.contains(&TASK_GREEN) {
            colors.push(TASK_GREEN);
        }
        let dots: Element = if colors.is_empty() {
            Element::Empty
        } else {
            hstack(colors.into_iter().map(|color| dot(color, 4.0)).collect::<Vec<_>>())
                .spacing(2.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Bottom)
                .into()
        };
        let is_selected = day == selected && day != today();
        cells.push(
            border(grid((day_number(day, 26.0, day.month() != selected.month()), dots)))
                .height(32.0)
                .corner_radius(6.0)
                .background(if is_selected { SELECTED_DAY } else { Color::transparent() })
                .on_tapped(move || store::select_calendar_day(day))
                .grid_row(1 + (index / 7) as i32)
                .grid_column((index % 7) as i32)
                .into(),
        );
    }
    vstack((
        grid((
            line(planner::capitalize(&format!("{} {}", planner::month_name(selected.month()), selected.year())))
                .semibold()
                .vertical_alignment(VerticalAlignment::Center),
            hstack((
                fluent::icon_tool(icons::PREVIOUS, "Mes anterior")
                    .on_click(move || store::select_calendar_day(planner::step(CalendarMode::Month, selected, -1)))
                    .build(),
                fluent::icon_tool(icons::NEXT, "Mes siguiente")
                    .on_click(move || store::select_calendar_day(planner::step(CalendarMode::Month, selected, 1)))
                    .build(),
            ))
            .grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto]),
        grid(cells)
            .columns([GridLength::Star(1.0); 7])
            .rows([GridLength::Auto; 7])
            .row_spacing(1.0)
            .with_key(format!("mini:{start}:{selected}")),
    ))
    .spacing(6.0)
    .into()
}

/// Proximos eventos y tareas desde el dia elegido, agrupados por dia, como la lista de Fantastical.
fn upcoming_list(state: &AppState, events: &[CalendarEvent], tasks: &[DatedTask]) -> Element {
    let from = state.calendar_day();
    let groups = planner::agenda(events, tasks, from, planner::AGENDA_DAYS, today());
    let mut days: Vec<Element> = Vec::new();
    for group in &groups {
        let is_today = group.day == today();
        let mut rows: Vec<Element> = Vec::new();
        for item in &group.items {
            rows.push(match item {
                AgendaItem::Event(event) => agenda_row(state, event),
                AgendaItem::Task(account, task) => task_chip(account, task, true),
            });
        }
        let day = group.day;
        days.push(
            vstack((
                border(
                    line(group.label.clone())
                        .font_size(12.0)
                        .semibold()
                        .foreground(if is_today { BrushBinding::from(ThemeRef::AccentText) } else { BrushBinding::from(ThemeRef::SecondaryText) }),
                )
                .background(Color::transparent())
                .tooltip("Ver el día")
                .on_tapped(move || store::open_calendar_day(day)),
                vstack(rows).spacing(2.0),
            ))
            .spacing(4.0)
            .into(),
        );
    }
    let body: Element = if days.is_empty() {
        text_block("Nada en las próximas dos semanas.").font_size(12.0).foreground(ThemeRef::TertiaryText).into()
    } else {
        vstack(days).spacing(14.0).with_key(format!("agenda:{from}:{}", groups.len())).into()
    };
    let title = if from == today() { "Próximos".to_string() } else { format!("Desde el {}", planner::short_date(from)) };
    vstack((line(title).semibold(), body)).spacing(8.0).into()
}

fn agenda_row(state: &AppState, event: &CalendarEvent) -> Element {
    let key = event.key();
    let selected = state.selected_event.as_deref() == Some(key.as_str());
    let color = event_color(state, event);
    let when = if planner::is_banner(event) { "todo el día".to_string() } else { planner::time_span(event) };
    let mut details = when;
    if !event.location.trim().is_empty() {
        details = format!("{details} · {}", one_line(&event.location, 28));
    }
    let video: Element = if planner::meeting_link(event).is_some() {
        glyph("\u{E714}", 12.0).foreground(ThemeRef::SecondaryText).grid_column(2).into()
    } else {
        Element::Empty
    };
    let title = line(one_line(&event.title, 40)).font_size(13.0);
    let title = if event.cancelled { title.foreground(ThemeRef::TertiaryText) } else { title };
    border(
        grid((
            border(Element::Empty).width(4.0).corner_radius(2.0).background(color),
            vstack((title, line(details).font_size(11.0).foreground(ThemeRef::SecondaryText))).spacing(1.0).grid_column(1),
            video,
        ))
        .columns([GridLength::Pixel(4.0), GridLength::Star(1.0), GridLength::Auto])
        .column_spacing(8.0),
    )
    .padding(Thickness::xy(8.0, 5.0))
    .corner_radius(6.0)
    .background(if selected { tint(color, 50) } else { Color::transparent() })
    .on_tapped(move || store::select_event(Some(key.clone())))
    .into()
}

/// Conjuntos y calendarios de cada cuenta, con su casilla para verlos u ocultarlos.
fn calendars_section(state: &AppState) -> Element {
    let calendars = &state.cal.calendars;
    if calendars.is_empty() {
        return Element::Empty;
    }
    let settings = &state.settings.calendar;
    let active = settings.active_set.as_str();
    let all_visible = calendars.iter().all(|calendar| !state.calendar_hidden(&calendar.key()));
    // La clave cambia con la seleccion: Reactor no repinta bien un primer plano que pasa de color
    // fijo a color del tema, y el texto de la ficha quedaba invisible.
    let chip = |label: String, selected: bool, on_tap: Box<dyn Fn() + 'static>| -> Element {
        let key = format!("ficha:{label}:{selected}");
        border(line(label).font_size(12.0).foreground(if selected { BrushBinding::from(WHITE) } else { BrushBinding::from(ThemeRef::PrimaryText) }))
            .padding(Thickness::xy(10.0, 4.0))
            .corner_radius(12.0)
            .background(if selected { Color { a: 255, r: 0x0F, g: 0x6C, b: 0xBD } } else { Color { a: 28, r: 0x80, g: 0x80, b: 0x80 } })
            .on_tapped(move || on_tap())
            .with_key(key)
            .into()
    };
    let mut chips: Vec<Element> = vec![chip("Todos".to_string(), all_visible, Box::new(|| cal::apply_calendar_set(String::new())))];
    for set in &settings.sets {
        let name = set.name.clone();
        chips.push(chip(set.name.clone(), active == set.name && !all_visible, Box::new(move || cal::apply_calendar_set(name.clone()))));
    }
    // Las fichas van en filas de tres: Reactor no publica un panel que reparta en lineas.
    let chip_rows: Vec<Element> = chips
        .chunks(3)
        .map(|row| hstack(row.to_vec()).spacing(6.0).into())
        .collect();
    let set_editor: Element = match &state.cal.new_set_name {
        Some(name) => vstack((
            text_box(name.clone()).placeholder_text("Nombre del conjunto").on_text_changed(cal::set_new_calendar_set_name),
            hstack((
                button("Guardar").accent().enabled(!name.trim().is_empty()).on_click(cal::save_calendar_set),
                button("Cancelar").on_click(cal::cancel_new_calendar_set),
            ))
            .spacing(8.0),
        ))
        .spacing(6.0)
        .into(),
        None => {
            let delete: Element = if !active.is_empty() && !all_visible {
                let name = active.to_string();
                button(format!("Borrar «{active}»")).subtle().on_click(move || cal::delete_calendar_set(name.clone())).into()
            } else {
                Element::Empty
            };
            // Uno debajo del otro: en fila, «Borrar …» se salia de la columna lateral.
            vstack((
                button("Guardar como conjunto").subtle().icon(Symbol::Add).on_click(cal::start_new_calendar_set),
                delete,
            ))
            .spacing(2.0)
            .into()
        }
    };
    let mut rows: Vec<Element> = Vec::new();
    for account in &state.settings.accounts {
        let mine: Vec<&CalendarInfo> = calendars.iter().filter(|calendar| calendar.account_id == account.id).collect();
        if mine.is_empty() {
            continue;
        }
        rows.push(
            line(account.label())
                .font_size(12.0)
                .semibold()
                .foreground(ThemeRef::TertiaryText)
                .margin(Thickness { left: 0.0, top: 6.0, right: 0.0, bottom: 0.0 })
                .into(),
        );
        for calendar in mine {
            let key = calendar.key();
            let visible = !state.calendar_hidden(&key);
            rows.push(
                grid((
                    check_box(visible)
                        .on_checked(move |checked: bool| cal::set_calendar_visible(key.clone(), checked))
                        .min_width(0.0),
                    dot(calendar_info_color(state, calendar), 10.0).grid_column(1),
                    line(one_line(&calendar.name, 30))
                        .font_size(13.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(2),
                ))
                .columns([GridLength::Pixel(32.0), GridLength::Pixel(14.0), GridLength::Star(1.0)])
                .column_spacing(4.0)
                .into(),
            );
        }
    }
    // La lista se monta de nuevo si cambian los calendarios o lo que se ve.
    let list_key = format!("cals:{}:{}", calendars.len(), settings.hidden.join("|"));
    vstack((
        line("Calendarios").semibold(),
        vstack(chip_rows).spacing(6.0),
        set_editor,
        vstack(rows).spacing(0.0).with_key(list_key),
    ))
    .spacing(8.0)
    .into()
}

// ---------- Detalle ----------

fn response_glyph(attendee: &EventAttendee) -> (&'static str, Color, &'static str) {
    match attendee.response.as_str() {
        "accepted" | "organizer" => ("\u{E73E}", TASK_GREEN, "Acepta"),
        "tentativelyAccepted" => ("\u{E9CE}", Color { a: 255, r: 0xCA, g: 0x50, b: 0x10 }, "Provisional"),
        "declined" => ("\u{E711}", NOW_RED, "Rechaza"),
        _ => ("\u{E9CE}", Color { a: 255, r: 0x80, g: 0x80, b: 0x80 }, "Sin respuesta"),
    }
}

fn side_detail(state: &AppState, event: &CalendarEvent) -> Element {
    let color = event_color(state, event);
    let day = event.start_epoch.and_then(planner::local_date);
    let when = match day {
        Some(day) => {
            let last = event.end_epoch.and_then(|end| planner::local_date(end - 1)).unwrap_or(day);
            if planner::is_banner(event) && last > day {
                format!("{} – {}", planner::agenda_label(day, today()), planner::agenda_label(last, today()).to_lowercase())
            } else {
                planner::agenda_label(day, today())
            }
        }
        None => event.time.clone(),
    };
    let section = |icon: &str, content: Element| -> Element {
        grid((glyph(icon, 14.0).foreground(ThemeRef::SecondaryText).vertical_alignment(VerticalAlignment::Top), border(content).grid_column(1)))
            .columns([GridLength::Pixel(22.0), GridLength::Star(1.0)])
            .column_spacing(8.0)
            .into()
    };
    let mut parts: Vec<Element> = Vec::new();
    let calendar_name = if event.account_id.is_empty() {
        "Evento local de esta sesión".to_string()
    } else {
        let account = state.settings.accounts.iter().find(|account| account.id == event.account_id).map(|account| account.label());
        match account {
            Some(account) => format!("{} · {account}", event.calendar),
            None => event.calendar.clone(),
        }
    };
    parts.push(
        grid((
            hstack((dot(color, 10.0), line(one_line(&calendar_name, 40)).font_size(12.0).foreground(ThemeRef::SecondaryText)))
                .spacing(8.0)
                .vertical_alignment(VerticalAlignment::Center),
            fluent::icon_tool(icons::CLOSE, "Cerrar").on_click(|| store::select_event(None)).build().grid_column(1),
        ))
        .columns([GridLength::Star(1.0), GridLength::Auto])
        .into(),
    );
    let title = if event.cancelled { format!("Cancelado: {}", event.title) } else { event.title.clone() };
    parts.push(text_block(title).font_size(20.0).semibold().wrap().into());
    let mut when_lines: Vec<Element> = vec![text_block(planner::capitalize(&when)).wrap().into()];
    when_lines.push(line(planner::time_span(event)).foreground(ThemeRef::SecondaryText).into());
    if event.recurring {
        when_lines.push(line("Forma parte de una serie").font_size(12.0).foreground(ThemeRef::SecondaryText).into());
    }
    parts.push(crate::event_views::event_actions(state, event));
    parts.push(section("\u{E823}", vstack(when_lines).spacing(2.0).into()));
    if !event.location.trim().is_empty() {
        parts.push(section("\u{E707}", text_block(event.location.clone()).wrap().selectable().into()));
    }
    if let Some(link) = planner::meeting_link(event) {
        let url = link.url.clone();
        parts.push(section(
            "\u{E714}",
            vstack((
                button(format!("Unirse con {}", link.service)).accent().on_click(move || {
                    let _ = connectors::oauth::open_in_browser(&url);
                }),
                line(one_line(&link.url, 44)).font_size(11.0).foreground(ThemeRef::TertiaryText),
            ))
            .spacing(4.0)
            .into(),
        ));
    }
    if !event.organizer.is_empty() || !event.attendees.is_empty() {
        let mut people: Vec<Element> = Vec::new();
        if !event.organizer.is_empty() {
            people.push(
                text_block(format!("Organiza {}", event.organizer)).font_size(12.5).semibold().wrap().into(),
            );
        }
        let total = event.attendees.len();
        let accepted = event.attendees.iter().filter(|attendee| attendee.response == "accepted").count();
        if total > 0 {
            people.push(
                line(format!("{total} {} · {accepted} {}", if total == 1 { "invitado" } else { "invitados" }, if accepted == 1 { "acepta" } else { "aceptan" }))
                    .font_size(12.0)
                    .foreground(ThemeRef::SecondaryText)
                    .into(),
            );
        }
        for attendee in event.attendees.iter().take(30) {
            let (icon, tone, label) = response_glyph(attendee);
            let name = if attendee.name.trim().is_empty() { attendee.email.clone() } else { attendee.name.clone() };
            let suffix = match attendee.kind.as_str() {
                "optional" => " (opcional)",
                "resource" => " (sala o recurso)",
                _ => "",
            };
            people.push(
                grid((
                    glyph(icon, 11.0).foreground(tone),
                    line(one_line(&format!("{name}{suffix}"), 38)).font_size(12.5).grid_column(1),
                ))
                .columns([GridLength::Pixel(16.0), GridLength::Star(1.0)])
                .column_spacing(4.0)
                .tooltip(format!("{} · {label}", attendee.email))
                .into(),
            );
        }
        if total > 30 {
            people.push(line(format!("y {} más", total - 30)).font_size(12.0).foreground(ThemeRef::SecondaryText).into());
        }
        parts.push(section("\u{E716}", vstack(people).spacing(4.0).into()));
    }
    if !event.notes.trim().is_empty() {
        parts.push(section("\u{E70B}", text_block(event.notes.clone()).font_size(12.5).wrap().selectable().into()));
    }
    if event.web_link.starts_with("https://") {
        let url = event.web_link.clone();
        let host = url.split('/').nth(2).unwrap_or_default().to_ascii_lowercase();
        let label = if host.ends_with("google.com") {
            "Abrir en Google Calendar"
        } else if ["outlook", "office", "live.com", "microsoft"].iter().any(|name| host.contains(name)) {
            "Abrir en Outlook"
        } else {
            "Abrir en la web"
        };
        parts.push(
            button(label)
                .subtle()
                .icon(Symbol::Go)
                .on_click(move || {
                    let _ = connectors::oauth::open_in_browser(&url);
                })
                .into(),
        );
    }
    border(
        scroll_viewer(
            vstack(parts)
                .spacing(14.0)
                .padding(Thickness { left: 16.0, top: 14.0, right: SCROLL_LANE + 4.0, bottom: 16.0 }),
        ),
    )
    .background(ThemeRef::LayerFill)
    .border_brush(ThemeRef::DividerStroke)
    .border_thickness(Thickness { left: 1.0, top: 0.0, right: 0.0, bottom: 0.0 })
    .with_key(format!("detalle:{}", event.key()))
    .into()
}

// ---------- Rejillas ----------

/// Cabecera de columna: dia de la semana en pequeño y numero grande.
fn day_header(day: NaiveDate) -> Element {
    border(
        vstack((
            line(planner::WEEKDAY_SHORT[day.weekday().num_days_from_monday() as usize])
                .font_size(11.0)
                .foreground(if day == today() { BrushBinding::from(ThemeRef::AccentText) } else { BrushBinding::from(ThemeRef::SecondaryText) })
                .horizontal_alignment(HorizontalAlignment::Center),
            day_number(day, 32.0, false),
        ))
        .spacing(2.0)
        .horizontal_alignment(HorizontalAlignment::Center),
    )
    .padding(Thickness::xy(0.0, 4.0))
    .background(Color::transparent())
    .tooltip("Ver el día")
    .on_tapped(move || store::open_calendar_day(day))
    .into()
}

/// Bloque de evento: fondo con el color del calendario y una barra a la izquierda.
fn event_chip(state: &AppState, event: &CalendarEvent, selected: bool, detail: u8, place: Place) -> Element {
    let color = event_color(state, event);
    let mut lines: Vec<Element> = vec![line(event.title.clone()).font_size(12.0).semibold().into()];
    if detail >= 1 {
        lines.push(line(planner::time_span(event)).font_size(11.0).foreground(ThemeRef::SecondaryText).into());
    }
    if detail >= 2 && !event.location.trim().is_empty() {
        lines.push(line(event.location.clone()).font_size(11.0).foreground(ThemeRef::SecondaryText).into());
    }
    let tooltip = match event.location.trim() {
        "" => format!("{}\n{}", event.title, planner::time_span(event)),
        place => format!("{}\n{}\n{place}", event.title, planner::time_span(event)),
    };
    let chip = border(vstack(lines))
        .padding(Thickness { left: 6.0, top: 2.0, right: 4.0, bottom: 2.0 })
        .corner_radius(5.0)
        .background(tint(color, if selected { 110 } else if event.cancelled { 18 } else { 44 }))
        .border_brush(color)
        .border_thickness(Thickness { left: 3.0, top: 0.0, right: 0.0, bottom: 0.0 })
        .tooltip(tooltip);
    calendar_drag::draggable(state, event, color, place, chip)
}

/// Semana o dia con las horas en vertical. Los eventos van a su altura y se reparten el ancho
/// cuando coinciden; los de todo el dia y las tareas, en una franja encima.
fn time_grid(state: &AppState, days: &[NaiveDate], events: &[CalendarEvent], tasks: &[DatedTask], hour_height: f64) -> Element {
    let columns: Vec<GridLength> =
        std::iter::once(GridLength::Pixel(HOUR_LABEL_WIDTH)).chain(days.iter().map(|_| GridLength::Star(1.0))).collect();
    let slots: Vec<Vec<DaySlot>> = days.iter().map(|day| planner::day_slots(events, *day)).collect();
    let (first_hour, last_hour) = planner::visible_hours(&slots.concat());
    let selected = state.selected_event.as_deref();

    let headers: Vec<Element> =
        days.iter().enumerate().map(|(index, day)| border(day_header(*day)).grid_column(index as i32 + 1).into()).collect();

    let place = |board: Board, column: usize, minute: i64, height: f64| Place {
        board,
        column: column as i64,
        columns: days.len() as i64,
        row: 0,
        rows: 1,
        minute,
        first_minute: first_hour * 60,
        minute_px: hour_height / 60.0,
        height,
    };

    let banners: Vec<Vec<CalendarEvent>> =
        days.iter().map(|day| planner::events_on(events, *day).into_iter().filter(planner::is_banner).collect()).collect();
    let due: Vec<Vec<&DatedTask>> = days.iter().map(|day| tasks_on(tasks, *day)).collect();
    let banner_row: Element = if banners.iter().all(Vec::is_empty) && due.iter().all(Vec::is_empty) {
        Element::Empty
    } else {
        let mut cells: Vec<Element> = vec![line("todo el día")
            .font_size(10.0)
            .foreground(ThemeRef::TertiaryText)
            .vertical_alignment(VerticalAlignment::Center)
            .into()];
        cells.extend(banners.iter().enumerate().map(|(index, list)| {
            let mut chips: Vec<Element> = list
                .iter()
                .map(|event| {
                    let color = event_color(state, event);
                    let key = event.key();
                    let is_selected = selected == Some(key.as_str());
                    let chip = border(line(event.title.clone()).font_size(11.5).semibold().foreground(WHITE))
                        .padding(Thickness::xy(6.0, 2.0))
                        .corner_radius(4.0)
                        .background(if is_selected { tint(color, 200) } else { color })
                        .tooltip(event.title.clone());
                    calendar_drag::draggable(state, event, color, place(Board::Banners, index, 0, 0.0), chip)
                })
                .collect();
            chips.extend(due[index].iter().map(|(account, task)| task_chip(account, task, true)));
            vstack(chips).spacing(2.0).margin(Thickness::xy(2.0, 2.0)).grid_column(index as i32 + 1).into()
        }));
        cells.push(
            border(calendar_drag::layer(Board::Banners, days.len() as i64, 1)).grid_column(1).grid_column_span(days.len() as i32).into(),
        );
        grid(cells).columns(columns.clone()).grid_row(1).into()
    };

    let hours = last_hour - first_hour;
    let labels: Vec<Element> = (first_hour..last_hour)
        .map(|hour| {
            border(line(format!("{hour:02}:00")).font_size(11.0).foreground(ThemeRef::TertiaryText))
                .height(hour_height)
                .padding(Thickness { left: 4.0, top: 0.0, right: 6.0, bottom: 0.0 })
                .into()
        })
        .collect();
    let mut body: Vec<Element> = vec![vstack(labels).margin(Thickness { left: 0.0, top: -7.0, right: 0.0, bottom: 0.0 }).into()];
    let minute_px = hour_height / 60.0;
    let now = Local::now();
    let now_minute = (now.hour() * 60 + now.minute()) as i64;
    for (index, day) in days.iter().enumerate() {
        let lines: Vec<Element> = (0..hours)
            .map(|_| {
                border(Element::Empty)
                    .height(hour_height)
                    .border_brush(ThemeRef::DividerStroke)
                    .border_thickness(Thickness { left: 1.0, top: 1.0, right: 0.0, bottom: 0.0 })
                    .into()
            })
            .collect();
        // Hoy se marca con un fondo muy suave, como en las agendas de escritorio.
        let column_background = if *day == today() && days.len() > 1 { Color { a: 14, r: 0x0F, g: 0x6C, b: 0xBD } } else { Color::transparent() };
        let mut layers: Vec<Element> = vec![border(vstack(lines)).background(column_background).into()];
        // Cada grupo de eventos que se solapan va en su propia rejilla, del alto justo: una rejilla
        // que ocupara toda la columna taparia los eventos de debajo y no se podrian pulsar.
        let mut groups: Vec<(i64, i64, Vec<&DaySlot>)> = Vec::new();
        for slot in &slots[index] {
            match groups.last_mut() {
                Some((_, end, members)) if slot.start_minute < *end => {
                    *end = (*end).max(slot.end_minute);
                    members.push(slot);
                }
                _ => groups.push((slot.start_minute, slot.end_minute, vec![slot])),
            }
        }
        for (group_start, _, members) in groups {
            let lanes = members.iter().map(|slot| slot.lanes).max().unwrap_or(1);
            let mut bottom: f64 = 0.0;
            let chips: Vec<Element> = members
                .iter()
                .map(|slot| {
                    let top = (slot.start_minute - group_start) as f64 * minute_px;
                    let height = ((slot.end_minute - slot.start_minute) as f64 * minute_px - 2.0).max(18.0);
                    bottom = bottom.max(top + height + 2.0);
                    let detail = if height >= 54.0 { 2 } else if height >= 36.0 { 1 } else { 0 };
                    border(event_chip(state, &slot.event, selected == Some(slot.event.key().as_str()), detail, place(Board::Hours, index, slot.start_minute, height)))
                        .height(height)
                        .vertical_alignment(VerticalAlignment::Top)
                        .margin(Thickness { left: 2.0, top: top + 1.0, right: 2.0, bottom: 0.0 })
                        .grid_column(slot.lane as i32)
                        .into()
                })
                .collect();
            layers.push(
                grid(chips)
                    .columns(vec![GridLength::Star(1.0); lanes])
                    .height(bottom)
                    .vertical_alignment(VerticalAlignment::Top)
                    .margin(Thickness { left: 1.0, top: (group_start - first_hour * 60) as f64 * minute_px, right: 0.0, bottom: 0.0 })
                    .into(),
            );
        }
        if *day == today() && (first_hour * 60..last_hour * 60).contains(&now_minute) {
            let top = (now_minute - first_hour * 60) as f64 * minute_px;
            layers.push(
                grid((
                    border(Element::Empty).width(10.0).height(10.0).corner_radius(5.0).background(NOW_RED),
                    border(Element::Empty).height(2.0).background(NOW_RED).vertical_alignment(VerticalAlignment::Center),
                ))
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness { left: -5.0, top: top - 5.0, right: 0.0, bottom: 0.0 })
                .into(),
            );
        }
        body.push(grid(layers).grid_column(index as i32 + 1).into());
    }
    body.push(border(calendar_drag::layer(Board::Hours, days.len() as i64, 1)).grid_column(1).grid_column_span(days.len() as i32).into());
    // Hora actual en la columna de horas, en rojo, como referencia de «ahora».
    if days.contains(&today()) && (first_hour * 60..last_hour * 60).contains(&now_minute) {
        let top = (now_minute - first_hour * 60) as f64 * minute_px;
        body.push(
            border(line(now.format("%H:%M").to_string()).font_size(10.5).semibold().foreground(WHITE))
                .padding(Thickness::xy(4.0, 1.0))
                .corner_radius(4.0)
                .background(NOW_RED)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness { left: 0.0, top: top - 8.0, right: 4.0, bottom: 0.0 })
                .into(),
        );
    }

    grid((
        grid(headers).columns(columns.clone()),
        banner_row,
        border(scroll_viewer(
            grid(body).columns(columns).padding(Thickness { left: 0.0, top: 8.0, right: SCROLL_LANE, bottom: 8.0 }),
        ))
        .border_brush(ThemeRef::DividerStroke)
        .border_thickness(Thickness { left: 0.0, top: 1.0, right: 0.0, bottom: 0.0 })
        .grid_row(2),
    ))
    .rows([GridLength::Auto, GridLength::Auto, GridLength::Star(1.0)])
    .padding(Thickness { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 })
    .into()
}

/// Mes en seis semanas que llenan la pantalla. Al pulsar un dia se abre en la vista de dia.
fn month_grid(state: &AppState, day: NaiveDate, events: &[CalendarEvent], tasks: &[DatedTask]) -> Element {
    const MAX_CHIPS: usize = 4;
    let start = planner::month_grid_start(day);
    let selected = state.selected_event.as_deref();
    let mut cells: Vec<Element> = planner::WEEKDAY_SHORT
        .iter()
        .enumerate()
        .map(|(column, name)| {
            line(planner::capitalize(name))
                .font_size(12.0)
                .foreground(ThemeRef::SecondaryText)
                .margin(Thickness { left: 8.0, top: 0.0, right: 0.0, bottom: 6.0 })
                .grid_column(column as i32)
                .into()
        })
        .collect();
    for index in 0..42 {
        let date = start + Duration::days(index);
        let other_month = date.month() != day.month();
        let found = planner::events_on(events, date);
        let due = tasks_on(tasks, date);
        let total = found.len() + due.len();
        let mut items: Vec<Element> = found
            .iter()
            .take(MAX_CHIPS)
            .map(|event| {
                let color = event_color(state, event);
                let key = event.key();
                let is_selected = selected == Some(key.as_str());
                let chip = if planner::is_banner(event) {
                    border(line(event.title.clone()).font_size(11.5).foreground(WHITE))
                        .padding(Thickness::xy(6.0, 1.0))
                        .corner_radius(4.0)
                        .background(if is_selected { tint(color, 200) } else { color })
                } else {
                    border(
                        grid((
                            dot(color, 7.0),
                            line(planner::hour_label(event.start_epoch)).font_size(11.0).foreground(ThemeRef::SecondaryText).grid_column(1),
                            line(event.title.clone()).font_size(11.5).grid_column(2),
                        ))
                        .columns([GridLength::Auto, GridLength::Auto, GridLength::Star(1.0)])
                        .column_spacing(5.0),
                    )
                    .padding(Thickness::xy(4.0, 1.0))
                    .corner_radius(4.0)
                    .background(if is_selected { tint(color, 60) } else { Color::transparent() })
                };
                let place = Place {
                    board: Board::Month,
                    column: index % 7,
                    columns: 7,
                    row: index / 7,
                    rows: 6,
                    minute: 0,
                    first_minute: 0,
                    minute_px: 1.0,
                    height: 0.0,
                };
                let chip = chip.tooltip(format!("{}\n{}", event.title, planner::time_span(event)));
                calendar_drag::draggable(state, event, color, place, chip)
            })
            .collect();
        let room = MAX_CHIPS.saturating_sub(items.len());
        // En el mes no se completan: al pulsar se abre el dia, donde el circulo si las marca.
        items.extend(due.iter().take(room).map(|(account, task)| task_chip(account, task, false)));
        if total > MAX_CHIPS {
            items.push(
                line(format!("{} más", total - MAX_CHIPS))
                    .font_size(11.0)
                    .foreground(ThemeRef::SecondaryText)
                    .margin(Thickness::xy(6.0, 0.0))
                    .into(),
            );
        }
        let label: Element = if date.day() == 1 && date != today() {
            line(format!("{} {}", date.day(), &planner::month_name(date.month())[..3]))
                .font_size(12.0)
                .semibold()
                .margin(Thickness::xy(4.0, 4.0))
                .into()
        } else {
            border(day_number(date, 24.0, other_month)).margin(Thickness::uniform(2.0)).into()
        };
        cells.push(
            border(vstack((
                border(label).background(Color::transparent()).tooltip("Ver el día").on_tapped(move || store::open_calendar_day(date)),
                vstack(items).spacing(2.0),
            )).spacing(1.0))
                .padding(Thickness::uniform(2.0))
                .background(if other_month { Color { a: 10, r: 0x80, g: 0x80, b: 0x80 } } else { Color::transparent() })
                .border_brush(ThemeRef::DividerStroke)
                .border_thickness(Thickness { left: 1.0, top: 1.0, right: 0.0, bottom: 0.0 })
                .on_tapped(move || store::select_calendar_day(date))
                .grid_row(1 + (index / 7) as i32)
                .grid_column((index % 7) as i32)
                .into(),
        );
    }
    cells.push(border(calendar_drag::layer(Board::Month, 7, 6)).grid_row(1).grid_row_span(6).grid_column_span(7).into());
    let mut rows = vec![GridLength::Auto];
    rows.extend([GridLength::Star(1.0); 6]);
    grid(cells).columns([GridLength::Star(1.0); 7]).rows(rows).into()
}

/// Año: doce meses pequeños; cada dia se tiñe segun cuantos eventos tiene.
fn year_grid(day: NaiveDate, events: &[CalendarEvent]) -> Element {
    let (first, end) = planner::visible_range(CalendarMode::Year, day);
    let counts = planner::events_per_day(events, first, end);
    let accent = Color { a: 255, r: 0x0F, g: 0x6C, b: 0xBD };
    let months: Vec<Element> = (1..=12)
        .map(|month| {
            let first_day = NaiveDate::from_ymd_opt(day.year(), month, 1).unwrap_or(day);
            let start = planner::month_grid_start(first_day);
            let mut cells: Vec<Element> = planner::WEEKDAY_INITIALS
                .iter()
                .enumerate()
                .map(|(column, name)| {
                    line(*name)
                        .font_size(10.0)
                        .foreground(ThemeRef::TertiaryText)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .grid_column(column as i32)
                        .into()
                })
                .collect();
            for index in 0..42 {
                let date = start + Duration::days(index);
                if date.month() != month {
                    continue;
                }
                let count = counts.get(&date).copied().unwrap_or(0);
                let alpha = match count {
                    0 => 0,
                    1 => 46,
                    2 => 90,
                    3 => 140,
                    _ => 200,
                };
                let is_today = date == today();
                let number = line(date.day().to_string())
                    .font_size(11.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Center);
                let number = if is_today || count >= 3 { number.semibold().foreground(WHITE) } else { number };
                cells.push(
                    border(number)
                        .height(22.0)
                        .margin(Thickness::uniform(1.0))
                        .corner_radius(11.0)
                        .background(if is_today { NOW_RED } else { tint(accent, alpha) })
                        .tooltip(match count {
                            0 => planner::short_date(date),
                            1 => format!("{}: 1 evento", planner::short_date(date)),
                            many => format!("{}: {many} eventos", planner::short_date(date)),
                        })
                        .on_tapped(move || store::open_calendar_day(date))
                        .grid_row(1 + (index / 7) as i32)
                        .grid_column((index % 7) as i32)
                        .into(),
                );
            }
            let current = day.year() == today().year() && month == today().month();
            border(
                vstack((
                    border(
                        line(planner::capitalize(planner::month_name(month)))
                            .semibold()
                            .foreground(if current { BrushBinding::from(NOW_RED) } else { BrushBinding::from(ThemeRef::PrimaryText) }),
                    )
                    .background(Color::transparent())
                    .tooltip("Ver el mes")
                    .on_tapped(move || cal::open_calendar_month(first_day)),
                    grid(cells).columns([GridLength::Star(1.0); 7]).rows([GridLength::Auto; 7]),
                ))
                .spacing(4.0),
            )
            .padding(Thickness::uniform(8.0))
            .into()
        })
        .collect();
    let rows: Vec<Element> = months
        .chunks(4)
        .map(|row| grid(row.iter().cloned().enumerate().map(|(column, month)| border(month).grid_column(column as i32).into()).collect::<Vec<Element>>())
            .columns([GridLength::Star(1.0); 4])
            .into())
        .collect();
    scroll_viewer(vstack(rows).spacing(4.0).padding(Thickness { left: 0.0, top: 0.0, right: SCROLL_LANE, bottom: 8.0 })).into()
}
