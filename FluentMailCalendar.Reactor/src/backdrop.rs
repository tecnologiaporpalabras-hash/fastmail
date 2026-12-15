//! Fondo de la ventana y tarjetas que lo dejan ver. Los fondos que trae la app salen de
//! `tools/make_backgrounds.py`; tambien vale una imagen propia, que se copia a la carpeta de datos.

use std::path::{Path, PathBuf};

use windows_reactor::*;

use crate::model::UserSettings;
use crate::storage;

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    image: &'static [u8],
    thumbnail: &'static [u8],
}

macro_rules! preset {
    ($id:literal, $name:literal) => {
        Preset {
            id: $id,
            name: $name,
            image: include_bytes!(concat!("../assets/backgrounds/", $id, ".jpg")),
            thumbnail: include_bytes!(concat!("../assets/backgrounds/", $id, "-mini.jpg")),
        }
    };
}

pub const PRESETS: [Preset; 6] = [
    preset!("pulse", "Pulse"),
    preset!("aurora", "Aurora"),
    preset!("amanecer", "Amanecer"),
    preset!("bosque", "Bosque"),
    preset!("lavanda", "Lavanda"),
    preset!("arena", "Arena"),
];

/// Delante del nombre del archivo, cuando el fondo es una imagen del usuario.
pub const OWN_IMAGE: &str = "propia:";
const LOGO: &[u8] = include_bytes!("../assets/logo-96.png");

fn directory() -> PathBuf {
    // Las pruebas construyen las pantallas: que no escriban en la carpeta del usuario.
    let base = if cfg!(test) { std::env::temp_dir().join("pulse-mail-tests") } else { storage::data_dir() };
    base.join("backgrounds")
}

/// Los recursos van dentro del ejecutable y se escriben una vez: `Image` solo abre archivos.
fn unpacked(name: &str, bytes: &[u8]) -> Option<PathBuf> {
    let directory = std::path::absolute(directory()).ok()?;
    let path = directory.join(name);
    // El tamano distingue la version anterior de un recurso que ha cambiado.
    if std::fs::metadata(&path).is_ok_and(|file| file.len() == bytes.len() as u64) {
        return Some(path);
    }
    std::fs::create_dir_all(&directory).ok()?;
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

fn own_image(background: &str) -> Option<PathBuf> {
    let name = background.strip_prefix(OWN_IMAGE)?;
    if name.is_empty() || name.contains(['/', '\\', ':']) {
        return None;
    }
    let path = std::path::absolute(directory().join(name)).ok()?;
    path.is_file().then_some(path)
}

fn image_path(background: &str) -> Option<PathBuf> {
    match PRESETS.iter().find(|preset| preset.id == background) {
        Some(preset) => unpacked(&format!("{}.jpg", preset.id), preset.image),
        None => own_image(background),
    }
}

fn picture(path: PathBuf) -> Image {
    crate::native::local_account_image(path).stretch(Stretch::UniformToFill)
}

/// Imagen que cubre la ventana por detras de todo.
pub fn layer(settings: &UserSettings) -> Element {
    let Some(path) = image_path(&settings.background) else {
        return border(Element::Empty).into();
    };
    // En oscuro las tarjetas son mas transparentes: una imagen clara a plena fuerza taparia el texto blanco.
    let limit = if current_color_scheme() == ColorScheme::Dark { 0.5 } else { 1.0 };
    let strength = f64::from(settings.background_strength.clamp(5, 100)) / 100.0 * limit;
    // La clave lleva la imagen: si se reutilizara el elemento, se veria la anterior al cambiar.
    border(grid((Element::from(picture(path).opacity(strength)).with_key(format!("fondo:{}", settings.background)),))).into()
}

pub fn thumbnail(preset: &Preset) -> Element {
    match unpacked(&format!("{}-mini.jpg", preset.id), preset.thumbnail) {
        Some(path) => picture(path).into(),
        None => Element::Empty,
    }
}

pub fn own_thumbnail(background: &str) -> Option<Element> {
    own_image(background).map(|path| picture(path).into())
}

pub fn logo(size: f64) -> Element {
    match unpacked("logo.png", LOGO) {
        Some(path) => crate::native::local_account_image(path)
            .stretch(Stretch::Uniform)
            .width(size)
            .height(size)
            .automation_name("Pulse Mail")
            .into(),
        None => Element::Empty,
    }
}

/// Tarjeta de una zona de la ventana (carpetas, lista, lector), como en el nuevo Outlook.
pub fn pane(content: impl Into<Element>, settings: &UserSettings) -> Border {
    let through = settings.background_through_cards && !settings.background.is_empty();
    // Translucida (deja ver el fondo) u opaca; los dos valen para el tema claro y el oscuro.
    let fill = if through { "LayerOnMicaBaseAltFillColorDefaultBrush" } else { "SolidBackgroundFillColorQuarternaryBrush" };
    border(content)
        .corner_radius(8.0)
        .background(ThemeRef::custom(fill))
        .border_brush(ThemeRef::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .margin(Thickness::uniform(3.0))
}

/// Copia la imagen elegida. Devuelve el valor para `UserSettings::background`.
pub fn import(file: &Path, extension: &str, stamp: u128) -> std::result::Result<String, String> {
    const MAX_BYTES: u64 = 20 * 1024 * 1024;
    let size = std::fs::metadata(file).map_err(|error| format!("No se pudo leer la imagen: {error}"))?.len();
    if size > MAX_BYTES {
        return Err("La imagen supera los 20 MB. Elige una imagen más pequeña.".into());
    }
    let name = format!("propia-{stamp}.{extension}");
    let save_error = |error| format!("No se pudo guardar la imagen: {error}");
    std::fs::create_dir_all(directory()).map_err(save_error)?;
    std::fs::copy(file, directory().join(&name)).map_err(save_error)?;
    Ok(format!("{OWN_IMAGE}{name}"))
}

/// Borra la copia de una imagen propia que ya no se usa.
pub fn forget(background: &str) {
    if let Some(path) = own_image(background) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_backgrounds_resolve_to_files() {
        assert!(own_image("propia:../settings.json").is_none());
        assert!(own_image("propia:C:\\x.png").is_none());
        assert!(own_image("propia:").is_none());
        assert!(image_path("").is_none());
        assert!(image_path("no-existe").is_none());
        let defaults = UserSettings::default();
        assert!(PRESETS.iter().any(|preset| preset.id == defaults.background));
    }
}
