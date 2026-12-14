use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

/// Identificadores OAuth de la aplicacion, los mismos para todos sus usuarios.
const CLIENT_SETTINGS: [&str; 3] = [
    "FLUENT_MAIL_MICROSOFT_CLIENT_ID",
    "FLUENT_MAIL_GOOGLE_CLIENT_ID",
    "FLUENT_MAIL_GOOGLE_CLIENT_SECRET",
];
const CLIENT_FILE: &str = "oauth-clients.local";

fn main() {
    for name in CLIENT_SETTINGS {
        println!("cargo:rerun-if-env-changed={name}");
    }
    // El archivo no se sube al repositorio. Una variable de entorno tiene prioridad sobre el.
    println!("cargo:rerun-if-changed={CLIENT_FILE}");
    for line in fs::read_to_string(CLIENT_FILE).unwrap_or_default().lines() {
        if let Some((name, value)) = line.split_once('=') {
            let (name, value) = (name.trim(), value.trim());
            if CLIENT_SETTINGS.contains(&name) && !value.is_empty() && env::var_os(name).is_none() {
                println!("cargo:rustc-env={name}={value}");
            }
        }
    }
    embed_icon();
    // Copia el runtime de Windows App SDK junto al exe: la app no exige instalarlo aparte.
    windows_reactor_setup::as_self_contained();
    ensure_runtime_architecture();
}

// La revisión de Reactor fijada en Cargo.toml comparte un directorio de extracción del MSIX
// entre plataformas. Si previamente se extrajo otra, copia sus DLL junto al binario actual.
fn ensure_runtime_architecture() {
    let (arch, machine) = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => ("arm64", 0xAA64),
        Ok("x86_64") => ("x64", 0x8664),
        Ok("x86") => ("x86", 0x014C),
        _ => return,
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let profile = out
        .ancestors()
        .nth(3)
        .expect("directorio del perfil de Cargo");
    let winui = profile.join("Microsoft.ui.xaml.dll");
    if pe_machine(&winui).ok() == Some(machine) {
        return;
    }

    let local = PathBuf::from(env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"));
    let package = local
        .join("windows-reactor-setup/temp/Microsoft.WindowsAppSDK.Runtime-2.3.1/MSIX")
        .join(format!("win10-{arch}"))
        .join("Microsoft.WindowsAppRuntime.2.msix");
    let staging = out.join(format!("runtime-{arch}"));
    fs::create_dir_all(&staging).expect("crear la carpeta del runtime de Windows");
    let tar =
        PathBuf::from(env::var_os("SystemRoot").expect("SystemRoot")).join("System32/tar.exe");
    let status = Command::new(tar)
        .arg("-xf")
        .arg(&package)
        .arg("-C")
        .arg(&staging)
        .status()
        .expect("iniciar tar.exe para extraer el runtime de Windows");
    assert!(status.success(), "No se pudo extraer {}", package.display());
    assert_eq!(
        pe_machine(&staging.join("Microsoft.ui.xaml.dll")).ok(),
        Some(machine),
        "El MSIX de Windows App SDK no corresponde a {arch}."
    );
    // Sustituye solo los recursos seleccionados por Reactor; deja fuera el manifiesto y los
    // metadatos de instalación del paquete NuGet.
    replace_staged_files(&staging, profile)
        .expect("copiar el runtime de la arquitectura seleccionada");
    assert_eq!(
        pe_machine(&winui).ok(),
        Some(machine),
        "El runtime que acompaña el ejecutable no corresponde a {arch}."
    );
}

fn replace_staged_files(source: &Path, destination: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if target.is_dir() && entry.file_type()?.is_dir() {
            replace_staged_files(&entry.path(), &target)?;
        } else if target.is_file() && entry.file_type()?.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn pe_machine(path: &Path) -> io::Result<u16> {
    let mut file = fs::File::open(path)?;
    let mut offset = [0; 4];
    file.seek(SeekFrom::Start(0x3C))?;
    file.read_exact(&mut offset)?;
    file.seek(SeekFrom::Start(u32::from_le_bytes(offset).into()))?;
    let mut header = [0; 6];
    file.read_exact(&mut header)?;
    if &header[..4] != b"PE\0\0" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cabecera PE inválida",
        ));
    }
    Ok(u16::from_le_bytes([header[4], header[5]]))
}

const ICON: &str = "assets/AppIcon.ico";

/// Mete el icono en el exe (Explorador, accesos directos) y lo deja a su lado para la ventana:
/// WinUI no usa el del exe para la barra de titulo ni la de tareas.
fn embed_icon() {
    println!("cargo:rerun-if-changed={ICON}");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let icon = fs::canonicalize(ICON)
        .expect("falta assets/AppIcon.ico: genera los iconos con tools/make_icons.py");
    // OUT_DIR es <perfil>/build/<paquete>/out: el exe queda tres carpetas mas arriba.
    if let Some(profile_dir) = out.ancestors().nth(3) {
        let _ = fs::copy(&icon, profile_dir.join("AppIcon.ico"));
    }
    let Some(rc) = find_rc() else {
        println!(
            "cargo:warning=No se encontro rc.exe del Windows SDK: el exe se compila sin icono."
        );
        return;
    };
    let script = out.join("app.rc");
    // rc.exe no entiende el prefijo \\?\ que deja `canonicalize`, y en sus cadenas la barra invertida escapa.
    let icon_path = icon
        .display()
        .to_string()
        .replace(r"\\?\", "")
        .replace('\\', "/");
    fs::write(&script, format!("1 ICON \"{icon_path}\"\n")).expect("app.rc");
    let res = out.join("app.res");
    let status = Command::new(rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .status();
    if status.is_ok_and(|status| status.success()) {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=rc.exe no pudo compilar el icono: el exe se compila sin el.");
    }
}

/// rc.exe de la version mas reciente del Windows SDK, con preferencia por la arquitectura del equipo.
fn find_rc() -> Option<PathBuf> {
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = fs::read_dir(kits)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    versions.sort();
    versions.into_iter().rev().find_map(|version| {
        ["arm64", "x64", "x86"]
            .iter()
            .map(|arch| version.join(arch).join("rc.exe"))
            .find(|path| path.is_file())
    })
}
use std::io::{self, Read, Seek, SeekFrom};
