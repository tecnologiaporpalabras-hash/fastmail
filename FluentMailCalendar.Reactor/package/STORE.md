# Publicar Pulse Mail en la Microsoft Store

Material para el Centro de partners (https://partner.microsoft.com/dashboard/apps-and-games/overview).
Los textos están listos para copiar y pegar.

## 1. Identidad (ya reservada)

El nombre `Pulse Mail` está reservado (Store ID 9MZ8QTJBH714). Su identidad, en Administración del
producto > Identidad del producto, ya va por defecto en `tools/build-msix.ps1`:

| Campo del Centro de partners | Valor |
| --- | --- |
| Package/Identity/Name | `64881Luskao.PulseMail` |
| Package/Identity/Publisher | `CN=DB0BB816-1A30-4B49-A152-2B18E749B5C6` |
| Package/Properties/PublisherDisplayName | `Luskao` |

El nombre visible del manifiesto tiene que ser exactamente el reservado: «Pulse Mail».

Para crear el paquete:

```powershell
.\tools\build-msix.ps1
```

Antes de cada actualización, sube `version` en Cargo.toml: la Store rechaza un paquete con una
versión igual o menor que la publicada.

Con dos plataformas sale `artifacts\msix\PulseMail_<versión>.msixbundle`: ese es el que se sube.
Así la app llega a equipos ARM64 e Intel/AMD (el destino de Rust `x86_64-pc-windows-msvc` ya está instalado).

## 2. Precios y disponibilidad

- Precio: gratis.
- Mercados: todos (o solo España si prefieres empezar por ahí).
- Visibilidad: pública.

## 3. Propiedades

- Categoría: **Productividad**.
- Política de privacidad: URL pública de `package/PRIVACIDAD.md` (obligatoria: la app accede a
  correo y contactos). Antes de publicarla, cambia `{CORREO_DE_CONTACTO}` por un correo de soporte.
- Sitio web y contacto de soporte: los tuyos.
- Declaraciones del producto: no recopila datos para el desarrollador; no tiene compras dentro.

## 4. Clasificación por edades

Cuestionario IARC: aplicación de comunicación que permite a los usuarios intercambiar mensajes y
contenido sin moderación con otras personas. No tiene violencia, sexo, apuestas ni compras.

## 5. Ficha de la Store (español)

**Nombre:** Pulse Mail

**Descripción breve:**

Correo de Outlook, Microsoft 365, Gmail, iCloud e IMAP, con calendario, tareas y contactos, en una sola
app rápida y nativa de Windows.

**Descripción:**

Pulse Mail reúne tu correo, tu calendario, tus tareas y tus contactos en una aplicación rápida, ligera
y con el diseño de Windows 11.

Correo
• Cuentas de Outlook.com, Microsoft 365, Gmail, iCloud y cualquier servidor IMAP/SMTP.
• Gmail e iCloud se conectan con una contraseña de aplicación, con una guía paso a paso.
• Bandeja de entrada prioritaria, carpetas y búsqueda.
• Gestos táctiles: desliza un correo para archivarlo, borrarlo o marcarlo.
• Correos HTML bien presentados, con adjuntos.

Calendario
• Vistas de día, semana, mes y año, con el color de cada calendario y una línea de la hora actual.
• Próximos eventos en la columna lateral, agrupados por día, con un minicalendario.
• Alta rápida escribiendo como hablas: «Comida con Ana mañana a las 14 en Bilbao».
• Detalle del evento con asistentes, notas y botón para unirse a la videollamada.
• Conjuntos de calendarios para ver solo los de trabajo o los personales.
• Tus tareas con fecha aparecen en el calendario, junto a los eventos.

Tareas
• Sincronizadas con Microsoft To Do.
• Vistas Hoy y Próximas, listas por cuenta y alta rápida con fecha.

Contactos
• Sincronizados con tus cuentas de Microsoft.

Privacidad
• Sin publicidad, sin analítica y sin servidores intermedios: la app habla directamente con tu
  proveedor de correo y guarda tus datos solo en tu equipo, con las credenciales cifradas.

**Características (una por línea, máximo 20):**

- Correo de Outlook.com, Microsoft 365, Gmail, iCloud e IMAP
- Calendario con vistas de día, semana, mes y año
- Alta rápida de eventos escribiendo en lenguaje natural
- Tareas sincronizadas con Microsoft To Do
- Contactos sincronizados con Microsoft
- Gestos táctiles en la lista de correos
- Bandeja de entrada prioritaria
- Diseño nativo de Windows 11
- Sin publicidad ni telemetría

**Palabras clave (máximo 7):** correo, email, calendario, tareas, outlook, gmail, icloud

**Requisitos:** Windows 10 versión 2004 (19041) o posterior.

**Capturas de pantalla:** como mínimo una, 1366×768 o mayor (recomendado 1920×1080 o 2560×1440),
en PNG. Mejor 4 o 5: correo, lectura de un correo, calendario de mes con tareas, tareas y contactos.
Tienen que salir con datos que no sean personales.

**Logotipos de la ficha:** `package/StoreListing/AppIcon-300.png`, `AppIcon-1080.png` y
`AppIcon-2160.png` (logotipo 1:1 del cuadro de la Store).

## 6. Notas para la certificación

Copia esto en «Notas para la certificación» del envío:

> Pulse Mail is an email, calendar, tasks and contacts client. To test it, add any email account
> (Outlook.com, Microsoft 365, Gmail, iCloud or IMAP/SMTP) with the "Add account" button on the
> welcome screen. Microsoft accounts sign in through the system browser with OAuth. Gmail and iCloud
> accounts connect over IMAP/SMTP with an app password that the user creates in their Google or Apple
> account (the app shows the steps and a link).
>
> The app requests the runFullTrust capability because it is a Win32 desktop application built
> with the Windows App SDK (WinUI 3) and packaged as MSIX with the Desktop Bridge. It needs it to
> open the system browser for OAuth sign-in, receive the OAuth redirect on a loopback address
> (http://localhost), keep IMAP/SMTP connections open and render HTML email with WebView2. It does
> not install drivers or services. It declares one startup task, disabled by default, that the user can
> turn on in Settings. After closing the window, the app stays in the notification area to receive mail;
> this is explained the first time and can be turned off in Settings. It also registers for mailto links
> and .eml files.

Cuando pide justificar `runFullTrust` en el formulario de capacidades restringidas, basta el
segundo párrafo.

## 7. Antes de enviar

- [ ] Probar la app instalada desde el paquete (ver PRUEBA.md, sección 3 quater).
- [ ] Política de privacidad publicada con su URL.
- [ ] Capturas de pantalla.
- [ ] En el registro de la app de Microsoft Entra, cambiar el nombre visible a «Pulse Mail», para que
      el consentimiento de inicio de sesión lo muestre así.
- [ ] Revisar el envío completo y pulsar «Enviar para certificación» (esto lo haces tú).
