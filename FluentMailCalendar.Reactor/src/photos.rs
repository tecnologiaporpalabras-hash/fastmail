//! Fotos de las personas para la tarjeta de contacto: las de tus contactos de Microsoft, guardadas
//! en la carpeta de datos, y opcionalmente las de Gravatar.

use std::path::PathBuf;

use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

/// Direccion normalizada: Gravatar y la cache comparan sin espacios y en minusculas.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut digest = [0u8; 32];
    // SAFETY: entrada y salida son buffers validos del tamano indicado; el algoritmo es un
    // pseudo-handle de BCrypt, que no hay que abrir ni cerrar.
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            digest.as_mut_ptr(),
            digest.len() as u32,
        )
    };
    if status < 0 {
        return String::new();
    }
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Imagen de Gravatar. Con `d=404` no hay imagen si la persona no tiene: se ven sus iniciales.
pub fn gravatar_url(email: &str) -> Option<String> {
    let email = normalize_email(email);
    if !email.contains('@') {
        return None;
    }
    let hash = sha256_hex(email.as_bytes());
    (!hash.is_empty()).then(|| format!("https://gravatar.com/avatar/{hash}?s=192&d=404"))
}

fn cache_dir() -> PathBuf {
    crate::storage::data_dir().join("photos")
}

fn cache_path(email: &str) -> PathBuf {
    cache_dir().join(format!("{}.jpg", sha256_hex(normalize_email(email).as_bytes())))
}

fn file_uri(path: &std::path::Path) -> String {
    format!("file:///{}", path.to_string_lossy().replace('\\', "/"))
}

/// Foto ya descargada de esa direccion, si la hay.
pub fn cached(email: &str) -> Option<String> {
    let path = cache_path(email);
    path.is_file().then(|| file_uri(&path))
}

/// Guarda la foto y devuelve la direccion con la que mostrarla.
pub fn store(email: &str, bytes: &[u8]) -> Result<String, String> {
    std::fs::create_dir_all(cache_dir()).map_err(|error| error.to_string())?;
    let path = cache_path(email);
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    Ok(file_uri(&path))
}

/// Borra las fotos guardadas, por ejemplo al vaciar la cache.
pub fn clear() {
    let _ = std::fs::remove_dir_all(cache_dir());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_standard_vector() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn gravatar_uses_the_normalized_address() {
        let expected = format!("https://gravatar.com/avatar/{}?s=192&d=404", sha256_hex(b"ana@ejemplo.com"));
        assert_eq!(gravatar_url("  Ana@Ejemplo.COM ").as_deref(), Some(expected.as_str()));
        assert_eq!(gravatar_url("sin-arroba"), None);
    }

    #[test]
    fn file_uris_use_forward_slashes() {
        assert_eq!(file_uri(std::path::Path::new(r"C:\datos\photos\a.jpg")), "file:///C:/datos/photos/a.jpg");
    }
}
