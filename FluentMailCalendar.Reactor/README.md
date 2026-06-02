# Fluent Mail & Calendar Reactor

Prototipo nativo para Windows 11 hecho con Rust y Windows Reactor, inspirado por
`microsoft/windows-rs` y pensado como una alternativa ligera a clientes de correo
pesados.

## Estado

Windows Reactor todavia no esta disponible como crate estable real en crates.io:
el paquete publicado es un placeholder. Por eso este prototipo apunta al commit
`9ed8353d8f9eaa581a8809947f503d03a60cc3aa` de `microsoft/windows-rs`.

## Enfoque

- Shell con `NavigationView`.
- Diseno inspirado en Apple Mail, Outlook y Proton Mail: paneles claros, lista escaneable, lector calmado, menos ruido tecnico en la pantalla principal.
- Vistas de correo, calendario, contactos, pendientes, cuentas, firmas y configuracion.
- Bandeja real IMAP bajo demanda, sin datos de demostracion de correo.
- Cambio de carpeta con reseteo de pagina y seleccion.
- Acciones de lector: responder, reenviar, archivar y eliminar con feedback local.
- Redaccion con Para, CC, CCO, asunto, editor enriquecido nativo, validacion minima y confirmacion al descartar.
- Autosave de borrador en JSON local; se recupera al volver a abrir la app y se elimina al enviar/descartar.
- Responder y reenviar abren el compositor con campos prellenados.
- Calendario con creacion local de eventos y validacion de titulo/hora.
- Pantallas dedicadas de Cuentas y Firmas, con persistencia en JSON local.
- Gestion de cuentas como entradas independientes: crear, editar y borrar sin mezclar datos al cambiar de proveedor.
- IMAP real: prueba de conexion y lectura de vista previa de INBOX con limite de mensajes.
- Bandeja principal capaz de cargar/actualizar los ultimos 100 mensajes IMAP sin descargar cuerpos completos ni adjuntos.
- Cache local de los ultimos mensajes cargados por cuenta para abrir rapido y seguir viendo el correo reciente sin red.
- SMTP real: envio de mensaje de prueba usando contrasena/app password de sesion o guardada cifrada.
- Microsoft 365 real inicial: OAuth device-code, refresh token opcional cifrado, lectura de perfil y vista previa de INBOX mediante Microsoft Graph.
- `virtual_list` para evitar materializar toda la bandeja en UI.
- Estado explicito: loading, loaded, empty, error y offline.
- Tema claro/oscuro via recursos de WinUI (`ThemeRef`).
- Panel de configuracion con metricas iniciales de arranque/cache y estado de sync local.
- Sin WebView, Electron ni app web embebida.

## Cuentas

La pantalla `Cuentas` permite empezar con dos rutas:

- `IMAP/SMTP`: servidor, puertos, usuario y contrasena de sesion. Si se activa recordar credenciales, la contrasena se guarda cifrada con DPAPI para el usuario actual de Windows.
- `Microsoft 365`: tenant y Client ID de una App Registration publica. El login usa device-code; el refresh token puede guardarse cifrado y el access token queda solo en memoria.

Cada alta crea una cuenta limpia con su propio `id`, proveedor, cache y secretos.
Editar reemplaza esa misma identidad; borrar elimina tambien secretos y cache de
esa cuenta. Esta organizacion toma como referencia la separacion de Wino Mail
entre pagina de gestion de cuentas, servicios de cuenta y limpieza asociada al
borrado, sin copiar codigo del proyecto GPL.

La pantalla `Firmas` guarda la firma local y la inserta al redactar,
responder o reenviar.

Si hay una cuenta IMAP/SMTP guardada, la vista de Correo muestra un cuadro de
contrasena de sesion y permite cargar la bandeja real directamente desde el panel
izquierdo. Si hay una cuenta Microsoft 365, el mismo panel permite iniciar el
codigo de dispositivo, comprobar el login y cargar la bandeja por Graph. La
carga usa ventanas acotadas de mensajes para mantener el arranque rapido incluso
con buzones grandes.

El envio desde el compositor principal usa SMTP si hay una cuenta IMAP/SMTP
guardada, servidor SMTP configurado y contrasena disponible en sesion o cifrada
por DPAPI.

## Por que Reactor

La meta es reducir trabajo de arranque y memoria frente a una pila C#/XAML
pesada, manteniendo una UI declarativa y nativa. A cambio, Windows Reactor aun
es una tecnologia experimental, asi que este proyecto vive como prototipo
paralelo.

## Compilacion

Este prototipo usa `.cargo/config.toml` para definir `CARGO_WORKSPACE_DIR` y
apuntar al clon local `C:/tmp/windows-rs-reactor`, porque el `build.rs` de
Windows Reactor espera ejecutarse dentro del workspace de `windows-rs`.

Tambien existe una solucion MSBuild funcional en la raiz:

```powershell
dotnet build ..\FluentMailCalendar.Reactor.sln -c Debug -p:Platform=ARM64
dotnet build ..\FluentMailCalendar.Reactor.sln -c Release -p:Platform=x64
```

En Visual Studio:

1. Abre `FluentMailCalendar.Reactor.sln`.
2. Selecciona `Debug|x64` o `Debug|ARM64`.
3. Compila la solucion. El proyecto MSBuild llamara a Cargo y copiara el exe a `artifacts`.
4. Para F5, elige el perfil `Fluent Mail Reactor (x64)` o `Fluent Mail Reactor (ARM64)` despues de la primera compilacion.
5. Para implementar/publicar desde Visual Studio, usa `Build > Deploy Solution` o `Publish`. La app portable se copia a:

```text
%LOCALAPPDATA%\Programs\FluentMailCalendarReactor\<Configuration>\<Platform>
```

La salida de `Publish` incluye tambien `fluent-mail-calendar-reactor.exe`,
`resources.pri` y `Microsoft.WindowsAppRuntime.Bootstrap.dll`.

El proyecto muestra los archivos `Cargo.toml`, `.cargo`, `src/*.rs`, `README` y
`ARCHITECTURE` en el Solution Explorer para editar la app desde Visual Studio.

La cache local de correo se guarda por cuenta en:

```text
%APPDATA%\FluentMailCalendarReactor\mail-cache
```

La solucion deja los binarios ejecutables en:

```text
artifacts\FluentMailCalendar.Reactor\<Configuration>\<Platform>
```

El paquete fuente de la solucion se genera como:

```text
artifacts\FluentMailCalendar.Reactor.SlnPackage.zip
```

```powershell
cd .\FluentMailCalendar.Reactor
cargo build --target aarch64-pc-windows-msvc
cargo build --target x86_64-pc-windows-msvc
```

Para ejecutar en el host actual:

```powershell
cargo run
```

## Siguiente iteracion

- Reemplazar la cache JSON por SQLite.
- Implementar delta sync por proveedor.
- Completar Graph Mail/Calendar con delta queries y carpetas reales.
- Conectar el compositor principal a Microsoft Graph para envio M365.
- Medir memoria en Debug/Release.
- Separar vistas en modulos cuando la API de Reactor se estabilice.
