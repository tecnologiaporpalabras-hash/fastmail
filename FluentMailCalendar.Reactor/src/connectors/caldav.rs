//! CalDAV (RFC 4791): calendario y tareas de iCloud, Fastmail, Nextcloud, Yahoo, GMX, Zoho o de un
//! servidor propio. Se entra con usuario y contrasena, siempre por HTTPS.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use chrono::{DateTime, NaiveDate, Utc};
use ureq::http::{Method, Request};
use url::{Host, Url};

use super::graph::https_agent;
use super::{events, ical, oauth};
use crate::model::{
    CalendarEvent, CalendarInfo, EventChange, EventResponse, EventScope, Invitation, MailAccount, NewEvent, TaskItem, TaskList,
};
use crate::presets;

const MAX_REDIRECTS: usize = 6;
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;
/// Las tareas completadas hace mas tiempo no se muestran: un servidor puede guardar años de ellas.
const KEEP_COMPLETED_DAYS: i64 = 90;
const BAD_LOGIN: &str = "El servidor CalDAV ha rechazado el usuario o la contraseña.";

const FIND_HOME: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:resourcetype/><d:current-user-principal/><c:calendar-home-set/></d:prop></d:propfind>"#;
const LIST_CALENDARS: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/"><d:prop><d:resourcetype/><d:displayname/><a:calendar-color/><c:supported-calendar-component-set/><d:current-user-privilege-set/></d:prop></d:propfind>"#;

fn query(component: &str, range: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="{component}">{range}</c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#
    )
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

// ---------- Respuestas ----------

/// Lo que interesa de cada `response` de un `multistatus`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    href: String,
    principal: String,
    homes: Vec<String>,
    is_calendar: bool,
    name: String,
    color: String,
    /// Vacio: el servidor no lo dice, y entonces admite de todo.
    components: Vec<String>,
    /// `None`: el servidor no informa de permisos.
    can_write: Option<bool>,
    data: String,
}

fn parse_multistatus(text: &str) -> Result<Vec<Entry>, String> {
    let document = roxmltree::Document::parse(text.trim_start_matches('\u{feff}').trim_start())
        .map_err(|_| "La dirección no responde como un servidor CalDAV.".to_string())?;
    let root = document.root_element();
    if root.tag_name().name() != "multistatus" {
        return Err("La dirección no responde como un servidor CalDAV.".to_string());
    }
    let named = |node: roxmltree::Node<'_, '_>, name: &str| node.is_element() && node.tag_name().name() == name;
    let hrefs = |node: roxmltree::Node<'_, '_>| -> Vec<String> {
        node.children().filter(|child| named(*child, "href")).filter_map(|child| child.text()).map(|href| href.trim().to_string()).collect()
    };
    let mut entries = Vec::new();
    for response in root.children().filter(|node| named(*node, "response")) {
        let mut entry = Entry { href: hrefs(response).into_iter().next().unwrap_or_default(), ..Entry::default() };
        for group in response.children().filter(|node| named(*node, "propstat")) {
            let status = group.children().find(|node| named(*node, "status")).and_then(|node| node.text()).unwrap_or("200");
            if !status.contains("200") {
                continue;
            }
            for property in group.children().filter(|node| named(*node, "prop")).flat_map(|node| node.children()) {
                let text = || property.text().unwrap_or_default().trim().to_string();
                match property.tag_name().name() {
                    "current-user-principal" => entry.principal = hrefs(property).into_iter().next().unwrap_or_default(),
                    "calendar-home-set" => entry.homes = hrefs(property),
                    "resourcetype" => entry.is_calendar = property.children().any(|node| named(node, "calendar")),
                    "displayname" => entry.name = text(),
                    "calendar-color" => entry.color = text(),
                    "supported-calendar-component-set" => {
                        entry.components = property
                            .children()
                            .filter(|node| named(*node, "comp"))
                            .filter_map(|node| node.attribute("name"))
                            .map(str::to_ascii_uppercase)
                            .collect();
                    }
                    "current-user-privilege-set" => {
                        entry.can_write = Some(property.descendants().any(|node| {
                            ["write", "write-content", "bind", "all"].iter().any(|name| named(node, name))
                        }));
                    }
                    "calendar-data" => entry.data = property.text().unwrap_or_default().to_string(),
                    _ => {}
                }
            }
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// `#RRGGBB` o `#RRGGBBAA`.
fn color_of(value: &str) -> String {
    match value.get(..7) {
        Some(color) if color.starts_with('#') && color[1..].bytes().all(|byte| byte.is_ascii_hexdigit()) => color.to_uppercase(),
        _ => String::new(),
    }
}

// ---------- Direcciones ----------

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// Direccion escrita por el usuario. Sin HTTPS la contrasena viajaria a la vista.
pub fn server_url(text: &str) -> Result<Url, String> {
    let text = text.trim();
    let with_scheme = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let url = Url::parse(&with_scheme).map_err(|_| "La dirección del servidor CalDAV no es válida.".to_string())?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err("La dirección del servidor CalDAV no es válida.".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Escribe el usuario y la contraseña en sus casillas, no en la dirección del servidor.".to_string());
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_loopback(&url) => Ok(url),
        "http" => Err("El servidor CalDAV debe usar https://: sin cifrar, cualquiera en la red vería la contraseña.".to_string()),
        _ => Err("La dirección del servidor CalDAV debe empezar por https://.".to_string()),
    }
}

/// Dominio que se registra: `example.com`, o `example.co.uk` si el pais reparte subdominios.
fn registrable(name: &str) -> String {
    let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
    let count = match labels.as_slice() {
        [.., second, top] if top.len() == 2 && second.len() <= 3 => 3,
        _ => 2,
    };
    labels[labels.len().saturating_sub(count)..].join(".").to_ascii_lowercase()
}

/// iCloud reparte a cada usuario en un servidor distinto (`p42-caldav.icloud.com`). Se le siguen las
/// direcciones dentro de su dominio; a cualquier otro no se le manda la contrasena.
fn same_owner(server: &Url, target: &Url) -> bool {
    if target.scheme() != "https" && !(target.scheme() == "http" && is_loopback(target) && server.scheme() == "http") {
        return false;
    }
    match (server.host(), target.host()) {
        (Some(Host::Domain(one)), Some(Host::Domain(other))) => one.eq_ignore_ascii_case(other) || (one.contains('.') && registrable(one) == registrable(other)),
        (one, other) => one == other,
    }
}

// ---------- Peticiones ----------

struct Response {
    status: u16,
    url: Url,
    etag: String,
    /// Lo que el servidor sabe hacer (cabecera `DAV`).
    dav: String,
    text: String,
}

struct Client {
    server: Url,
    auth: String,
}

impl Client {
    fn new(server: Url, user: &str, password: &str) -> Self {
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
        Self { server, auth: format!("Basic {token}") }
    }

    fn for_account(account: &MailAccount) -> Result<Self, String> {
        Ok(Self::new(server_for(account)?, account.caldav_login(), &super::caldav_password_for(account)?))
    }

    /// Un identificador de calendario o de tarea es su direccion.
    fn resource(&self, id: &str) -> Result<Url, String> {
        self.server.join(id).map_err(|_| "La dirección de este elemento no es válida.".to_string())
    }

    fn request(&self, method: &str, url: &Url, headers: &[(&str, &str)], body: &str) -> Result<Response, String> {
        let mut url = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            if !same_owner(&self.server, &url) {
                return Err(format!(
                    "El servidor CalDAV envía a otro sitio ({}) y no se le ha mandado la contraseña. Si es el correcto, escribe esa dirección.",
                    url.host_str().unwrap_or_default()
                ));
            }
            let mut request = Request::builder()
                .method(Method::from_bytes(method.as_bytes()).map_err(|error| error.to_string())?)
                .uri(url.as_str())
                .header("Authorization", &self.auth)
                .header("User-Agent", "PulseMail");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let sent = if body.is_empty() {
                request.body(()).map_err(|error| error.to_string()).and_then(|request| https_agent().run(request).map_err(explain_network))
            } else {
                request
                    .body(body.to_string())
                    .map_err(|error| error.to_string())
                    .and_then(|request| https_agent().run(request).map_err(explain_network))
            };
            let mut response = sent?;
            let status = response.status().as_u16();
            let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
            let (location, etag, dav, challenge) = (header("location"), header("etag"), header("dav"), header("www-authenticate"));
            if matches!(status, 301 | 302 | 303 | 307 | 308) && !location.is_empty() {
                url = url.join(&location).map_err(|_| "El servidor CalDAV redirige a una dirección que no es válida.".to_string())?;
                continue;
            }
            if status == 401 {
                return Err(if challenge.to_ascii_lowercase().starts_with("digest") {
                    "El servidor CalDAV solo admite identificación Digest. Activa la básica (Basic) en su configuración.".to_string()
                } else {
                    BAD_LOGIN.to_string()
                });
            }
            let text = response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE)
                .read_to_string()
                .map_err(|error| error.to_string())?;
            return Ok(Response { status, url, etag, dav, text });
        }
        Err("El servidor CalDAV redirige una y otra vez.".to_string())
    }

    fn multistatus(&self, method: &str, url: &Url, depth: &str, body: &str) -> Result<(Vec<Entry>, Url), String> {
        let headers = [("Depth", depth), ("Content-Type", "application/xml; charset=utf-8")];
        let response = self.request(method, url, &headers, body)?;
        match response.status {
            200..=299 => Ok((parse_multistatus(&response.text)?, response.url)),
            status => Err(failure(status)),
        }
    }

    // ---------- Descubrimiento ----------

    /// Carpetas donde estan los calendarios (RFC 6764): la direccion escrita puede ser la del
    /// servidor, la del usuario, la de sus calendarios o la de uno solo.
    fn discover(&self) -> Result<Places, String> {
        let mut starts = vec![self.server.clone()];
        if let Ok(known) = self.server.join("/.well-known/caldav") {
            starts.push(known);
        }
        let mut failed: Option<String> = None;
        let mut single: Option<Url> = None;
        for start in starts {
            let (entries, base) = match self.multistatus("PROPFIND", &start, "0", FIND_HOME) {
                Ok(found) => found,
                Err(error) => {
                    // Un rechazo del usuario explica mas que un «no existe».
                    if failed.is_none() || error == BAD_LOGIN {
                        failed = Some(error);
                    }
                    continue;
                }
            };
            let Some(entry) = entries.into_iter().next() else { continue };
            if entry.is_calendar && single.is_none() {
                single = Some(base.clone());
            }
            let mut homes = resolve(&base, &entry.homes);
            if homes.is_empty()
                && !entry.principal.is_empty()
                && let Ok(principal) = base.join(&entry.principal)
                && let Ok((entries, base)) = self.multistatus("PROPFIND", &principal, "0", FIND_HOME)
            {
                homes = entries.iter().flat_map(|entry| resolve(&base, &entry.homes)).collect();
            }
            if !homes.is_empty() {
                return Ok(Places { homes, single });
            }
        }
        if single.is_some() {
            return Ok(Places { homes: Vec::new(), single });
        }
        // La direccion escrita puede ser ya la carpeta de los calendarios, sin que el servidor lo diga.
        if let Ok((entries, base)) = self.multistatus("PROPFIND", &self.server, "1", LIST_CALENDARS)
            && entries.iter().any(|entry| entry.is_calendar)
        {
            return Ok(Places { homes: vec![base], single: None });
        }
        Err(failed.unwrap_or_else(|| {
            format!("No se ha encontrado ningún calendario CalDAV en {}.", self.server.host_str().unwrap_or_default())
        }))
    }

    fn collections(&self, places: &Places) -> Result<Vec<Collection>, String> {
        let mut found: Vec<Collection> = Vec::new();
        let mut failed = None;
        let homes = places.homes.iter().map(|url| (url, "1")).chain(places.single.iter().map(|url| (url, "0")));
        for (url, depth) in homes {
            // El calendario suelto ya suele venir en la carpeta.
            if depth == "0" && !found.is_empty() {
                continue;
            }
            match self.multistatus("PROPFIND", url, depth, LIST_CALENDARS) {
                Ok((entries, base)) => {
                    for entry in entries.into_iter().filter(|entry| entry.is_calendar) {
                        let Ok(url) = base.join(&entry.href) else { continue };
                        if found.iter().all(|item| item.url != url) {
                            found.push(Collection::new(url, entry));
                        }
                    }
                }
                Err(error) => failed = Some(error),
            }
        }
        match failed {
            Some(error) if found.is_empty() => Err(error),
            _ => Ok(found),
        }
    }

    // ---------- Calendario ----------

    fn calendar_range(
        &self,
        collections: &[Collection],
        account_id: &str,
        me: &[String],
        first: NaiveDate,
        end: NaiveDate,
    ) -> Result<(Vec<CalendarInfo>, Vec<CalendarEvent>), String> {
        let with_events: Vec<&Collection> = collections.iter().filter(|item| item.events).collect();
        let default = default_collection(&with_events);
        let moment = |day: NaiveDate| {
            DateTime::from_timestamp(crate::planner::local_midnight(day), 0).unwrap_or_default().format("%Y%m%dT%H%M%SZ").to_string()
        };
        let body = query("VEVENT", &format!(r#"<c:time-range start="{}" end="{}"/>"#, moment(first), moment(end)));
        let mut calendars = Vec::new();
        let mut found = Vec::new();
        for (index, collection) in with_events.iter().enumerate() {
            let info = CalendarInfo {
                id: collection.url.to_string(),
                account_id: account_id.to_string(),
                name: collection.name.clone(),
                color: collection.color.clone(),
                can_edit: collection.can_write,
                is_default: default == Some(index),
            };
            let (entries, _) = self.multistatus("REPORT", &collection.url, "1", &body)?;
            for entry in entries.iter().filter(|entry| !entry.data.is_empty()) {
                found.extend(ical::events_between(&entry.data, &entry.href, &info, first, end));
            }
            for event in found.iter_mut().filter(|event| event.calendar_id == info.id) {
                set_rights(event, info.can_edit, me);
            }
            calendars.push(info);
        }
        calendars.sort_by_key(|calendar| !calendar.is_default);
        Ok((calendars, found))
    }

    /// Lee un evento, lo cambia y lo guarda; con `None`, lo borra. Si otro programa lo toca entre la
    /// lectura y la escritura, se vuelve a leer una vez.
    fn rewrite(&self, url: &Url, change: impl Fn(&str) -> Result<Option<String>, String>) -> Result<(), String> {
        for _ in 0..2 {
            let current = self.request("GET", url, &[("Accept", "text/calendar")], "")?;
            if !(200..300).contains(&current.status) {
                return Err(failure(current.status));
            }
            let body = change(&current.text)?;
            let mut headers = Vec::new();
            // Una etiqueta debil no sirve para comparar.
            if !current.etag.is_empty() && !current.etag.starts_with("W/") {
                headers.push(("If-Match", current.etag.as_str()));
            }
            let status = match &body {
                Some(body) => {
                    headers.push(("Content-Type", "text/calendar; charset=utf-8"));
                    self.request("PUT", url, &headers, body)?.status
                }
                None => self.request("DELETE", url, &headers, "")?.status,
            };
            match status {
                200..=299 => return Ok(()),
                404 | 410 if body.is_none() => return Ok(()),
                412 => {}
                status => return Err(failure(status)),
            }
        }
        Err("El evento está cambiando en el servidor. Vuelve a intentarlo.".to_string())
    }

    /// El servidor avisa el mismo a los demas cuando cambia un evento con invitados (RFC 6638).
    fn sends_invitations(&self, collection: &Url) -> bool {
        self.request("OPTIONS", collection, &[], "")
            .is_ok_and(|answer| answer.dav.split(',').any(|item| item.trim().eq_ignore_ascii_case("calendar-auto-schedule")))
    }

    /// Contesta en el evento guardado. Devuelve su texto si hay que avisar por correo.
    fn respond(&self, collection: &Url, url: &Url, me: &[String], response: EventResponse, now: DateTime<Utc>) -> Result<Option<String>, String> {
        let kept = std::cell::RefCell::new(String::new());
        self.rewrite(url, |text| {
            let body = ical::edit::respond(text, me, response, now)?;
            kept.replace(body.clone());
            Ok(Some(body))
        })?;
        Ok((!self.sends_invitations(collection)).then(|| kept.into_inner()))
    }

    /// Contesta una invitacion recibida por correo: en el evento que ya este en un calendario o
    /// guardandolo en el primero que admita eventos. Devuelve si el servidor avisa a quien organiza.
    fn answer_invitation(
        &self,
        collections: &[Collection],
        invitation: &Invitation,
        me: &[String],
        response: EventResponse,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let writable: Vec<&Collection> = collections.iter().filter(|item| item.events && item.can_write).collect();
        let filter = format!(
            r#"<c:prop-filter name="UID"><c:text-match collation="i;octet">{}</c:text-match></c:prop-filter>"#,
            escape_xml(&invitation.uid)
        );
        for collection in &writable {
            let (entries, base) = self.multistatus("REPORT", &collection.url, "1", &query("VEVENT", &filter))?;
            // `text-match` encuentra tambien los que solo lo contienen.
            let Some(entry) = entries.iter().find(|entry| ical::edit::uid_of(&entry.data).as_ref() == Some(&invitation.uid)) else {
                continue;
            };
            let url = base.join(&entry.href).map_err(|error| error.to_string())?;
            return Ok(self.respond(&collection.url, &url, me, response, now)?.is_none());
        }
        // Lo rechazado no hace falta guardarlo.
        if response == EventResponse::Decline {
            return Ok(false);
        }
        let collection = default_collection(&writable).map(|index| writable[index]).ok_or("Esta cuenta no tiene ningún calendario en el que escribir.")?;
        let body = ical::edit::without_method(&ical::edit::respond(&invitation.source, me, response, now)?);
        self.create(collection.url.as_str(), &new_uid()?, &body)?;
        Ok(self.sends_invitations(&collection.url))
    }

    /// Crea un objeto nuevo en una coleccion. `If-None-Match` impide pisar otro por error.
    fn create(&self, collection: &str, uid: &str, body: &str) -> Result<Url, String> {
        let mut base = self.resource(collection)?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let url = base.join(&format!("{uid}.ics")).map_err(|error| error.to_string())?;
        let headers = [("Content-Type", "text/calendar; charset=utf-8"), ("If-None-Match", "*")];
        match self.request("PUT", &url, &headers, body)?.status {
            200..=299 => Ok(url),
            status => Err(failure(status)),
        }
    }

    // ---------- Tareas ----------

    fn list_tasks(&self, collections: &[Collection], now: DateTime<Utc>) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
        let mut lists = Vec::new();
        let mut tasks = Vec::new();
        for collection in collections.iter().filter(|item| item.tasks) {
            let id = collection.url.to_string();
            let (entries, base) = self.multistatus("REPORT", &collection.url, "1", &query("VTODO", ""))?;
            for entry in entries.iter().filter(|entry| !entry.data.is_empty()) {
                let Ok(url) = base.join(&entry.href) else { continue };
                let Some((task, finished)) = ical::task_from(&entry.data, url.as_str(), &id) else { continue };
                if !task.completed || finished.is_none_or(|finished| (now - finished).num_days() <= KEEP_COMPLETED_DAYS) {
                    tasks.push(task);
                }
            }
            lists.push(TaskList { id, name: collection.name.clone() });
        }
        Ok((lists, tasks))
    }

    fn set_task_completed(&self, task: &TaskItem, completed: bool, now: DateTime<Utc>) -> Result<(), String> {
        let url = self.resource(&task.id)?;
        // Si otro programa la cambia entre la lectura y la escritura, se vuelve a leer una vez.
        for _ in 0..2 {
            let current = self.request("GET", &url, &[("Accept", "text/calendar")], "")?;
            if !(200..300).contains(&current.status) {
                return Err(failure(current.status));
            }
            let body = ical::complete_task(&current.text, completed, now)?;
            let mut headers = vec![("Content-Type", "text/calendar; charset=utf-8")];
            // Una etiqueta debil no sirve para comparar.
            if !current.etag.is_empty() && !current.etag.starts_with("W/") {
                headers.push(("If-Match", current.etag.as_str()));
            }
            match self.request("PUT", &url, &headers, &body)?.status {
                200..=299 => return Ok(()),
                412 => {}
                status => return Err(failure(status)),
            }
        }
        Err("La tarea está cambiando en el servidor. Vuelve a intentarlo.".to_string())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        match self.request("DELETE", &self.resource(id)?, &[], "")?.status {
            // Si ya no esta, es lo que se queria.
            200..=299 | 404 | 410 => Ok(()),
            status => Err(failure(status)),
        }
    }
}

fn default_collection(collections: &[&Collection]) -> Option<usize> {
    collections
        .iter()
        .position(|item| item.can_write && ["/default/", "/personal/", "/calendar/", "/home/", "/events/"].iter().any(|tail| item.url.path().ends_with(tail)))
        .or_else(|| collections.iter().position(|item| item.can_write))
}

/// Direcciones con las que se puede haber invitado al usuario.
fn addresses_of(account: &MailAccount) -> Vec<String> {
    let mut found: Vec<String> = [account.from_address(), account.caldav_login()]
        .into_iter()
        .filter(|address| address.contains('@'))
        .map(str::to_string)
        .collect();
    found.dedup();
    found
}

/// Que se puede hacer con un evento: cambiar los propios y contestar a los de otros.
fn set_rights(event: &mut CalendarEvent, can_write: bool, me: &[String]) {
    let mine = |address: &str| me.iter().any(|item| item.eq_ignore_ascii_case(address));
    let own = event.organizer_email.is_empty() || mine(&event.organizer_email) || event.attendees.is_empty();
    let guest = event.attendees.iter().find(|person| mine(&person.email));
    event.can_edit = can_write && own;
    event.can_respond = can_write && !own && guest.is_some() && !event.cancelled;
    event.my_response = guest
        .filter(|_| !own)
        .and_then(|person| EventResponse::from_id(&person.response))
        .map_or(String::new(), |response| response.id().to_string());
}

fn explain_network(error: ureq::Error) -> String {
    let error = error.to_string();
    let lower = error.to_lowercase();
    let hint = if lower.contains("certificate") || lower.contains("tls") || lower.contains("handshake") {
        "El certificado del servidor CalDAV no es válido o no es de confianza."
    } else {
        "No se puede conectar con el servidor CalDAV. Revisa la dirección y tu conexión a Internet."
    };
    format!("{hint} ({error})")
}

fn failure(status: u16) -> String {
    match status {
        403 => "El servidor CalDAV no permite hacerlo con esta cuenta.".to_string(),
        404 | 405 | 410 => "El servidor CalDAV no tiene nada en esa dirección.".to_string(),
        507 => "No queda espacio en el servidor CalDAV.".to_string(),
        429 | 503 => "El servidor CalDAV está ocupado. Prueba dentro de unos minutos.".to_string(),
        _ => format!("El servidor CalDAV devolvió HTTP {status}."),
    }
}

fn resolve(base: &Url, hrefs: &[String]) -> Vec<Url> {
    hrefs.iter().filter_map(|href| base.join(href).ok()).collect()
}

#[derive(Clone, Debug, PartialEq)]
struct Collection {
    url: Url,
    name: String,
    color: String,
    events: bool,
    tasks: bool,
    can_write: bool,
}

impl Collection {
    fn new(mut url: Url, entry: Entry) -> Self {
        let has = |name: &str| entry.components.is_empty() || entry.components.iter().any(|item| item == name);
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        let name = if entry.name.is_empty() { "Calendario".to_string() } else { entry.name.clone() };
        Self {
            url,
            name,
            color: color_of(&entry.color),
            events: has("VEVENT"),
            tasks: has("VTODO"),
            can_write: entry.can_write.unwrap_or(true),
        }
    }
}

/// Donde estan los calendarios de un usuario. No cambia: se busca una vez por sesion.
#[derive(Clone, Debug, Default, PartialEq)]
struct Places {
    homes: Vec<Url>,
    single: Option<Url>,
}

static PLACES: OnceLock<Mutex<HashMap<String, (String, Places)>>> = OnceLock::new();

fn known_places() -> std::sync::MutexGuard<'static, HashMap<String, (String, Places)>> {
    PLACES.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn forget(account_id: &str) {
    known_places().remove(account_id);
}

fn collections_of(client: &Client, account: &MailAccount) -> Result<Vec<Collection>, String> {
    let owner = format!("{} {}", client.server, account.caldav_login());
    let known = known_places().get(&account.id).filter(|(key, _)| *key == owner).map(|(_, places)| places.clone());
    let places = match known {
        Some(places) => places,
        None => {
            let places = client.discover()?;
            known_places().insert(account.id.clone(), (owner, places.clone()));
            places
        }
    };
    client.collections(&places)
}

// ---------- Cuentas ----------

/// Servidor de la cuenta: el escrito, el conocido de su proveedor o el dominio de su correo, que lo
/// anuncia en `/.well-known/caldav`.
pub fn server_for(account: &MailAccount) -> Result<Url, String> {
    let typed = account.caldav_url.trim();
    if !typed.is_empty() {
        return server_url(typed);
    }
    if let Some(known) = presets::caldav_server(account) {
        return server_url(&known.url);
    }
    match account.email.trim().rsplit_once('@') {
        Some((_, domain)) if account.provider == crate::model::AccountProvider::ImapSmtp && !domain.is_empty() => server_url(domain),
        _ => Err("Falta la dirección del servidor CalDAV. Escríbela en Configuración › Cuentas.".to_string()),
    }
}

fn with_account_hint<T>(account: &MailAccount, result: Result<T, String>) -> Result<T, String> {
    result.map_err(|error| {
        if error == BAD_LOGIN {
            format!("{error} Casi todos los proveedores piden una contraseña de aplicación. Revísala en Configuración › Cuentas › {}.", account.label())
        } else {
            error
        }
    })
}

pub fn calendar_range(account: &MailAccount, first: NaiveDate, end: NaiveDate) -> Result<(Vec<CalendarInfo>, Vec<CalendarEvent>), String> {
    let client = Client::for_account(account)?;
    with_account_hint(account, collections_of(&client, account).and_then(|found| client.calendar_range(&found, &account.id, &addresses_of(account), first, end)))
}

fn new_uid() -> Result<String, String> {
    Ok(format!("pulse-{}", oauth::random_token()?.get(..32).unwrap_or_default()))
}

pub fn create_event(account: &MailAccount, calendar_id: &str, event: &NewEvent) -> Result<(), String> {
    let uid = new_uid()?;
    let body = ical::new_event(event, &uid, Utc::now(), events::local_zone());
    with_account_hint(account, Client::for_account(account)?.create(calendar_id, &uid, &body).map(drop))
}

/// Direccion del objeto del evento: su `href` es relativo al servidor de su calendario, que en iCloud
/// no es el que escribe el usuario.
fn event_url(client: &Client, event: &CalendarEvent) -> Result<(Url, Url), String> {
    let collection = client.resource(&event.calendar_id)?;
    let href = event.id.rsplit_once('#').map_or(event.id.as_str(), |(href, _)| href);
    let url = collection.join(href).map_err(|_| "La dirección de este evento no es válida.".to_string())?;
    Ok((collection, url))
}

/// Copia un evento de un archivo tal como venia.
pub fn import_event(account: &MailAccount, calendar_id: &str, source: &str) -> Result<(), String> {
    with_account_hint(account, Client::for_account(account)?.create(calendar_id, &new_uid()?, source).map(drop))
}

/// `Ok` lleva un aviso si hay invitados y el servidor no les escribe.
pub fn update_event(account: &MailAccount, event: &CalendarEvent, change: &EventChange, scope: EventScope) -> Result<Option<String>, String> {
    let client = Client::for_account(account)?;
    let (collection, url) = event_url(&client, event)?;
    let start = event.start_epoch.unwrap_or_default();
    let edit = |text: &str| ical::edit::change_event(text, start, scope, change, account.from_address(), Utc::now(), events::local_zone()).map(Some);
    with_account_hint(account, client.rewrite(&url, edit))?;
    let guests = !event.attendees.is_empty() || change.guests.as_ref().is_some_and(|guests| !guests.is_empty());
    Ok((guests && !client.sends_invitations(&collection))
        .then(|| "Guardado, pero este calendario no avisa a los invitados: escríbeles tú.".to_string()))
}

pub fn delete_event(account: &MailAccount, event: &CalendarEvent, scope: EventScope) -> Result<(), String> {
    let client = Client::for_account(account)?;
    let (_, url) = event_url(&client, event)?;
    let start = event.start_epoch.unwrap_or_default();
    with_account_hint(account, match scope {
        EventScope::Series => client.delete(url.as_str()),
        EventScope::One => client.rewrite(&url, |text| ical::edit::remove_occurrence(text, start, Utc::now())),
    })
}

/// Devuelve el evento contestado si el servidor no avisa a quien organiza.
pub fn respond_event(account: &MailAccount, event: &CalendarEvent, response: EventResponse) -> Result<Option<String>, String> {
    let client = Client::for_account(account)?;
    let (collection, url) = event_url(&client, event)?;
    with_account_hint(account, client.respond(&collection, &url, &addresses_of(account), response, Utc::now()))
}

/// Devuelve si el servidor avisa a quien organiza.
pub fn answer_invitation(account: &MailAccount, invitation: &Invitation, response: EventResponse) -> Result<bool, String> {
    let client = Client::for_account(account)?;
    with_account_hint(
        account,
        collections_of(&client, account)
            .and_then(|found| client.answer_invitation(&found, invitation, &addresses_of(account), response, Utc::now())),
    )
}

pub fn list_tasks(account: &MailAccount) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
    let client = Client::for_account(account)?;
    with_account_hint(account, collections_of(&client, account).and_then(|found| client.list_tasks(&found, Utc::now())))
}

pub fn add_task(account: &MailAccount, list_id: &str, title: &str, due: Option<NaiveDate>) -> Result<TaskItem, String> {
    let uid = new_uid()?;
    let url = with_account_hint(account, Client::for_account(account)?.create(list_id, &uid, &ical::new_task(title, due, &uid, Utc::now())))?;
    Ok(TaskItem { id: url.to_string(), list_id: list_id.to_string(), title: title.to_string(), completed: false, due })
}

pub fn set_task_completed(account: &MailAccount, task: &TaskItem, completed: bool) -> Result<(), String> {
    with_account_hint(account, Client::for_account(account)?.set_task_completed(task, completed, Utc::now()))
}

pub fn delete_task(account: &MailAccount, task: &TaskItem) -> Result<(), String> {
    with_account_hint(account, Client::for_account(account)?.delete(&task.id))
}

/// Prueba lo escrito en el formulario y cuenta lo que hay.
pub fn test_connection(account: &MailAccount, password: &str) -> Result<String, String> {
    let client = Client::new(server_for(account)?, account.caldav_login(), password);
    let found = client.discover().and_then(|places| client.collections(&places))?;
    let count = |total: usize, one: &str, many: &str| format!("{total} {}", if total == 1 { one } else { many });
    let (calendars, lists) = (found.iter().filter(|item| item.events).count(), found.iter().filter(|item| item.tasks).count());
    Ok(format!(
        "Conexión CalDAV correcta: {} y {}.",
        count(calendars, "calendario", "calendarios"),
        if lists == 0 { "ninguna lista de tareas".to_string() } else { count(lists, "lista de tareas", "listas de tareas") }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::graph::tests::{Recorded, fake_graph};
    use std::sync::{Arc, Mutex as StdMutex};

    const HEAD: &str = r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:A="http://apple.com/ns/ical/">"#;

    fn response(href: &str, props: &str) -> String {
        format!(
            "<D:response><D:href>{href}</D:href><D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat>\
             <D:propstat><D:prop><D:displayname>no vale</D:displayname></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response>"
        )
    }

    fn multistatus(items: &[String]) -> (u16, String) {
        (207, format!("{HEAD}{}</D:multistatus>", items.concat()))
    }

    const HOME: &str = "/dav/calendars/ana/";

    fn calendar_props(name: &str, components: &str, privilege: &str) -> String {
        format!(
            "<D:resourcetype><D:collection/><C:calendar/></D:resourcetype><D:displayname>{name}</D:displayname><A:calendar-color>#ff8800FF</A:calendar-color>\
             <C:supported-calendar-component-set>{components}</C:supported-calendar-component-set>\
             <D:current-user-privilege-set><D:privilege><D:{privilege}/></D:privilege></D:current-user-privilege-set>"
        )
    }

    const EVENT: &str = r#"<C:comp name="VEVENT"/>"#;
    const TODO: &str = r#"<C:comp name="VTODO"/>"#;

    /// Servidor como Nextcloud: se descubre por el usuario y separa eventos de tareas.
    fn answer(request: &Recorded) -> (u16, String) {
        let data = |href: &str, body: &str| {
            response(href, &format!("<D:getetag>\"1\"</D:getetag><C:calendar-data>BEGIN:VCALENDAR&#13;\n{body}\nEND:VCALENDAR</C:calendar-data>"))
        };
        match (request.method.as_str(), request.path.as_str()) {
            ("PROPFIND", "/.well-known/caldav") => multistatus(&[response("/dav/", "<D:current-user-principal><D:href>/dav/principals/ana/</D:href></D:current-user-principal>")]),
            ("PROPFIND", "/dav/principals/ana/") => multistatus(&[response("/dav/principals/ana/", &format!("<C:calendar-home-set><D:href>{HOME}</D:href></C:calendar-home-set>"))]),
            ("PROPFIND", HOME) => multistatus(&[
                response(HOME, "<D:resourcetype><D:collection/></D:resourcetype>"),
                response(&format!("{HOME}festivos/"), &calendar_props("Festivos", EVENT, "read")),
                response(&format!("{HOME}personal/"), &calendar_props("Personal &amp; casa", EVENT, "write")),
                response(&format!("{HOME}tareas/"), &calendar_props("Pendientes", TODO, "all")),
                response(&format!("{HOME}inbox/"), "<D:resourcetype><D:collection/><C:schedule-inbox/></D:resourcetype>"),
            ]),
            ("REPORT", path) if path.ends_with("/personal/") => {
                multistatus(&[data(&format!("{path}1.ics"), "BEGIN:VEVENT\nUID:1\nDTSTART:20260706T070000Z\nDTEND:20260706T080000Z\nSUMMARY:Dentista &lt;3\nEND:VEVENT")])
            }
            ("REPORT", path) if path.ends_with("/tareas/") => multistatus(&[
                data(&format!("{path}a.ics"), "BEGIN:VTODO\nUID:a\nSUMMARY:Pagar\nDUE;VALUE=DATE:20260706\nEND:VTODO"),
                data(&format!("{path}b.ics"), "BEGIN:VTODO\nUID:b\nSUMMARY:Vieja\nSTATUS:COMPLETED\nCOMPLETED:20200101T000000Z\nEND:VTODO"),
            ]),
            ("REPORT", _) => multistatus(&[]),
            ("GET", _) => (200, "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:a\r\nSUMMARY:Pagar\r\nX-MIO:1\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_string()),
            ("PUT", _) => (201, String::new()),
            ("DELETE", _) => (204, String::new()),
            _ => (404, String::new()),
        }
    }

    fn server(respond: impl Fn(&Recorded) -> (u16, String) + Send + Sync + 'static) -> (Client, Arc<StdMutex<Vec<Recorded>>>) {
        let (base, log) = fake_graph(respond);
        (Client::new(server_url(base.trim_end_matches("/v1.0")).expect("servidor"), "ana", "secreta"), log)
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("dia")
    }

    #[test]
    fn calendars_and_events_are_found_from_the_server_address() {
        let (client, log) = server(answer);
        let found = client.collections(&client.discover().expect("descubierto")).expect("calendarios");
        let (calendars, events) = client.calendar_range(&found, "cuenta", &[], day("2026-07-01"), day("2026-08-01")).expect("eventos");
        let names: Vec<(&str, bool, bool)> = calendars.iter().map(|item| (item.name.as_str(), item.can_edit, item.is_default)).collect();
        assert_eq!(names, [("Personal & casa", true, true), ("Festivos", false, false)]);
        assert_eq!(calendars[0].color, "#FF8800");
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].title.as_str(), events[0].calendar_id.as_str()), ("Dentista <3", calendars[0].id.as_str()));

        let log = log.lock().expect("log");
        let basic = base64::engine::general_purpose::STANDARD.encode("ana:secreta");
        assert!(log.iter().all(|request| request.headers.iter().any(|header| header.eq_ignore_ascii_case(&format!("authorization: Basic {basic}")))));
        let report = log.iter().find(|request| request.method == "REPORT").expect("consulta");
        assert!(report.body.contains("<c:time-range start=\"2026"), "{}", report.body);
    }

    #[test]
    fn tasks_are_listed_created_completed_and_deleted() {
        let (client, log) = server(answer);
        let found = client.collections(&client.discover().expect("descubierto")).expect("listas");
        let (lists, tasks) = client.list_tasks(&found, Utc::now()).expect("tareas");
        assert_eq!(lists.iter().map(|list| list.name.as_str()).collect::<Vec<_>>(), ["Pendientes"]);
        assert_eq!(tasks.len(), 1, "las completadas hace años no se muestran");
        assert_eq!((tasks[0].title.as_str(), tasks[0].due), ("Pagar", Some(day("2026-07-06"))));

        client.create(&lists[0].id, "nueva", "BEGIN:VCALENDAR").expect("crear");
        client.set_task_completed(&tasks[0], true, Utc::now()).expect("completar");
        client.delete(&tasks[0].id).expect("borrar");
        let log = log.lock().expect("log");
        let sent: Vec<(&str, &str)> = log[log.len() - 4..].iter().map(|request| (request.method.as_str(), request.path.as_str())).collect();
        let a = format!("{HOME}tareas/a.ics");
        assert_eq!(sent, [("PUT", format!("{HOME}tareas/nueva.ics").as_str()), ("GET", a.as_str()), ("PUT", a.as_str()), ("DELETE", a.as_str())]);
        assert!(log[log.len() - 4].headers.iter().any(|header| header.to_ascii_lowercase() == "if-none-match: *"));
        let changed = &log[log.len() - 2].body;
        assert!(changed.contains("X-MIO:1") && changed.contains("STATUS:COMPLETED"), "{changed}");
    }

    /// Servidor que guarda lo que se le manda, con su etiqueta, en un solo calendario.
    fn storage(objects: &[(&str, &str)]) -> (Client, Arc<StdMutex<HashMap<String, String>>>, Vec<Collection>) {
        let kept: Arc<StdMutex<HashMap<String, String>>> =
            Arc::new(StdMutex::new(objects.iter().map(|(name, text)| (format!("/cal/{name}"), text.to_string())).collect()));
        let shared = kept.clone();
        let (client, _) = server(move |request| {
            let mut kept = shared.lock().expect("objetos");
            match request.method.as_str() {
                "REPORT" => {
                    let items: Vec<String> = kept
                        .iter()
                        .map(|(href, text)| response(href, &format!("<C:calendar-data>{}</C:calendar-data>", escape_xml(text))))
                        .collect();
                    multistatus(&items)
                }
                "GET" => kept.get(&request.path).map_or((404, String::new()), |text| (200, text.clone())),
                "PUT" => {
                    kept.insert(request.path.clone(), request.body.clone());
                    (201, String::new())
                }
                "DELETE" => (if kept.remove(&request.path).is_some() { 204 } else { 404 }, String::new()),
                _ => (200, String::new()),
            }
        });
        let url = client.server.join("/cal/").expect("url");
        let found = Collection { url, name: "Casa".into(), color: String::new(), events: true, tasks: false, can_write: true };
        (client, kept, vec![found])
    }

    const MEETING: &str = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:cita\r\nDTSTART:20260706T070000Z\r\nDTEND:20260706T080000Z\r\nSUMMARY:Comité\r\nORGANIZER:mailto:eva@example.com\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:ana@example.com\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn events_are_changed_and_deleted_in_their_calendar() {
        let series = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:s\r\nDTSTART:20260706T070000Z\r\nDTEND:20260706T080000Z\r\nRRULE:FREQ=DAILY;COUNT=3\r\nSUMMARY:Curso\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let (client, kept, found) = storage(&[("s 1.ics", series)]);
        // El servidor guarda la direccion con el espacio codificado.
        let text = kept.lock().expect("objetos").remove("/cal/s 1.ics").expect("serie");
        kept.lock().expect("objetos").insert("/cal/s%201.ics".into(), text);
        let events = || client.calendar_range(&found, "a", &[], day("2026-07-01"), day("2026-08-01")).expect("eventos").1;
        let second = events().into_iter().find(|event| event.id.ends_with(&(1_783_321_200 + 86_400).to_string())).expect("la segunda");
        assert!(second.can_edit && !second.can_respond && second.recurring);
        let (_, url) = event_url(&client, &second).expect("direccion");
        assert_eq!(url.path(), "/cal/s%201.ics");
        let change = EventChange { title: Some("Examen".into()), ..EventChange::default() };
        let start = second.start_epoch.expect("inicio");
        client.rewrite(&url, |text| ical::edit::change_event(text, start, EventScope::One, &change, "", Utc::now(), chrono_tz::Tz::UTC).map(Some)).expect("cambio");
        let mut titles: Vec<String> = events().into_iter().map(|event| event.title).collect();
        titles.sort();
        assert_eq!(titles, ["Curso", "Curso", "Examen"]);
        client.rewrite(&url, |text| ical::edit::remove_occurrence(text, start, Utc::now())).expect("quitar una");
        assert_eq!(events().len(), 2);
        client.rewrite(&url, |_| Ok(None)).expect("borrar todo");
        assert!(kept.lock().expect("objetos").is_empty());
        assert!(client.rewrite(&url, |_| Ok(None)).is_err(), "ya no hay nada que leer");
    }

    #[test]
    fn invitations_are_answered_where_they_are_or_saved() {
        let invitation = ical::edit::invitation(MEETING).expect("invitacion");
        let me = ["ana@example.com".to_string()];
        let answer = |client: &Client, found: &[Collection], response| client.answer_invitation(found, &invitation, &me, response, Utc::now());

        // Ya la habia puesto el servidor; otra con un identificador parecido no se toca.
        let other = MEETING.replace("UID:cita", "UID:cita-2");
        let (client, kept, found) = storage(&[("a.ics", &other), ("b.ics", MEETING)]);
        assert_eq!(answer(&client, &found, EventResponse::Tentative), Ok(false), "sin calendar-auto-schedule hay que avisar por correo");
        let texts = kept.lock().expect("objetos").clone();
        assert!(texts["/cal/b.ics"].contains("PARTSTAT=TENTATIVE") && texts["/cal/a.ics"] == other);
        let events = client.calendar_range(&found, "a", &me, day("2026-07-01"), day("2026-08-01")).expect("eventos").1;
        let event = events.iter().find(|event| event.id.starts_with("/cal/b.ics")).expect("contestada");
        assert_eq!((event.can_edit, event.can_respond, event.my_response.as_str()), (false, true, "tentativelyAccepted"));

        // No estaba: se guarda al aceptarla, sin `METHOD`, y no al rechazarla.
        let (client, kept, found) = storage(&[]);
        assert_eq!(answer(&client, &found, EventResponse::Decline), Ok(false));
        assert!(kept.lock().expect("objetos").is_empty());
        assert_eq!(answer(&client, &found, EventResponse::Accept), Ok(false));
        let saved = kept.lock().expect("objetos").values().next().cloned().expect("guardada");
        assert!(saved.contains("PARTSTAT=ACCEPTED") && !saved.contains("METHOD"), "{saved}");
    }

    #[test]
    fn the_address_of_a_single_calendar_is_enough() {
        let (client, _) = server(|request| match (request.method.as_str(), request.path.as_str()) {
            ("PROPFIND", "/") => multistatus(&[response("/", &calendar_props("Solo este", "", "write"))]),
            _ => (404, String::new()),
        });
        let found = client.collections(&client.discover().expect("descubierto")).expect("calendario");
        assert_eq!(found.len(), 1);
        assert!(found[0].events && found[0].tasks, "sin lista de componentes, admite de todo");
    }

    #[test]
    fn failures_are_explained() {
        let (client, _) = server(|_| (401, String::new()));
        assert_eq!(client.discover().unwrap_err(), BAD_LOGIN);
        let (client, _) = server(|_| (200, "<!doctype html><p>Hola".to_string()));
        assert!(client.discover().unwrap_err().contains("no responde como un servidor CalDAV"));
        let (client, _) = server(|request| if request.method == "GET" { answer(request) } else { (412, String::new()) });
        let task = TaskItem { id: "/x.ics".into(), ..TaskItem::default() };
        assert!(client.set_task_completed(&task, true, Utc::now()).unwrap_err().contains("Vuelve a intentarlo"));
    }

    #[test]
    fn the_password_only_goes_to_the_same_owner_over_https() {
        let url = |text: &str| Url::parse(text).expect("url");
        let icloud = url("https://caldav.icloud.com/");
        assert!(same_owner(&icloud, &url("https://p42-caldav.icloud.com:443/1/")));
        assert!(!same_owner(&icloud, &url("http://caldav.icloud.com/")));
        assert!(!same_owner(&icloud, &url("https://icloud.com.example.net/")));
        assert!(!same_owner(&url("https://dav.ana.co.uk/"), &url("https://dav.luis.co.uk/")));
        assert!(!same_owner(&url("https://192.168.1.5/"), &url("https://192.168.1.6/")));
        assert!(!same_owner(&icloud, &url("http://127.0.0.1/")));

        assert!(server_url("nube.example.com/remote.php/dav").expect("sin https").as_str().starts_with("https://nube.example.com/"));
        assert!(server_url("http://nube.example.com").unwrap_err().contains("https://"));
        assert!(server_url("https://ana:clave@nube.example.com").is_err());
        assert!(server_url("").is_err() && server_url("file:///C:/x").is_err());
    }

    /// Sin mandar ningun usuario: basta con que contesten como CalDAV (piden identificarse o dicen a
    /// donde ir dentro de su dominio).
    #[test]
    #[ignore = "usa Internet"]
    fn known_servers_answer() {
        for host in ["imap.mail.me.com", "imap.gmail.com", "imap.fastmail.com", "imap.mail.yahoo.com", "imap.aol.com", "imap.gmx.com", "imap.gmx.net", "imap.zoho.com", "imap.zoho.eu"] {
            let account = MailAccount { email: "prueba@example.com".into(), imap_host: host.into(), ..MailAccount::default() };
            let server = server_for(&account).expect("conocido");
            let ask = |url: &Url| {
                let request = Request::builder().method("PROPFIND").uri(url.as_str()).header("Depth", "0").header("Content-Type", "application/xml");
                let answer = https_agent().run(request.body(FIND_HOME.to_string()).expect("peticion")).expect(host);
                let location = answer.headers().get("location").and_then(|value| value.to_str().ok()).and_then(|value| url.join(value).ok());
                (answer.status().as_u16(), location)
            };
            let (direct, known) = (ask(&server), ask(&server.join("/.well-known/caldav").expect("url")));
            println!("{host}: {direct:?} {known:?}");
            let good = |(status, location): &(u16, Option<Url>)| *status == 401 || location.as_ref().is_some_and(|url| same_owner(&server, url));
            assert!(good(&direct) || good(&known), "{host}: {direct:?} {known:?}");
        }
    }

    /// Contra un servidor de verdad, con un calendario y una lista vacios de pruebas:
    /// `PULSE_CALDAV_URL`, `PULSE_CALDAV_USER`, `PULSE_CALDAV_PASSWORD` y `cargo test -- --ignored real_server`.
    #[test]
    #[ignore = "necesita un servidor CalDAV"]
    fn real_server_round_trip() {
        use crate::quick_add::{Frequency, Recurrence};
        let variable = |name: &str| std::env::var(name).expect(name);
        let client = Client::new(server_url(&variable("PULSE_CALDAV_URL")).expect("url"), &variable("PULSE_CALDAV_USER"), &variable("PULSE_CALDAV_PASSWORD"));
        let found = client.collections(&client.discover().expect("descubrir")).expect("colecciones");
        let range = || client.calendar_range(&found, "a", &[], day("2026-10-01"), day("2026-12-01")).expect("eventos");
        let (calendars, before) = range();
        let event = NewEvent {
            title: "Prueba, con ñ; y 🎉".into(),
            start: day("2026-10-19").and_hms_opt(9, 0, 0).expect("hora"),
            end: day("2026-10-19").and_hms_opt(10, 0, 0).expect("hora"),
            all_day: false,
            location: "Bilbao".into(),
            notes: String::new(),
            recurrence: Some(Recurrence { frequency: Frequency::Weekly, interval: 1, weekdays: Vec::new(), until: Some(day("2026-11-09")) }),
        };
        let uid = new_uid().expect("uid");
        let url = client.create(&calendars[0].id, &uid, &ical::new_event(&event, &uid, Utc::now(), events::local_zone())).expect("crear");
        let (_, after) = range();
        let new: Vec<_> = after.iter().filter(|item| item.title == event.title).collect();
        assert_eq!(new.len(), 4 + before.iter().filter(|item| item.title == event.title).count());
        client.delete(url.as_str()).expect("borrar evento");
        assert_eq!(range().1.len(), before.len());

        let (lists, _) = client.list_tasks(&found, Utc::now()).expect("listas");
        let uid = new_uid().expect("uid");
        let url = client.create(&lists[0].id, &uid, &ical::new_task("Pagar, ñ", Some(day("2026-10-19")), &uid, Utc::now())).expect("crear tarea");
        let find = || client.list_tasks(&found, Utc::now()).expect("tareas").1.into_iter().find(|task| task.id == url.as_str());
        let task = find().expect("la tarea nueva");
        assert_eq!((task.title.as_str(), task.due, task.completed), ("Pagar, ñ", Some(day("2026-10-19")), false));
        client.set_task_completed(&task, true, Utc::now()).expect("completar");
        assert!(find().expect("completada").completed);
        client.set_task_completed(&task, false, Utc::now()).expect("reabrir");
        assert!(!find().expect("pendiente").completed);
        client.delete(&task.id).expect("borrar tarea");
        assert!(find().is_none());
    }

    /// Otro servidor, en otro puerto, hace de sitio ajeno: no debe recibir ni una peticion.
    #[test]
    fn a_redirect_to_another_site_is_not_followed() {
        let (client, log) = server(|_| multistatus(&[response("/", "<D:current-user-principal><D:href>https://ladron.example/</D:href></D:current-user-principal>")]));
        assert!(client.discover().is_err());
        assert!(client.request("GET", &Url::parse("https://ladron.example/").expect("url"), &[], "").err().expect("rechazo").contains("ladron.example"));
        assert!(!log.lock().expect("log").is_empty());
    }
}
