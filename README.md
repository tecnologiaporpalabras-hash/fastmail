# Fluent Mail & Calendar

**El camino activo es [`FluentMailCalendar.Reactor`](FluentMailCalendar.Reactor/README.md)**
(Rust y Windows Reactor): un cliente de correo con varias cuentas a la vez, tanto IMAP/SMTP
(Gmail, Yahoo, iCloud, Fastmail, servidores propios) como Microsoft 365/Outlook.com por Graph.
Su README explica como anadir cada tipo de cuenta, compilar y ejecutar.

El resto de este documento describe la base anterior, `FluentMailCalendar.sln`
(C#, .NET 10, WinUI 3), que se conserva como referencia de arquitectura.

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
- Los adjuntos no se descargan en la lista; quedan diferidos hasta que el usuario abra el mensaje o los pida.

## Prototipo Windows Reactor

La solucion del proyecto Reactor esta en `FluentMailCalendar.Reactor.sln`.
Compila con Visual Studio o con CLI, o directamente con Cargo.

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
