use chrono::{Local, NaiveDate, TimeZone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchField {
    Any,
    Sender,
    Recipient,
    Subject,
    Body,
    Attachment,
}

impl SearchField {
    fn fts_column(self) -> Option<&'static str> {
        match self {
            Self::Any => None,
            Self::Sender => Some("sender"),
            Self::Recipient => Some("recipient"),
            Self::Subject => Some("subject"),
            Self::Body => Some("content"),
            Self::Attachment => Some("attachments"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SearchTerm {
    pub field: SearchField,
    pub value: String,
}

/// El usuario escribe palabras o filtros en lenguaje de correo. Solo el programa genera la
/// sintaxis FTS, de modo que comillas, asteriscos y operadores quedan como texto de búsqueda.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MailSearch {
    pub expression: String,
    pub account: Option<String>,
    pub after: Option<i64>,
    pub before: Option<i64>,
    pub attachments: Option<bool>,
    pub terms: Vec<SearchTerm>,
}

impl MailSearch {
    pub fn parse(query: &str) -> Result<Self, String> {
        let mut search = Self::default();
        let mut expressions = Vec::new();
        for token in terms(query)? {
            let (field, value) = token.split_once(':').unwrap_or(("", token.as_str()));
            let search_field = match field.to_lowercase().as_str() {
                "de" => SearchField::Sender,
                "para" => SearchField::Recipient,
                "asunto" => SearchField::Subject,
                "texto" => SearchField::Body,
                "cuenta" => {
                    if value.is_empty() {
                        return Err("Añade un nombre o dirección al filtro de cuenta.".into());
                    }
                    search.account = Some(value.to_lowercase());
                    continue;
                }
                "desde" => {
                    search.after = Some(date_limit(value, false)?);
                    continue;
                }
                "hasta" => {
                    search.before = Some(date_limit(value, true)?);
                    continue;
                }
                "adjunto" => match value.to_lowercase().as_str() {
                    "sí" | "si" | "no" => {
                        search.attachments = Some(!value.eq_ignore_ascii_case("no"));
                        continue;
                    }
                    _ => SearchField::Attachment,
                },
                _ => SearchField::Any,
            };
            let column = search_field.fts_column();
            let value = if column.is_some() { value } else { &token };
            let words: Vec<_> = value
                .split(|ch: char| !ch.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .collect();
            if words.is_empty() && column.is_some() {
                return Err(format!("Escribe un valor para el filtro {field}."));
            }
            if !words.is_empty() {
                let phrase = format!("\"{}\"*", words.join(" "));
                expressions.push(match column {
                    Some(column) => format!("{column} : {phrase}"),
                    None => phrase,
                });
                search.terms.push(SearchTerm {
                    field: search_field,
                    value: value.to_string(),
                });
            }
        }
        search.expression = expressions.join(" AND ");
        Ok(search)
    }

    pub fn is_empty(&self) -> bool {
        self.expression.is_empty()
            && self.account.is_none()
            && self.after.is_none()
            && self.before.is_none()
            && self.attachments.is_none()
    }

    pub fn matches_account(&self, account: &crate::model::MailAccount) -> bool {
        self.account.as_ref().is_none_or(|value| {
            [
                account.id.as_str(),
                account.label().as_str(),
                account.from_address(),
            ]
            .iter()
            .any(|hint| hint.to_lowercase().contains(value))
        })
    }

    pub fn remote(raw: &str, files_only: bool) -> Result<Self, String> {
        if raw.chars().any(char::is_control) || raw.chars().nth(320).is_some() {
            return Err("Escribe una búsqueda de hasta 320 caracteres en una sola línea.".into());
        }
        let mut query = Self::parse(raw)?;
        let by_name = query
            .terms
            .iter()
            .any(|term| term.field == SearchField::Attachment);
        if files_only || by_name {
            if query.attachments == Some(false) {
                return Err("Quita adjunto:no para buscar mensajes con archivos.".into());
            }
            query.attachments = Some(true);
        }
        if query.terms.is_empty()
            && query.after.is_none()
            && query.before.is_none()
            && query.attachments.is_none()
        {
            return Err(
                "Añade texto, una fecha o un filtro de adjuntos para buscar en el servidor.".into(),
            );
        }
        if matches!((query.after, query.before), (Some(after), Some(before)) if after >= before) {
            return Err("La fecha Desde debe ser anterior o igual a Hasta.".into());
        }
        Ok(query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_search_retains_addresses_and_filenames_and_rejects_empty_or_conflicting_queries() {
        let query = MailSearch::remote(
            "cuenta:\"Trabajo Madrid\" asunto:\"Acta anual\" de:ana@example.test adjunto:acta.pdf",
            false,
        )
        .unwrap();
        assert_eq!(query.account.as_deref(), Some("trabajo madrid"));
        assert_eq!(query.attachments, Some(true));
        assert_eq!(
            query.terms,
            [
                SearchTerm {
                    field: SearchField::Subject,
                    value: "Acta anual".into()
                },
                SearchTerm {
                    field: SearchField::Sender,
                    value: "ana@example.test".into()
                },
                SearchTerm {
                    field: SearchField::Attachment,
                    value: "acta.pdf".into()
                },
            ]
        );
        assert!(MailSearch::remote("cuenta:trabajo", false).is_err());
        assert!(MailSearch::remote("adjunto:no", true).is_err());
        assert!(MailSearch::remote("desde:2026-03-15 hasta:2026-03-12", false).is_err());
        assert!(MailSearch::remote("acta\r\n otra línea", false).is_err());
    }
}

fn terms(query: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quoted = false;
    for ch in query.chars() {
        if ch == '"' {
            quoted = !quoted;
        } else if ch.is_whitespace() && !quoted {
            if !token.is_empty() {
                tokens.push(std::mem::take(&mut token));
            }
        } else {
            token.push(ch);
        }
    }
    if quoted {
        return Err("Cierra las comillas para buscar la frase.".into());
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    Ok(tokens)
}

fn date_limit(value: &str, inclusive_day: bool) -> Result<i64, String> {
    let mut day = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| "Usa fechas con formato AAAA-MM-DD.")?;
    if inclusive_day {
        day = day.succ_opt().ok_or("La fecha está fuera de rango.")?;
    }
    // Algunas zonas adelantan el reloj a medianoche. En ese caso se usa el primer minuto válido.
    let midnight = day.and_hms_opt(0, 0, 0).expect("hora válida");
    (0..180)
        .find_map(|minutes| {
            Local
                .from_local_datetime(&(midnight + chrono::Duration::minutes(minutes)))
                .earliest()
                .map(|time| time.timestamp())
        })
        .ok_or_else(|| "No se pudo interpretar la fecha local.".into())
}
