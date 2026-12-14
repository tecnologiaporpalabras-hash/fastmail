//! Menu contextual de WinUI (MenuFlyout) con iconos, colores y atajos, como el de Outlook.
//!
//! Reactor solo sabe colgar menus de botones y sin iconos, asi que este se crea con enlaces
//! propios (`menu_bindings.rs`) y se abre con `ShowAt` sobre el elemento pulsado, en el punto del
//! puntero. WinUI separa mas las opciones cuando el menu se abre con el dedo, asi que con
//! pantalla tactil se ve mas grande sin hacer nada aqui. Si algo falla se usa el menu de Win32.

use std::cell::RefCell;
use std::rc::Rc;

use windows_core::{IInspectable, Interface};

use crate::menu_bindings as xaml;
use crate::native;

/// Color de un icono (como los de Outlook: responder en morado, reenviar en azul...).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint(pub u8, pub u8, pub u8);

pub const PURPLE: Tint = Tint(0x88, 0x3D, 0xB2);
pub const BLUE: Tint = Tint(0x0F, 0x6C, 0xBD);
pub const RED: Tint = Tint(0xD1, 0x34, 0x38);
pub const GREEN: Tint = Tint(0x10, 0x7C, 0x10);
pub const ORANGE: Tint = Tint(0xCA, 0x50, 0x10);

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Item { text: String, glyph: &'static str, tint: Option<Tint>, shortcut: Option<&'static str>, enabled: bool },
    Sub { text: String, glyph: &'static str, children: Vec<Entry> },
    Separator,
}

impl Entry {
    pub fn item(text: impl Into<String>, glyph: &'static str) -> Self {
        Self::Item { text: text.into(), glyph, tint: None, shortcut: None, enabled: true }
    }

    pub fn sub(text: impl Into<String>, glyph: &'static str, children: Vec<Entry>) -> Self {
        Self::Sub { text: text.into(), glyph, children }
    }

    pub fn tint(mut self, color: Tint) -> Self {
        if let Self::Item { tint, .. } = &mut self {
            *tint = Some(color);
        }
        self
    }

    pub fn shortcut(mut self, keys: &'static str) -> Self {
        if let Self::Item { shortcut, .. } = &mut self {
            *shortcut = Some(keys);
        }
        self
    }

    pub fn enabled(mut self, value: bool) -> Self {
        if let Self::Item { enabled, .. } = &mut self {
            *enabled = value;
        }
        self
    }
}

type Pick = Rc<dyn Fn(String)>;

/// Abre el menu en el puntero. `anchor`: elemento de WinUI sobre el que se abre (la fila
/// pulsada); sin el, cualquiera de la misma ventana. `pick` recibe el texto de la opcion.
pub fn show(entries: Vec<Entry>, anchor: Option<IInspectable>, pick: impl Fn(String) + 'static) {
    let pick: Pick = Rc::new(pick);
    let row = anchor.is_some();
    let anchor = anchor.or_else(|| native::menu_anchor(None));
    let shown = anchor.is_some_and(|anchor| show_flyout(&entries, &anchor, row, pick.clone()).is_ok());
    if !shown && let Some(label) = native::show_row_menu(&to_win32(&entries)) {
        pick(label);
    }
}

thread_local! {
    /// El menu abierto: se guarda para que no se libere mientras se ve.
    static OPEN: RefCell<Option<xaml::MenuFlyout>> = const { RefCell::new(None) };
}

fn show_flyout(entries: &[Entry], anchor: &IInspectable, row: bool, pick: Pick) -> windows_core::Result<()> {
    let flyout = xaml::MenuFlyout::new()?;
    let items = flyout.Items()?;
    for entry in entries {
        items.Append(&build(entry, &pick)?)?;
    }
    let target: xaml::UIElement = anchor.cast()?;
    let options = xaml::FlyoutShowOptions::new()?;
    if let Some(position) = pointer_in(&target, row) {
        options.SetPosition(Some(position))?;
    }
    // Abajo a la derecha del puntero, como los menus del sistema (y hacia arriba si no cabe).
    options.SetPlacement(xaml::FlyoutPlacementMode::BottomEdgeAlignedLeft)?;
    let base: xaml::FlyoutBase = flyout.cast()?;
    let _ = base
        .Closed(|_, _| {
            OPEN.with(|open| open.borrow_mut().take());
        })
        .map(|revoker| revoker.into_token());
    base.ShowAtWithOptions(&target.cast::<xaml::DependencyObject>()?, &options)?;
    OPEN.with(|open| *open.borrow_mut() = Some(flyout));
    Ok(())
}

fn build(entry: &Entry, pick: &Pick) -> windows_core::Result<xaml::MenuFlyoutItemBase> {
    match entry {
        Entry::Separator => xaml::MenuFlyoutSeparator::new()?.cast(),
        Entry::Item { text, glyph, tint, shortcut, enabled } => {
            let item = xaml::MenuFlyoutItem::new()?;
            item.SetText(text)?;
            item.SetIcon(&icon(glyph, *tint)?)?;
            if let Some(keys) = shortcut {
                item.SetKeyboardAcceleratorTextOverride(keys)?;
            }
            if *enabled {
                let pick = pick.clone();
                let text = text.clone();
                // El manejador vive lo que viva la opcion: no se retira al soltar el revocador.
                let _ = item.Click(move |_, _| pick(text.clone())).map(|revoker| revoker.into_token());
            } else {
                item.cast::<xaml::Control>()?.SetIsEnabled(false)?;
            }
            item.cast()
        }
        Entry::Sub { text, glyph, children } => {
            let sub = xaml::MenuFlyoutSubItem::new()?;
            sub.SetText(text)?;
            sub.SetIcon(&icon(glyph, None)?)?;
            let items = sub.Items()?;
            for child in children {
                items.Append(&build(child, pick)?)?;
            }
            sub.cast()
        }
    }
}

fn icon(glyph: &str, tint: Option<Tint>) -> windows_core::Result<xaml::IconElement> {
    let icon = xaml::FontIcon::new()?;
    icon.SetGlyph(glyph)?;
    if let Some(Tint(r, g, b)) = tint {
        let brush = xaml::SolidColorBrush::CreateInstanceWithColor(xaml::Color { a: 255, r, g, b })?;
        icon.cast::<xaml::IconElement>()?.SetForeground(&brush.cast::<xaml::Brush>()?)?;
    }
    icon.cast()
}

thread_local! {
    /// Ultima pulsacion en una fila, en pixeles de WinUI de la ventana, y cuando fue.
    static PRESS: std::cell::Cell<Option<(f64, f64, std::time::Instant)>> = const { std::cell::Cell::new(None) };
}

pub fn remember_press(x: f64, y: f64) {
    PRESS.with(|press| press.set(Some((x, y, std::time::Instant::now()))));
}

/// Punto de la pulsacion relativo a `target`, en pixeles de WinUI. Con el dedo el cursor del
/// raton no se mueve, asi que vale la ultima pulsacion en la fila si es de hace un momento
/// (mantener pulsado tarda alrededor de un segundo); si no, el cursor.
fn pointer_in(target: &xaml::UIElement, row: bool) -> Option<xaml::Point> {
    let origin = target.TransformToVisual(None::<&xaml::UIElement>).ok()?.TransformPoint(xaml::Point { x: 0.0, y: 0.0 }).ok()?;
    let recent = PRESS.with(|press| press.get()).filter(|(_, _, at)| row && at.elapsed() < std::time::Duration::from_secs(2));
    let (x, y) = match recent {
        Some((x, y, _)) => (x, y),
        None => {
            let (x, y) = native::cursor_in_active_window()?;
            let scale = target.XamlRoot().ok()?.RasterizationScale().ok()?.max(0.5);
            (x as f64 / scale, y as f64 / scale)
        }
    };
    Some(xaml::Point { x: x as f32 - origin.x, y: y as f32 - origin.y })
}

fn to_win32(entries: &[Entry]) -> Vec<windows_reactor::MenuItemDef> {
    use windows_reactor::MenuItemDef;
    entries
        .iter()
        .map(|entry| match entry {
            Entry::Separator => MenuItemDef::Separator,
            Entry::Item { text, enabled, .. } => MenuItemDef::Item { text: text.clone(), is_enabled: *enabled },
            Entry::Sub { text, children, .. } => MenuItemDef::SubItem { text: text.clone(), children: to_win32(children) },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_win32_fallback_keeps_texts_submenus_and_disabled_items() {
        let entries = vec![
            Entry::item("Responder", "\u{E8CA}").tint(PURPLE).shortcut("Ctrl+R"),
            Entry::Separator,
            Entry::sub("Remitente", "\u{E77B}", vec![Entry::item("Bloquear remitente", "\u{E8F8}").enabled(false)]),
        ];
        let win32 = to_win32(&entries);
        assert_eq!(win32.len(), 3);
        assert!(matches!(&win32[0], windows_reactor::MenuItemDef::Item { text, is_enabled: true } if text == "Responder"));
        assert!(matches!(&win32[2], windows_reactor::MenuItemDef::SubItem { children, .. }
            if matches!(&children[0], windows_reactor::MenuItemDef::Item { is_enabled: false, .. })));
    }
}
