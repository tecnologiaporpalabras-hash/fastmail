# Fluent Mail & Calendar Reactor

Cliente de correo nativo para Windows 11, hecho con Rust y Windows Reactor (WinUI 3),
sin Electron. Los correos en HTML usan WebView2 solo mientras se leen o se redactan. Windows Reactor aun es experimental: `Cargo.toml` lo fija a una
revisión concreta de `microsoft/windows-rs`, porque el crate publicado es un placeholder.

## Añadir una cuenta

En **Configuración › Cuentas**, escribe tu email: los servidores conocidos se rellenan solos.

- **Gmail, Outlook, Hotmail y Microsoft 365:** pulsa **Añadir cuenta**, elige el proveedor e
  identifícate en su página oficial. La app no ve tu contraseña. Requiere compilar con los
  identificadores de la aplicación, como explica [PRUEBA.md](PRUEBA.md).
- **Yahoo, iCloud, AOL y similares:** exigen una *contraseña de aplicación* generada en la web del
  proveedor. Tu contraseña normal será rechazada.
- **Fastmail, Zoho, GMX o servidor propio:** IMAP/SMTP con los datos del proveedor.
  Proton necesita Proton Mail Bridge.

Con **Recordar las credenciales**, la contraseña o el token se cifran con DPAPI para tu usuario
de Windows; sin esa opción se olvidan al cerrar la app.

## Que hace

- Varias cuentas a la vez, cada una con sus carpetas reales y contadores de no leidos.
- Bandeja unificada con el color de cada cuenta. Abre **Conversación** en el lector para reunir
  los mensajes del hilo, incluidos los de Enviados y los que aún estén en Outlook, Gmail o IMAP.
  Los cuerpos se descargan al abrir cada mensaje.
- Arrastra el hueco entre las tarjetas (cuentas, lista y lector) para repartir el ancho. Se conserva al cerrar
  la app, y con doble clic en el divisor vuelve el ancho original.
- Leer, responder, responder a todos, reenviar, archivar, borrar y marcar como leido, también en lote.
- Redactar con Para, CC, CCO, firma, adjuntos y borrador guardado automaticamente.
- Guardar adjuntos en Descargas.
- Abrir archivos EML en el lector local, exportar correos como EML y guardar una copia JSON de
  la configuración. Las credenciales y los mensajes guardados quedan fuera de esa copia.
- Guarda cabeceras y cuerpos descargados en SQLite. El buscador local admite texto completo y filtros
  como `de:ana asunto:factura adjunto:sí desde:2026-01-01`.
- **Buscar en el servidor** consulta los buzones de Microsoft Graph, Gmail o IMAP cuando elijas esa
  acción en el buscador. Usa `cuenta:` para limitar las cuentas y más términos o fechas para acotar
  los resultados. Se muestran hasta 25 resultados por cuenta.
- En **Enviar y recibir → Trabajar sin conexión** puedes leer los mensajes descargados, redactar,
  cambiar el estado de lectura, archivar, mover y enviar mensajes a la papelera. Los cambios se
  guardan en la cola y se sincronizan al volver al modo conectado. En **Movimientos pendientes**
  puedes consultar el estado de cada orden y quitarla mientras está en cola o por revisar.
- Al cerrar la ventana sigue activo junto al reloj, con el visor de correos cerrado para gastar menos memoria. Su icono abre la
  app, escribe un correo, sincroniza o sale. En **Configuración › General** se desactiva y se elige si se inicia con Windows.
- **Reglas** por remitente (dirección, dominio o nombre) y asunto para mover, archivar, borrar o marcar como leído. Se escriben con
  tus palabras («mueve las facturas de Endesa a la carpeta Luz»), se entienden en el equipo y enseñan a qué correos afectan antes de activarse.
- **App de correo predeterminada** (versión de la Store): los enlaces `mailto:` rellenan un correo nuevo y los `.eml` se abren en el lector.
- Comprueba el correo cada cinco minutos y al volver de una suspensión detectada. IMAP usa IDLE
  cuando el servidor lo admite, y Microsoft Graph usa delta para las carpetas sincronizadas.
- **Calendario** de día, semana, mes y año con los calendarios de Microsoft 365, Google y CalDAV,
  cada uno con su color, la línea de «ahora» y los eventos de todo el día arriba. La columna lateral
  tiene un mini mes con puntos por calendario, la lista de próximos agrupada por día y las casillas para
  ver u ocultar cada calendario. Los **conjuntos** guardan qué calendarios se ven («Trabajo», «Casa»...)
  y se aplican con un clic. Las tareas con fecha aparecen junto a los eventos.
- **Editar eventos y contestar invitaciones:** en el detalle de un evento, **Editar** cambia título, lugar, día, hora e invitados, y
  **Borrar** pregunta antes (en una serie, solo esa cita o todas). Las invitaciones se aceptan, se dejan en «quizá» o se
  rechazan desde el calendario o desde el propio correo. El aviso a los demás lo manda el calendario o, si no sabe, Pulse Mail por correo.
- **Arrastrar citas** en las vistas de día, semana y mes. En una serie se mueve solo esa. Si hay invitados, pregunta antes de avisarles; si no, se puede deshacer.
- **Importar `.ics`:** enseña lo que trae el archivo y lo copia al calendario que elijas, sin invitados y sin repetir lo que ya está.
- **Calendario y tareas, donde quieras:** cada cuenta elige en Configuración › Cuentas si usa los de su proveedor,
  un servidor CalDAV (iCloud, Fastmail, Yahoo, GMX, Zoho, Nextcloud o el tuyo) o, para las tareas, este equipo.
  Una cuenta de Microsoft puede, por ejemplo, guardar sus tareas en Nextcloud.
- **Alta rápida en lenguaje natural**, en español e inglés: «Comida con Ana mañana a las 14 en Bilbao»,
  «reunión cada lunes 9:00 /trabajo», «tarea pagar la luz el viernes», «Standup every weekday at 9:30am».
  Entiende fechas, horas, rangos, duraciones, repeticiones, lugar (tras «en», «at» o «@») y el
  calendario tras «/». Enseña lo entendido antes de crear nada. Crear eventos pide el permiso
  `Calendars.ReadWrite`: las sesiones anteriores ven **Permitir crear eventos** la primera vez.
- **Detalle del evento** con ubicación, organizador, asistentes y su respuesta, notas, enlace a la
  videollamada (Teams, Zoom, Meet, Webex...) y **Abrir en Outlook** o en Google Calendar.
- **Bandeja inteligente:** pestañas por tema, estado y prioridad (Prioritarios, Requieren respuesta,
  Documentos, Newsletters...). Usa **Interés** en el lector o el clic derecho en una fila para marcar ejemplos y alterna entre
  **Interesantes**, **Otros** y **Todos**, también en la bandeja unificada. Con el índice local
  activo, Pulse Mail usa la similitud con tus ejemplos guardados por cuenta.
- **Resumen de correo:** al abrir, muestra por cuenta los correos de las últimas 24 horas, los no
  leídos y los pendientes detectados. Cada contador se pulsa para ver sus correos, quitarlos uno a uno
  o dejarlo a cero; vaciar **Sin leer** los marca como leídos también en el servidor y antes pregunta. Se
  actualiza con cada sincronización; el texto de un modelo, cada 30 minutos con el lector vacío. En
  **Fuente del resumen** puedes usar la Bandeja inteligente, un modelo generativo local o el
  proveedor de Intelligence. Las cuentas confidenciales usan el modelo local.
- **Autoarchivo:** en **Remitente → Autoarchivar próximos correos…**, autoriza a un remitente
  concreto de ese buzón. Revisa y desactiva la regla en **Configuración → Bandeja inteligente →
  Lo aprendido**. Los movimientos se realizan hacia Archivo.
- **Intelligence (opcional, desactivada por defecto):** resume el correo abierto, sugiere un borrador
  de respuesta y ayuda a mejorar, acortar, cambiar el tono o traducir al español y al inglés.
  Admite DeepSeek, Ollama, LM Studio y otros servicios compatibles. Las cuentas confidenciales se
  procesan en un servicio local de este equipo. [Arquitectura de Intelligence](docs/AI_ARCHITECTURE.md).
- **Inteligencia artificial local en NPU (ARM64):** Granite 97M permite **Buscar por significado**
  en español e inglés en el correo descargado. MiniLM-v2 sugiere temas en la Bandeja inteligente
  y cubre la búsqueda mientras se prepara el índice de Granite. En Configuración se pueden elegir
  las cuentas que participan. El paquete de la Store no incluye el modelo MiniLM-v2 (90 MB): se
  descarga desde esa tarjeta con **Descargar modelo**, de las fuentes oficiales y comprobando el
  SHA-256 de cada archivo. [Instalación y diagnóstico](docs/WINDOWS_ML.md).
  [Evaluación de Granite](docs/GRANITE_EVALUATION.md).

## Limitaciones

- Los filtros remotos dependen del proveedor. En IMAP, los filtros por adjuntos funcionan sobre
  el correo descargado. En Gmail, usa texto libre para buscar palabras que puedan estar en el cuerpo.
- En IMAP, la búsqueda de conversaciones depende de las referencias de cada mensaje. Pulse Mail
  avisa si encuentra errores en alguna carpeta o si alcanza los límites de la consulta.
- La vista HTML consume memoria mientras hay un mensaje abierto. Se puede desactivar en Configuración.
- Gmail ofrece OAuth con el Client ID de la app o IMAP/SMTP con contraseña de aplicación.
- Graph usa una sesión de subida por archivo grande, hasta 150 MB por archivo. El proveedor puede
  aplicar un límite inferior al tamaño del mensaje o restricciones en buzones compartidos.
- El borrado definitivo requiere conexión. Para sincronizar movimientos offline en IMAP, el
  servidor debe admitir `UID MOVE`. Si Pulse Mail pierde la confirmación de un movimiento, lo
  muestra como **Por revisar** para que puedas comprobarlo en el buzón.
- Las cuentas de Google que iniciaron sesión antes de 0.2.41 deben volver a hacerlo para ver su calendario:
  Calendario muestra **Permitir acceso**. El registro en Google Cloud necesita la Google Calendar API activada.
- Microsoft no ofrece CalDAV, y Google solo el calendario: para usar CalDAV con esas cuentas hace falta otro
  servidor. Apple tampoco da Recordatorios por CalDAV. Los servidores que solo admiten Digest no funcionan.
- Los contactos se sincronizan solo con Microsoft y Google.
- El alta rápida no invita a nadie (el proveedor enviaría las invitaciones por correo), y al editar un evento no se cambian sus notas.
- De una serie entera se cambian el título y el lugar; la fecha y la hora, cita a cita. Al contestar a una serie, la respuesta vale para todas sus citas.
- Al importar un `.ics` en Microsoft o Google, una serie con una repetición poco común («el primer lunes de cada mes») se copia como citas sueltas del próximo año. En CalDAV se conserva entera.
- Hay servidores CalDAV que no avisan a los invitados: Pulse Mail lo dice al guardar.
- Una invitación de Microsoft descargada antes de la versión que las muestra no enseña los botones en el correo; se puede contestar desde el calendario.

## Compilar y ejecutar

Requiere Rust y las Build Tools de Visual Studio con el SDK de Windows. La primera
compilacion descarga el Windows App SDK de NuGet y lo deja junto al ejecutable.

```powershell
cargo run
cargo test
cargo build --release --target x86_64-pc-windows-msvc
cargo build --release --target aarch64-pc-windows-msvc
```

También hay una solucion para Visual Studio, cuyo proyecto envoltorio apunta a .NET 10:

```powershell
dotnet build ..\FluentMailCalendar.Reactor.sln -c Release -p:Platform=x64
```

Los binarios quedan en `artifacts\FluentMailCalendar.Reactor\<Configuration>\<Platform>`.
Para distribuir la app hay que copiar la carpeta entera, no solo el `.exe`.

## Datos

Los ajustes, `mail.sqlite`, el borrador y los secretos cifrados se guardan en
`%APPDATA%\FluentMailCalendarReactor`. La primera lectura migra las cachés JSON compatibles.
La variable `FLUENT_MAIL_DATA_DIR` permite usar otra carpeta para pruebas.

Más detalles en [ARCHITECTURE.md](ARCHITECTURE.md).
