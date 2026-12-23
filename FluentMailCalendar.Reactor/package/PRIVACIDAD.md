# Política de privacidad de Pulse Mail

Última actualización: 23 de diciembre de 2026

Pulse Mail es una aplicación de correo, calendario, tareas y contactos para Windows. Esta política
explica qué datos usa, dónde los guarda y a quién los envía.

## En resumen

- Tus correos, citas, tareas y contactos se guardan en tu equipo.
- La aplicación se conecta con tus proveedores de correo y calendario, y no con servidores del
  desarrollador. El desarrollador no recibe ninguno de tus datos.
- La inteligencia artificial está desactivada por defecto. Si la activas, puedes elegir que todo se
  procese en tu equipo.
- No hay publicidad, analítica ni telemetría, y no se venden ni ceden datos.

## Qué datos usa la aplicación

- **Datos de tus cuentas**: dirección de correo, nombre y la configuración de servidor que
  introduces al añadir una cuenta.
- **Contenido de tus cuentas**: mensajes, adjuntos, eventos del calendario, tareas y contactos que
  la aplicación descarga para mostrártelos.
- **Credenciales**: la contraseña (o contraseña de aplicación) de las cuentas IMAP/SMTP y CalDAV, o
  los tokens de acceso que Microsoft y Google entregan cuando inicias sesión con ellos.
- **Tus ajustes y lo que haces en la aplicación**: reglas, correos pospuestos o programados,
  recordatorios de respuesta, tareas guardadas solo en este equipo, y las correcciones que haces a
  la bandeja inteligente para que aprenda qué te interesa.

## Dónde se guardan

Todo se guarda en tu equipo, en la carpeta de datos de la aplicación de tu usuario de Windows.
Las contraseñas, los tokens y la clave del servicio de IA se guardan cifrados con la protección de
datos de Windows (DPAPI), de forma que solo tu usuario de Windows puede descifrarlos. Si desmarcas
«Recordar credenciales», no se guardan en disco y se olvidan al cerrar la aplicación.

La clasificación de la bandeja, el aviso de estafas, el resumen de correo y el briefing diario se
calculan en tu equipo con reglas propias de la aplicación, sin enviar nada a nadie. También se buscan
así los códigos de verificación y las invitaciones del correo nuevo, para que puedas copiarlos o
contestarlas desde el aviso; para ello se descarga el mensaje al llegar. Las reglas que escribes con
tus palabras se entienden igual, en tu equipo. Si ocurre un
error, la aplicación lo anota en un archivo de registro de la misma carpeta, que no se envía.

Al cerrar la ventana, la aplicación sigue activa junto al reloj para recibir el correo nuevo. Puedes
salir desde su icono o desactivarlo en Configuración › General. Solo se inicia con Windows si lo
activas ahí.

## Con quién se conecta

Pulse Mail no tiene servidores propios. La aplicación se conecta directamente con:

- **Los servidores de correo que configuras** (IMAP y SMTP de tu proveedor, como Gmail o iCloud).
- **Microsoft** (Microsoft Graph y el inicio de sesión de Microsoft), en las cuentas de Microsoft:
  correo, calendario, tareas, contactos y sus fotos.
- **Google** (Gmail, Google Calendar, Google Tasks y Google Contacts), en las cuentas de Google en
  las que inicias sesión con Google.
- **Servidores CalDAV**, como el de iCloud, si eliges guardar en ellos el calendario o las tareas
  de una cuenta.
- **Gravatar**, solo si activas sus fotos en Configuración (desactivado por defecto). La aplicación
  le pide la foto de quien te escribe enviándole una huella (hash SHA-256) de su dirección de
  correo, nunca la dirección en claro.
- **Qualcomm AI Hub y Hugging Face**, solo si pulsas descargar el modelo de búsqueda por significado
  para el procesador neuronal (NPU). La aplicación descarga el modelo; no envía datos tuyos. Ese
  modelo funciona en tu equipo.

Esos servicios tratan tus datos según sus propias políticas de privacidad.

## Inteligencia artificial (opcional)

La IA está desactivada por defecto. Si la activas en Configuración › Inteligencia artificial,
eliges el servicio que la hace:

- **En tu equipo** (Ollama o LM Studio): el texto no sale de tu equipo.
- **Un servicio externo** (DeepSeek por defecto, u otro compatible con la API de OpenAI que tú
  indiques, con tu propia clave): la aplicación le envía el texto que hace falta para la tarea que
  pides. Para analizar o resumir un correo envía su remitente, destinatarios, fecha, asunto y
  cuerpo (hasta 12.000 caracteres, sin el historial citado). Para redactar o reescribir envía el
  texto que escribes o seleccionas.

Puedes elegir que las cuentas marcadas como confidenciales usen siempre el modelo de tu equipo, o
que nada salga nunca del equipo. El servicio externo trata ese texto según su propia política de
privacidad; el desarrollador de Pulse Mail no lo recibe.

## Datos de Google

El uso y la transferencia a cualquier otra aplicación de la información recibida de las API de
Google se ajusta a la [Política de datos de usuario de los servicios de API de
Google](https://developers.google.com/terms/api-services-user-data-policy), incluidos los
requisitos de uso limitado. Esa información solo se usa para mostrarte y gestionar tu correo,
calendario, tareas y contactos dentro de la aplicación, y solo se envía a un servicio de IA externo
cuando tú lo activas y lo pides. Nunca se usa para publicidad ni para entrenar modelos de IA
generales.

## Contenido remoto de los correos

Las imágenes alojadas fuera del correo están bloqueadas por defecto, porque el servidor que las
aloja puede saber que has abierto el mensaje. Se cargan solo si pulsas «Mostrar imágenes» en ese
mensaje.

## Cómo borrar tus datos

Elimina una cuenta desde la aplicación para dejar de sincronizarla y borrar sus credenciales. Al
desinstalar Pulse Mail, Windows borra la carpeta de datos de la aplicación. También puedes retirar
el acceso de la aplicación desde la configuración de seguridad de tu cuenta de Microsoft o de
Google, o revocar la contraseña de aplicación desde tu cuenta de Google o de Apple.

## Contacto

Para cualquier duda sobre esta política: {CORREO_DE_CONTACTO}
