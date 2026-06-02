# Fluent Mail & Calendar

Nota: el camino activo ahora es `FluentMailCalendar.Reactor.sln`, el prototipo Windows Reactor/Rust con IMAP/SMTP inicial, Microsoft 365 por Graph, firmas y autosave de borrador. La solucion `FluentMailCalendar.sln` queda como base anterior C#/.NET/WinUI 3 y referencia de arquitectura.

La vista de Correo del prototipo Reactor ya puede cargar una bandeja IMAP real
desde el panel izquierdo usando una contrasena de sesion o guardada cifrada, con
limite de mensajes y sin descargar cuerpos completos ni adjuntos.
La interfaz principal sigue una direccion de tres paneles inspirada en clientes
modernos de correo: navegacion izquierda, lista con pestañas Prioritarios/Otros
y lector con CommandBar, adjuntos y respuesta rapida.

Tambien tiene pantallas propias de `Cuentas` y `Firmas`, cache local de los
ultimos mensajes IMAP cargados y envio SMTP desde el compositor cuando la cuenta
tiene servidor SMTP configurado.
La pantalla `Cuentas` gestiona cuentas reales como entradas independientes:
crear IMAP/SMTP o Microsoft 365 desde cero, editar una cuenta guardada y borrar
cuentas con sus secretos/cache asociados.
La estructura de esta parte se ha alineado con ideas de Wino Mail: pagina
dedicada de gestion, identidad estable por cuenta, servicios para alta/edicion
y limpieza de secretos/cache al eliminar.

La cache local del prototipo Reactor ahora guarda metadatos de version y fecha,
mantiene compatibilidad con caches anteriores y se puede inspeccionar o limpiar
desde Configuracion.
Las credenciales opcionales de IMAP/SMTP y el refresh token de Microsoft 365 se
guardan con DPAPI de Windows, cifrados para el usuario que ha iniciado sesion.

Visual Studio ya tiene ruta de Build, Deploy y Publish para el prototipo Reactor:
la implementacion portable se copia a `%LOCALAPPDATA%\Programs\FluentMailCalendarReactor`.

Cliente nativo moderno para Windows 11 creado con C#, .NET 10 LTS, WinUI 3 y Windows App SDK Stable.

La base C# anterior queda como referencia de arquitectura. El camino activo es Reactor, con carga real de correo IMAP/SMTP inicial.

## Requisitos

- Windows 11.
- .NET SDK 10.
- Windows App SDK Stable.
- Visual Studio 2026 o una instalación equivalente con herramientas WinUI/MSIX.

## Compilar

Restaurar paquetes:

```powershell
dotnet restore .\FluentMailCalendar.sln
```

Compilar para x64:

```powershell
dotnet build .\FluentMailCalendar.sln -c Debug -p:Platform=x64
```

En equipos ARM que compilen x64 por cruce de arquitectura, usa también el RID explícito:

```powershell
dotnet build .\FluentMailCalendar.App\FluentMailCalendar.App.csproj -c Debug -p:Platform=x64 -p:RuntimeIdentifier=win-x64
```

Compilar para ARM64:

```powershell
dotnet build .\FluentMailCalendar.App\FluentMailCalendar.App.csproj -c Debug -p:Platform=ARM64 -p:RuntimeIdentifier=win-arm64
```

Ejecutar la app empaquetada desde el proyecto:

```powershell
dotnet run --project .\FluentMailCalendar.App\FluentMailCalendar.App.csproj -p:Platform=ARM64
```

Usa `x64` en lugar de `ARM64` si estás en un equipo x64.

## Estructura

- `App`: arranque, DI, logging y errores globales.
- `Views`: páginas WinUI.
- `ViewModels`: estado MVVM y comandos async.
- `Models`: entidades principales de correo, calendario, contactos, sincronización y settings.
- `Services`: contratos para Auth, Graph, sincronización, tema y navegación.
- `Data`: `AppDbContext` con SQLite y EF Core.
- `Controls`: controles reutilizables para listas, lector, calendario y estados.
- `Converters`: convertidores XAML.
- `Helpers`: reservado para utilidades compartidas.

## Alcance actual

- Shell con `NavigationView`.
- Correo con tres paneles, lista virtualizada por `ListView`, lector seguro y redacción básica.
- Calendario mensual con agenda lateral y creación rápida local.
- Contactos como placeholder.
- Pendientes como placeholder simple.
- Configuración de tema y opciones de seguridad.
- EF Core SQLite preparado para caché local.
- Interfaces para Microsoft Graph y sincronización incremental.

## Reglas de rendimiento para bandejas grandes

La app no debe comportarse como un cliente que descarga y renderiza toda la bandeja al abrir. La base actual ya sigue estas reglas:

- La bandeja se carga en paginas de 50 mensajes.
- Cambiar de carpeta cancela la carga anterior.
- El boton "Cargar mas" queda bloqueado mientras hay una pagina en curso.
- La busqueda tiene debounce de 300 ms para no filtrar en cada pulsacion.
- La bandeja activa de Reactor carga solo una ventana reciente del buzón y mantiene caché local por cuenta.
- La cache local de Reactor es versionada, muestra antiguedad en Configuracion y puede limpiarse por cuenta.
- Las contrasenas IMAP/SMTP y tokens Microsoft 365, cuando se recuerdan, quedan cifrados por usuario de Windows.
- El lector Reactor usa acciones tipo CommandBar, adjuntos diferidos y respuestas rapidas como base visual nativa.
- Los adjuntos no se descargan en la lista; quedan diferidos hasta que el usuario abra el mensaje o los pida.

## Prototipo Windows Reactor

Tambien hay un prototipo paralelo en Rust/Windows Reactor en `FluentMailCalendar.Reactor`.
Este camino abandona la pila C#/.NET original para explorar una app mas ligera,
con UI declarativa nativa, cuenta IMAP/SMTP real y bandeja paginada/virtualizada.
Windows Reactor aun es experimental: el crate publicado esta vacio, asi que el
prototipo apunta al repositorio `microsoft/windows-rs`.

La solucion funcional del prototipo Reactor esta en `FluentMailCalendar.Reactor.sln`.
Compila con Visual Studio o con CLI.

En Visual Studio:

1. Abre `FluentMailCalendar.Reactor.sln`.
2. Selecciona `Debug|x64`, `Release|x64`, `Debug|ARM64` o `Release|ARM64`.
3. Compila la solucion. El proyecto wrapper ejecuta `cargo build` y copia el resultado a `artifacts`.
4. Para ejecutar con F5, compila primero y usa el perfil `Fluent Mail Reactor (x64)` o `Fluent Mail Reactor (ARM64)`.

Con CLI:

```powershell
dotnet build .\FluentMailCalendar.Reactor.sln -c Release -p:Platform=ARM64
dotnet build .\FluentMailCalendar.Reactor.sln -c Release -p:Platform=x64
```

Los binarios se copian a `artifacts\FluentMailCalendar.Reactor`.
Tambien se generan paquetes zip en `artifacts`:

- `FluentMailCalendar.Reactor.SlnPackage.zip`
- `FluentMailCalendar.Reactor.Release.ARM64.zip`
- `FluentMailCalendar.Reactor.Release.x64.zip`
- La base de datos tiene indices por carpeta/fecha y calendario/fecha para consultas rapidas.

Cuando se implemente Microsoft Graph, la regla sera mantener la misma forma: cache local primero, pagina visible despues, sincronizacion incremental en segundo plano y delta queries para evitar repasar todo el buzon.

## Siguientes iteraciones

1. Añadir MSAL/OAuth y almacenamiento seguro de tokens.
2. Implementar Microsoft Graph por verticales pequeñas: perfil, carpetas, mensajes, delta mail.
3. Añadir migraciones EF Core.
4. Mejorar redacción con adjuntos reales y autosave persistente.
5. Implementar eventos recurrentes en UI y delta calendar.
