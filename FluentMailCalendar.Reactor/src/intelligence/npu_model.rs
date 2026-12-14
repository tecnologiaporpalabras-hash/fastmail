//! Descarga del modelo MiniLM-v2 para la NPU. El paquete de la Store no lo lleva (son 90 MB que solo
//! usa quien activa la IA local): se baja de las fuentes oficiales, se comprueba el SHA-256 de cada
//! archivo y se deja en la carpeta de datos. `FastMail.AI.Native` vuelve a comprobarlos al cargarlos.

use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Archivo oficial de Qualcomm AI Hub (el mismo que usa `Prepare-Npu.ps1`).
const ARCHIVE_URL: &str = "https://qaihub-public-assets.s3.us-west-2.amazonaws.com/qai-hub-models/models/minilm_v2/releases/v0.68.0/minilm_v2-onnx-w8a16.zip";
const ARCHIVE_HASH: &str = "E41A6CE7844C706B4484846FE76D331C3D6D990F67B1FE00FE46D1632B4A867B";
const ARCHIVE_FOLDER: &str = "minilm_v2-onnx-w8a16/minilm_v2_onnx";
/// Tamaño aproximado para el botón, en MB.
pub const DOWNLOAD_MB: u64 = 80;

/// Archivos que salen del ZIP.
const FROM_ARCHIVE: [(&str, &str); 2] = [
    ("minilm_v2.onnx", "6B7611561BEDE84D170A36B761E1568D1E2F5991047470185FB04C8BC0C2A11B"),
    ("minilm_v2.data", "F3B7CAF86FA75B16E77A4074979A7DC9779442260974FE546C30846E89A8C0DF"),
];

/// Archivos pequeños que se bajan sueltos: vocabulario y licencias.
const LOOSE: [(&str, &str, &str); 3] = [
    (
        "vocab.txt",
        "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve/1110a243fdf4706b3f48f1d95db1a4f5529b4d41/vocab.txt",
        "07ECED375CEC144D27C900241F3E339478DEC958F92FDDBC551F295C992038A3",
    ),
    (
        "NOTICE.MiniLM-v2.txt",
        "https://huggingface.co/qualcomm/MiniLM-v2/resolve/debe3a00a91cfe56077e99b2468db2b709499145/LICENSE",
        "061E51CD9FA80721E5D8D0769AE8F3A742C98025CF0D7D5E069C49491481E89D",
    ),
    (
        "LICENSE.Apache-2.0.txt",
        "https://www.apache.org/licenses/LICENSE-2.0.txt",
        "CFC7749B96F63BD31C3C42B5C471BF756814053E847C10F3EB003417BC523D30",
    ),
];

/// Carpeta donde queda el modelo descargado.
pub fn downloaded_directory() -> PathBuf {
    crate::storage::data_dir().join("npu").join("models")
}

pub fn is_complete(directory: &Path) -> bool {
    FROM_ARCHIVE.iter().map(|(name, _)| *name).chain(LOOSE.iter().map(|(name, _, _)| *name)).all(|name| directory.join(name).is_file())
}

/// Agente propio: Hugging Face redirige a su CDN y el ZIP no cabe en el límite de 120 s del de Graph.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::config::Config::builder()
            .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
            .max_redirects(5)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_body(Some(Duration::from_secs(60)))
            .timeout_global(Some(Duration::from_secs(60 * 60)))
            .build()
            .new_agent()
    })
}

fn same_hash(data: &[u8], expected: &str) -> bool {
    let actual = crate::photos::sha256_hex(data);
    !actual.is_empty() && actual.eq_ignore_ascii_case(expected)
}

fn check_file(path: &Path, expected: &str) -> Result<(), String> {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("archivo");
    let data = fs::read(path).map_err(|error| format!("No se pudo leer {name}: {error}"))?;
    if same_hash(&data, expected) { Ok(()) } else { Err(format!("{name} no coincide con el archivo oficial. Vuelve a intentarlo.")) }
}

/// Baja el ZIP a `path` informando de lo descargado y del total.
fn download_archive(path: &Path, progress: &dyn Fn(u64, Option<u64>)) -> Result<(), String> {
    let offline = "No se pudo descargar el modelo. Comprueba la conexión.";
    let mut response = agent().get(ARCHIVE_URL).call().map_err(|_| offline.to_string())?;
    let total = response.headers().get("content-length").and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok());
    let mut reader = response.body_mut().as_reader();
    let mut file = fs::File::create(path).map_err(|error| format!("No se pudo guardar el modelo: {error}"))?;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut done: u64 = 0;
    let mut reported: u64 = 0;
    progress(0, total);
    loop {
        let read = reader.read(&mut buffer).map_err(|_| offline.to_string())?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|error| format!("No se pudo guardar el modelo: {error}"))?;
        done += read as u64;
        if done - reported >= 1024 * 1024 {
            reported = done;
            progress(done, total);
        }
    }
    file.flush().map_err(|error| format!("No se pudo guardar el modelo: {error}"))?;
    progress(done, total);
    if total.is_some_and(|total| total != done) {
        return Err(offline.into());
    }
    Ok(())
}

/// Extrae del ZIP solo los dos archivos del modelo con `tar.exe`, que trae Windows desde 2018.
fn extract(archive: &Path, into: &Path) -> Result<(), String> {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let mut command = Command::new(system.join("System32").join("tar.exe"));
    command.arg("-xf").arg(archive).arg("-C").arg(into);
    for (name, _) in FROM_ARCHIVE {
        command.arg(format!("{ARCHIVE_FOLDER}/{name}"));
    }
    let status = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| "No se pudo descomprimir el modelo.".to_string())?;
    if !status.success() {
        return Err("No se pudo descomprimir el modelo.".into());
    }
    for (name, _) in FROM_ARCHIVE {
        fs::rename(into.join(ARCHIVE_FOLDER).join(name), into.join(name)).map_err(|_| "El archivo descargado no contiene el modelo.".to_string())?;
    }
    let _ = fs::remove_dir_all(into.join(ARCHIVE_FOLDER.split('/').next().unwrap_or_default()));
    Ok(())
}

fn download_loose(into: &Path) -> Result<(), String> {
    for (name, url, hash) in LOOSE {
        let data = agent()
            .get(url)
            .call()
            .and_then(|mut response| response.body_mut().with_config().limit(1024 * 1024).read_to_vec())
            .map_err(|_| format!("No se pudo descargar {name}. Comprueba la conexión."))?;
        if !same_hash(&data, hash) {
            return Err(format!("{name} no coincide con el archivo oficial."));
        }
        fs::write(into.join(name), data).map_err(|error| format!("No se pudo guardar {name}: {error}"))?;
    }
    Ok(())
}

/// Descarga, comprueba e instala el modelo. Se monta en una carpeta aparte y solo se cambia de
/// nombre al final, para que un fallo a medias no deje un modelo roto donde lo busca la app.
pub fn download(progress: &dyn Fn(u64, Option<u64>)) -> Result<(), String> {
    let target = downloaded_directory();
    let parent = target.parent().ok_or("Falta la carpeta de datos.")?.to_path_buf();
    let staging = parent.join("models.partial");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| format!("No se pudo crear la carpeta del modelo: {error}"))?;
    let result = (|| {
        let archive = parent.join("minilm_v2.zip.partial");
        let downloaded = download_archive(&archive, progress)
            .and_then(|()| check_file(&archive, ARCHIVE_HASH))
            .and_then(|()| extract(&archive, &staging));
        let _ = fs::remove_file(&archive);
        downloaded?;
        for (name, hash) in FROM_ARCHIVE {
            check_file(&staging.join(name), hash)?;
        }
        download_loose(&staging)?;
        let _ = fs::remove_dir_all(&target);
        fs::rename(&staging, &target).map_err(|error| format!("No se pudo instalar el modelo: {error}"))
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

/// Borra el modelo descargado (el de la carpeta de la app, si lo hay, no se toca).
pub fn remove() -> Result<(), String> {
    let target = downloaded_directory();
    if target.exists() {
        fs::remove_dir_all(&target).map_err(|error| format!("No se pudo borrar el modelo: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_compare_without_case() {
        // SHA-256 de "abc", vector estándar.
        assert!(same_hash(b"abc", "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"));
        assert!(!same_hash(b"abd", "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"));
    }

    #[test]
    fn an_empty_folder_is_not_a_model() {
        let folder = std::env::temp_dir().join(format!("pulse-npu-test-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        assert!(!is_complete(&folder));
        for name in FROM_ARCHIVE.iter().map(|(name, _)| *name).chain(LOOSE.iter().map(|(name, _, _)| *name)) {
            fs::write(folder.join(name), b"x").unwrap();
        }
        assert!(is_complete(&folder));
        fs::remove_dir_all(&folder).unwrap();
    }
}
