//! Mover citas arrastrandolas en las vistas de dia, semana y mes.
//!
//! Lo que se mueve es una sombra en una capa propia por encima de la rejilla, que dice donde quedara: la
//! cita sigue en su sitio hasta soltarla. Asi no se redibuja todo el calendario en cada paso.

use std::cell::RefCell;
use std::collections::HashMap;

use windows_core::IInspectable;

use super::*;
use crate::planner;
use crate::store::event_edit;

/// Hasta aqui es un clic que ha temblado.
const THRESHOLD: f64 = 6.0;
/// Las horas saltan de cuarto en cuarto.
const STEP: i64 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Board {
    Hours,
    /// Franja de «todo el día».
    Banners,
    Month,
}

/// Casilla en la que esta la cita y la forma de su rejilla.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub board: Board,
    pub column: i64,
    pub columns: i64,
    pub row: i64,
    pub rows: i64,
    /// Minuto del dia en que se dibuja y alto de un minuto, en la rejilla de horas.
    pub minute: i64,
    pub first_minute: i64,
    pub minute_px: f64,
    pub height: f64,
}

/// Cuantos dias y minutos se mueve la cita al arrastrarla esa distancia en una rejilla de ese tamaño.
fn shift(place: &Place, dx: f64, dy: f64, width: f64, height: f64) -> (i64, i64) {
    if width <= 0.0 || height <= 0.0 {
        return (0, 0);
    }
    let cells = |distance: f64, size: f64, count: i64, from: i64| {
        ((distance / (size / count as f64)).round() as i64).clamp(-from, count - 1 - from)
    };
    let columns = cells(dx, width, place.columns, place.column);
    match place.board {
        Board::Banners => (columns, 0),
        Board::Month => (columns + 7 * cells(dy, height, place.rows, place.row), 0),
        Board::Hours => {
            let last = place.first_minute + (height / place.minute_px).round() as i64 - STEP;
            let wanted = place.minute as f64 + dy / place.minute_px;
            let target = ((wanted / STEP as f64).round() as i64 * STEP).clamp(place.first_minute, last.max(place.first_minute));
            // Sin subir ni bajar conserva su hora, aunque no sea de las de cuarto en cuarto.
            (columns, if dy.abs() < STEP as f64 * place.minute_px / 2.0 { 0 } else { target - place.minute })
        }
    }
}

/// La sombra: donde y que dice.
#[derive(Clone, Debug, PartialEq)]
struct Shadow {
    title: String,
    label: String,
    color: Color,
    column: i32,
    row: i32,
    top: f64,
    height: Option<f64>,
}

struct Layer {
    show: SetState<Option<Shadow>>,
    anchor: HookRef<Option<IInspectable>>,
}

thread_local! {
    static LAYERS: RefCell<HashMap<Board, Layer>> = RefCell::default();
}

fn show(board: Board, shadow: Option<Shadow>) {
    let setter = LAYERS.with_borrow(|layers| layers.get(&board).map(|layer| layer.show.clone()));
    if let Some(setter) = setter {
        setter.call(shadow);
    }
}

fn size(board: Board) -> Option<(f64, f64)> {
    LAYERS.with_borrow(|layers| layers.get(&board).and_then(|layer| layer.anchor.borrow().as_ref().and_then(crate::native::actual_size)))
}

/// Capa que cubre las casillas de una rejilla. Vacia no recibe clics.
pub fn layer(board: Board, columns: i64, rows: i64) -> Element {
    component(ShadowLayer, LayerProps { board, columns, rows })
}

#[derive(Clone, PartialEq)]
struct LayerProps {
    board: Board,
    columns: i64,
    rows: i64,
}

struct ShadowLayer;

impl Component<LayerProps> for ShadowLayer {
    fn render(&self, props: &LayerProps, cx: &mut RenderCx) -> Element {
        let (shadow, set_shadow) = cx.use_state(None::<Shadow>);
        let anchor = cx.use_ref(None::<IInspectable>);
        LAYERS.with_borrow_mut(|layers| layers.insert(props.board, Layer { show: set_shadow, anchor: anchor.clone() }));
        let ghost: Element = match shadow {
            None => Element::Empty,
            Some(shadow) => {
                let text = vstack((
                    line(shadow.label).font_size(11.5).semibold().foreground(Color { a: 255, r: 255, g: 255, b: 255 }),
                    line(shadow.title).font_size(11.5).foreground(Color { a: 255, r: 255, g: 255, b: 255 }),
                ));
                let ghost = border(text)
                    .padding(Thickness::xy(6.0, 2.0))
                    .corner_radius(5.0)
                    .background(Color { a: 235, ..shadow.color })
                    .vertical_alignment(VerticalAlignment::Top)
                    .margin(Thickness { left: 2.0, top: shadow.top, right: 2.0, bottom: 0.0 });
                let ghost = match shadow.height {
                    Some(height) => ghost.height(height.max(36.0)),
                    None => ghost,
                };
                ghost.grid_column(shadow.column).grid_row(shadow.row).into()
            }
        };
        let probe = Element::Custom(CustomElementHandle::new(Probe(anchor)));
        grid((probe, grid((ghost,)).columns(vec![GridLength::Star(1.0); props.columns as usize]).rows(vec![GridLength::Star(1.0); props.rows as usize]))).into()
    }
}

/// Control vacio que ocupa toda la capa, para saber cuanto mide.
#[derive(Clone)]
struct Probe(HookRef<Option<IInspectable>>);

impl CustomElement for Probe {
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn kind_name(&self) -> &'static str { "CalendarProbe" }
    fn eq_dyn(&self, other: &dyn CustomElement) -> bool { other.as_any().is::<Self>() }
    fn clone_dyn(&self) -> Box<dyn CustomElement> { Box::new(self.clone()) }

    fn mount(&self, backend: &mut dyn Backend) -> ControlId {
        let id = backend.create(ControlKind::Grid);
        self.0.set(backend.get_native_element(id));
        id
    }

    fn update(&self, _: &dyn CustomElement, _: ControlId, _: &mut dyn Backend) {}
}

/// La cita `chip`, que se puede arrastrar si `event` se puede cambiar.
pub fn draggable(state: &AppState, event: &CalendarEvent, color: Color, place: Place, chip: Border) -> Element {
    let movable = state.can_edit(event) && !state.cal.working && event.start_epoch.is_some();
    component(Chip, ChipProps { event: event.clone(), color, place, chip, movable })
}

#[derive(Clone)]
struct ChipProps {
    event: CalendarEvent,
    color: Color,
    place: Place,
    chip: Border,
    movable: bool,
}

/// Un trozo de interfaz no se puede comparar: se dibuja siempre, como cuando no era un componente.
impl PartialEq for ChipProps {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

#[derive(Clone, Copy)]
struct Drag {
    x: f64,
    y: f64,
    /// Dias y minutos; `None` mientras aun puede ser un clic.
    to: Option<(i64, i64)>,
}

struct Chip;

impl Component<ChipProps> for Chip {
    fn render(&self, props: &ChipProps, cx: &mut RenderCx) -> Element {
        let drag = cx.use_ref(None::<Drag>);
        let key = props.event.key();
        let chip = props.chip.clone().on_tapped(move || store::select_event(Some(key.clone())));
        if !props.movable {
            return chip.into();
        }
        let on_press = {
            let drag = drag.clone();
            move |info: PointerEventInfo| {
                if info.is_left_button_pressed {
                    drag.set(Some(Drag { x: info.window_x, y: info.window_y, to: None }));
                }
            }
        };
        let on_move = {
            let (drag, props) = (drag.clone(), props.clone());
            move |info: PointerEventInfo| {
                let Some(mut current) = *drag.borrow() else { return };
                let (dx, dy) = (info.window_x - current.x, info.window_y - current.y);
                if current.to.is_none() && dx.hypot(dy) < THRESHOLD {
                    return;
                }
                let Some((width, height)) = size(props.place.board) else { return };
                let to = shift(&props.place, dx, dy, width, height);
                if current.to != Some(to) {
                    current.to = Some(to);
                    drag.set(Some(current));
                    show(props.place.board, shadow(&props, to));
                }
            }
        };
        // Como en los divisores: al soltar, la captura se pierde antes de que llegue el aviso de soltar.
        let finish = {
            let (drag, event, board) = (drag.clone(), props.event.clone(), props.place.board);
            move || {
                if let Some(to) = drag.replace(None).and_then(|drag| drag.to) {
                    show(board, None);
                    if to != (0, 0) {
                        event_edit::ask_move(&event, to.0, to.1);
                    }
                }
            }
        };
        let undo = {
            let board = props.place.board;
            move || {
                drag.set(None);
                show(board, None);
            }
        };
        let on_release = finish.clone();
        chip.capture_pointer_on_press()
            .on_pointer_pressed(on_press)
            .on_pointer_moved(on_move)
            .on_pointer_released(move |_: PointerEventInfo| on_release())
            .on_pointer_canceled(undo)
            .on_pointer_capture_lost(finish)
            .into()
    }
}

fn shadow(props: &ChipProps, (days, minutes): (i64, i64)) -> Option<Shadow> {
    let place = &props.place;
    let cell = place.row * 7 + place.column + days;
    let moved = event_edit::moved(&props.event, days, minutes)?;
    let day = planner::capitalize(&planner::short_date(moved.start.date()));
    let label = if planner::is_banner(&props.event) {
        day
    } else {
        format!("{day} · {}", moved.start.format("%H:%M"))
    };
    let (column, row) = if place.board == Board::Month { (cell % 7, cell / 7) } else { (place.column + days, 0) };
    let top = if place.board == Board::Hours { (place.minute + minutes - place.first_minute) as f64 * place.minute_px + 1.0 } else { 0.0 };
    Some(Shadow {
        title: props.event.title.clone(),
        label,
        color: props.color,
        column: column as i32,
        row: row as i32,
        top,
        height: (place.board == Board::Hours).then_some(place.height),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(board: Board) -> Place {
        Place {
            board,
            column: 1,
            columns: 7,
            row: 2,
            rows: 6,
            minute: 9 * 60 + 5,
            first_minute: 7 * 60,
            minute_px: 1.0,
            height: 60.0,
        }
    }

    #[test]
    fn hours_go_in_quarters_and_stay_in_the_grid() {
        let hours = place(Board::Hours);
        let shift = |dx: f64, dy: f64| super::shift(&hours, dx, dy, 700.0, 900.0);
        assert_eq!(shift(130.0, 3.0), (1, 0), "de lado conserva las 9:05");
        assert_eq!(shift(0.0, 40.0), (0, 40), "queda a las 9:45");
        assert_eq!(shift(-900.0, -900.0), (-1, -125), "ni antes del primer dia ni de las 7:00");
        assert_eq!(shift(9000.0, 9000.0), (5, 760), "ni mas alla del ultimo cuarto");
        assert_eq!(super::shift(&hours, 100.0, 100.0, 0.0, 0.0), (0, 0));
    }

    #[test]
    fn the_month_moves_by_days_and_weeks() {
        assert_eq!(shift(&place(Board::Month), -100.0, 100.0, 700.0, 600.0), (6, 0));
        assert_eq!(shift(&place(Board::Month), 0.0, -900.0, 700.0, 600.0), (-14, 0));
        assert_eq!(shift(&place(Board::Banners), 200.0, 300.0, 700.0, 20.0), (2, 0));
    }
}
