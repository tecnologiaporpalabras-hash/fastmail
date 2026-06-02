# Arquitectura Reactor

El prototipo mantiene la UI declarativa, pero evita que la vista sea tambien el
repositorio de datos.

## Capas

- `main.rs`: composicion de UI y estado local de pantalla.
- `model.rs`: modelos de dominio y snapshots que consume la UI.
- `services.rs`: paginacion, busqueda, carpetas y estado de sync.
- `connectors.rs`: conectores reales iniciales para IMAP, SMTP y Microsoft Graph.
- `storage.rs`: persistencia local de configuracion de cuenta/firma sin secretos.
- `sample_data.rs`: constantes de UI compartidas, como tamano de pagina.
- `perf.rs`: medicion simple de tiempo desde arranque del proceso.

## Flujos usables actuales

- Cambiar carpeta resetea pagina y seleccion.
- Buscar usa el indice `search_index` precalculado de cada mensaje.
- Responder y reenviar no navegan: abren el compositor lateral con campos prellenados.
- Enviar/descartar limpian el borrador local y muestran feedback.
- El borrador se persiste localmente mientras se edita y se restaura al abrir la vista.
- Crear evento agrega un evento local de sesion a la agenda.
- Cuentas guarda cuentas; Configuracion guarda firmas y preferencias generales.
- Cuentas mantiene una lista persistida de cuentas independientes; crear una cuenta nueva limpia el formulario y editar una existente no mezcla proveedores.
- IMAP abre una sesion TLS, lista carpetas y puede leer los ultimos mensajes de INBOX.
- La bandeja principal puede cambiar entre datos demo y una sesion IMAP real sin reconstruir toda la UI.
- La cache local de correo guarda metadatos de version y fecha, conserva compatibilidad con el formato anterior y se puede limpiar desde Configuracion.
- SMTP envia un correo de prueba con credencial de sesion.
- Microsoft 365 usa device-code OAuth, obtiene perfil y lee mensajes recientes con Graph.
- Calendario puede leer eventos reales de Microsoft Graph usando el refresh token cifrado.
- Las credenciales recordadas se guardan como blobs DPAPI CurrentUser: contrasena IMAP/SMTP y refresh token Microsoft 365 quedan ligados al inicio de sesion de Windows.

## Direccion de diseno

La UI toma ideas practicas de Apple Mail, Outlook y Proton Mail:

- Apple Mail: jerarquia tranquila, lector despejado y foco en el mensaje.
- Outlook: panel de carpetas reconocible y acciones rapidas en el lector.
- Proton Mail: sensacion limpia, estados de seguridad visibles pero discretos.

La pantalla principal evita mensajes tecnicos permanentes; rendimiento, cache y
diagnostico viven en Configuracion o en mensajes transitorios.

## Regla de rendimiento

La lista visible usa `virtual_list` y recibe solo la pagina actual.
La carga IMAP de la bandeja principal pide un maximo de 100 mensajes recientes y
solo recupera `UID`, `ENVELOPE` y `FLAGS`; cuerpos y adjuntos quedan diferidos.
La cache JSON guarda una ventana reciente por cuenta, con version de formato y
timestamp de escritura para poder diagnosticar si se esta viendo informacion
fresca, antigua o puramente offline.

## Patron para Graph/SQLite

La siguiente sustitucion natural es cambiar la cache JSON por un repositorio SQLite que:

- Lee primero desde SQLite.
- Devuelve `MailPageSnapshot` desde cache local.
- Lanza sync incremental por carpeta en segundo plano.
- Actualiza delta tokens por cuenta/carpeta.
- Descarga cuerpos completos y adjuntos solo bajo demanda.

La UI no deberia conocer si el dato viene de cache local, SQLite, IMAP o Graph.

## Seguridad actual

- No se guardan contrasenas en disco.
- Las contrasenas solo se guardan si el usuario activa recordar credenciales, y entonces se cifran con DPAPI para el usuario actual de Windows.
- El refresh token Microsoft 365 se guarda cifrado con DPAPI si recordar credenciales esta activo; los access tokens siguen siendo de sesion.
- La configuracion persistida contiene solo servidores, puertos, usuario, tenant,
  Client ID y firmas.
- El borrador local no contiene credenciales; solo destinatarios, asunto y cuerpo.
- El lector mantiene bloqueadas las imagenes remotas a nivel de producto.
