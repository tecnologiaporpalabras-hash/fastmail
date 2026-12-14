//! Botones de barra al estilo del Windows Community Toolkit (TabbedCommandBar / AppBarButton):
//! icono de 16 px, texto de 13 px, sin marco, con resalte suave al pasar el raton.
//!
//! Reactor solo deja poner texto e iconos de 20 px dentro de un `Button`. Por eso el aspecto se
//! dibuja aparte y encima va un `Button` sutil sin contenido que lo cubre entero: el pone el
//! resalte al pasar y pulsar, el foco de teclado, la descripcion emergente y los menus.

use std::rc::Rc;

use windows_reactor::*;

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

    pub fn on_click(mut self, action: impl Fn() + 'static) -> Self {
        self.on_click = Some(Rc::new(action));
        self
    }

    pub fn menu(mut self, items: Vec<CommandBarCommandDef>, on_item: impl Fn(String) + 'static) -> Self {
        self.popup = Popup::Icons(items, Rc::new(on_item));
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
        let icon_brush = if dim {
            BrushBinding::from(ThemeRef::DisabledText)
        } else if self.checked || self.primary {
            BrushBinding::from(ThemeRef::AccentText)
        } else {
            BrushBinding::from(ThemeRef::PrimaryText)
        };
        let text_brush = if dim { BrushBinding::from(ThemeRef::DisabledText) } else { BrushBinding::from(ThemeRef::PrimaryText) };
        let (icon_size, text_size, height) = if self.wide { (18.0, 14.0, 40.0) } else { (16.0, 13.0, 32.0) };

        let mut parts: Vec<Element> = Vec::new();
        if let Some(code) = &self.glyph {
            parts.push(
                text_block(code.clone())
                    .font_family(FLUENT_ICONS)
                    .font_size(icon_size)
                    .foreground(icon_brush)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
        }
        if !self.label.is_empty() {
            let text = text_block(self.label.clone())
                .font_size(text_size)
                .foreground(text_brush)
                .vertical_alignment(VerticalAlignment::Center);
            parts.push(if self.primary || (self.checked && self.wide) { text.semibold().into() } else { text.into() });
        }
        if matches!(self.popup, Popup::Icons(..) | Popup::Text(..)) {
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
        let only_icon = self.label.is_empty();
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
        if self.checked {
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
}
