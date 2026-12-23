//! Entiende una regla escrita con palabras: «mueve las facturas de Endesa a la carpeta Luz».
//!
//! Se hace en el equipo, sin IA: lo entendido rellena el formulario, donde se ve y se corrige.

use crate::quick_add::fold;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Junk,
    Trash,
    Archive,
    Folder,
    Keep,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Understood {
    pub from: String,
    pub subject: String,
    pub action: Action,
    pub folder: String,
    pub mark_read: bool,
}

struct Word {
    text: String,
    folded: String,
    quoted: bool,
    /// Le sigue una coma o un punto.
    ends: bool,
}

fn words(text: &str) -> Vec<Word> {
    let mut found = Vec::new();
    let mut add = |text: &str, quoted: bool| {
        let clean = if quoted { text.trim() } else { text.trim_matches(|ch: char| matches!(ch, ',' | '.' | ';' | ':' | '(' | ')' | '!' | '¡' | '<' | '>')) };
        if clean.is_empty() {
            // Un signo suelto cierra la palabra anterior.
            if let Some(last) = found.last_mut().filter(|_| !quoted) {
                let last: &mut Word = last;
                last.ends = true;
            }
            return;
        }
        let ends = !quoted && text.ends_with([',', '.', ';', ':']);
        found.push(Word { text: clean.to_string(), folded: fold(clean), quoted, ends });
    };
    let mut rest = text;
    while let Some(start) = rest.find(['"', '«', '“']) {
        let open = rest[start..].chars().next().expect("comilla");
        let inside = &rest[start + open.len_utf8()..];
        let Some(end) = inside.find(['"', '»', '”']) else { break };
        rest[..start].split_whitespace().for_each(|word| add(word, false));
        add(&inside[..end], true);
        let close = inside[end..].chars().next().expect("comilla");
        rest = &inside[end + close.len_utf8()..];
    }
    rest.split_whitespace().for_each(|word| add(word, false));
    found
}

const GENERIC: [&str; 22] = [
    "correo", "correos", "mensaje", "mensajes", "mail", "mails", "email", "emails", "e-mail", "todo", "todos", "toda", "todas", "lo", "el", "la", "los",
    "las", "cualquier", "cosas", "que", "nuevos",
];
const ARTICLES: [&str; 12] = ["el", "la", "los", "las", "un", "una", "mi", "mis", "su", "sus", "al", "del"];

fn is_verb(word: &str) -> bool {
    const STEMS: [&str; 20] = [
        "archiv", "borr", "elimin", "mueve", "muev", "mover", "movel", "mand", "envial", "envia", "guard", "llev", "ponl", "pon", "poner", "mete", "meter", "bloque",
        "marc", "dej",
    ];
    const NOT: [&str; 6] = ["archivo", "marca", "marcas", "mandato", "pongan", "borrador"];
    !NOT.contains(&word) && (STEMS.iter().any(|stem| word.starts_with(stem)) || ["pasa", "pasar", "pasalos", "pasalo", "tira", "tiralos"].contains(&word))
}

/// `marca` es verbo si lo que marca es «como leído».
fn marks(words: &[Word], index: usize) -> bool {
    words[index].folded.starts_with("marc") && words[index..].iter().take(5).any(|word| is_read(&word.folded))
}

fn is_read(word: &str) -> bool {
    matches!(word, "leido" | "leidos" | "leida" | "leidas")
}

fn says(word: &str) -> bool {
    ["contiene", "contenga", "contengan", "contienen", "diga", "digan", "dice", "dicen", "ponga", "pongan", "pone", "ponen", "tenga", "tengan", "incluya", "incluyan", "lleve", "lleven", "hable", "hablen", "sea"]
        .contains(&word)
}

/// Donde acaba un nombre, un asunto o una carpeta escritos sin comillas.
fn stops(words: &[Word], index: usize) -> bool {
    let word = &words[index];
    if word.quoted {
        return false;
    }
    let next = words.get(index + 1);
    match word.folded.as_str() {
        "con" | "que" | "cuyo" | "cuya" | "cuando" | "si" | "en" | "a" | "al" | "como" | "asunto" | "sobre" | "carpeta" | "pero" | "directamente" | "automaticamente" | "siempre" => true,
        // «Ayuntamiento de Bilbao» es un solo nombre; «facturas de Endesa», no.
        "de" | "del" => {
            let capital = |word: &Word| word.text.starts_with(char::is_uppercase) && !word.ends;
            !(index > 0 && capital(&words[index - 1]) && next.is_some_and(|next| next.quoted || next.text.starts_with(char::is_uppercase)))
        }
        "y" | "e" => next.is_none_or(|next| {
            !next.quoted && (is_verb(&next.folded) || marks(words, index + 1) || matches!(next.folded.as_str(), "con" | "que" | "de" | "del" | "a" | "en" | "asunto" | "cuyo"))
        }),
        folded => is_verb(folded) || marks(words, index) || is_read(folded),
    }
}

/// Lo que va desde `start`: las opciones (separadas por «o», «y» o comas) y donde termina.
fn phrases(words: &[Word], start: usize) -> (Vec<String>, usize) {
    let mut found: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut index = start;
    while index < words.len() {
        let word = &words[index];
        if stops(words, index) {
            break;
        }
        if word.quoted {
            found.extend((!current.is_empty()).then(|| current.join(" ")));
            current.clear();
            found.push(word.text.clone());
        } else if matches!(word.folded.as_str(), "o" | "u" | "y" | "e") {
            found.extend((!current.is_empty()).then(|| current.join(" ")));
            current.clear();
        } else if !(current.is_empty() && ARTICLES.contains(&word.folded.as_str())) {
            current.push(&word.text);
        }
        index += 1;
        if word.ends {
            found.extend((!current.is_empty()).then(|| current.join(" ")));
            current.clear();
            // Tras la coma sigue la lista solo si lo siguiente no abre otra parte de la frase.
            if index < words.len() && (stops(words, index) || ARTICLES.contains(&words[index].folded.as_str())) {
                break;
            }
        }
    }
    found.extend((!current.is_empty()).then(|| current.join(" ")));
    (found, index)
}

/// Direccion, `@dominio`, dominio suelto o nombre.
fn sender(text: &str) -> String {
    let bare_domain = !text.contains(['@', ' '])
        && text.rsplit_once('.').is_some_and(|(name, end)| !name.is_empty() && (2..=6).contains(&end.len()) && end.chars().all(|ch| ch.is_ascii_alphabetic()));
    if text.contains('@') {
        text.to_lowercase()
    } else if bare_domain {
        format!("@{}", text.to_lowercase())
    } else {
        text.replace([',', ';'], " ")
    }
}

/// «facturas» encuentra tambien «factura».
fn singular(word: &str) -> String {
    let folded = fold(word);
    let cut = if folded.len() > 5 && ["nes", "res", "les", "des"].iter().any(|end| folded.ends_with(end)) {
        2
    } else if folded.len() > 3 && folded.ends_with('s') {
        1
    } else {
        0
    };
    let count = word.chars().count();
    word.chars().take(count - cut).collect()
}

/// `folders`: las que hay en las cuentas, para reconocerlas aunque no se diga «carpeta».
pub fn understand(text: &str, folders: &[String]) -> Result<Understood, String> {
    let mut words = words(text);
    let mark_read = words.iter().any(|word| !word.quoted && is_read(&word.folded)) && !fold(text).contains("no leido");

    // ---------- Que hacer ----------
    let mut action = None;
    let mut folder = String::new();
    let is = |word: &Word, options: &[&str]| !word.quoted && options.contains(&word.folded.as_str());
    // «a la carpeta X», «en X»: el destino se aparta para que no se confunda con el remitente.
    let named = words.iter().position(|word| is(word, &["carpeta"])).filter(|index| index + 1 < words.len());
    if let Some(index) = named {
        let mut start = index + 1;
        while start + 1 < words.len() && is(&words[start], &["de", "llamada", "del", "la", "el"]) {
            start += 1;
        }
        // Una carpeta que existe se reconoce entera, aunque lleve «y» o «de» en el nombre.
        let known = known_folder(&words, start, folders);
        let (name, end) = match known {
            Some(found) => found,
            None if words[start].quoted => (words[start].text.clone(), start + 1),
            None => {
                let mut end = start;
                while end < words.len() && (end == start || !stops(&words, end) || is(&words[end], &["de", "del"])) {
                    // «a la carpeta Luz los correos de…»: ahi empieza otra cosa, pero no en «Gastos de la casa».
                    if end > start && is(&words[end], &["los", "las", "lo", "el", "la", "todo", "todos", "todas"]) && !is(&words[end - 1], &["de"]) {
                        break;
                    }
                    end += 1;
                    if words[end - 1].ends {
                        break;
                    }
                }
                (words[start..end].iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" "), end)
            }
        };
        folder = name;
        action = Some(Action::Folder);
        let mut from = index;
        while from > 0 && is(&words[from - 1], &["a", "en", "la", "mi", "una", "nueva"]) {
            from -= 1;
        }
        words.drain(from..end);
        if from > 0 {
            words[from - 1].ends = true;
        }
    } else {
        let target = (0..words.len()).filter(|index| is(&words[*index], &["a", "en", "al"])).find_map(|index| {
            let start = index + 1 + usize::from(words.get(index + 1).is_some_and(|word| is(word, &["la", "el", "mi"])));
            known_folder(&words, start, folders).map(|(name, end)| (index, name, end))
        });
        if let Some((index, name, end)) = target {
            let system = fold(&name);
            if !["archivo", "papelera", "correo no deseado", "spam", "bandeja de entrada", "elementos eliminados"].contains(&system.as_str()) {
                folder = name;
                action = Some(Action::Folder);
                words.drain(index..end);
                if index > 0 {
                    words[index - 1].ends = true;
                }
            }
        }
    }
    if action.is_none() {
        let has = |options: &[&str]| words.iter().any(|word| !word.quoted && options.iter().any(|stem| word.folded.starts_with(stem)));
        let plain: Vec<&str> = words.iter().filter(|word| !word.quoted).map(|word| word.folded.as_str()).collect();
        action = if has(&["spam", "bloque", "basura"]) || plain.windows(2).any(|pair| pair[0] == "no" && pair[1].starts_with("desead")) {
            Some(Action::Junk)
        } else if has(&["borra", "elimin", "papelera", "tira"]) {
            Some(Action::Trash)
        } else if has(&["archiv"]) {
            Some(Action::Archive)
        } else if mark_read || has(&["dej"]) {
            Some(Action::Keep)
        } else {
            None
        };
        // Lo dicho del destino tampoco es remitente ni asunto.
        let tail = ["spam", "papelera", "basura", "archivo", "bandeja", "entrada", "deseado", "deseados"];
        for index in (0..words.len()).rev() {
            if !words[index].quoted && tail.contains(&words[index].folded.as_str()) {
                let mut from = index;
                while from > 0 && is(&words[from - 1], &["a", "al", "en", "la", "el", "como", "no", "correo", "de", "bandeja"]) {
                    from -= 1;
                }
                words.drain(from..=index);
                if from > 0 && from <= words.len() {
                    words[from - 1].ends = true;
                }
                break;
            }
        }
    }
    let Some(action) = action else {
        return Err("No he entendido qué hacer con el correo. Prueba con «archiva», «borra», «marca como leído» o «mueve a la carpeta…».".to_string());
    };

    // ---------- Asunto ----------
    let mut subject: Vec<String> = Vec::new();
    let mut used = vec![false; words.len()];
    if let Some(at) = words.iter().position(|word| is(word, &["asunto"])) {
        let mut start = at + 1;
        while start < words.len() && !words[start].quoted && (says(&words[start].folded) || is(&words[start], &["la", "las", "palabra", "palabras", "de", "con", "que", "texto", "el", "es"])) {
            start += 1;
        }
        let (found, end) = phrases(&words, start);
        if found.is_empty() {
            // «con factura en el asunto», «que ponga factura en el asunto».
            let begin = words[..at].iter().rposition(|word| !word.quoted && (word.folded == "con" || says(&word.folded)));
            if let Some(begin) = begin {
                let mut start = begin + 1;
                while start < at && is(&words[start], &["la", "las", "palabra", "palabras", "el", "texto"]) {
                    start += 1;
                }
                subject = phrases(&words, start).0;
                used[begin..=at].fill(true);
            }
        } else {
            subject = found;
            used[at..end].fill(true);
        }
    } else if let Some(at) = words.iter().position(|word| !word.quoted && (says(&word.folded) || word.folded == "sobre")) {
        let skip = usize::from(words.get(at + 1).is_some_and(|word| is(word, &["de"])));
        let (found, end) = phrases(&words, at + 1 + skip);
        subject = found;
        used[at..end].fill(true);
    }

    // ---------- Remitente ----------
    let mut from: Vec<String> = Vec::new();
    for index in 0..words.len() {
        if used[index] {
            continue;
        }
        let word = &words[index];
        if word.text.contains('@') {
            from.push(sender(&word.text));
            used[index] = true;
        } else if !word.quoted && (matches!(word.folded.as_str(), "de" | "del" | "desde" | "remitente") || word.folded.starts_with("bloque")) {
            let mut start = index + 1;
            while words.get(start).is_some_and(|word| is(word, &["a", "al", "de", "parte", "remitente", "los", "las"]) || matches!(word.text.as_str(), "correos" | "correo")) {
                start += 1;
            }
            let (found, end) = phrases(&words, start.min(words.len()));
            from.extend(found.iter().map(|text| sender(text)));
            used[index..end.max(index + 1)].fill(true);
        } else if !word.quoted && matches!(word.folded.as_str(), "envie" | "mande" | "escriba" | "envia" | "escribe") && index > 0 && is(&words[index - 1], &["me", "que"]) {
            let (found, end) = phrases(&words, index + 1);
            from.extend(found.iter().map(|text| sender(text)));
            used[index..end].fill(true);
        }
    }

    // «las facturas de…», «archiva los boletines»: el nombre de lo que llega vale como asunto.
    if subject.is_empty() {
        let noun = (0..words.len()).find(|index| {
            let word = &words[*index];
            !used[*index]
                && (word.quoted
                    || (index.checked_sub(1).is_some_and(|before| !used[before] && ARTICLES.contains(&words[before].folded.as_str()))
                        && !GENERIC.contains(&word.folded.as_str())
                        && !is_verb(&word.folded)
                        && !is_read(&word.folded)))
        });
        if let Some(index) = noun {
            subject.push(if words[index].quoted { words[index].text.clone() } else { singular(&words[index].text) });
        }
    }

    let clean = |mut list: Vec<String>| {
        list.retain(|item| !item.trim().is_empty());
        list.dedup();
        list
    };
    let (from, subject) = (clean(from), clean(subject));
    if from.is_empty() && subject.is_empty() {
        return Err("No he entendido a qué correos se aplica. Di de quién son («de Endesa», «de @tienda.es») o qué pone en el asunto.".to_string());
    }
    Ok(Understood { from: from.join(", "), subject: subject.join("; "), action, folder, mark_read })
}

/// La carpeta existente mas larga que empieza en esa palabra.
fn known_folder(words: &[Word], start: usize, folders: &[String]) -> Option<(String, usize)> {
    folders
        .iter()
        .filter_map(|name| {
            let wanted = fold(name);
            let count = if words.get(start)?.quoted { 1 } else { wanted.split_whitespace().count() };
            let end = start + count;
            let said: Vec<&str> = words.get(start..end)?.iter().map(|word| word.folded.as_str()).collect();
            (count > 0 && said.join(" ") == wanted).then(|| (name.clone(), end))
        })
        .max_by_key(|(_, end)| *end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<(String, String, Action, String, bool), String> {
        let folders = ["Proveedores".to_string(), "Luz y agua".to_string(), "Papelera".to_string()];
        understand(text, &folders).map(|found| (found.from, found.subject, found.action, found.folder, found.mark_read))
    }

    #[test]
    fn everyday_sentences() {
        let cases: [(&str, &str, &str, Action, &str, bool); 20] = [
            ("Mueve las facturas de Endesa a la carpeta Luz", "Endesa", "factura", Action::Folder, "Luz", false),
            ("archiva los boletines", "", "boletin", Action::Archive, "", false),
            ("Los correos de boletin@tienda.es a la papelera", "boletin@tienda.es", "", Action::Trash, "", false),
            ("Borra todo lo que venga de @spam.com", "@spam.com", "", Action::Trash, "", false),
            ("Marca como leído lo de LinkedIn", "LinkedIn", "", Action::Keep, "", true),
            ("Archiva y marca como leídos los correos de Amazon y de tienda.es", "Amazon, @tienda.es", "", Action::Archive, "", true),
            ("Si el asunto contiene «pedido enviado», muévelo a la carpeta Compras", "", "pedido enviado", Action::Folder, "Compras", false),
            ("Mueve a Proveedores los correos de Ana García con factura en el asunto", "Ana García", "factura", Action::Folder, "Proveedores", false),
            ("los mensajes de Iberdrola a la carpeta Luz y agua y márcalos como leídos", "Iberdrola", "", Action::Folder, "Luz y agua", true),
            ("Todo lo de Marta Gil, a la carpeta «Obras 2026»", "Marta Gil", "", Action::Folder, "Obras 2026", false),
            ("bloquea a pesado@x.com", "pesado@x.com", "", Action::Junk, "", false),
            ("Manda a correo no deseado lo que tenga oferta o descuento en el asunto", "", "oferta; descuento", Action::Junk, "", false),
            ("Cuando me escriba Luis Gil, mueve el correo a la carpeta Familia", "Luis Gil", "", Action::Folder, "Familia", false),
            ("mueve a la carpeta Luz los correos de Endesa", "Endesa", "", Action::Folder, "Luz", false),
            ("elimina los correos cuyo asunto sea newsletter semanal", "", "newsletter semanal", Action::Trash, "", false),
            ("archiva los correos sobre licitaciones", "", "licitaciones", Action::Archive, "", false),
            ("Deja en la bandeja los correos de mi banco pero márcalos como leídos", "banco", "", Action::Keep, "", true),
            ("correos de Correos a la papelera", "Correos", "", Action::Trash, "", false),
            ("De ana@x.es, luis@x.es: a Proveedores", "ana@x.es, luis@x.es", "", Action::Folder, "Proveedores", false),
            ("Los avisos del Ayuntamiento de Bilbao, a la carpeta Trámites", "Ayuntamiento de Bilbao", "aviso", Action::Folder, "Trámites", false),
        ];
        let mut wrong = Vec::new();
        for (text, from, subject, action, folder, read_too) in cases {
            let found = read(text);
            let wanted = Ok((from.to_string(), subject.to_string(), action, folder.to_string(), read_too));
            if found != wanted {
                wrong.push(format!("{text}\n   {found:?}\n   {wanted:?}"));
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    #[test]
    fn what_is_missing_is_said() {
        assert!(understand("los correos de Ana", &[]).unwrap_err().contains("qué hacer"));
        assert!(understand("archiva", &[]).unwrap_err().contains("a qué correos"));
        assert!(understand("archiva todos los correos", &[]).unwrap_err().contains("a qué correos"));
        assert!(understand("", &[]).is_err());
        assert!(understand("«", &[]).is_err());
    }
}
