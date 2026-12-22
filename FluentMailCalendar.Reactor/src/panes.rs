//! Divisores entre las tarjetas del correo: se arrastran para repartir el ancho a gusto.
//!
//! Mientras se arrastra solo cambia la columna nativa; el estado (y el ancho con el que se recorta el
//! texto de las filas) se pone al dia al soltar. Asi no se redibuja toda la ventana en cada paso.

use std::time::{Duration, Instant};

use windows_core::IInspectable;
use windows_reactor::*;

use crate::layout::{self, Columns, Pane};
use crate::{native, store};

/// Ancho de la zona que se puede agarrar, centrada en el hueco entre dos tarjetas.
const GRIP: f64 = 10.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// Divisor a la derecha de `pane`. Va siempre en la rejilla, vacio si esa tarjeta no se ve: si
/// apareciera y desapareciera, las demas cambiarian de sitio.
pub fn splitter(pane: Pane, columns: Columns) -> Border {
    let shown = match pane {
        Pane::Folders => columns.folders > 0.0,
        Pane::List => columns.list.is_some_and(|width| width > 0.0),
    };
    let grip = if shown { component(Splitter, SplitterProps { pane, columns }) } else { Element::Empty };
    border(grip)
        .width(GRIP)
        .horizontal_alignment(HorizontalAlignment::Left)
        .margin(Thickness { left: -GRIP / 2.0, top: 0.0, right: 0.0, bottom: 0.0 })
        .grid_column(pane.column() + 1)
}

#[derive(Clone, PartialEq)]
struct SplitterProps {
    pane: Pane,
    columns: Columns,
}

/// Arrastre en curso: de donde sale y hasta donde ha llegado.
#[derive(Clone, Copy)]
struct Drag {
    from_x: f64,
    from: f64,
    to: f64,
}

struct Splitter;

impl Component<SplitterProps> for Splitter {
    fn render(&self, props: &SplitterProps, cx: &mut RenderCx) -> Element {
        let (hover, set_hover) = cx.use_state(false);
        let (dragging, set_dragging) = cx.use_state(false);
        let drag = cx.use_ref(None::<Drag>);
        let last_press = cx.use_ref(None::<Instant>);
        let anchor = cx.use_ref(None::<IInspectable>);
        let SplitterProps { pane, columns } = *props;

        let on_press = {
            let (drag, set_dragging) = (drag.clone(), set_dragging.clone());
            move |info: PointerEventInfo| {
                if !info.is_left_button_pressed {
                    return;
                }
                let now = Instant::now();
                if last_press.replace(Some(now)).is_some_and(|last| now - last < DOUBLE_CLICK) {
                    last_press.set(None);
                    store::set_pane_width(pane, None);
                    return;
                }
                let from = columns.width_of(pane);
                drag.set(Some(Drag { from_x: info.window_x, from, to: from }));
                set_dragging.call(true);
            }
        };
        let on_move = {
            let (drag, anchor) = (drag.clone(), anchor.clone());
            move |info: PointerEventInfo| {
                let Some(mut current) = *drag.borrow() else {
                    return;
                };
                let to = layout::resized(layout::width(), columns, pane, current.from + info.window_x - current.from_x);
                if to != current.to {
                    current.to = to;
                    drag.set(Some(current));
                    resize(&anchor, pane, to);
                }
            }
        };
        // Al soltar, la captura se pierde antes de que llegue el aviso de soltar: vale el primero.
        let finish = {
            let (drag, set_dragging) = (drag.clone(), set_dragging.clone());
            move || {
                let finished = drag.replace(None);
                set_dragging.call(false);
                if let Some(finished) = finished.filter(|drag| drag.to != drag.from) {
                    store::set_pane_width(pane, Some(finished.to));
                }
            }
        };
        let undo = {
            let (drag, anchor) = (drag.clone(), anchor.clone());
            move || {
                if let Some(unfinished) = drag.replace(None) {
                    resize(&anchor, pane, unfinished.from);
                }
                set_dragging.call(false);
            }
        };

        let on_release = finish.clone();
        let mark = border(Element::Empty)
            .width(3.0)
            .corner_radius(1.5)
            .margin(Thickness::xy(0.0, 8.0))
            .horizontal_alignment(HorizontalAlignment::Center)
            .background(ThemeRef::Accent)
            .opacity(if dragging { 1.0 } else if hover { 0.6 } else { 0.0 });
        let (enter, leave) = (set_hover.clone(), set_hover);
        border(grid((Element::Custom(CustomElementHandle::new(Anchor(anchor))), mark)))
            .background(Color::transparent())
            .tooltip("Arrastra para cambiar el ancho. Doble clic para volver al original.")
            .capture_pointer_on_press()
            .on_pointer_entered(move |_: PointerEventInfo| enter.call(true))
            .on_pointer_exited(move || leave.call(false))
            .on_pointer_pressed(on_press)
            .on_pointer_moved(on_move)
            .on_pointer_released(move |_: PointerEventInfo| on_release())
            .on_pointer_canceled(undo)
            .on_pointer_capture_lost(finish)
            .into()
    }
}

fn resize(anchor: &HookRef<Option<IInspectable>>, pane: Pane, width: f64) {
    if let Some(anchor) = anchor.borrow().as_ref() {
        // Si no se pudiera, el ancho nuevo se aplica igualmente al soltar.
        let _ = native::set_column_width(anchor, pane.column() as u32, width);
    }
}

/// Control vacio que da acceso a los nativos: la rejilla de las tarjetas y el cursor del divisor.
#[derive(Clone)]
struct Anchor(HookRef<Option<IInspectable>>);

impl CustomElement for Anchor {
    fn as_any(&self) -> &dyn std::any::Any { self }
    fn kind_name(&self) -> &'static str { "PaneSplitterAnchor" }
    fn eq_dyn(&self, other: &dyn CustomElement) -> bool { other.as_any().is::<Self>() }
    fn clone_dyn(&self) -> Box<dyn CustomElement> { Box::new(self.clone()) }

    fn mount(&self, backend: &mut dyn Backend) -> ControlId {
        let id = backend.create(ControlKind::Grid);
        if let Some(element) = backend.get_native_element(id) {
            native::defer_on_parent(element.clone(), native::OnParent::ResizeCursor);
            self.0.set(Some(element));
            if let Some(ui) = native::ui_marshaller() {
                crate::apply_swipe_modes_later(ui);
            }
        }
        id
    }

    fn update(&self, _: &dyn CustomElement, _: ControlId, _: &mut dyn Backend) {}
}
