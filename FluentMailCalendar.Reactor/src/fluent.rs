//! Botones de barra al estilo del Windows Community Toolkit (TabbedCommandBar / AppBarButton):
//! icono de 16 px, texto de 13 px, sin marco, con resalte suave al pasar el raton.
//!
//! Reactor solo deja poner texto e iconos de 20 px dentro de un `Button`. Por eso el aspecto se
//! dibuja aparte y encima va un `Button` sutil sin contenido que lo cubre entero: el pone el
//! resalte al pasar y pulsar, el foco de teclado, la descripcion emergente y los menus.

use std::rc::Rc;

use windows_reactor::*;

use crate::context_menu::{Entry, Tint};
use crate::layout::{Extent, text_width};

const FLUENT_ICONS: &str = "Segoe Fluent Icons";
const CHEVRON_DOWN: &str = "\u{E70D}";

type Action = Rc<dyn Fn()>;
type Pick = Rc<dyn Fn(String)>;

enum Popup {
    None,
    /// Menu con iconos (CommandBarFlyout desplegado).
    Icons(Vec<CommandBarCommandDef>, Pick),
    /// Lista de opciones de texto (MenuFlyout), para fuentes o tamanos.
    Text(Vec<MenuItemDef>, Pick),
    /// Nota de solo lectura.
    Note(String),
}

pub struct Tool {
    glyph: Option<String>,
    label: String,
    tooltip: String,
    enabled: bool,
    checked: bool,
    primary: bool,
    wide: bool,
    /// Relleno con el color de acento, como "Nuevo correo".
    filled: bool,
    /// Solo el icono, porque no cabe el texto.
    compact: bool,
    plain_menu: bool,
    tint: Option<Tint>,
    on_click: Option<Action>,
    popup: Popup,
}

/// Boton con icono y texto. `label` vacio deja solo el icono (pon entonces `tooltip`).
pub fn tool(glyph: &str, label: impl Into<String>) -> Tool {
    Tool {
        glyph: (!glyph.is_empty()).then(|| glyph.to_string()),
        label: label.into(),
        tooltip: String::new(),
        enabled: true,
        checked: false,
        primary: false,
        wide: false,
        filled: false,
        compact: false,
        plain_menu: false,
        tint: None,
        on_click: None,
        popup: Popup::None,
    }
}

/// Solo icono, con su descripcion emergente.
pub fn icon_tool(glyph: &str, tooltip: &str) -> Tool {
    tool(glyph, "").tooltip(tooltip)
}

impl Tool {
    pub fn tooltip(mut self, text: impl Into<String>) -> Self {
        self.tooltip = text.into();
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Opcion activa (negrita, fuente, "Trabajar sin conexion"...): fondo tenue e icono de acento.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Accion principal del grupo, como "Nuevo correo": icono de acento y texto en seminegrita.
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    /// Fila de ancho completo, para listas de navegacion como la de Archivo.
    pub fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    /// Accion principal de la cinta, rellena con el color de acento.
    pub fn filled(mut self) -> Self {
        self.filled = true;
        self
    }

    /// Color del icono, los mismos del menu contextual: se reconoce la accion sin leerla.
    pub fn tint(mut self, tint: Tint) -> Self {
        self.tint = Some(tint);
        self
    }

    /// Deja solo el icono. El texto pasa a la descripcion emergente.
    pub fn compact(mut self) -> Self {
        self.compact = self.glyph.is_some();
        self
    }

    pub fn extent(&self) -> Extent {
        let arrow = if self.has_menu() { 17.0 } else { 0.0 };
        let icon = 34.0 + arrow;
        if self.label.is_empty() {
            return Extent { full: icon, icon };
        }
        let glyph = if self.glyph.is_some() { 23.0 } else { 0.0 };
        let full = 24.0 + glyph + text_width(&self.label, 13.0) + arrow;
        Extent { full, icon: if self.glyph.is_some() { icon } else { full } }
    }

    fn has_menu(&self) -> bool {
        !self.plain_menu && matches!(self.popup, Popup::Icons(..) | Popup::Text(..))
    }

    /// El mismo boton como opcion de menu, para lo que no cabe en la cinta, y lo que hace cada texto.
    pub fn into_entry(self) -> (Entry, Vec<(String, Action)>) {
        let name = if self.label.is_empty() { self.tooltip.split(" (").next().unwrap_or_default().to_string() } else { self.label.clone() };
        // `Entry` guarda codigos fijos: solo se usan para dibujar.
        let glyph: &'static str = self.glyph.as_deref().and_then(icons::known).unwrap_or("");
        let enabled = self.enabled;
        let children: Vec<(String, bool)> = match &self.popup {
            Popup::Icons(items, _) => items
                .iter()
                .filter_map(|item| match item {
                    CommandBarCommandDef::Button { label, icon } | CommandBarCommandDef::Toggle { label, icon } => {
                        Some((label.clone(), matches!(icon, Some(Icon::Symbol(Symbol::Accept)))))
                    }
                    CommandBarCommandDef::Separator => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        if enabled
            && !children.is_empty()
            && let Popup::Icons(_, pick) = self.popup
        {
            let entries = children
                .iter()
                .map(|(label, chosen)| Entry::item(label.clone(), if *chosen { icons::TASKS } else { "" }))
                .collect();
            let actions = children
                .into_iter()
                .map(|(label, _)| {
                    let (pick, text) = (pick.clone(), label.clone());
                    (label, Rc::new(move || pick(text.clone())) as Action)
                })
                .collect();
            return (Entry::sub(name, glyph, entries), actions);
        }
        let mut entry = Entry::item(name.clone(), if self.checked { icons::TASKS } else { glyph }).enabled(enabled && self.on_click.is_some());
        if let Some(tint) = self.tint {
            entry = entry.tint(tint);
        }
        (entry, self.on_click.map(|action| (name, action)).into_iter().collect())
    }

    pub fn on_click(mut self, action: impl Fn() + 'static) -> Self {
        self.on_click = Some(Rc::new(action));
        self
    }

    pub fn menu(mut self, items: Vec<CommandBarCommandDef>, on_item: impl Fn(String) + 'static) -> Self {
        self.popup = Popup::Icons(items, Rc::new(on_item));
        self
    }

    /// Menu de un boton que ya es una flecha.
    pub fn menu_without_arrow(mut self, items: Vec<CommandBarCommandDef>, on_item: impl Fn(String) + 'static) -> Self {
        self.plain_menu = true;
        self.menu(items, on_item)
    }

    /// Sin la flecha de menu, para un boton de solo icono que abre un menu.
    pub fn without_arrow(mut self) -> Self {
        self.plain_menu = true;
        self
    }

    pub fn text_menu(mut self, items: Vec<MenuItemDef>, on_item: impl Fn(String) + 'static) -> Self {
        self.popup = Popup::Text(items, Rc::new(on_item));
        self
    }

    pub fn note(mut self, text: impl Into<String>) -> Self {
        self.popup = Popup::Note(text.into());
        self
    }

    fn visual(&self) -> Border {
        let dim = !self.enabled;
        // Blanco en el tema claro y negro en el oscuro, donde el color de acento es claro.
        let on_accent = ThemeRef::custom("TextOnAccentFillColorPrimaryBrush");
        let icon_brush = if dim {
            BrushBinding::from(ThemeRef::DisabledText)
        } else if self.filled {
            BrushBinding::from(on_accent.clone())
        } else if let Some(Tint(r, g, b)) = self.tint {
            BrushBinding::from(tinted(r, g, b))
        } else if self.checked || self.primary {
            BrushBinding::from(ThemeRef::AccentText)
        } else {
            BrushBinding::from(ThemeRef::PrimaryText)
        };
        let text_brush = if dim { BrushBinding::from(ThemeRef::DisabledText) } else if self.filled { BrushBinding::from(on_accent) } else { BrushBinding::from(ThemeRef::PrimaryText) };
        let (icon_size, text_size, height) = if self.wide { (18.0, 14.0, 40.0) } else { (16.0, 13.0, 32.0) };

        let mut parts: Vec<Element> = Vec::new();
        if let Some(code) = &self.glyph {
            // Con clave: al pasar de un color fijo a uno del tema (boton que se apaga), el icono
            // reutilizado se quedaba sin color y no se veia.
            let state = if dim { "apagado" } else if self.checked { "marcado" } else { "activo" };
            parts.push(
                grid((text_block(code.clone())
                    .font_family(FLUENT_ICONS)
                    .font_size(icon_size)
                    .foreground(icon_brush)
                    .vertical_alignment(VerticalAlignment::Center)
                    .with_key(state),))
                .into(),
            );
        }
        let only_icon = self.label.is_empty() || self.compact;
        if !only_icon {
            let text = text_block(self.label.clone())
                .font_size(text_size)
                .foreground(text_brush)
                .vertical_alignment(VerticalAlignment::Center);
            parts.push(if self.primary || self.filled || (self.checked && self.wide) { text.semibold().into() } else { text.into() });
        }
        if self.has_menu() {
            parts.push(
                text_block(CHEVRON_DOWN)
                    .font_family(FLUENT_ICONS)
                    .font_size(8.0)
                    .foreground(ThemeRef::SecondaryText)
                    .vertical_alignment(VerticalAlignment::Center)
                    .margin(Thickness { left: 2.0, top: 2.0, right: 0.0, bottom: 0.0 })
                    .into(),
            );
        }
        let padding = if self.wide {
            Thickness::xy(12.0, 0.0)
        } else if only_icon {
            Thickness::xy(8.0, 0.0)
        } else {
            Thickness::xy(10.0, 0.0)
        };
        let visual = border(
            hstack(parts)
                .spacing(if self.wide { 12.0 } else { 7.0 })
                .vertical_alignment(VerticalAlignment::Center),
        )
        .height(height)
        .padding(padding)
        .corner_radius(4.0);
        let visual = if only_icon { visual.min_width(32.0) } else { visual };
        if self.filled && !dim {
            visual.background(ThemeRef::Accent).border_thickness(Thickness::uniform(1.0)).border_brush(Color::transparent())
        } else if self.checked {
            visual
                .background(ThemeRef::ControlFillSecondary)
                .border_brush(ThemeRef::ControlStroke)
                .border_thickness(Thickness::uniform(1.0))
        } else {
            visual.border_thickness(Thickness::uniform(1.0)).border_brush(Color::transparent())
        }
    }

    pub fn build(self) -> Element {
        let visual = self.visual();
        let tooltip = if self.tooltip.is_empty() { self.label.clone() } else { self.tooltip.clone() };
        let mut hit = button("")
            .subtle()
            .enabled(self.enabled)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .vertical_alignment(VerticalAlignment::Stretch);
        if let Some(action) = self.on_click {
            hit = hit.on_click(move || action());
        }
        hit = match self.popup {
            Popup::None => hit,
            Popup::Icons(items, pick) => hit
                .command_bar_flyout(Vec::new())
                .command_bar_flyout_secondary(items)
                .on_command_bar_flyout_click(move |item: String| pick(item)),
            Popup::Text(items, pick) => hit.menu_flyout(items).on_item_clicked(move |item: String| pick(item)),
            Popup::Note(text) => hit.flyout(text),
        };
        let hit = if tooltip.is_empty() { hit.automation_name("Botón") } else { hit.tooltip(tooltip.clone()).automation_name(tooltip) };
        let cell = grid((visual, hit));
        if self.wide { cell.horizontal_alignment(HorizontalAlignment::Stretch).into() } else { cell.into() }
    }
}

/// En el tema oscuro, los colores de los iconos se aclaran para que se sigan viendo.
fn tinted(r: u8, g: u8, b: u8) -> Color {
    if current_color_scheme() == ColorScheme::Dark {
        let lighter = |channel: u8| channel + (255 - channel) / 5 * 2;
        Color::rgb(lighter(r), lighter(g), lighter(b))
    } else {
        Color::rgb(r, g, b)
    }
}

impl From<Tool> for Element {
    fn from(tool: Tool) -> Self {
        tool.build()
    }
}

/// Codigos de Segoe Fluent Icons usados en las barras.
pub mod icons {
    pub const ADD: &str = "\u{E710}";
    pub const MAIL: &str = "\u{E715}";
    pub const DELETE: &str = "\u{E74D}";
    pub const ARCHIVE: &str = "\u{E7B8}";
    pub const MOVE: &str = "\u{E8DE}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const REPLY: &str = "\u{E8CA}";
    pub const REPLY_ALL: &str = "\u{E8C2}";
    pub const FORWARD: &str = "\u{E89C}";
    pub const READ: &str = "\u{E8C3}";
    pub const FLAG: &str = "\u{E7C1}";
    /// Reloj con flecha (Posponer).
    pub const SNOOZE: &str = "\u{E823}";
    pub const SEND_LATER: &str = "\u{E916}";
    pub const TEMPLATE: &str = "\u{E8A5}";
    /// Reloj de arena: esperando respuesta.
    pub const WAITING: &str = "\u{E81C}";
    pub const FILTER: &str = "\u{E71C}";
    pub const CONTACT: &str = "\u{E77B}";
    pub const ADDRESS_BOOK: &str = "\u{E779}";
    pub const SELECT: &str = "\u{E8B3}";
    pub const SYNC: &str = "\u{E895}";
    pub const REFRESH: &str = "\u{E72C}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const PROGRESS: &str = "\u{E8BC}";
    pub const AIRPLANE: &str = "\u{E709}";
    pub const SWITCH: &str = "\u{E8F9}";
    pub const SORT: &str = "\u{E8CB}";
    pub const DENSITY: &str = "\u{E8FD}";
    pub const LAYOUT: &str = "\u{E90C}";
    pub const PICTURES: &str = "\u{E8B9}";
    pub const CODE: &str = "\u{E943}";
    pub const HELP: &str = "\u{E897}";
    pub const SUPPORT: &str = "\u{E8F2}";
    pub const REPAIR: &str = "\u{E90F}";
    pub const COMMENT: &str = "\u{E90A}";
    pub const INFO: &str = "\u{E946}";
    pub const NEWS: &str = "\u{E789}";
    pub const BACK: &str = "\u{E72B}";
    pub const SAVE: &str = "\u{E74E}";
    pub const ATTACH: &str = "\u{E723}";
    pub const PRINT: &str = "\u{E749}";
    pub const SETTING: &str = "\u{E713}";
    pub const CLOSE: &str = "\u{E711}";
    pub const MORE: &str = "\u{E712}";
    pub const BOLD: &str = "\u{E8DD}";
    pub const ITALIC: &str = "\u{E8DB}";
    pub const UNDERLINE: &str = "\u{E8DC}";
    pub const HIGHLIGHT: &str = "\u{E7E6}";
    pub const FONT_COLOR: &str = "\u{E8D3}";
    pub const LINK: &str = "\u{E71B}";
    pub const SIGNATURE: &str = "\u{EE56}";
    pub const IMPORTANT: &str = "\u{E8C9}";
    pub const LOW: &str = "\u{E74B}";
    pub const BULLETS: &str = "\u{E8FD}";
    pub const NUMBERING: &str = "\u{EA1C}";
    pub const OUTDENT: &str = "\u{E72B}";
    pub const INDENT: &str = "\u{E72A}";
    pub const ALIGN_LEFT: &str = "\u{E8E4}";
    pub const ALIGN_CENTER: &str = "\u{E8E3}";
    pub const ALIGN_RIGHT: &str = "\u{E8E2}";
    pub const CLEAR_FORMAT: &str = "\u{E894}";
    pub const UNDO: &str = "\u{E7A7}";
    pub const REDO: &str = "\u{E7A6}";
    pub const PICTURE: &str = "\u{EB9F}";
    pub const TABLE: &str = "\u{E80A}";
    pub const LINE: &str = "\u{E738}";
    pub const CALENDAR: &str = "\u{E787}";
    pub const STYLE: &str = "\u{E8D2}";
    pub const BCC: &str = "\u{E8F1}";
    pub const CHECKBOX_ON: &str = "\u{E73A}";
    pub const CHECKBOX_OFF: &str = "\u{E739}";
    pub const SPELL: &str = "\u{F87B}";
    pub const TASKS: &str = "\u{E73E}";
    pub const HOME: &str = "\u{E80F}";
    pub const TODAY: &str = "\u{E8D1}";
    pub const PREVIOUS: &str = "\u{E76B}";
    pub const NEXT: &str = "\u{E76C}";
    pub const EDIT: &str = "\u{E70F}";
    pub const RENAME: &str = "\u{E8AC}";
    pub const POP_OUT: &str = "\u{E8A7}";
    /// Tres rayas: mostrar u ocultar el panel de carpetas.
    pub const FOLDERS_PANE: &str = "\u{E700}";
    pub const CHEVRON_DOWN: &str = "\u{E70D}";
    pub const SEARCH: &str = "\u{E721}";

    /// El codigo de una barra como texto fijo, que es lo que guardan los menus.
    pub fn known(code: &str) -> Option<&'static str> {
        [
            MAIL, DELETE, ARCHIVE, MOVE, FOLDER, REPLY, REPLY_ALL, FORWARD, READ, FLAG, SNOOZE, WAITING, FILTER, ADDRESS_BOOK,
            SELECT, SYNC, REFRESH, DOWNLOAD, PROGRESS, AIRPLANE, SWITCH, SORT, DENSITY, LAYOUT, CALENDAR, CODE, PICTURES, HELP,
            SUPPORT, REPAIR, COMMENT, NEWS, INFO, EDIT,
        ]
        .into_iter()
        .find(|known| *known == code)
    }
}
