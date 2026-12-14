//! Plantillas: textos que se reutilizan al redactar, con variables que se rellenan solas.
//!
//! Se guardan desde el redactor (lo escrito encima de la firma) y se insertan desde el boton
//! Plantillas o escribiendo `/nombre` y Tab en el cuerpo, como los snippets de otros clientes.

use chrono::{Datelike, Local};

use super::{AppState, Notice, Severity, mutate, read, save_settings_after, set_notice, update_draft};
use crate::model::{MailTemplate, parse_recipients, recipient_address, recipient_name};
use crate::quick_add::fold;
use crate::webhost;

/// Primera opcion del menu Plantillas.
pub const SAVE_LABEL: &str = "Guardar el correo como plantilla";

/// Lo escrito antes de la firma (y de la cita, que va despues de ella).
fn before_signature(html: &str) -> &str {
    html.find("<div id=\"fm-signature\"").map_or(html, |end| &html[..end])
}

/// Texto plano aproximado de un fragmento HTML del redactor.
pub fn html_to_text(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else { break };
        let tag = rest[start + 1..start + end].trim_start_matches('/').to_ascii_lowercase();
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        if matches!(name, "br" | "div" | "p" | "li" | "tr") && !text.ends_with('\n') && !text.is_empty() {
            text.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    text.push_str(rest);
    let text = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    text.trim().to_string()
}

const MONTHS: [&str; 12] =
    ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];

/// Nombre de pila del primer destinatario: el del contacto o, si no lo hay, el de la direccion.
pub fn first_name(to: &str) -> Option<String> {
    let first = parse_recipients(to).into_iter().next()?;
    let name = recipient_name(&first);
    let word = if name.is_empty() {
        let local = recipient_address(&first).split('@').next().unwrap_or("");
        local.split(['.', '_', '-']).next().unwrap_or("").to_string()
    } else {
        // «Palacios, José» lleva el nombre despues de la coma.
        let name = name.split_once(',').map_or(name, |(_, given)| given.trim());
        name.split_whitespace().next().unwrap_or("").to_string()
    };
    let mut chars = word.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
}

/// Rellena {nombre}, {mi_nombre} y {fecha}. Sin destinatario, {nombre} se deja para verlo.
pub fn fill(text: &str, to: &str, my_name: &str, today: chrono::NaiveDate) -> String {
    let mut text = text.replace("{fecha}", &format!("{} de {} de {}", today.day(), MONTHS[today.month0() as usize], today.year()));
    if !my_name.is_empty() {
        text = text.replace("{mi_nombre}", my_name);
    }
    if let Some(name) = first_name(to) {
        text = text.replace("{nombre}", &name);
    }
    text
}

/// Busca por el principio del nombre, sin tildes ni mayusculas; si no, por cualquier parte.
pub fn find<'a>(templates: &'a [MailTemplate], word: &str) -> Option<&'a MailTemplate> {
    let word = fold(word);
    if word.is_empty() {
        return None;
    }
    let words = |template: &MailTemplate| fold(&template.name).split_whitespace().map(str::to_string).collect::<Vec<_>>();
    templates
        .iter()
        .find(|template| fold(&template.name).replace(' ', "").starts_with(&word))
        .or_else(|| templates.iter().find(|template| words(template).iter().any(|part| part.starts_with(&word))))
        .or_else(|| templates.iter().find(|template| fold(&template.name).contains(&word)))
}

fn unique_name(templates: &[MailTemplate], wanted: &str) -> String {
    let base = if wanted.trim().is_empty() { "Plantilla".to_string() } else { wanted.trim().to_string() };
    if !templates.iter().any(|template| template.name == base) {
        return base;
    }
    (2..).map(|n| format!("{base} {n}")).find(|name| !templates.iter().any(|template| &template.name == name)).unwrap_or(base)
}

// ---------- Guardar y editar ----------

/// Guarda lo escrito en el redactor. Si ya hay una plantilla con ese asunto, la actualiza.
pub fn save_from_compose() {
    let draft = read(|state| state.compose.draft.clone());
    let html = before_signature(&draft.body_html).trim().to_string();
    let body = if html.is_empty() { draft.body.trim().to_string() } else { html_to_text(&html) };
    if body.is_empty() && !html.contains("<img") {
        set_notice(Severity::Warning, "Escribe el texto de la plantilla en el correo antes de guardarlo.");
        return;
    }
    let subject = draft.subject.trim().to_string();
    let mut updated = false;
    let mut saved_name = String::new();
    save_settings_after(|state| {
        let templates = &mut state.settings.templates;
        let template = MailTemplate { name: String::new(), subject: subject.clone(), html: html.clone(), body: body.clone() };
        if let Some(existing) = templates.iter_mut().find(|item| !subject.is_empty() && item.name == subject) {
            saved_name = existing.name.clone();
            *existing = MailTemplate { name: existing.name.clone(), ..template };
            updated = true;
        } else {
            let name = unique_name(templates, if subject.is_empty() { "Plantilla" } else { &subject });
            saved_name = name.clone();
            templates.push(MailTemplate { name, ..template });
        }
    });
    let verb = if updated { "actualizada" } else { "guardada" };
    set_notice(Severity::Success, format!("Plantilla «{saved_name}» {verb}. Escribe /{} y Tab para usarla.", slash_hint(&saved_name)));
}

fn slash_hint(name: &str) -> String {
    fold(name).split_whitespace().next().unwrap_or("").to_string()
}

pub fn rename(index: usize, name: String) {
    // El cuadro tambien avisa cuando se le pone el texto desde el codigo.
    if read(|state| state.settings.templates.get(index).is_none_or(|template| template.name == name)) {
        return;
    }
    save_settings_after(|state| {
        if let Some(template) = state.settings.templates.get_mut(index) {
            template.name = name;
        }
    });
}

pub fn set_subject(index: usize, subject: String) {
    if read(|state| state.settings.templates.get(index).is_none_or(|template| template.subject == subject)) {
        return;
    }
    save_settings_after(|state| {
        if let Some(template) = state.settings.templates.get_mut(index) {
            template.subject = subject;
        }
    });
}

pub fn delete(index: usize) {
    save_settings_after(|state| {
        if index < state.settings.templates.len() {
            state.settings.templates.remove(index);
        }
    });
}

/// Abre un correo nuevo con la plantilla, para cambiarla y volver a guardarla.
pub fn open_in_compose(index: usize) {
    let Some(name) = read(|state| state.settings.templates.get(index).map(|template| template.name.clone())) else { return };
    super::set_page(crate::model::AppPage::Mail);
    if !read(|state| state.compose.open) {
        super::start_compose();
    }
    insert(&name);
}

// ---------- Insertar ----------

fn filled(state: &AppState, template: &MailTemplate) -> (String, String, String) {
    let my_name = state.sending_account().map(|account| {
        if account.display_name.trim().is_empty() { account.from_address().to_string() } else { account.display_name.trim().to_string() }
    });
    let my_name = my_name.unwrap_or_default();
    let today = Local::now().date_naive();
    let to = &state.compose.draft.to;
    (
        fill(&template.html, to, &crate::html::escape(&my_name), today),
        fill(&template.body, to, &my_name, today),
        fill(&template.subject, to, &my_name, today),
    )
}

/// Inserta la plantilla donde esta el cursor. Sin asunto escrito, pone el suyo.
pub fn insert(name: &str) {
    insert_with(name, false);
}

/// `/palabra` y Tab en el cuerpo: sustituye lo escrito por la plantilla.
pub fn slash(word: &str) {
    let name = read(|state| find(&state.settings.templates, word).map(|template| template.name.clone()));
    match name {
        Some(name) => insert_with(&name, true),
        None => set_notice(Severity::Info, format!("No hay ninguna plantilla que empiece por «{word}». Guárdalas desde Plantillas.")),
    }
}

fn insert_with(name: &str, replace_slash: bool) {
    let content = read(|state| {
        let template = state.settings.templates.iter().find(|template| template.name == name)?;
        Some((filled(state, template), state.settings.html_view))
    });
    let Some(((html, text, subject), html_view)) = content else { return };
    if !subject.is_empty() {
        update_draft(|draft| {
            if draft.subject.trim().is_empty() {
                draft.subject = subject;
            }
        });
    }
    if html_view {
        let html = if html.is_empty() { crate::html::text_to_html(&text) } else { html };
        webhost::insert_template(&html, replace_slash);
    } else {
        mutate(|state| {
            let body = &mut state.compose.draft.body;
            *body = if body.trim().is_empty() { text } else { format!("{text}\n\n{body}") };
            state.compose.generation += 1;
        });
    }
    mutate(|state| state.notice = Some(Notice::new(Severity::Success, format!("Plantilla «{name}» insertada."))));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template(name: &str) -> MailTemplate {
        MailTemplate { name: name.into(), ..MailTemplate::default() }
    }

    #[test]
    fn variables_take_the_recipient_first_name_and_today() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let text = "Hola {nombre}, te escribe {mi_nombre} el {fecha}.";
        assert_eq!(fill(text, "\"Ana López\" <ana@x.es>; luis@x.es", "José", today), "Hola Ana, te escribe José el 14 de diciembre de 2026.");
        assert_eq!(fill("Hola {nombre}", "luis.garcia@x.es", "", today), "Hola Luis");
        assert_eq!(fill("Hola {nombre}", "\"Palacios, José\" <j@x.es>", "", today), "Hola José");
        // Sin destinatario se queda la variable a la vista, para no enviar «Hola ,».
        assert_eq!(fill("Hola {nombre}", "", "", today), "Hola {nombre}");
    }

    #[test]
    fn slash_finds_templates_by_the_start_of_any_word() {
        let all = [template("Presupuesto enviado"), template("Seguimiento de pedido"), template("Gracias")];
        assert_eq!(find(&all, "presu").unwrap().name, "Presupuesto enviado");
        assert_eq!(find(&all, "pedido").unwrap().name, "Seguimiento de pedido");
        assert_eq!(find(&all, "GRAC").unwrap().name, "Gracias");
        assert!(find(&all, "factura").is_none());
        assert!(find(&all, "").is_none());
    }

    #[test]
    fn the_template_keeps_what_is_above_the_signature() {
        let html = "<div>Hola {nombre}</div><div>Adjunto el presupuesto.</div><div id=\"fm-signature\"><div>Ana</div></div><blockquote>cita</blockquote>";
        let kept = before_signature(html);
        assert_eq!(kept, "<div>Hola {nombre}</div><div>Adjunto el presupuesto.</div>");
        assert_eq!(html_to_text(kept), "Hola {nombre}\nAdjunto el presupuesto.");
        assert_eq!(html_to_text("A&amp;B<br>C&nbsp;D"), "A&B\nC D");
    }

    #[test]
    fn a_repeated_name_gets_a_number() {
        let all = [template("Gracias"), template("Gracias 2")];
        assert_eq!(unique_name(&all, "Gracias"), "Gracias 3");
        assert_eq!(unique_name(&all, "  "), "Plantilla");
    }
}
