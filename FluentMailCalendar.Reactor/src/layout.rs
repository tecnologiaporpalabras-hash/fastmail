//! Reparto del sitio segun el ancho de la ventana, como el nuevo Outlook: con poco ancho se esconde
//! el panel de carpetas, despues el lector, y la cinta pasa de textos a iconos y de ahi a un menu.

use std::cell::Cell;

/// Ancho de la barra de navegacion de la izquierda.
pub const RAIL: f64 = 48.0;
const WIDE_FROM: f64 = 1180.0;
const MEDIUM_FROM: f64 = 860.0;

thread_local! {
    static WIDTH: Cell<f64> = const { Cell::new(1360.0) };
    static SCALE: Cell<f64> = const { Cell::new(1.0) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    /// Una sola columna: la lista o el correo abierto.
    Narrow,
    /// Lista y lector; las carpetas se abren por encima.
    Medium,
    /// Carpetas, lista y lector.
    Wide,
}

/// Lo fija la ventana principal en cada dibujo. `scale`: 1 al 100 %, 2 al 200 %.
pub fn set_window(width: f64, scale: f64) {
    if width > 0.0 {
        WIDTH.set(width);
    }
    if scale > 0.0 {
        SCALE.set(scale);
    }
}

pub fn width() -> f64 {
    WIDTH.get()
}

pub fn size() -> Size {
    size_for(width())
}

fn size_for(width: f64) -> Size {
    if width >= WIDE_FROM {
        Size::Wide
    } else if width >= MEDIUM_FROM {
        Size::Medium
    } else {
        Size::Narrow
    }
}

/// Anchos de carpetas, lista, lector y Mi dia. `None` ocupa lo que quede.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Columns {
    pub folders: f64,
    pub list: Option<f64>,
    pub reader: Option<f64>,
    pub my_day: f64,
}

/// Con Mi dia abierto, el lector no baja de un ancho util.
pub fn my_day_fits(width: f64, hide_folders: bool) -> bool {
    let folders = if hide_folders { 0.0 } else { 248.0 };
    size_for(width) == Size::Wide && width - RAIL - folders - 400.0 - 300.0 >= 340.0
}

/// `reading`: hay algo abierto en el lector (un correo, un archivo o la redaccion).
pub fn columns(width: f64, hide_folders: bool, my_day: bool, reading: bool) -> Columns {
    match size_for(width) {
        Size::Wide => {
            let folders = if hide_folders { 0.0 } else { 248.0 };
            let my_day = if my_day && my_day_fits(width, hide_folders) { 300.0 } else { 0.0 };
            Columns { folders, list: Some(400.0), reader: None, my_day }
        }
        Size::Medium => Columns { folders: 0.0, list: Some(350.0), reader: None, my_day: 0.0 },
        Size::Narrow if reading => Columns { folders: 0.0, list: Some(0.0), reader: None, my_day: 0.0 },
        Size::Narrow => Columns { folders: 0.0, list: None, reader: Some(0.0), my_day: 0.0 },
    }
}

/// Ancho de una columna lateral fija de Contactos y Tareas: con poco sitio cede parte al detalle.
pub fn side_column(width: f64) -> f64 {
    if size() == Size::Narrow { width * 0.62 } else { width }
}

/// Ancho de la lista de correos, para saber cuanto texto cabe en cada fila.
pub fn list_width() -> f64 {
    match size() {
        Size::Wide => 400.0,
        Size::Medium => 350.0,
        Size::Narrow => width() - RAIL - 16.0,
    }
}

/// Ancho del lector, para saber cuanto cabe en sus barras.
pub fn reader_width(hide_folders: bool, my_day: bool) -> f64 {
    let columns = columns(width(), hide_folders, my_day, true);
    width() - RAIL - columns.folders - columns.list.unwrap_or(0.0) - columns.my_day - 20.0
}

/// Ancho del buscador de la barra de titulo, o `None` si solo cabe su icono.
pub fn search_width() -> Option<f64> {
    search_width_for(width(), SCALE.get())
}

/// WinUI reserva a la derecha los botones de la ventana (144) sin descontar la escala de la pantalla:
/// al 200 % ocupan el doble.
fn search_width_for(width: f64, scale: f64) -> Option<f64> {
    let tools = if size_for(width) == Size::Wide { 150.0 } else { 44.0 };
    let room = width - 144.0 * scale - tools - 2.0 * RAIL - 24.0;
    (room >= 240.0).then(|| room.min(540.0))
}

/// Ancho aproximado de un texto en Segoe UI. Reactor no mide: basta para decidir si cabe.
pub fn text_width(text: &str, font_size: f64) -> f64 {
    let units: f64 = text
        .chars()
        .map(|ch| match ch {
            'i' | 'j' | 'l' | 'í' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.26,
            'f' | 'r' | 't' | ' ' | '(' | ')' | '-' | '/' => 0.35,
            'm' | 'w' | 'M' | 'W' => 0.88,
            ch if ch.is_uppercase() => 0.66,
            _ => 0.55,
        })
        .sum();
    units * font_size
}

/// Corta el texto, con puntos suspensivos, a lo que cabe en ese ancho.
pub fn clip(text: &str, width: f64, font_size: f64) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text_width(&text, font_size) <= width {
        return text;
    }
    let mut room = width - 0.8 * font_size;
    let mut cut = String::new();
    for ch in text.chars() {
        room -= text_width(ch.encode_utf8(&mut [0; 4]), font_size);
        if room < 0.0 {
            break;
        }
        cut.push(ch);
    }
    format!("{}…", cut.trim_end())
}

/// Como se ve un boton de la cinta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Show {
    Full,
    Icon,
    Overflow,
}

/// Lo que ocupa cada elemento de la cinta, entero y solo con el icono (igual, si no se puede encoger).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub full: f64,
    pub icon: f64,
}

/// Reparte la cinta de derecha a izquierda: primero se quitan los textos y, si aun no cabe, los
/// botones del final pasan al menu. `menu` es lo que ocupa el boton de ese menu.
pub fn fit_ribbon(items: &[Extent], available: f64, menu: f64) -> Vec<Show> {
    let mut show = vec![Show::Full; items.len()];
    let mut total: f64 = items.iter().map(|item| item.full).sum();
    for index in (0..items.len()).rev() {
        if total <= available {
            return show;
        }
        if items[index].icon < items[index].full {
            show[index] = Show::Icon;
            total -= items[index].full - items[index].icon;
        }
    }
    if total <= available {
        return show;
    }
    for index in (1..items.len()).rev() {
        show[index] = Show::Overflow;
        total -= items[index].icon;
        if total + menu <= available {
            break;
        }
    }
    show
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ribbon_loses_labels_first_and_then_buttons_from_the_end() {
        let items = [Extent { full: 100.0, icon: 30.0 }, Extent { full: 10.0, icon: 10.0 }, Extent { full: 80.0, icon: 30.0 }];
        assert_eq!(fit_ribbon(&items, 190.0, 30.0), [Show::Full, Show::Full, Show::Full]);
        assert_eq!(fit_ribbon(&items, 150.0, 30.0), [Show::Full, Show::Full, Show::Icon]);
        assert_eq!(fit_ribbon(&items, 75.0, 30.0), [Show::Icon, Show::Full, Show::Icon]);
        assert_eq!(fit_ribbon(&items, 69.0, 30.0), [Show::Icon, Show::Overflow, Show::Overflow]);
        // El primero, Nuevo correo, no se esconde nunca.
        assert_eq!(fit_ribbon(&items, 5.0, 30.0)[0], Show::Icon);
        assert!(fit_ribbon(&[], 0.0, 30.0).is_empty());
    }

    #[test]
    fn columns_always_leave_room_to_read() {
        for width in (480..2600).step_by(20).map(f64::from) {
            for (hide, day, reading) in [(false, false, false), (false, true, true), (true, true, true), (true, false, false)] {
                let columns = columns(width, hide, day, reading);
                let fixed = RAIL + columns.folders + columns.list.unwrap_or(0.0) + columns.reader.unwrap_or(0.0) + columns.my_day;
                assert!(width - fixed >= 340.0, "{width} {columns:?}");
                assert!(columns.list.is_none() || columns.reader.is_none());
            }
        }
    }

    #[test]
    fn clipped_text_fits_in_its_width() {
        assert_eq!(clip("Hola  mundo", 400.0, 14.0), "Hola mundo");
        let cut = clip("Presupuesto revisado con un asunto larguísimo", 120.0, 14.0);
        assert!(cut.ends_with('…') && text_width(&cut, 14.0) <= 134.0, "{cut}");
        assert_eq!(clip("abc", 0.0, 14.0), "…");
    }

    #[test]
    fn search_shrinks_with_the_window_and_becomes_an_icon() {
        assert_eq!(search_width_for(1920.0, 1.0), Some(540.0));
        assert_eq!(search_width_for(1000.0, 2.0), Some(540.0));
        assert_eq!(search_width_for(800.0, 2.0), Some(348.0));
        assert_eq!(search_width_for(600.0, 2.0), None);
    }
}
