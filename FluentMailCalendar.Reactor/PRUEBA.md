# Guía de prueba

Esta guía sirve para verificar la app con cuentas reales. Las pruebas automáticas usan servidores
simulados. Anota cualquier diferencia al probar los proveedores y la interfaz.

## Abrir la app

Abre este archivo y déjalo en su carpeta, porque necesita todo lo que hay a su lado:

```
artifacts\FluentMailCalendar.Reactor\Release\ARM64\fluent-mail-calendar-reactor.exe
```

Para regenerarlo:

```bash
dotnet build FluentMailCalendar.Reactor.sln -c Release -p:Platform=ARM64
```

## 1. Cuenta con contraseña de aplicación (empieza por aquí)

Es la prueba más rápida. Con Gmail:

1. Activa la verificación en dos pasos y crea una contraseña de aplicación en
   <https://myaccount.google.com/apppasswords>.
2. En la app, ve a **Configuración › Cuentas**, pulsa **Añadir cuenta** y elige **Otra cuenta**.
3. Escribe tu correo electrónico: los servidores deberían rellenarse solos.
4. Pega la contraseña de aplicación. Los espacios que muestra Google no importan.
5. Pulsa **Probar IMAP** y **Probar SMTP**. Cada botón debe dar un mensaje de éxito.
6. Pulsa **Añadir cuenta**. Debe aparecer «Cuenta guardada y conectada» con el número de carpetas.

Yahoo, iCloud, Fastmail y AOL siguen los mismos pasos, cada uno con su propia contraseña de aplicación.

## 2. Cuentas de Google y Microsoft

Para que basten dos clics, la app necesita sus propios identificadores, igual que Wino Mail lleva los suyos
dentro del programa. Los crea el desarrollador una sola vez; quien usa la app no ve nada de esto:

**Microsoft (Outlook, Hotmail y Microsoft 365)**

1. En <https://entra.microsoft.com>, ve a **App registrations** y pulsa **New registration**.
2. En los tipos de cuenta, elige **cualquier organización y cuentas personales**.
3. En **Redirect URI**, elige **Mobile and desktop applications** y escribe `http://localhost`.
4. Copia el **Application (client) ID**.

**Google (Gmail)**

1. En <https://console.cloud.google.com>, crea un proyecto y activa **Gmail API**, **Google Tasks API** y **People API**.
2. En la pantalla de consentimiento, añade tu cuenta como **usuario de prueba**.
3. En **Credenciales**, crea un **ID de cliente de OAuth** de tipo **App de escritorio**.
4. Copia el ID de cliente y su secreto.

En modo de prueba, Google solo deja entrar a los usuarios de prueba y la sesión caduca a los 7 días.
Para publicar la app hace falta su verificación, porque el correo es un permiso restringido.

**Integrarlos en el ejecutable:** copia `oauth-clients.example` como `oauth-clients.local` en esta carpeta,
rellena los valores (Git no sube ese archivo) y recompila:

```powershell
dotnet build FluentMailCalendar.Reactor.sln -c Release -p:Platform=ARM64
```

Después, en **Configuración › Cuentas**, pulsa **Añadir cuenta** y elige el proveedor:

- [ ] Se abre la página oficial en tu navegador y, al identificarte, la app continúa sola y abre el correo.
- [ ] Al pulsar **Cancelar** se vuelve a la lista de proveedores.
- [ ] Al entrar otra vez con la misma cuenta no se crea una cuenta duplicada.
- [ ] Al cerrar y abrir la app sigues con la sesión iniciada.
- [ ] En Gmail funcionan leer, marcar como leído, mover, archivar, eliminar, adjuntos y enviar con copia oculta.

Sin identificadores, Gmail ofrece entrar con contraseña de aplicación y Microsoft pide un Client ID.

## 3. Qué comprobar con cada cuenta

Correo:

- [ ] Se ven las carpetas con sus nombres en español y los contadores de no leídos.
- [ ] Las subcarpetas solo muestran su nombre (`Awin`), y `Junk E-Mail` aparece como `Spam`.
- [ ] Cada carpeta lleva su icono, y cada cuenta el distintivo de su proveedor.
- [ ] Al escribir una falta en el redactor aparece subrayada, y con el botón derecho salen sugerencias.
- [ ] **Supr** elimina el correo abierto, también con el foco dentro del mensaje, y abre el siguiente.
- [ ] **Supr** no borra ningún correo mientras escribes en el buscador o en el redactor.
- [ ] **Ctrl+N, Ctrl+R, Ctrl+Mayús+R, Ctrl+F, Ctrl+Q, Ctrl+U, F5 y Ctrl+Intro** hacen lo que indica Configuración.
- [ ] Al abrir un mensaje se ve en HTML, con su formato, y deja de contar como no leído.
- [ ] Si tiene imágenes remotas aparece el aviso, y **Mostrar imágenes** las carga solo en ese mensaje.
- [ ] Al pulsar un enlace se abre en tu navegador. Un enlace `mailto:` abre el redactor.
- [ ] **Cargar 50 más** trae correos antiguos.
- [ ] En el buscador, `de:ana asunto:factura` encuentra el correo descargado; `texto:` busca en el
  cuerpo tras abrir el mensaje, y `adjunto:` permite buscar por nombre de archivo descargado.
- [ ] Busca un correo antiguo que aún no hayas descargado y pulsa **Buscar en el servidor**.
  Prueba `cuenta:` con dos cuentas y comprueba que al abrir el resultado aparecen su buzón y su
  carpeta. Vuelve a esa carpeta y usa **Cargar más** para comprobar que conserva todas las páginas.
- [ ] **Archivar** y **Eliminar** quitan el mensaje y abren el siguiente con su texto.
- [ ] **Leído/no leído** cambia el estado, y sigue igual al pulsar **Actualizar**.
- [ ] **Seleccionar** permite archivar o borrar varios mensajes a la vez.
- [ ] Un adjunto se guarda en Descargas.

Redactar (envíate los correos a ti mismo):

- [ ] Se puede escribir sin que el cursor salte, también en mitad del texto.
- [ ] **Importante:** tras pulsar N, K, S o un color se puede seguir escribiendo sin hacer clic en el texto.
- [ ] Pestaña **Mensaje**: fuente, tamaño, formato, resaltado, color, adjuntar, vínculo, firma e importancia.
- [ ] Pestaña **Insertar**: imagen, tabla, línea, fecha y hora.
- [ ] Pestaña **Opciones**: mostrar CCO, confirmación de lectura y corrector.
- [ ] Pestaña **Formato de texto**: viñetas, numeración, sangría, alineación, estilos, deshacer y rehacer.
- [ ] El formato y las imágenes insertadas llegan bien a Outlook y a Gmail.
- [ ] Con varias cuentas, **De** permite elegir desde cuál se envía.
- [ ] Al responder, la cita conserva el formato del original.
- [ ] El correo llega con acentos, adjunto y firma, y aparece una copia en Enviados.
- [ ] Una respuesta llega en el mismo hilo.
- [ ] Abre **Conversación** en un correo cuya respuesta antigua sigue solo en el servidor.
  Comprueba que aparece la respuesta en Enviados y que al abrirla se descarga su cuerpo.
  Repite la prueba con Outlook, Gmail e IMAP. En Gmail, un mensaje con varias etiquetas aparece
  una sola vez. Comprueba que otro correo con el mismo asunto queda fuera del hilo.
- [ ] Al cerrar la app con un borrador a medias, sigue ahí al volver a abrirla.

Errores:

- [ ] Una contraseña equivocada muestra un error claro al guardar la cuenta.
- [ ] Sin Internet se sigue viendo el correo guardado, con un aviso.
- [ ] En **Trabajar sin conexión**, un correo abierto antes se lee completo tras reiniciar.
- [ ] En modo sin conexión, marca un correo como no leído. Vuelve a conectarte y comprueba el cambio
  también en la web del proveedor.
- [ ] En **Enviar y recibir → Trabajar sin conexión**, archiva un correo descargado, mueve otro y
  envía un tercero a la papelera. Comprueba las carpetas de destino y **Movimientos pendientes**
  antes y después de reiniciar Pulse Mail mientras el equipo sigue desconectado.
- [ ] Desde **Movimientos pendientes**, quita uno de los movimientos y comprueba que el correo
  vuelve a su carpeta. Restablece la conexión, desactiva el modo sin conexión y confirma en el
  buzón que se aplicaron los otros dos movimientos. Para IMAP, usa un servidor con `UID MOVE`.
- [ ] **Bandeja unificada** muestra mensajes de varias cuentas. Abre o archiva mensajes de dos
  cuentas con nombres similares y comprueba que la acción corresponde al buzón de cada fila.
- [ ] **Archivo → Exportar correo EML** guarda el mensaje con sus adjuntos.
  **Abrir correo EML** lo muestra como texto en Pulse Mail.
- [ ] En un correo, usa **Interés → No me interesa**. Comprueba que pasa a **Otros**, que sigue en
  **Todos**, y que vuelve a **Interesantes** al cambiar la marca. Reinicia y comprueba la persistencia.
- [ ] Autoriza **Remitente → Autoarchivar próximos correos…** en una cuenta de prueba. Envíale
  un boletín nuevo desde esa dirección y comprueba el movimiento a Archivo. Verifica que el
  correo anterior sigue en la bandeja, que restaurar el boletín no repite la acción y que
  **Desactivar autoarchivo** cancela las órdenes que siguen en cola.

Otras pantallas:

- [ ] Firmas: copia una firma con imágenes y enlaces, y pulsa **Pegar firma con formato**. Debe verse igual.
- [ ] Al pulsar **Guardar firma** y reabrir la app sigue igual, con sus imágenes y enlaces.
- [ ] La firma llega bien a Outlook y a Gmail, con las imágenes visibles y los enlaces funcionando.
- [ ] Se pueden crear varias firmas, elegir la predeterminada e insertar otra con el botón **Firma**.
- [ ] **Ver código HTML** muestra el código y deja pegar una firma escrita en HTML.
- [ ] Configuración: los interruptores de sincronización y HTML se mantienen al reiniciar.
- [ ] Al reabrir la app, las cuentas siguen ahí sin volver a pedir la contraseña.

## 3 bis. Lista de correo, gestos y organización

- [ ] La lista se ve como en Outlook: grupos por fecha, tres líneas por correo y barra azul en los no leídos.
- [ ] Al arrastrar el hueco entre cuentas, lista y lector cambia su ancho; tras reiniciar se conserva, y con doble clic vuelve al original.
- [ ] El correo seleccionado lleva un marco de color. En **Configuración** se cambia el color y se conserva al reiniciar.
- [ ] Con el dedo en la pantalla táctil, desliza un correo hasta que aparezca el nombre de la acción y suelta: por defecto, a la izquierda elimina y a la derecha archiva. Con el ratón se hace igual, arrastrando con el botón pulsado.
- [ ] Deslizar con dos dedos en el panel táctil del portátil no hace nada: Windows lo trata como desplazamiento, no como arrastre.
- [ ] El correo sigue al dedo sin saltos.
- [ ] La barra de desplazamiento de la lista va en su propio carril, a la derecha, sin tapar el marco ni la hora.
- [ ] El título de la carpeta y las pestañas Prioritarios/Otros no tienen fondo gris, y las filas tampoco salvo al pasar el ratón.
- [ ] La app lleva el icono del sobre en la ventana, la barra de tareas y el Explorador.
- [ ] Un deslizamiento corto no hace nada, un toque abre el correo y desplazar la lista en vertical sigue funcionando.
- [ ] Al arrastrar hacia abajo el título de la carpeta y soltar, se actualiza.
- [ ] En el menú **...** de cada cuenta del panel se puede subir, bajar y cambiar el nombre. Tras reiniciar se conserva, y los correos enviados siguen saliendo con tu nombre.
- [ ] En una cuenta de Microsoft ya iniciada, **Tareas** y **Contactos** ofrecen **Permitir acceso**. Tras identificarte aparecen tus datos y el correo no se ha interrumpido.
- [ ] Una tarea creada, completada o eliminada aquí cambia también en Microsoft To Do, y al revés tras pulsar **Actualizar**.
- [ ] Al pulsar el correo de un contacto se abre un mensaje nuevo para esa dirección.

## 3 ter. Calendario, Tareas y Contactos

Calendario (con una cuenta de Microsoft):

- [ ] Ocupa todo el ancho: a la izquierda, un mes pequeño y los próximos siete días; a la derecha, la vista elegida.
- [ ] **Día**, **Semana** y **Mes** cambian la vista; **Hoy**, **<** y **>** se mueven por ella.
- [ ] En Semana y Día, cada evento está a su hora y con su altura; dos eventos a la vez se reparten el ancho.
- [ ] Los de todo el día van en una franja arriba, y una línea roja marca la hora actual.
- [ ] En Mes se ven hasta cuatro eventos por día y «N más»; al pulsar un día se abre en la vista de día.
- [ ] Al pulsar un evento aparecen sus datos en el panel izquierdo.
- [ ] Un evento de tu calendario en otra zona horaria sale a la hora correcta, y uno de todo el día no se cambia de día.
- [ ] **Nuevo evento** crea uno en el día elegido (solo en esta sesión, no se envía a Outlook).
- [ ] Las tareas con fecha salen en su día: en Mes dentro de la casilla, y en Semana y Día en la franja de arriba, donde el círculo las completa. Las vencidas, en rojo.
- [ ] El botón **Tareas** de la barra las oculta y las vuelve a mostrar.
- [ ] Ve de Correo a Calendario, Tareas y Contactos, y vuelve a Correo varias veces: cada pantalla se ve como la primera vez (sin desplazamientos raros ni restos de la anterior) y el correo abierto se sigue leyendo.

Tareas:

- [ ] A la izquierda: **Próximas**, **Hoy** y tus listas de cada cuenta, con el número de pendientes.
- [ ] **Próximas** agrupa por fecha: Vencidas (en rojo), Hoy, Mañana, cada día de la semana, Más adelante y Sin fecha.
- [ ] Al crear una tarea con fecha (**Hoy**, **Mañana**, **Próxima semana**), aparece con esa fecha en Microsoft To Do o Google Tasks.
- [ ] Las fechas que pusiste en To Do o en Google Tasks se ven aquí.

Contactos:

- [ ] A la izquierda, la lista por letras con buscador; a la derecha, la ficha del contacto elegido.
- [ ] **Enviar correo** y cada dirección abren un mensaje nuevo para ese contacto.

## 3 ter bis. Botones de los avisos

- [ ] Con la app minimizada, el aviso de un correo nuevo muestra **Archivar** y **Marcar como leído**, y los dos funcionan.
- [ ] El de una invitación muestra la fecha, y **Aceptar**, **Quizá** o **Rechazar** le llega a quien organiza.
- [ ] Pulsar el aviso, y no un botón, abre Pulse Mail.

## 3 ter ter. Novedades de la 0.2.55

- [ ] Al cerrar la ventana, el icono sigue junto al reloj y la primera vez un aviso lo explica. El clic derecho muestra **Abrir**, **Correo nuevo**, **Sincronizar** y **Salir**.
- [ ] Con **Iniciar con Windows**, tras reiniciar aparece el icono y no la ventana.
- [ ] Arrastrar una cita en semana y en mes la deja donde marca la sombra. **Deshacer** la devuelve. Con invitados pregunta antes.
- [ ] Al añadir un invitado, le llega la invitación; al quitarlo, la anulación.
- [ ] Un `.ics` importado dos veces no repite citas.
- [ ] En Configuración › Reglas, «archiva los correos de…» rellena el formulario y enseña los correos que coinciden.
- [ ] En la app instalada, **Elegir en Windows** abre la Configuración. Después, un enlace de correo de una web y un `.eml` se abren en Pulse Mail, también con la ventana cerrada.

## 3 quater. Publicar en la Microsoft Store

La guía completa, con los textos de la ficha y las notas de certificación, está en `package\STORE.md`.

1. Crea los paquetes (cierra antes la app). La identidad de Pulse Mail ya va en el script:

   ```powershell
   .\tools\build-msix.ps1
   ```

   Salen `PulseMail_<versión>_ARM64.msix`, `PulseMail_<versión>_x64.msix` y el `.msixbundle` en `artifacts\msix`.
2. Prueba la app empaquetada antes de subirla (necesita el modo de desarrollador):

   ```powershell
   Add-AppxPackage -Register ..\artifacts\msix\layout-ARM64\AppxManifest.xml
   ```

   - [ ] Pulse Mail aparece en el menú Inicio con su icono y se abre.
   - [ ] Iniciar sesión con Microsoft abre el navegador y vuelve a la app.
   - [ ] El icono se ve bien en la barra de tareas, en claro y en oscuro.

   La app empaquetada guarda sus datos aparte: puede pedirte las cuentas de nuevo. Para quitarla:
   `Get-AppxPackage 64881Luskao.PulseMail | Remove-AppxPackage`.
3. Sube a la Store el `.msixbundle`. La Store lo firma. Para la ficha, usa las imágenes de `package\StoreListing`.

Los iconos se regeneran desde `assets\icon-source.png` con `python tools\make_icons.py` (necesita Pillow).

## 4. Vista HTML y memoria

El motor HTML no usa aceleración gráfica para gastar menos memoria. Comprueba lo siguiente:

- [ ] El cuerpo del mensaje se pinta bien y se desplaza con fluidez.
- [ ] En el Administrador de tareas, la memoria baja al pasar a otra pantalla (Configuración, por ejemplo).

Si el cuerpo sale en blanco, desactiva **Mostrar y redactar correos en HTML** en Configuración y avísame.

## 5. Si algo falla

Anota qué estabas haciendo, qué tipo de cuenta usabas y el texto exacto del aviso. Si la app se cierra
de golpe, añade también lo siguiente:

- El registro de fallos: `%APPDATA%\FluentMailCalendarReactor\faults.log`.
- El evento del Visor de eventos: **Registros de Windows > Aplicación**, entrada **Error de aplicación**
  de `fluent-mail-calendar-reactor.exe`.

No compartas contraseñas ni el contenido de la carpeta `secrets`.
