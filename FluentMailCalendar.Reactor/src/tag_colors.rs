//! Colores de las etiquetas de tema (Pedido, Factura, Newsletter…), elegidos en Configuración.
//!
//! Fondo de color con texto blanco: cada tono tiene contraste suficiente con el blanco y se lee
//! igual en tema claro y oscuro.

use std::collections::BTreeMap;

use windows_reactor::*;

use crate::intelligence::rules::Category;

/// `(id guardado, nombre, color)`. El primero es «sin color»: la etiqueta gris de siempre.
pub const SWATCHES: [(&str, &str, (u8, u8, u8)); 11] = [
    ("none", "Sin color", (0, 0, 0)),
    ("red", "Rojo", (0xC4, 0x2B, 0x1C)),
    ("orange", "Naranja", (0xCA, 0x50, 0x10)),
    ("gold", "Mostaza", (0x8F, 0x6A, 0x00)),
    ("green", "Verde", (0x10, 0x7C, 0x10)),
    ("teal", "Turquesa", (0x03, 0x7D, 0x80)),
    ("blue", "Azul", (0x0F, 0x6C, 0xBD)),
    ("indigo", "Añil", (0x4F, 0x52, 0xB2)),
    ("purple", "Morado", (0x88, 0x17, 0x98)),
    ("pink", "Rosa", (0xBF, 0x00, 0x77)),
    ("gray", "Gris", (0x5C, 0x5A, 0x58)),
];

/// Color de cada tema mientras no se elija otro.
pub fn default_for(category: Category) -> &'static str {
    match category {
        Category::Personal => "pink",
        Category::Trabajo => "blue",
        Category::Clientes => "teal",
        Category::Proveedores => "indigo",
        Category::Presupuestos => "gold",
        Category::Pedidos => "orange",
        Category::Facturas => "red",
        Category::Licitaciones => "purple",
        Category::Reuniones => "green",
        Category::Newsletters => "gray",
        Category::Documentacion | Category::Notificaciones | Category::Publicidad | Category::Otros => "none",
    }
}

/// Posicion en `SWATCHES` del color elegido (o del de por defecto).
pub fn index_for(colors: &BTreeMap<String, String>, category: Category) -> usize {
    let id = colors.get(category.key()).map(String::as_str).unwrap_or_else(|| default_for(category));
    SWATCHES.iter().position(|(swatch, _, _)| *swatch == id).unwrap_or(0)
}

/// Color de la etiqueta; `None` si es «sin color».
pub fn color_for(colors: &BTreeMap<String, String>, category: Category) -> Option<(u8, u8, u8)> {
    match index_for(colors, category) {
        0 => None,
        index => Some(SWATCHES[index].2),
    }
}

/// Pastilla con el nombre del tema, del color elegido.
pub fn pill(text: impl Into<String>, color: Option<(u8, u8, u8)>, font_size: f64, padding: Thickness, radius: f64) -> Border {
    let mut label = text_block(text.into()).font_size(font_size);
    label.text_wrapping = TextWrapping::NoWrap;
    match color {
        Some((r, g, b)) => border(label.foreground(Color::rgb(0xFF, 0xFF, 0xFF)))
            .padding(padding)
            .corner_radius(radius)
            .background(Color::rgb(r, g, b)),
        None => border(label.foreground(ThemeRef::SecondaryText))
            .padding(padding)
            .corner_radius(radius)
            .background(ThemeRef::ControlFillSecondary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_color_wins_over_the_default_and_none_means_grey() {
        let mut colors = BTreeMap::new();
        assert_eq!(color_for(&colors, Category::Facturas), Some((0xC4, 0x2B, 0x1C)));
        assert_eq!(color_for(&colors, Category::Publicidad), None);
        colors.insert("facturas".to_string(), "blue".to_string());
        colors.insert("publicidad".to_string(), "green".to_string());
        assert_eq!(color_for(&colors, Category::Facturas), Some((0x0F, 0x6C, 0xBD)));
        assert_eq!(color_for(&colors, Category::Publicidad), Some((0x10, 0x7C, 0x10)));
        colors.insert("facturas".to_string(), "none".to_string());
        assert_eq!(color_for(&colors, Category::Facturas), None);
        colors.insert("pedidos".to_string(), "desconocido".to_string());
        assert_eq!(color_for(&colors, Category::Pedidos), None, "un id que no existe es sin color");
    }
}
