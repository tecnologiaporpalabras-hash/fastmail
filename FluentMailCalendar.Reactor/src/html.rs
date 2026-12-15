//! Documentos HTML del lector y del redactor. Es logica pura para poder probarla sin WebView2.

use base64::Engine as _;

use crate::model::Signature;

/// Tope de las imagenes incrustadas por `cid:` en cada mensaje que se abre.
const MAX_INLINE_BYTES: usize = 8 * 1024 * 1024;

/// Atajos dentro del mensaje: con el foco en el documento, el teclado no llega a la ventana.
const READER_SCRIPT: &str = "document.addEventListener('keydown',e=>{const k=e.key.toLowerCase();\
if(k==='delete'||k==='f5'||(e.ctrlKey&&k.length===1&&'nrfqu,.'.includes(k))){e.preventDefault();\
chrome.webview.postMessage({k:k===','?'previous':k==='.'?'next':k,s:e.shiftKey});}});\
document.addEventListener('click',e=>{const a=e.target.closest?.('a[href]');\
if(e.isTrusted&&a&&/^(https?:|mailto:)/i.test(a.getAttribute('href'))){e.preventDefault();\
chrome.webview.postMessage({link:a.href,label:a.innerText});}},true);";

const READER_STYLE: &str = "html,body{background:#fff;color:#1a1a1a;color-scheme:light}\
body{margin:14px 18px;font:14px/1.45 'Segoe UI',system-ui,sans-serif;overflow-wrap:break-word}\
img{max-width:100%;height:auto}table{max-width:100%}pre{white-space:pre-wrap}";

/// Solo CSS en linea e imagenes incrustadas. Las remotas (rastreadores) exigen permiso expreso. El
/// unico script admitido es el nuestro, por su `nonce`: nada del correo se ejecuta.
pub fn reader_csp(allow_remote_images: bool, nonce: &str) -> String {
    let images = if allow_remote_images { "data: https: http:" } else { "data:" };
    format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; img-src {images}; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'"
    )
}

/// En una firma propia se ven las imagenes remotas: al guardarla pasan a estar incrustadas.
pub fn editor_csp(nonce: &str, allow_remote_images: bool) -> String {
    let images = if allow_remote_images { "data: https: http:" } else { "data:" };
    format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; img-src {images}; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'"
    )
}

/// El parser fusiona lo que viene despues: nuestro estilo va primero para que el del correo mande,
/// y nuestro script tambien, porque una CSP dentro del correo solo afecta a lo que viene detras.
pub fn reading_document(html: &str, nonce: &str) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><style>{READER_STYLE}</style><script nonce=\"{nonce}\">{READER_SCRIPT}</script>{html}"
    )
}

pub fn has_remote_images(html: &str) -> bool {
    let compact: String = html
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    ["src=", "srcset=", "background=", "poster="].iter().any(|attribute| {
        ["http:", "https:", "//"].iter().any(|scheme| {
            ["", "\"", "'"]
                .iter()
                .any(|quote| compact.contains(&format!("{attribute}{quote}{scheme}")))
        })
    }) || ["http:", "https:", "//"].iter().any(|scheme| {
        ["", "\"", "'", "&quot;"]
            .iter()
            .any(|quote| compact.contains(&format!("url({quote}{scheme}")))
    })
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Escapa una linea y convierte en enlace lo que empieza por http(s)://.
fn linkified(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    loop {
        let found = [rest.find("https://"), rest.find("http://")].into_iter().flatten().min();
        let Some(start) = found else {
            out.push_str(&escape(rest));
            return out;
        };
        out.push_str(&escape(&rest[..start]));
        let tail = &rest[start..];
        let end = tail
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"'))
            .unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?', '\'']);
        out.push_str(&format!("<a href=\"{0}\">{0}</a>", escape(url)));
        rest = &tail[url.len()..];
    }
}

/// Mensaje de texto plano mostrado en el lector, con enlaces y sus saltos de linea.
pub fn text_to_html(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(linkified).collect();
    format!("<div style=\"white-space:pre-wrap\">{}</div>", lines.join("\n"))
}

/// Texto escrito por el usuario (firmas, borradores antiguos), editable linea a linea.
pub fn text_to_editable(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(|line| {
            if line.is_empty() {
                "<div><br></div>".to_string()
            } else {
                format!("<div>{}</div>", linkified(line))
            }
        })
        .collect()
}

/// Firma lista para el cuerpo. Las antiguas, sin HTML, se convierten desde su texto.
pub fn signature_block(signature: &Signature) -> String {
    format!("<div id=\"fm-signature\">{}</div>", signature_html(signature))
}

/// Cambia el bloque de firma (`fm-signature`) de un borrador por otro. `None` si no lo tiene.
pub fn replace_signature_block(document: &str, block: &str) -> Option<String> {
    let start = document.find("<div id=\"fm-signature\"")?;
    // El bloque acaba en el `</div>` que cierra su apertura, contando los que hay dentro.
    let mut depth = 0_usize;
    let mut cursor = start;
    loop {
        let rest = &document[cursor..];
        let open = rest.find("<div");
        let close = rest.find("</div>")?;
        match open {
            Some(open) if open < close => {
                depth += 1;
                cursor += open + 4;
            }
            _ => {
                depth -= 1;
                cursor += close + 6;
                if depth == 0 {
                    return Some(format!("{}{block}{}", &document[..start], &document[cursor..]));
                }
            }
        }
    }
}

pub fn signature_html(signature: &Signature) -> String {
    if signature.html.trim().is_empty() {
        text_to_editable(signature.body.trim_end())
    } else {
        signature.html.to_string()
    }
}

/// Fragmento de lo que Windows guarda en el portapapeles como `HTML Format`: una cabecera con las
/// posiciones en bytes y, entre ellas, el contenido copiado.
pub fn fragment_from_clipboard(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let offset = |name: &str| -> Option<usize> {
        let start = text.find(name)? + name.len();
        text[start..].lines().next()?.trim().parse().ok()
    };
    let (start, end) = (offset("StartFragment:")?, offset("EndFragment:")?);
    let bytes = raw.get(start..end.min(raw.len()))?;
    let fragment = clean_fragment(&String::from_utf8_lossy(bytes));
    (!fragment.trim().is_empty()).then_some(fragment)
}

/// HTML ajeno (portapapeles, codigo pegado) sin comentarios condicionales de Word, cabecera ni scripts.
pub fn clean_fragment(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        rest = rest[start..].find("-->").map_or("", |end| &rest[start + end + 3..]);
    }
    out.push_str(rest);
    body_fragment(&out)
}

/// Aplica `change` al origen de cada `<img>`. Si devuelve un valor, sustituye al original.
pub fn replace_image_sources(html: &str, mut change: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(html.len());
    let mut position = 0;
    while let Some(tag) = find_ignore_case(html, "<img", position) {
        let tag_end = html[tag..].find('>').map_or(html.len(), |offset| tag + offset);
        let Some(attribute) = find_src_attribute(&html[tag..tag_end]).map(|offset| tag + offset) else {
            out.push_str(&html[position..tag_end]);
            position = tag_end;
            continue;
        };
        let value_start = html[attribute..tag_end].find('=').map_or(tag_end, |offset| attribute + offset + 1);
        let value_start = value_start + html[value_start..tag_end].len() - html[value_start..tag_end].trim_start().len();
        let quote = html[value_start..tag_end].chars().next().filter(|ch| matches!(ch, '"' | '\''));
        let (inner_start, inner_end, after) = match quote {
            Some(quote) => {
                let inner = value_start + 1;
                let end = html[inner..tag_end].find(quote).map_or(tag_end, |offset| inner + offset);
                (inner, end, (end + 1).min(tag_end))
            }
            None => {
                // Una URL sin comillas lleva barras: solo sobra la del cierre `/>`.
                let end = html[value_start..tag_end]
                    .find(char::is_whitespace)
                    .map_or(tag_end, |offset| value_start + offset);
                let end = if end == tag_end && html[value_start..end].ends_with('/') { end - 1 } else { end };
                (value_start, end, end)
            }
        };
        out.push_str(&html[position..value_start]);
        match change(&html[inner_start..inner_end].replace("&amp;", "&")) {
            Some(new) => out.push_str(&format!("\"{new}\"")),
            None => out.push_str(&html[value_start..after]),
        }
        position = after;
    }
    out.push_str(&html[position..]);
    out
}

/// Posicion del atributo `src` dentro de una etiqueta (no `data-src`, `srcset` ni similares).
fn find_src_attribute(tag: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = find_ignore_case(tag, "src", from) {
        let before = tag[..found].chars().next_back();
        let after = tag[found + 3..].trim_start().chars().next();
        if before.is_some_and(char::is_whitespace) && after == Some('=') {
            return Some(found);
        }
        from = found + 3;
    }
    None
}

/// Ruta de `file:///C:/a%20b.png`.
pub fn path_from_file_url(url: &str) -> Option<String> {
    let rest = url.get(..8).filter(|prefix| prefix.eq_ignore_ascii_case("file:///"))?;
    let raw = url[rest.len()..].as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        let hex = (raw[index] == b'%').then(|| raw.get(index + 1..index + 3)).flatten();
        match hex.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()) {
            Some(value) => {
                bytes.push(value);
                index += 3;
            }
            None => {
                bytes.push(raw[index]);
                index += 1;
            }
        }
    }
    Some(String::from_utf8_lossy(&bytes).replace('/', "\\"))
}

/// Los vinculos insertados no pueden llevar codigo (`javascript:`) ni rutas locales.
pub fn is_safe_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len())
}

pub fn external_link_warning(uri: &ureq::http::Uri, label: &str) -> Option<String> {
    let host = uri.host()?;
    let authority = uri.authority()?.as_str();
    let label = label.trim();
    let displayed = if label.starts_with("www.") {
        format!("https://{label}").parse::<ureq::http::Uri>().ok()
    } else {
        label.parse::<ureq::http::Uri>().ok().filter(|uri| uri.scheme().is_some())
    };
    let reason = if authority.contains('@') {
        "El enlace incluye información antes del dominio que puede ocultar el destino."
    } else if displayed.as_ref().and_then(ureq::http::Uri::host).is_some_and(|displayed_host| {
        !displayed_host.trim_start_matches("www.").eq_ignore_ascii_case(host.trim_start_matches("www."))
    }) {
        "El dominio que se muestra en el correo es diferente del destino."
    } else if host.split('.').any(|label| label.to_ascii_lowercase().starts_with("xn--")) {
        "El enlace usa un dominio internacionalizado. Comprueba el destino."
    } else if uri.scheme_str() == Some("http") {
        "La conexión con este sitio viajará sin cifrar."
    } else {
        return None;
    };
    Some(format!("{reason}\n\nDestino: {}", crate::services::one_line(host, 180)))
}

pub struct CidImage<'a> {
    pub content_id: &'a str,
    pub mime: String,
    pub bytes: &'a [u8],
}

/// Sustituye `cid:` por la imagen incrustada: la CSP del lector no permite ninguna otra via.
pub fn inline_cid_images(html: String, images: &[CidImage<'_>]) -> String {
    let mut out = html;
    let mut budget = MAX_INLINE_BYTES;
    for image in images {
        let reference = format!("cid:{}", image.content_id);
        if image.bytes.len() > budget || !out.contains(&reference) {
            continue;
        }
        budget -= image.bytes.len();
        let encoded = base64::engine::general_purpose::STANDARD.encode(image.bytes);
        out = out.replace(&reference, &format!("data:{};base64,{encoded}", image.mime));
    }
    out
}

#[derive(Debug, PartialEq)]
pub struct InlineImage {
    pub content_id: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Para enviar: las imagenes del editor salen como partes `cid:`, que es lo que entienden los
/// clientes de correo (Gmail y Outlook no muestran `data:`).
pub fn extract_data_images(html: &str) -> (String, Vec<InlineImage>) {
    const MARKER: &str = "src=\"data:image/";
    let mut out = String::with_capacity(html.len());
    let mut images = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find(MARKER) {
        let tail = &rest[start + MARKER.len()..];
        let parsed = tail.find('"').and_then(|end| {
            let (subtype, data) = tail[..end].split_once(";base64,")?;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
            Some((end, subtype, bytes))
        });
        let Some((end, subtype, bytes)) = parsed else {
            out.push_str(&rest[..start + MARKER.len()]);
            rest = tail;
            continue;
        };
        let content_id = format!("imagen{}@fluentmail", images.len() + 1);
        out.push_str(&rest[..start]);
        out.push_str(&format!("src=\"cid:{content_id}\""));
        images.push(InlineImage {
            content_id,
            mime: format!("image/{subtype}"),
            bytes,
        });
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    (out, images)
}

fn find_ignore_case(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .get(from..)?
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
        .map(|position| position + from)
}

fn without_blocks(html: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}"), format!("</{tag}"));
    let mut out = String::with_capacity(html.len());
    let mut position = 0;
    while let Some(start) = find_ignore_case(html, &open, position) {
        out.push_str(&html[position..start]);
        let Some(end) = find_ignore_case(html, &close, start) else {
            return out;
        };
        position = html[end..].find('>').map(|offset| end + offset + 1).unwrap_or(html.len());
    }
    out.push_str(&html[position..]);
    out
}

/// Contenido de `<body>` sin scripts, para citarlo dentro de otro correo.
pub fn body_fragment(html: &str) -> String {
    let inner = match find_ignore_case(html, "<body", 0) {
        Some(start) => {
            let begin = html[start..].find('>').map(|offset| start + offset + 1).unwrap_or(html.len());
            let end = find_ignore_case(html, "</body", begin).unwrap_or(html.len());
            &html[begin..end]
        }
        None => html,
    };
    without_blocks(&without_blocks(inner, "head"), "script")
}

/// "Guardar como": el mensaje en un HTML independiente, con su cabecera y sin ejecutar nada
/// (la politica bloquea scripts y solo deja cargar imagenes incrustadas).
pub fn saved_message_document(message: &crate::model::MailMessage, body: &crate::model::MessageBody) -> String {
    let content = match &body.html {
        Some(html) => body_fragment(html),
        None => text_to_html(&body.text),
    };
    let mut header = format!(
        "<p><b>De:</b> {}<br><b>Para:</b> {}<br>",
        escape(&message.sender),
        escape(&message.to)
    );
    if !message.cc.trim().is_empty() {
        header.push_str(&format!("<b>CC:</b> {}<br>", escape(&message.cc)));
    }
    header.push_str(&format!(
        "<b>Fecha:</b> {}<br><b>Asunto:</b> {}</p><hr>",
        escape(&crate::services::format_full_date(message.date_epoch)),
        escape(&message.subject)
    ));
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'\"><title>{}</title></head><body style=\"font-family:Segoe UI,sans-serif\">{header}{content}</body></html>",
        escape(&message.subject)
    )
}

/// Documento que se envia. La fuente coincide con la que se ve en el editor.
pub fn outgoing(html: &str) -> String {
    format!(
        "<html><head><meta charset=\"utf-8\"></head><body><div style=\"font-family:Calibri,Arial,sans-serif;font-size:11pt\">{html}</div></body></html>"
    )
}

/// Tope por archivo soltado dentro del editor, que llega como datos y no como ruta.
const MAX_DROPPED_BYTES: usize = 25 * 1024 * 1024;

const EDITOR_SCRIPT: &str = r#"(function(){
document.addEventListener('keydown',e=>{if(e.ctrlKey&&e.key==='Enter'){e.preventDefault();chrome.webview.postMessage({g:G,send:true});}});
document.addEventListener('paste',e=>{const d=e.clipboardData;if(!d||d.getData('text/html'))return;for(const i of d.items){if(i.type.startsWith('image/')){e.preventDefault();const r=new FileReader();r.onload=()=>fm.insert('<img src="'+r.result+'" alt="">');r.readAsDataURL(i.getAsFile());return;}}});
let own=false,depth=0;const files=e=>!own&&e.dataTransfer&&[...e.dataTransfer.types].includes('Files');
const mark=v=>document.documentElement.classList.toggle('drop',v);
document.addEventListener('dragstart',()=>{own=true;});document.addEventListener('dragend',()=>{own=false;});
document.addEventListener('dragenter',e=>{if(files(e)){e.preventDefault();depth++;mark(true);}});
document.addEventListener('dragleave',e=>{if(files(e)&&--depth<=0){depth=0;mark(false);}});
document.addEventListener('dragover',e=>{if(files(e)){e.preventDefault();e.dataTransfer.dropEffect='copy';}});
document.addEventListener('drop',e=>{if(!files(e))return;e.preventDefault();depth=0;mark(false);for(const f of e.dataTransfer.files){if(f.size>MAX){chrome.webview.postMessage({g:G,dropped:f.name,big:true});continue;}const r=new FileReader();r.onload=()=>{const u=r.result,c=u.indexOf(',');chrome.webview.postMessage({g:G,dropped:f.name,data:c<0?'':u.slice(c+1)});};r.onerror=()=>chrome.webview.postMessage({g:G,dropped:f.name});r.readAsDataURL(f);}});
const b=document.getElementById('b');let saved=null,timer=0,lastFmt='',slash=null;
document.addEventListener('keydown',e=>{if(e.key!=='Tab'||e.shiftKey||e.ctrlKey||e.altKey)return;const s=getSelection();if(!s.rangeCount||!s.isCollapsed)return;const n=s.anchorNode,o=s.anchorOffset;if(!n||n.nodeType!==3||!b.contains(n))return;const m=/(?:^|\s)\/([^\s\/]{1,40})$/.exec(n.data.slice(0,o));if(!m)return;e.preventDefault();const r=document.createRange();r.setStart(n,o-m[1].length-1);r.setEnd(n,o);slash=r;chrome.webview.postMessage({g:G,slash:m[1]});});
function keep(){const s=getSelection();if(s.rangeCount&&b.contains(s.anchorNode))saved=s.getRangeAt(0).cloneRange();}
function back(){b.focus();if(saved){const s=getSelection();s.removeAllRanges();s.addRange(saved);}}
function post(){clearTimeout(timer);chrome.webview.postMessage({g:G,html:b.innerHTML,text:b.innerText});}
function fmt(){const f={bold:document.queryCommandState('bold'),italic:document.queryCommandState('italic'),underline:document.queryCommandState('underline')};const j=JSON.stringify(f);if(j!==lastFmt){lastFmt=j;chrome.webview.postMessage({g:G,fmt:f});}}
b.addEventListener('input',()=>{clearTimeout(timer);timer=setTimeout(post,150);});
document.addEventListener('selectionchange',()=>{keep();fmt();});
window.fm={
exec(c,a){back();document.execCommand('styleWithCSS',false,true);document.execCommand(c,false,a==null?null:a);keep();fmt();post();},
size(pt){back();document.execCommand('styleWithCSS',false,false);document.execCommand('fontSize',false,'7');b.querySelectorAll('font[size="7"]').forEach(f=>{f.removeAttribute('size');f.style.fontSize=pt+'pt';});keep();post();},
insert(h){back();document.execCommand('insertHTML',false,h);keep();post();},
slash(h){if(!slash)return this.insert(h);b.focus();const s=getSelection();s.removeAllRanges();s.addRange(slash);slash=null;document.execCommand('insertHTML',false,h);keep();post();},
insertText(t){back();document.execCommand('insertText',false,t);keep();post();},
signature(h){const old=document.getElementById('fm-signature');if(old){const t=document.createElement('template');t.innerHTML=h;old.replaceWith(t.content);post();}else this.insert(h);},
link(u){back();const s=getSelection();if(!s.rangeCount||s.isCollapsed){const a=document.createElement('a');a.href=u;a.textContent=u;document.execCommand('insertHTML',false,a.outerHTML);}else document.execCommand('createLink',false,u);keep();post();},
spell(v){b.spellcheck=v;},focus(){back();},get(){return {g:G,html:b.innerHTML,text:b.innerText,selection:saved?saved.toString():''};}
};
const f=document.createRange();f.setStart(b,0);f.collapse(true);saved=f;b.focus();
})();"#;

/// El script lleva `nonce`, de modo que nada de lo citado en una respuesta puede ejecutarse.
pub fn editor_document(nonce: &str, generation: u64, content: &str, spellcheck: bool, language: &str) -> String {
    format!(
        "<!doctype html><html lang=\"{language}\"><head><meta charset=\"utf-8\"><style>\
html,body{{height:100%;margin:0;background:#fff;color:#000;color-scheme:light}}\
#b{{box-sizing:border-box;min-height:100%;padding:12px 16px;outline:0;font-family:Calibri,Arial,sans-serif;font-size:11pt;overflow-wrap:break-word}}\
html.drop #b{{outline:2px dashed #0f6cbd;outline-offset:-6px}}img{{max-width:100%}}blockquote{{margin:0 0 0 8px;padding-left:10px;border-left:2px solid #c0c0c0}}\
</style></head><body><div id=\"b\" contenteditable=\"true\" spellcheck=\"{spellcheck}\">{content}</div>\
<script nonce=\"{nonce}\">const G={generation};const MAX={MAX_DROPPED_BYTES};{EDITOR_SCRIPT}</script></body></html>"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn signature_block_is_replaced_with_its_nested_divs() {
        let document = "<div>Hola</div><div id=\"fm-signature\"><div>Ana</div><div><b>Ibdes</b></div></div><blockquote>cita</blockquote>";
        assert_eq!(
            super::replace_signature_block(document, "<div id=\"fm-signature\">TPP</div>").unwrap(),
            "<div>Hola</div><div id=\"fm-signature\">TPP</div><blockquote>cita</blockquote>"
        );
        assert_eq!(super::replace_signature_block("<div>sin firma</div>", ""), None);
    }

    use super::*;

    #[test]
    fn link_warning_exposes_domain_mismatch_and_unencrypted_destinations() {
        let secure = "https://ejemplo.es/cuenta".parse().unwrap();
        assert!(external_link_warning(&secure, "https://ejemplo.es/ver").is_none());
        assert!(external_link_warning(&secure, "https://otro.es/ver").unwrap().contains("ejemplo.es"));
        let plain = "http://ejemplo.es/cuenta".parse().unwrap();
        assert!(external_link_warning(&plain, "Ver cuenta").unwrap().contains("sin cifrar"));
    }

    #[test]
    fn csp_blocks_remote_content_unless_allowed() {
        let blocked = reader_csp(false, "n");
        assert!(blocked.contains("default-src 'none'"));
        assert!(blocked.contains("img-src data:;"));
        assert!(blocked.contains("script-src 'nonce-n';"), "solo nuestro script");
        assert!(!blocked.contains("unsafe-eval"));
        assert!(!blocked.contains("script-src 'unsafe-inline'"));
        assert!(reader_csp(true, "n").contains("https:"));
        assert!(editor_csp("n", false).contains("img-src data:;"));
        assert!(editor_csp("n", true).contains("https:"));
    }

    #[test]
    fn detects_remote_images_in_every_usual_form() {
        for html in [
            "<img src=\"https://t.example/p.gif\">",
            "<IMG SRC = 'http://t.example/p.gif'>",
            "<img src=//t.example/p.gif>",
            "<td background=\"https://t.example/f.png\">",
            "<div style=\"background: URL( https://t.example/f.png )\">",
            "<div style=\"background:url(&quot;https://t.example/f.png&quot;)\">",
        ] {
            assert!(has_remote_images(html), "{html}");
        }
        for html in [
            "<a href=\"https://example.com\">enlace</a>",
            "<img src=\"data:image/png;base64,AAAA\">",
            "<img src=\"cid:logo\">",
            "visita https://example.com",
        ] {
            assert!(!has_remote_images(html), "{html}");
        }
    }

    #[test]
    fn reading_document_puts_our_style_first() {
        let doc = reading_document("<html><head><style>p{color:red}</style></head><body>x</body></html>", "n");
        assert!(doc.starts_with("<!doctype html>"));
        assert!(doc.find("max-width").expect("estilo") < doc.find("color:red").expect("correo"));
        assert!(doc.find("nonce=\"n\"").expect("script") < doc.find("color:red").expect("correo"));
    }

    #[test]
    fn plain_text_is_escaped_and_links_become_anchors() {
        let html = text_to_html("a <b> & c\nmira https://e.com/x?a=1&b=2. fin");
        assert!(html.contains("a &lt;b&gt; &amp; c\n"), "{html}");
        assert!(html.contains("<a href=\"https://e.com/x?a=1&amp;b=2\">https://e.com/x?a=1&amp;b=2</a>. fin"), "{html}");
        assert!(!text_to_html("<script>x</script>").contains("<script"));
    }

    #[test]
    fn editable_text_keeps_blank_lines() {
        assert_eq!(text_to_editable("a\r\n\nb"), "<div>a</div><div><br></div><div>b</div>");
        let old = Signature { body: "Ana\n".to_string(), html: "".into(), ..Signature::default() };
        assert!(signature_block(&old).starts_with("<div id=\"fm-signature\"><div>Ana</div>"));
        let rich = Signature { body: "Ana".to_string(), html: "<b>Ana</b>".into(), ..Signature::default() };
        assert_eq!(signature_block(&rich), "<div id=\"fm-signature\"><b>Ana</b></div>");
    }

    #[test]
    fn clipboard_fragment_uses_the_header_positions() {
        let fragment = "<!--[if mso]>x<![endif]--><p>Jos\u{e9}</p><script>mal()</script>";
        let header_size = "Version:0.9\r\nStartFragment:0000000100\r\nEndFragment:0000000000\r\n".len();
        let start = header_size + "<html><body>".len();
        let end = start + fragment.len();
        let raw = format!(
            "Version:0.9\r\nStartFragment:{start:010}\r\nEndFragment:{end:010}\r\n<html><body>{fragment}</body></html>"
        );
        assert_eq!(fragment_from_clipboard(raw.as_bytes()).as_deref(), Some("<p>Jos\u{e9}</p>"));
        assert_eq!(fragment_from_clipboard(b"sin cabecera"), None);
    }

    #[test]
    fn image_sources_change_with_any_quoting() {
        let html = "<img alt=x src=\"a.png\"><IMG SRC='b.png' width=1><img src=c.png/><img src=https://e.com/f.png width=1><img data-src=\"d\"><p src=\"e\">";
        let changed = replace_image_sources(html, |src| (src != "b.png").then(|| format!("X{src}")));
        assert_eq!(changed, "<img alt=x src=\"Xa.png\"><IMG SRC='b.png' width=1><img src=\"Xc.png\"/><img src=\"Xhttps://e.com/f.png\" width=1><img data-src=\"d\"><p src=\"e\">");

        let mut seen = Vec::new();
        replace_image_sources("<img src=\"https://e.com/a?x=1&amp;y=2\">", |src| {
            seen.push(src.to_string());
            None
        });
        assert_eq!(seen, ["https://e.com/a?x=1&y=2"]);
    }

    #[test]
    fn file_urls_become_windows_paths() {
        assert_eq!(path_from_file_url("file:///C:/Mis%20datos/a%C3%B1o.png").as_deref(), Some("C:\\Mis datos\\a\u{f1}o.png"));
        assert_eq!(path_from_file_url("https://e.com/a.png"), None);
    }

    #[test]
    fn only_web_and_mail_links_can_be_inserted() {
        assert!(is_safe_link("https://example.com"));
        assert!(is_safe_link("MAILTO:a@b.com"));
        assert!(!is_safe_link("https://"));
        assert!(!is_safe_link("javascript:alert(1)"));
        assert!(!is_safe_link("file:///C:/x"));
    }

    #[test]
    fn cid_images_become_data_uris_within_budget() {
        let bytes = [1_u8, 2, 3];
        let image = CidImage { content_id: "logo", mime: "image/png".to_string(), bytes: &bytes };
        let html = inline_cid_images("<img src=\"cid:logo\">".to_string(), &[image]);
        assert_eq!(html, "<img src=\"data:image/png;base64,AQID\">");

        let big = vec![0_u8; MAX_INLINE_BYTES + 1];
        let image = CidImage { content_id: "x", mime: "image/png".to_string(), bytes: &big };
        assert_eq!(inline_cid_images("cid:x".to_string(), &[image]), "cid:x");
    }

    #[test]
    fn data_images_become_cid_parts_for_sending() {
        let (html, images) = extract_data_images(
            "a<img src=\"data:image/png;base64,AQID\" alt=\"x\">b<img src=\"data:image/jpeg;base64,BA==\">c",
        );
        assert_eq!(html, "a<img src=\"cid:imagen1@fluentmail\" alt=\"x\">b<img src=\"cid:imagen2@fluentmail\">c");
        assert_eq!(images[0].bytes, [1, 2, 3]);
        assert_eq!(images[1].mime, "image/jpeg");

        let (html, images) = extract_data_images("<img src=\"data:image/png;base64,###\">");
        assert_eq!(html, "<img src=\"data:image/png;base64,###\">");
        assert!(images.is_empty());
    }

    #[test]
    fn fragment_takes_the_body_and_removes_scripts() {
        let fragment = body_fragment(
            "<html><head><title>t</title></head><BODY class=x>hola<SCRIPT>mal()</script> fin</BODY></html>",
        );
        assert_eq!(fragment, "hola fin");
        assert_eq!(body_fragment("<head><style>x</style></head><p>a</p>"), "<p>a</p>");
        assert_eq!(body_fragment("<p>a</p><script>sin cierre"), "<p>a</p>");
    }

    #[test]
    fn editor_runs_only_its_own_script() {
        let doc = editor_document("n0nce", 7, "<script>mal()</script>", true, "es-ES");
        assert!(doc.contains("<html lang=\"es-ES\">"));
        assert!(doc.contains("<script nonce=\"n0nce\">const G=7;"));
        assert!(editor_csp("n0nce", false).contains("script-src 'nonce-n0nce'"));
        assert!(!editor_csp("n0nce", false).contains("unsafe-eval"));
        assert!(!editor_csp("n0nce", false).contains("script-src 'unsafe-inline'"));
    }
}
