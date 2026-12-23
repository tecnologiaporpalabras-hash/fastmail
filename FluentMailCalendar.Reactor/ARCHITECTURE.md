# Arquitectura Reactor

La interfaz solo dibuja una copia del estado y llama a acciones. La red y el disco
van en hilos propios, de modo que la ventana no se bloquea nunca.

## Capas

- `main.rs`: vistas. Funciones puras `fn(&AppState) -> Element`, sin estado propio.
- `store.rs`: `AppState` global y todas las acciones. Los hilos cambian el estado con
  `mutate`, que incrementa una versión y provoca un nuevo render.
- `connectors/mod.rs`: fachada comun para todos los tipos de cuenta y secretos de sesión.
- `connectors/imap.rs`, `smtp.rs`, `graph.rs`: los protocolos.
- `connectors/caldav.rs`, `ical.rs`: calendario y tareas por CalDAV, y la lectura y escritura de iCalendar.
- `connectors/events.rs`: zonas horarias y reglas de repetición comunes a Google Calendar y CalDAV.
- `connectors/local_tasks.rs`: tareas guardadas solo en este equipo (`local-tasks.json`).
- `presets.rs`: servidores conocidos, por dominio, y pistas para errores habituales.
- `services.rs`: lógica sin efectos: paginar, fusionar paginas, respuestas, fechas.
- `planner.rs`: lógica sin efectos del calendario y las tareas: rangos, columnas de eventos solapados, grupos por fecha.
- `calendar_views.rs`: vista de Calendario (columna lateral, día, semana, mes, año y detalle).
- `pim_views.rs`: vistas de Tareas y Contactos.
- `quick_add.rs`: alta rápida en lenguaje natural (español e inglés), sin efectos y determinista.
- `calendar_drag.rs`: arrastrar citas. La sombra se pinta en una capa propia, para no redibujar el calendario en cada paso.
- `connectors/ical/import.rs` y `store/ics.rs`: importar archivos `.ics`, siempre sin invitados.
- `tray.rs` y `startup.rs`: icono junto al reloj, cierre a segundo plano e inicio con Windows.
- `activation.rs`: enlaces `mailto:` y archivos `.eml`. Si ya hay una copia abierta, se le pasan con `WM_COPYDATA`. Nunca envía ni adjunta.
- `store/rules.rs` y `store/rule_words.rs`: reglas del correo, su vista previa y su lectura desde una frase, sin IA.
- `store/event_edit.rs` y `event_views.rs`: editar, mover y borrar eventos, invitados, y contestar invitaciones desde el calendario y el correo.
- `connectors/ical/edit.rs`: cambios sobre un iCalendar existente, línea a línea, sin perder lo que no se entiende.
- `store/calendar.rs`: carga de calendarios de todas las cuentas, calendarios visibles, conjuntos y alta rápida.
- `native.rs`: las pocas llamadas a WinUI que Reactor no publica.
- `model.rs`: tipos de dominio y validacion.
- `storage.rs` y `storage/mail_db.rs`: ajustes, borrador, secretos y caché de correo en SQLite.
- `store/background.rs`: actualización periódica, reanudación tras suspensión observada e IMAP IDLE.
- `perf.rs`: medida del arranque.
- `intelligence/`: IA opcional (DeepSeek, Ollama y compatibles), sin estado ni disco. `store/ai.rs` la llama
  desde hilos y `ai_views.rs` la dibuja. Detalles en [docs/AI_ARCHITECTURE.md](docs/AI_ARCHITECTURE.md).
- `intelligence/smart_inbox/`, `smart_db.rs`, `store/smart.rs` y `smart_views.rs`: bandeja inteligente. Reglas
  sin red, análisis en SQLite (`smart-inbox.sqlite`) y pestañas del Split Inbox.

## Tipos de cuenta

| Cuenta | Lectura | Envío | Autenticación |
| --- | --- | --- | --- |
| Microsoft 365 / Outlook.com | Graph | Graph | OAuth con PKCE en el navegador del sistema |
| Gmail | API de Gmail | API de Gmail | OAuth con PKCE en el navegador del sistema |
| Yahoo, iCloud, Fastmail, Zoho, GMX, AOL, propia y Gmail sin OAuth | IMAP | SMTP | Contraseña o contraseña de aplicación |

Microsoft no acepta contraseñas por IMAP, por lo que sus dominios pasan siempre por Graph.

Los Client ID son de la aplicación, no del usuario: se integran al compilar desde `oauth-clients.local`
(no se sube al repositorio) o con variables de entorno
(`FLUENT_MAIL_MICROSOFT_CLIENT_ID`, `FLUENT_MAIL_GOOGLE_CLIENT_ID`, `FLUENT_MAIL_GOOGLE_CLIENT_SECRET`).
No se reutilizan los de otra aplicación: identifican a quien pide el acceso ante Google y Microsoft.
Los refresh tokens se cifran con DPAPI. No se usa WAM: MSAL no existe para Rust, y el navegador del
sistema funciona igual para los dos proveedores. Gmail pide `gmail.modify` y no el acceso total, así
que no puede borrar para siempre: lo hace Gmail a los 30 días de estar en la papelera.

## Reglas que no conviene romper

- **Nunca se autentica en claro.** IMAP 143 y SMTP 587 exigen STARTTLS; el resto usa TLS directo.
- **Actualizacion optimista con reversion.** En línea, leer, archivar y borrar cambian la lista al
  instante; si el servidor falla, se revierte o se recarga y se muestra el error.
- **Una sincronización fallida no borra la caché.** Se sigue viendo el último correo guardado.
- **Ventana inicial de 50 mensajes.** IMAP vuelve a comprobar los UID y las banderas de la ventana.
  Pide cabeceras nuevas cuando cambia un UID y valida `UIDVALIDITY` antes de actuar sobre un mensaje.
  Graph conserva un enlace delta por carpeta junto con la caché en la misma transacción.
  Los cuerpos se descargan al abrirlos y se guardan para lectura sin conexión.
- **Búsqueda local.** FTS5 indexa cabeceras, texto descargado y nombres de adjuntos.
  El índice se actualiza al cambiar el mensaje o el cuerpo. Los cambios de lectura pendientes
  se guardan aparte de las cabeceras para poder reintentarlos.
- **Movimientos sin conexión.** SQLite guarda el origen, el destino y el estado de cada orden.
  La interfaz muestra el destino desde que se encola, mientras el conector conserva el ID y la
  carpeta de origen para sincronizar. SQLite registra el intento antes de contactar con el servidor.
  Un envío interrumpido queda por revisar. Si se confirma el nuevo ID, el cuerpo de la caché se
  traslada a ese ID en la misma transacción.
- **Búsqueda remota.** Se inicia desde el buscador, con hasta 25 resultados por cuenta. Traduce
  los filtros del usuario a Graph, Gmail o IMAP. IMAP abre las carpetas en modo de lectura y pide
  las cabeceras de los UID coincidentes. Al abrir un resultado remoto, su cabecera entra en la caché
  marcada como resultado de búsqueda. Las páginas normales sustituyen esa cabecera al alcanzarla.
- **Conversaciones del servidor.** El lector pide las cabeceras al abrir **Conversación**.
  Graph sigue las páginas del buzón y Gmail consulta el hilo con una petición de metadatos.
  IMAP busca los identificadores de mensaje y sus referencias con la carpeta abierta en
  solo lectura. Explora hasta tres tandas de referencias en un máximo de 24 carpetas y
  verifica las coincidencias que devuelve el servidor. Las cabeceras nuevas se guardan en la
  cuenta y se pueden abrir desde el hilo. El cuerpo sigue la ruta normal de descarga.
- **Aviso de estafas (`scam.rs`, `store/scam.rs`):** reglas con puntos sobre el correo abierto, sin red ni IA. Una señal
  débil sola no avisa; el nivel grave desactiva enlaces e imágenes. La marca «pendiente» se pone en el mismo `mutate`
  que guarda el cuerpo, para que no se pueda pulsar un enlace sin comprobar. De `Authentication-Results` solo vale la
  primera cabecera, y los correos guardados antes de 0.2.44 no la tienen. Una cuenta bancaria es «la de siempre» a los
  14 días. Los IBAN de los adjuntos no se leen. Nunca se afirma que un correo sea seguro.
- **Códigos de verificación (`codes.rs`):** el aviso de un correo nuevo lleva un botón «Copiar» si trae un código. Reglas
  sin red ni IA sobre el asunto y el extracto; si hablan de un código y no se ve (IMAP no da extracto), se descarga el
  cuerpo. Ante la duda no hay botón. Entra también lo de «Otros». El código se copia fuera del historial del portapapeles.
  La pulsación solo llega con la app abierta: no hay activador COM registrado.
- **Botones de los avisos (`store/toast_actions.rs`):** archivar, marcar como leído y contestar invitaciones. Para saber si
  hay invitación se descarga el cuerpo, en un hilo aparte y solo si llegan tres correos o menos. Con la menor sospecha de
  estafa no hay botones de respuesta. Igual que «Copiar», solo responden con la app abierta.
- **Briefing diario (`store/briefing.rs`, `briefing_view.rs`):** panel sobre la ventana con agenda, correos por responder,
  esperas, sospechosos y boletines, sin IA. `build` es puro y se calcula en cada dibujo; solo la agenda, las tareas y la
  revisión de estafas se piden al abrirlo. Sale al arrancar si toca y no hay nada a medias; con la app ya abierta llega un
  aviso de Windows y el panel sale al pulsarlo. `settings.briefing_shown` guarda el último día. Con el panel abierto,
  `handle_key` ignora los atajos: si no, Supr borraría un correo tapado.
- **HTML con un solo WebView2 (`webhost.rs`), compartido por lector y redactor.** Solo existe mientras
  se ve un mensaje o se redacta: al salir, el control se desmonta y sus procesos terminan. Los
  documentos se sirven desde memoria en `https://fluentmail.invalid/`, con CSP en la cabecera:
  el lector no ejecuta nada y solo carga imágenes remotas si se pide en ese mensaje.
- **Posicion del motor en el arbol:** `content_layout` lo pone siempre el primero para que Reactor lo
  reutilice. Si un elemento anterior aparece o desaparece, Reactor crea otro control, monta el nuevo
  antes de desmontar el viejo y el motor se reinicia.
- **`ContentDialog` nunca se sustituye por posición:** no ocupa sitio visual, y si Reactor lo cambia por otro
  control calcula un índice fuera del panel y falla (`E_BOUNDS`). En una pantalla va aislado en su propia
  rejilla dentro de un `border`, o se dibuja solo mientras está abierto y como último hijo.
- **Permisos nuevos sin perder el correo:** pedir un permiso no aceptado hace fallar la renovación entera, así que
  `oauth::refresh` reintenta con los permisos de correo. Tareas y Contactos detectan que faltan por el `scope` del
  token y ofrecen volver a iniciar sesión.
- **Tareas y contactos:** se piden al abrir su pantalla y solo se guardan en memoria. Los contactos son de solo lectura,
  y se dibujan 200 a la vez porque la lista no está virtualizada.
- **Gestos:** Reactor no publica `SwipeControl` ni `RefreshContainer`. Cada fila es un componente que interpreta los
  eventos de puntero con `gestures.rs`, y el toque también se resuelve ahí. Con el dedo, el `ScrollViewer` se queda el
  contacto y la fila recibe `PointerCanceled`; por eso cada fila lleva `ManipulationMode = TranslateX | System`
  (horizontal para la fila, vertical para la lista). Reactor tampoco publica esa propiedad: un hijo vacío de la fila
  (`SwipeSurface`) obtiene su control nativo al montarse y `native.rs` se la pone al padre cuando ya está colgado, con
  reintentos cortos porque Reactor cuelga las filas en una tarea posterior. Actualizar se arrastra desde el título.
- **Cada pantalla se monta de cero al entrar:** el contenido va en un hijo con la clave de la página. Sin ella, Reactor
  reutiliza por posición los controles de la pantalla anterior, con su desplazamiento, su `ManipulationMode` o su selección.
- **Manejadores memorizados en las filas:** `use_callback` mantiene los mismos `Callback`; si cambiaran, Reactor volvería a
  registrar los eventos de puntero en cada píxel del gesto. El desplazamiento se redondea a 3 px.
- **Fondos invisibles:** `ThemeRef::SubtleFill` es el gris de «pasar el ratón» de WinUI, no un fondo vacío. Para que una
  zona reciba toques sin verse se usa `Color::transparent()`.
- **Icono:** `build.rs` lo mete en el exe con `rc.exe` y lo copia al lado, porque WinUI no usa el del exe para la ventana.
  El paquete MSIX (`tools/build-msix.ps1`) fusiona sus iconos con el `resources.pri` de WinUI que ya trae la app.
- **Runtime por arquitectura.** Al compilar x64 y ARM64 en el mismo equipo, `build.rs` comprueba
  las DLL que prepara Reactor y corrige la mezcla de arquitecturas si la caché contiene la otra variante.
  El script MSIX comprueba además la arquitectura del ejecutable, WinUI y WebView2.
- **Resumen de correo:** los contadores se calculan en cada render (`store/digest.rs`). «Por revisar» exige que el
  correo siga sin leer y «Por responder», sin respuesta; si no, solo crecerían. Vaciar guarda en `settings.digest` la
  fecha del correo más reciente que se tiene, no la hora: uno recibido pero sin descargar debe contar al aparecer.
- **Correos antiguos:** la sincronización normal trae lo reciente (`PAGE_SIZE` en IMAP y Gmail, `floor_epoch` en el
  delta de Graph). `connectors::refresh_older` repasa después los ya descargados de la bandeja: marcas y borrados
  en IMAP; en Graph y Gmail, solo cuáles siguen sin leer.
- **Cambios de lectura en cola:** si el servidor responde que el mensaje ya no existe, el cambio se da por hecho;
  si no, se reintentaría en cada sincronización para siempre. Cualquier otro error sí lo deja en la cola.
- **Al despertar el equipo** se sincroniza enseguida, a menudo antes de que haya red. Durante los cinco minutos
  siguientes, `store/background.rs` repite en cada ciclo las cuentas que no pudieron resolver el servidor.
- **Calendario:** se pide la cuadrícula del mes entero (6 semanas) más las dos semanas siguientes al día elegido
  (`planner::load_range`), o el año entero en la vista de año; moverse dentro no vuelve a la red. Los eventos de
  todo el día llegan como fecha sin zona y se guardan como medianoche local, para que no cambien de día.
  `/me/calendarView` solo mira el calendario predeterminado, así que se listan `/me/calendars` y se pide
  `calendarView` de cada uno, con paginación. El texto de las notas se pide en texto plano con `Prefer`.
- **Qué da cada conector al calendario:** Graph da calendarios (nombre, color, si se puede editar),
  eventos con asistentes y respuesta, organizador, notas, enlace de reunión en línea, enlace web y serie.
  Google Calendar da lo mismo con `calendar.events` y `calendar.calendarlist.readonly`; CalDAV, lo que lleve
  cada iCalendar. Las tareas con fecha vienen de To Do, Google Tasks, CalDAV o este equipo, y solo se usa el día.
- **Servicios por cuenta:** `MailAccount::{calendar_source, tasks_source}` dicen quién da el calendario y las tareas,
  y `connectors::{calendar_backend, tasks_backend}` lo traducen a un conector. `Provider` es el del correo: Graph,
  Google o, en cuentas con contraseña, el CalDAV conocido de su servidor IMAP (`presets::caldav_server`). Ni Apple
  ni Google dan sus tareas por CalDAV, así que esas cuentas empiezan sin ellas. Los contactos no se eligen.
  Al cambiar de servicio se olvida lo cargado, y una respuesta pedida con los ajustes anteriores se descarta.
- **CalDAV:** se busca `/.well-known/caldav` → usuario → carpeta de calendarios → colecciones; vale también la
  dirección de un solo calendario. La contraseña solo viaja por HTTPS (HTTP, solo en el propio equipo) y solo a
  direcciones del mismo dominio registrado: iCloud reparte a cada usuario en un subdominio. Las series se despliegan
  aquí con `rrule`, porque `expand` no lo admiten todos los servidores. Completar una tarea cambia solo su estado
  y conserva lo demás, con `If-Match`; una tarea que se repite pasa a su siguiente fecha. Los eventos nuevos van en
  UTC, salvo los que se repiten, que llevan su `VTIMEZONE`.
- **Alta rápida (`quick_add.rs`):** recorre las palabras de izquierda a derecha y consume las expresiones de fecha,
  hora, duración, repetición y calendario (`/nombre`); lo que queda tras «en», «at», «in» o «@» es el lugar y el
  resto, el título. Una hora suelta de 1 a 7 sin «am», «pm» ni «de la mañana» se toma por la tarde. Los eventos
  se crean con la zona de Windows (`TimeZoneKeyName`), para que una serie semanal no se mueva con el cambio de hora,
  y sin asistentes, porque Graph enviaría las invitaciones. Sin ningún calendario el evento queda solo en la sesión.
- **Permiso de escritura:** `Calendars.ReadWrite` está en los permisos de Graph. La renovación prueba primero con él,
  después con los anteriores (`Calendars.Read` con tareas y contactos) y por último solo con el correo, así que una
  sesión antigua no pierde nada; al crear, `oauth::require_calendar_write` pide volver a iniciar sesión.
  Google hace lo mismo: una sesión anterior al calendario conserva correo, tareas y contactos, y Calendario muestra
  **Permitir acceso**. El proyecto de Google Cloud debe tener activada la Google Calendar API y esos dos permisos.
- **Calendarios visibles y conjuntos:** se guardan en `settings.calendar` por clave `cuenta/calendario`. Las casillas
  fijan el valor recibido y no hacen nada si no cambia, porque también avisan cuando la interfaz lo pone por código.
- **`alias`:** nombre de la cuenta en el panel. `display_name` sigue siendo el remitente.
- **Memoria del motor:** `--disable-gpu` es la opción que más ahorra (unos 28 MB privados medidos, de 135 a 107).
  `--jitless` y `--in-process-gpu` apenas cambiaban el total y no se usan.
- **Lector con script propio:** los atajos deben funcionar con el foco en el mensaje, y WebView2 no pasa
  esas teclas a la ventana. Por eso el lector lleva un script con `nonce` que solo reenvia teclas.
  Nada del correo se ejecuta, porque la CSP no admite ningún otro script.
- **Firmas HTML:** al guardarlas se incrustan sus imágenes como `data:`, para que no dependan de la red
  ni de archivos temporales. **Pegar firma con formato** lee `HTML Format` del portapapeles directamente,
  porque el pegado del editor puede perder las imágenes locales de Word.
- **Editor HTML:** `contenteditable` con un script con `nonce`. El ribbon le envia ordenes con
  `execute_script`, y `webhost::focus_control` devuelve el teclado al texto (Reactor no publica
  `UIElement.Focus`; se llama por su posicion en la interfaz). Enviar lee antes el contenido del editor.
- **Enviados:** Gmail y otros proveedores ya copian lo enviado por SMTP; subirlo otra vez lo duplicaria.
- **Editores RichEdit:** el estado guarda el texto tal como lo devuelve el control (`\r`).
  Reactor compara contra el control, así que normalizarlo al escribir reescribiria el texto
  en cada pulsacion y moveria el cursor. Se normaliza solo al enviar o guardar.
- **Particularidades de la libreria `imap` 2.4:** `status` entrega el resultado por
  `unsolicited_responses`, y `uid_copy` no pone comillas al nombre de la carpeta.

## Seguridad

- Las contraseñas y el refresh token solo se guardan si se activa recordar credenciales, y
  entonces se cifran con DPAPI para el usuario actual de Windows. Los access tokens viven en memoria.
- Los ajustes contienen servidores, puertos, usuario, tenant, Client ID y firmas; nunca secretos.
- El borrador contiene destinatarios, asunto, cuerpo y rutas de adjuntos; nunca credenciales.
- Las escrituras son atomicas. Un `settings.json` corrupto se aparta como `settings.danado.json`.
- Los fallos de render se anotan en `faults.log`, en la carpeta de datos.

## Pruebas

`cargo test` no necesita red ni cuentas: habla con servidores IMAP, SMTP y Graph simulados
en `127.0.0.1`. `FLUENT_MAIL_DATA_DIR` redirige los datos a otra carpeta.

## Estado de la hoja de ruta

| Funcionalidad | Disponible | Pendiente |
| --- | --- | --- |
| Bandeja unificada | Entradas de todas las cuentas, color por cuenta y acceso a carpetas individuales | Selección múltiple entre cuentas |
| Sincronización | IMAP IDLE, sondeo, reanudación detectada y delta de Graph | Validación con servidores reales, CONDSTORE/QRESYNC e historial incremental de Gmail |
| SQLite y modo sin conexión | Migración de la caché, cuerpos descargados, borrador, lectura y movimientos en cola | IMAP sin UID MOVE y reconciliación automática de movimientos por revisar |
| Búsqueda | FTS5 local y búsqueda remota en Graph, Gmail e IMAP | Paginación de resultados remotos y filtros de adjuntos en servidores IMAP que los admitan |
| Conversaciones | Agrupación local y consulta remota en Graph, Gmail e IMAP | Ampliar la búsqueda de referencias en hilos IMAP largos |
| Adjuntos | Arrastrar y soltar, pegar imágenes, guardar y previsualizar. Graph sube los grandes por partes | Verificar límites de cada proveedor y de los buzones compartidos |
| Cuentas | OAuth de Google y Microsoft con identificadores de la app, ajustes conocidos e IMAP manual | Autodescubrimiento para dominios privados |
| Notificaciones | Notificaciones nativas con botones, contador en la barra de tareas y aviso con la ventana cerrada | Botones de los avisos con la app cerrada del todo |
| Posponer y programar | Recordatorios de tareas vinculadas al correo | Posponer correos, envío programado y deshacer envío |
| Reglas | Clasificación local, preferencias, correcciones y vistas personalizadas. Reglas que mueven, marcan o archivan, escritas con palabras y con vista previa | Reglas en el servidor y condiciones por adjuntos o destinatario |
| Privacidad | Imágenes remotas bloqueadas por defecto, texto seguro y aviso al abrir enlaces sospechosos | Validación en WebView2 con una colección de mensajes reales |
| Contactos | Listas y autocompletado con cuentas compatibles | CardDAV, edición local y detección de duplicados |
| Calendario | Día, semana, mes y año; varios calendarios con color; conjuntos; lista de próximos; detalle con asistentes y videollamada; alta rápida en lenguaje natural que crea eventos y tareas; editar, mover (también arrastrando) y borrar eventos; invitados; importar ICS; responder invitaciones; recordatorios | Zonas horarias por evento y viaje |
| Windows 11 | Ventanas independientes, atajos, icono junto al reloj, inicio con Windows, enlaces `mailto:` y archivos EML | Menú Compartir |
| Migración | Lectura local y exportación EML, copia JSON de ajustes | Importar EML/MBOX al buzón, restaurar copias y migrar perfiles |

El objetivo de 100.000 cabeceras se comprueba sobre datos sintéticos con
`cargo test indexed_search_handles_100k_cached_headers -- --ignored --nocapture`.
Queda medir arranque, memoria, CPU y latencia de la aplicación con buzones y equipos de referencia,
y validar el paquete MSIX antes de publicar.
