//! Alta rapida en lenguaje natural, en espanol e ingles: «Comida con Ana mañana a las 14 en Bilbao»,
//! «reunión cada lunes 9:00 /trabajo», «tarea llamar al banco el viernes».
//!
//! Es un analizador propio y determinista, sin IA ni red: las mismas palabras dan siempre el mismo
//! resultado, y la vista previa enseña lo entendido antes de crear nada. Recorre las palabras de
//! izquierda a derecha; cada expresion de fecha, hora, repeticion o calendario que reconoce se
//! consume, y con lo que queda se sacan el lugar (tras «en», «at», «in» o «@») y el titulo.
//!
//! Reglas para lo que no se dice:
//! - Sin hora: evento de todo el dia. Sin fecha: hoy, o mañana si la hora ya ha pasado.
//! - Una hora suelta de 1 a 7 sin «am», «pm» ni «de la mañana» se toma por la tarde («a las 5» son
//!   las 17:00), como se habla. Con cero delante («07:00») o con minutos y cero se respeta.
//! - Duracion por defecto, una hora.
//! - «lunes» es el proximo lunes, hoy incluido; «el próximo lunes» o «next monday», nunca hoy.

use chrono::{Datelike, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, Weekday};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryKind {
    #[default]
    Event,
    Task,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frequency {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recurrence {
    pub frequency: Frequency,
    pub interval: u32,
    /// Dias de la semana de una repeticion semanal. Vacio: el dia de la fecha de inicio.
    pub weekdays: Vec<Weekday>,
    /// Ultimo dia en que puede repetirse, incluido.
    pub until: Option<NaiveDate>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuickEntry {
    pub kind: EntryKind,
    pub title: String,
    /// Primer dia.
    pub date: NaiveDate,
    /// Ultimo dia de un evento de todo el dia, incluido. Igual a `date` si dura un dia.
    pub end_date: NaiveDate,
    /// Se ha escrito una fecha (en una tarea, sin ella no tiene vencimiento).
    pub date_given: bool,
    /// Hora de inicio; `None` es todo el dia.
    pub start: Option<NaiveTime>,
    pub duration_minutes: i64,
    pub location: String,
    /// Texto tras «/», para elegir el calendario por su nombre.
    pub calendar: Option<String>,
    pub recurrence: Option<Recurrence>,
}

impl QuickEntry {
    pub fn all_day(&self) -> bool {
        self.start.is_none()
    }

    /// Inicio y fin (excluido), en hora local sin zona.
    pub fn span(&self) -> (NaiveDateTime, NaiveDateTime) {
        match self.start {
            Some(start) => {
                let from = self.date.and_time(start);
                (from, from + Duration::minutes(self.duration_minutes.max(1)))
            }
            None => (
                self.date.and_time(NaiveTime::MIN),
                (self.end_date.max(self.date) + Duration::days(1)).and_time(NaiveTime::MIN),
            ),
        }
    }
}

const DEFAULT_MINUTES: i64 = 60;

/// Lee el texto. `now` es la hora local del equipo, para resolver «mañana» o «a las 9».
pub fn parse(text: &str, now: NaiveDateTime) -> QuickEntry {
    let tokens = tokenize(text);
    let mut parser = Parser { tokens, today: now.date(), now: now.time(), found: Found::default() };
    parser.run();
    parser.finish()
}

// ---------- Palabras ----------

#[derive(Clone, Debug)]
struct Token {
    raw: String,
    /// En minusculas, sin tildes ni puntuacion final.
    norm: String,
    /// Iba seguida de una coma: «lunes, miércoles».
    comma: bool,
    used: bool,
}

fn tokenize(text: &str) -> Vec<Token> {
    text.split_whitespace()
        .filter_map(|piece| {
            let comma = piece.ends_with(',');
            let raw = piece.trim_end_matches([',', ';']).to_string();
            let mut norm = fold(&raw);
            if !matches!(norm.as_str(), "a.m." | "p.m.") {
                norm = norm.trim_end_matches(['.', '!', '?']).to_string();
            }
            norm = norm.trim_start_matches(['¡', '¿', '(']).trim_end_matches(')').to_string();
            (!raw.is_empty()).then_some(Token { raw, norm, comma, used: false })
        })
        .collect()
}

/// Minusculas sin tildes, para comparar palabras.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|ch| match ch {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

fn weekday_of(word: &str) -> Option<Weekday> {
    Some(match word {
        "lunes" | "lun" | "monday" | "mon" | "mondays" => Weekday::Mon,
        "martes" | "tuesday" | "tue" | "tues" | "tuesdays" => Weekday::Tue,
        "miercoles" | "mie" | "wednesday" | "wed" | "wednesdays" => Weekday::Wed,
        "jueves" | "jue" | "thursday" | "thu" | "thur" | "thurs" | "thursdays" => Weekday::Thu,
        "viernes" | "vie" | "friday" | "fri" | "fridays" => Weekday::Fri,
        "sabado" | "sab" | "sabados" | "saturday" | "sat" | "saturdays" => Weekday::Sat,
        "domingo" | "dom" | "domingos" | "sunday" | "sundays" => Weekday::Sun,
        _ => return None,
    })
}

/// Plurales que ya implican repeticion: «mondays», «sábados».
fn is_plural_weekday(word: &str) -> bool {
    word.ends_with("days") || matches!(word, "sabados" | "domingos")
}

fn month_of(word: &str) -> Option<u32> {
    Some(match word {
        "enero" | "ene" | "january" | "jan" => 1,
        "febrero" | "feb" | "february" => 2,
        "marzo" | "mar" | "march" => 3,
        "abril" | "abr" | "april" | "apr" => 4,
        "mayo" | "may" => 5,
        "junio" | "jun" | "june" => 6,
        "julio" | "jul" | "july" => 7,
        "agosto" | "ago" | "august" | "aug" => 8,
        "septiembre" | "setiembre" | "sep" | "sept" | "september" => 9,
        "octubre" | "oct" | "october" => 10,
        "noviembre" | "nov" | "november" => 11,
        "diciembre" | "dic" | "december" | "dec" => 12,
        _ => return None,
    })
}

/// Numero escrito con cifras o con palabras (hasta doce).
fn number_of(word: &str) -> Option<u32> {
    if let Ok(value) = word.parse::<u32>() {
        return Some(value);
    }
    Some(match word {
        "un" | "uno" | "una" | "one" | "a" | "an" => 1,
        "dos" | "two" => 2,
        "tres" | "three" => 3,
        "cuatro" | "four" => 4,
        "cinco" | "five" => 5,
        "seis" | "six" => 6,
        "siete" | "seven" => 7,
        "ocho" | "eight" => 8,
        "nueve" | "nine" => 9,
        "diez" | "ten" => 10,
        "once" | "eleven" => 11,
        "doce" | "twelve" => 12,
        _ => return None,
    })
}

/// «15», «15th», «1st», «15º».
fn day_number(word: &str) -> Option<u32> {
    let digits = word.trim_end_matches(['º', 'ª']);
    let digits = ["st", "nd", "rd", "th"].iter().find_map(|suffix| digits.strip_suffix(suffix)).unwrap_or(digits);
    digits.parse::<u32>().ok().filter(|day| (1..=31).contains(day))
}

const TASK_WORDS: [&str; 10] =
    ["tarea", "tarea:", "task", "task:", "todo", "todo:", "recordar", "recordatorio", "recordatorio:", "reminder"];

/// Palabras que unen y que no deben quedarse colgando al final del titulo.
const DANGLING: [&str; 20] = [
    "el", "la", "los", "las", "a", "al", "at", "on", "de", "del", "para", "for", "the", "y", "and", "en", "in", "-",
    "–", "@",
];

// ---------- Horas ----------

#[derive(Clone, Copy, Debug)]
struct Clock {
    hour: u32,
    minute: u32,
    /// `Some(true)` pm, `Some(false)` am.
    meridiem: Option<bool>,
    /// «07:00»: la hora se respeta tal cual.
    literal: bool,
}

impl Clock {
    fn minutes(self) -> Option<u32> {
        let mut hour = self.hour;
        match self.meridiem {
            Some(true) if hour < 12 => hour += 12,
            Some(false) if hour == 12 => hour = 0,
            None if !self.literal && (1..=7).contains(&hour) => hour += 12,
            _ => {}
        }
        (hour < 24 && self.minute < 60).then_some(hour * 60 + self.minute)
    }
}

/// «14», «14:30», «9.30», «14h», «14h30», «2pm», «2:30pm», «9a.m.». `bare` dice si un numero sin
/// mas vale como hora (tras «a las» o «at» si; suelto no, para no confundirlo con un dia).
fn parse_clock(word: &str, bare: bool) -> Option<Clock> {
    let (body, meridiem) = if let Some(body) = word.strip_suffix("p.m.").or_else(|| word.strip_suffix("pm")) {
        (body, Some(true))
    } else if let Some(body) = word.strip_suffix("a.m.").or_else(|| word.strip_suffix("am")) {
        (body, Some(false))
    } else {
        (word, None)
    };
    let (body, suffix_h) = match body.strip_suffix('h') {
        Some(rest) => (rest, true),
        None => (body, false),
    };
    let separator = body.find([':', '.', 'h']);
    let (hours, minutes) = match separator {
        Some(at) => (&body[..at], &body[at + 1..]),
        None => (body, ""),
    };
    if hours.is_empty() || hours.len() > 2 || !hours.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    if !minutes.is_empty() && (minutes.len() != 2 || !minutes.chars().all(|ch| ch.is_ascii_digit())) {
        return None;
    }
    // «9.30» solo tras «a las»: suelto podria ser una cifra cualquiera.
    if separator.is_some_and(|at| &body[at..=at] == ".") && !bare {
        return None;
    }
    let explicit = meridiem.is_some() || suffix_h || separator.is_some();
    if !explicit && !bare {
        return None;
    }
    let hour: u32 = hours.parse().ok()?;
    let minute: u32 = if minutes.is_empty() { 0 } else { minutes.parse().ok()? };
    if hour > 24 || minute > 59 || (meridiem.is_some() && !(1..=12).contains(&hour)) {
        return None;
    }
    let literal = hours.starts_with('0') || hour >= 13 || hour == 0;
    Some(Clock { hour: hour % 24, minute, meridiem, literal })
}

// ---------- Analisis ----------

#[derive(Default)]
struct Found {
    kind: EntryKind,
    date: Option<NaiveDate>,
    end_date: Option<NaiveDate>,
    until: Option<NaiveDate>,
    start: Option<u32>,
    end: Option<u32>,
    duration: Option<u32>,
    /// «por la tarde» sin hora: la hora tipica de esa parte del dia.
    part_of_day: Option<u32>,
    all_day: bool,
    recurrence: Option<(Frequency, u32, Vec<Weekday>)>,
    calendar: Option<String>,
}

struct Parser {
    tokens: Vec<Token>,
    today: NaiveDate,
    now: NaiveTime,
    found: Found,
}

impl Parser {
    fn word(&self, index: usize) -> &str {
        self.tokens.get(index).map_or("", |token| token.norm.as_str())
    }

    fn is(&self, index: usize, words: &[&str]) -> bool {
        words.contains(&self.word(index))
    }

    fn consume(&mut self, from: usize, count: usize) {
        for token in self.tokens.iter_mut().skip(from).take(count) {
            token.used = true;
        }
    }

    fn run(&mut self) {
        // «Todo el día...» no es una tarea.
        if self.is(0, &TASK_WORDS) && !(self.word(0) == "todo" && self.word(1) == "el") {
            self.found.kind = EntryKind::Task;
            let mut count = 1;
            // «remind me to», «recordar que».
            if self.word(1) == "me" && self.word(2) == "to" {
                count = 3;
            } else if self.word(1) == "que" {
                count = 2;
            }
            self.consume(0, count);
        } else if self.word(0) == "recuerdame" || (self.word(0) == "remind" && self.word(1) == "me") {
            self.found.kind = EntryKind::Task;
            let count = match (self.word(0), self.word(2)) {
                ("remind", "to") => 3,
                ("remind", _) => 2,
                (_, _) if self.word(1) == "que" => 2,
                _ => 1,
            };
            self.consume(0, count);
        }
        let mut index = 0;
        while index < self.tokens.len() {
            if self.tokens[index].used {
                index += 1;
                continue;
            }
            let count = self.match_at(index);
            if count > 0 {
                self.consume(index, count);
                index += count;
            } else {
                index += 1;
            }
        }
    }

    /// Prueba cada expresion en esa posicion y devuelve cuantas palabras ha usado.
    fn match_at(&mut self, i: usize) -> usize {
        let raw = self.tokens[i].raw.clone();
        if let Some(name) = raw.strip_prefix('/').filter(|name| !name.is_empty()) {
            self.found.calendar = Some(name.to_string());
            return 1;
        }
        if let Some(count) = self.all_day_at(i) {
            self.found.all_day = true;
            return count;
        }
        if let Some(count) = self.recurrence_at(i) {
            return count;
        }
        if let Some(count) = self.until_at(i) {
            return count;
        }
        if let Some(count) = self.date_range_at(i) {
            return count;
        }
        if let Some((date, count)) = self.date_at(i) {
            if self.found.date.is_none() {
                self.found.date = Some(date);
            }
            return count;
        }
        if let Some(count) = self.duration_at(i) {
            return count;
        }
        if let Some(count) = self.time_at(i) {
            return count;
        }
        0
    }

    fn all_day_at(&self, i: usize) -> Option<usize> {
        match (self.word(i), self.word(i + 1), self.word(i + 2)) {
            ("todo", "el", "dia") => Some(3),
            ("all", "day", _) => Some(2),
            ("all-day" | "allday", _, _) => Some(1),
            _ => None,
        }
    }

    // ----- Repeticion -----

    fn recurrence_at(&mut self, i: usize) -> Option<usize> {
        let w0 = self.word(i).to_string();
        // Palabras sueltas: «diario», «weekly»...
        let single = match w0.as_str() {
            "diario" | "diaria" | "diariamente" | "daily" => Some(Frequency::Daily),
            "semanal" | "semanalmente" | "weekly" => Some(Frequency::Weekly),
            "mensual" | "mensualmente" | "monthly" => Some(Frequency::Monthly),
            "anual" | "anualmente" | "yearly" | "annually" => Some(Frequency::Yearly),
            _ => None,
        };
        if let Some(frequency) = single {
            self.found.recurrence = Some((frequency, 1, Vec::new()));
            return Some(1);
        }
        // Laborables.
        let workdays = vec![Weekday::Mon, Weekday::Tue, Weekday::Wed, Weekday::Thu, Weekday::Fri];
        let laborables = match (w0.as_str(), self.word(i + 1), self.word(i + 2), self.word(i + 3)) {
            ("entre", "semana", _, _) => Some(2),
            ("de", "lunes", "a", "viernes") => Some(4),
            ("every" | "cada", "weekday" | "laborable", _, _) => Some(2),
            ("weekdays" | "laborables", _, _, _) => Some(1),
            ("todos", "los", "dias", "laborables") => Some(4),
            ("cada", "dia", "laborable", _) => Some(3),
            _ => None,
        };
        if let Some(count) = laborables {
            self.found.recurrence = Some((Frequency::Weekly, 1, workdays));
            return Some(count);
        }
        // «todos los días», «todas las semanas».
        if matches!(w0.as_str(), "todos" | "todas") && matches!(self.word(i + 1), "los" | "las") {
            let frequency = match self.word(i + 2) {
                "dias" => Some(Frequency::Daily),
                "semanas" => Some(Frequency::Weekly),
                "meses" => Some(Frequency::Monthly),
                "anos" => Some(Frequency::Yearly),
                _ => None,
            };
            if let Some(frequency) = frequency {
                self.found.recurrence = Some((frequency, 1, Vec::new()));
                return Some(3);
            }
            if let Some((days, count)) = self.weekday_list(i + 2) {
                self.found.recurrence = Some((Frequency::Weekly, 1, days));
                return Some(2 + count);
            }
        }
        if matches!(w0.as_str(), "cada" | "every") {
            // «cada 2 semanas», «every other week», «cada día».
            let (interval, skip) = match self.word(i + 1) {
                "other" => (2, 1),
                word => match number_of(word).filter(|_| !matches!(word, "a" | "an" | "un" | "una")) {
                    Some(value) if value > 0 && self.unit_of(i + 2).is_some() => (value, 1),
                    _ => (1, 0),
                },
            };
            if let Some(frequency) = self.unit_of(i + 1 + skip) {
                self.found.recurrence = Some((frequency, interval, Vec::new()));
                return Some(2 + skip);
            }
            if let Some((days, count)) = self.weekday_list(i + 1) {
                self.found.recurrence = Some((Frequency::Weekly, 1, days));
                return Some(1 + count);
            }
        }
        // «los lunes» (en español el plural repite), «mondays».
        if w0 == "los" && self.word(i + 1) != "dias" {
            if let Some((days, count)) = self.weekday_list(i + 1) {
                self.found.recurrence = Some((Frequency::Weekly, 1, days));
                return Some(1 + count);
            }
        }
        let on = usize::from(w0 == "on");
        if is_plural_weekday(self.word(i + on)) && weekday_of(self.word(i + on)).is_some() {
            if let Some((days, count)) = self.weekday_list(i + on) {
                self.found.recurrence = Some((Frequency::Weekly, 1, days));
                return Some(on + count);
            }
        }
        None
    }

    fn unit_of(&self, i: usize) -> Option<Frequency> {
        Some(match self.word(i) {
            "dia" | "dias" | "day" | "days" => Frequency::Daily,
            "semana" | "semanas" | "week" | "weeks" => Frequency::Weekly,
            "mes" | "meses" | "month" | "months" => Frequency::Monthly,
            "ano" | "anos" | "year" | "years" => Frequency::Yearly,
            _ => return None,
        })
    }

    /// «lunes», «lunes y miércoles», «mon, wed and fri».
    fn weekday_list(&self, i: usize) -> Option<(Vec<Weekday>, usize)> {
        let mut days = vec![weekday_of(self.word(i))?];
        let mut count = 1;
        loop {
            let joined = matches!(self.word(i + count), "y" | "e" | "and" | "&" | ",");
            let next = if joined { i + count + 1 } else { i + count };
            // Una coma se queda pegada a la palabra: «lunes, miércoles».
            let comma = self.tokens.get(i + count - 1).is_some_and(|token| token.comma);
            match weekday_of(self.word(next)) {
                Some(day) if joined || comma => {
                    if !days.contains(&day) {
                        days.push(day);
                    }
                    count = next - i + 1;
                }
                _ => break,
            }
        }
        Some((days, count))
    }

    // ----- Fechas -----

    /// «hasta el viernes», «until may 5»: fin de la repeticion o ultimo dia.
    fn until_at(&mut self, i: usize) -> Option<usize> {
        if !self.is(i, &["hasta", "until", "till", "through"]) {
            return None;
        }
        // «hasta las 12» es una hora, no una fecha.
        if self.is(i + 1, &["las", "la"]) {
            return None;
        }
        let (date, count) = self.date_at(i + 1)?;
        self.found.until = Some(date);
        Some(1 + count)
    }

    /// «del 3 al 5 de mayo», «from may 3 to may 5».
    fn date_range_at(&mut self, i: usize) -> Option<usize> {
        if !self.is(i, &["del", "from"]) {
            return None;
        }
        let first_day = day_number(self.word(i + 1));
        let link = self.word(i + 2);
        if let Some(first_day) = first_day
            && matches!(link, "al" | "to" | "-")
        {
            let (last, count) = self.date_at(i + 3)?;
            let first = NaiveDate::from_ymd_opt(last.year(), last.month(), first_day)?;
            let first = if first > last { first.checked_sub_months(Months::new(1))? } else { first };
            self.found.date = Some(first);
            self.found.end_date = Some(last);
            self.found.all_day = true;
            return Some(3 + count);
        }
        let (first, count) = self.date_at(i + 1)?;
        if !self.is(i + 1 + count, &["al", "to", "-", "until", "hasta"]) {
            return None;
        }
        let (last, more) = self.date_at(i + 2 + count)?;
        self.found.date = Some(first);
        self.found.end_date = Some(last.max(first));
        self.found.all_day = true;
        Some(2 + count + more)
    }

    /// Una fecha en esa posicion y las palabras que ocupa.
    fn date_at(&self, i: usize) -> Option<(NaiveDate, usize)> {
        let today = self.today;
        let (w0, w1, w2) = (self.word(i), self.word(i + 1), self.word(i + 2));
        match (w0, w1, w2) {
            ("pasado", "manana", _) => return Some((today + Duration::days(2), 2)),
            ("day", "after", "tomorrow") => return Some((today + Duration::days(2), 3)),
            ("the", "day", "after") if self.word(i + 3) == "tomorrow" => return Some((today + Duration::days(2), 4)),
            ("hoy" | "today", _, _) => return Some((today, 1)),
            ("tomorrow", _, _) => return Some((today + Duration::days(1), 1)),
            // «mañana» es tambien «la mañana»: aqui solo llega cuando no la precede «la» o «por la».
            ("manana", _, _) => return Some((today + Duration::days(1), 1)),
            ("ayer" | "yesterday", _, _) => return Some((today - Duration::days(1), 1)),
            ("la" | "esta", "semana", "que") if self.word(i + 3) == "viene" => return Some((next_monday(today), 4)),
            ("la", "proxima" | "siguiente", "semana") => return Some((next_monday(today), 3)),
            ("proxima" | "siguiente", "semana", _) => return Some((next_monday(today), 2)),
            ("next", "week", _) => return Some((next_monday(today), 2)),
            ("el", "mes", "que") if self.word(i + 3) == "viene" => return Some((first_of_next_month(today), 4)),
            ("el", "proximo" | "siguiente", "mes") => return Some((first_of_next_month(today), 3)),
            ("proximo" | "siguiente", "mes", _) => return Some((first_of_next_month(today), 2)),
            ("next", "month", _) => return Some((first_of_next_month(today), 2)),
            ("este" | "el", "fin", "de") if self.word(i + 3) == "semana" => {
                return Some((upcoming(today, Weekday::Sat, false), 4));
            }
            ("this" | "the", "weekend", _) => return Some((upcoming(today, Weekday::Sat, false), 2)),
            ("weekend", _, _) => return Some((upcoming(today, Weekday::Sat, false), 1)),
            ("next", "weekend", _) => return Some((upcoming(today, Weekday::Sat, true) + Duration::days(7), 2)),
            _ => {}
        }
        // «en 3 días», «dentro de 2 semanas», «in 3 days».
        let offset_at = match (w0, w1) {
            ("dentro", "de") => Some(2),
            ("en" | "in", _) => Some(1),
            _ => None,
        };
        if let Some(skip) = offset_at
            && let Some(amount) = number_of(self.word(i + skip)).filter(|_| !matches!(self.word(i + skip), "a" | "an"))
        {
            let date = match self.word(i + skip + 1) {
                "dia" | "dias" | "day" | "days" => Some(today + Duration::days(amount as i64)),
                "semana" | "semanas" | "week" | "weeks" => Some(today + Duration::weeks(amount as i64)),
                "mes" | "meses" | "month" | "months" => today.checked_add_months(Months::new(amount)),
                _ => None,
            };
            if let Some(date) = date {
                return Some((date, skip + 2));
            }
        }
        // «en marzo», «in march»: el dia 1 de ese mes.
        if matches!(w0, "en" | "in")
            && let Some(month) = month_of(w1).filter(|_| w1 != "mar")
        {
            return Some((month_start(today, month), 2));
        }
        // Dia de la semana, con «el», «este», «el próximo», «next», «on», «que viene».
        let mut skip = 0;
        let mut strict = false;
        loop {
            match self.word(i + skip) {
                "el" | "este" | "esta" | "on" | "this" | "the" => skip += 1,
                "proximo" | "proxima" | "siguiente" | "next" => {
                    strict = true;
                    skip += 1;
                }
                _ => break,
            }
            if skip > 3 {
                break;
            }
        }
        if let Some(day) = weekday_of(self.word(i + skip)).filter(|_| !is_plural_weekday(self.word(i + skip))) {
            let mut count = skip + 1;
            if self.word(i + count) == "que" && self.word(i + count + 1) == "viene" {
                strict = true;
                count += 2;
            }
            return Some((upcoming(today, day, strict), count));
        }
        // Fechas con numeros: se salta un «el», «el día», «on», «on the».
        let mut skip = 0;
        while skip < 3 && self.is(i + skip, &["el", "on", "the", "dia"]) {
            skip += 1;
        }
        let at = i + skip;
        let (d0, d1, d2) = (self.word(at), self.word(at + 1), self.word(at + 2));
        // ISO: 2027-03-15.
        if let Ok(date) = NaiveDate::parse_from_str(d0, "%Y-%m-%d") {
            return Some((date, skip + 1));
        }
        // 15/3, 15/03/2027, 15-3.
        if let Some(date) = numeric_date(d0, today) {
            return Some((date, skip + 1));
        }
        // 15 de marzo [de 2027], 15 marzo, 15th of march.
        if let Some(day) = day_number(d0) {
            let (month_word, month_at) = if matches!(d1, "de" | "of") { (d2, at + 2) } else { (d1, at + 1) };
            if let Some(month) = month_of(month_word) {
                let (year, extra) = self.year_after(month_at + 1);
                let date = dated(today, day, month, year)?;
                return Some((date, month_at - i + 1 + extra));
            }
            // «el 15», «el día 15», «on the 15th»: dia del mes, este o el siguiente.
            if skip > 0 && !self.is(at + 1, &[":", "h", "horas"]) && parse_clock(d1, false).is_none() {
                let ordinal = d0 != day.to_string();
                if self.word(i) == "el" || ordinal || self.word(i + skip - 1) == "dia" {
                    return Some((day_of_month(today, day)?, skip + 1));
                }
            }
        }
        // march 15[,] [2027].
        if let Some(month) = month_of(d0).filter(|_| d0 != "mar")
            && let Some(day) = day_number(d1)
        {
            let (year, extra) = self.year_after(at + 2);
            let date = dated(today, day, month, year)?;
            return Some((date, skip + 2 + extra));
        }
        None
    }

    /// «de 2027», «2027» o nada.
    fn year_after(&self, i: usize) -> (Option<i32>, usize) {
        let year = |word: &str| word.parse::<i32>().ok().filter(|year| (2000..2100).contains(year));
        if matches!(self.word(i), "de" | "del")
            && let Some(value) = year(self.word(i + 1))
        {
            return (Some(value), 2);
        }
        match year(self.word(i)) {
            Some(value) => (Some(value), 1),
            None => (None, 0),
        }
    }

    // ----- Horas -----

    /// «durante 2 horas», «for 30 minutes», «durante hora y media».
    fn duration_at(&mut self, i: usize) -> Option<usize> {
        if !self.is(i, &["durante", "for"]) {
            return None;
        }
        let (w1, w2, w3, w4) = (self.word(i + 1), self.word(i + 2), self.word(i + 3), self.word(i + 4));
        let (minutes, count) = match (w1, w2, w3, w4) {
            ("media", "hora", _, _) => (30, 3),
            ("half", "an", "hour", _) => (30, 4),
            ("hora", "y", "media", _) => (90, 4),
            ("una", "hora", "y", "media") | ("an", "hour", "and", "a") if w4 == "media" || self.word(i + 5) == "half" => {
                (90, if w4 == "media" { 5 } else { 6 })
            }
            _ => {
                if let Some(minutes) = compact_duration(w1) {
                    (minutes, 2)
                } else {
                    let amount = number_of(w1)?;
                    let per = match w2 {
                        "hora" | "horas" | "h" | "hour" | "hours" | "hr" | "hrs" => 60,
                        "minuto" | "minutos" | "min" | "mins" | "minute" | "minutes" => 1,
                        _ => return None,
                    };
                    let mut minutes = amount * per;
                    let mut count = 3;
                    if per == 60 && matches!(w3, "y" | "and") && matches!(w4, "media" | "half") {
                        minutes += 30;
                        count = 5;
                    }
                    (minutes, count)
                }
            }
        };
        (minutes > 0 && minutes <= 24 * 60 * 14).then(|| {
            self.found.duration = Some(minutes);
            count
        })
    }

    fn time_at(&mut self, i: usize) -> Option<usize> {
        let w0 = self.word(i).to_string();
        // Partes del dia sin hora.
        let part = match (w0.as_str(), self.word(i + 1), self.word(i + 2)) {
            ("esta", "manana", _) => Some((9 * 60, 2, true)),
            ("esta", "tarde", _) => Some((16 * 60, 2, true)),
            ("esta", "noche", _) => Some((20 * 60, 2, true)),
            ("tonight", _, _) => Some((20 * 60, 1, true)),
            ("por" | "de", "la", "manana") => Some((9 * 60, 3, false)),
            ("por" | "de", "la", "tarde") => Some((16 * 60, 3, false)),
            ("por" | "de", "la", "noche") => Some((20 * 60, 3, false)),
            ("in", "the", "morning") => Some((9 * 60, 3, false)),
            ("in", "the", "afternoon") => Some((16 * 60, 3, false)),
            ("in", "the", "evening") => Some((19 * 60, 3, false)),
            ("al" | "a", "mediodia", _) => Some((12 * 60, 2, false)),
            ("mediodia" | "noon" | "midday", _, _) => Some((12 * 60, 1, false)),
            ("at", "noon", _) => Some((12 * 60, 2, false)),
            ("a", "medianoche", _) => Some((0, 2, false)),
            ("at", "midnight", _) => Some((0, 2, false)),
            ("medianoche" | "midnight", _, _) => Some((0, 1, false)),
            _ => None,
        };
        if let Some((minutes, count, today)) = part {
            if matches!(w0.as_str(), "mediodia" | "noon" | "midday" | "medianoche" | "midnight" | "al" | "a" | "at") {
                self.found.start.get_or_insert(minutes);
            } else {
                self.found.part_of_day = Some(minutes);
            }
            if today && self.found.date.is_none() {
                self.found.date = Some(self.today);
            }
            return Some(count);
        }
        // «de 10 a 12», «from 9 to 11am», «entre las 10 y las 12».
        let range_start = match (w0.as_str(), self.word(i + 1)) {
            ("de" | "desde", "las" | "la") => Some(2),
            ("de" | "from" | "desde", _) => Some(1),
            ("entre" | "between", "las" | "la") => Some(2),
            ("entre" | "between", _) => Some(1),
            _ => None,
        };
        if let Some(skip) = range_start
            && let Some((first, used)) = self.clock_at(i + skip, true)
        {
            let link = i + skip + used;
            let to = match (self.word(link), self.word(link + 1)) {
                ("a" | "y" | "hasta", "las" | "la") => Some(2),
                ("a" | "to" | "-" | "–" | "until" | "till" | "and" | "y" | "hasta", _) => Some(1),
                _ => None,
            };
            if let Some(to) = to
                && let Some((last, more)) = self.clock_at(link + to, true)
            {
                let (start, end) = range_minutes(first, last)?;
                self.set_time(start, Some(end));
                return Some(link + to + more - i);
            }
        }
        // «a las 14», «at 2pm», «@ 9», «sobre las 10».
        let lead = match (w0.as_str(), self.word(i + 1)) {
            ("a" | "sobre" | "hacia" | "desde", "las" | "la") => Some(2),
            ("at" | "@" | "around" | "by", _) => Some(1),
            _ => None,
        };
        if let Some(skip) = lead
            && let Some((clock, used)) = self.clock_at(i + skip, true)
        {
            let mut count = skip + used;
            let mut end = None;
            // «a las 10 - 12», «at 10 to 11».
            if matches!(self.word(i + count), "-" | "–" | "to" | "hasta")
                && let Some((last, more)) = self.clock_at(i + count + 1, true)
            {
                let (_, finish) = range_minutes(clock, last)?;
                end = Some(finish);
                count += 1 + more;
            }
            let start = clock.minutes()?;
            self.set_time(start, end.filter(|end| *end != start));
            return Some(count);
        }
        // Hora suelta solo si es inequivoca: «9:00», «14h», «2pm», «10:00-11:30».
        if let Some((first, rest)) = w0.split_once(['-', '–'])
            && let (Some(a), Some(b)) = (parse_clock(first, true), parse_clock(rest, true))
            && (parse_clock(first, false).is_some() || parse_clock(rest, false).is_some())
        {
            let (start, end) = range_minutes(a, b)?;
            self.set_time(start, Some(end));
            return Some(1);
        }
        if let Some((clock, used)) = self.clock_at(i, false) {
            let mut count = used;
            let mut end = None;
            if matches!(self.word(i + count), "-" | "–" | "a" | "to" | "hasta")
                && let Some((last, more)) = self.clock_at(i + count + 1, true)
            {
                let (_, finish) = range_minutes(clock, last)?;
                end = Some(finish);
                count += 1 + more;
            }
            self.set_time(clock.minutes()?, end);
            return Some(count);
        }
        None
    }

    fn set_time(&mut self, start: u32, end: Option<u32>) {
        if self.found.start.is_none() {
            self.found.start = Some(start);
            self.found.end = end;
        }
    }

    /// Una hora y lo que la acompaña: «9», «9:30», «9 pm», «9 y media», «9 de la noche».
    fn clock_at(&self, i: usize, bare: bool) -> Option<(Clock, usize)> {
        let word = self.word(i);
        let mut clock = match parse_clock(word, bare) {
            Some(clock) => clock,
            None if bare => {
                let hour = number_of(word).filter(|hour| (1..=12).contains(hour) && !matches!(word, "a" | "an"))?;
                Clock { hour, minute: 0, meridiem: None, literal: false }
            }
            None => return None,
        };
        let mut count = 1;
        match self.word(i + 1) {
            "am" | "a.m." if clock.meridiem.is_none() => {
                clock.meridiem = Some(false);
                count += 1;
            }
            "pm" | "p.m." if clock.meridiem.is_none() => {
                clock.meridiem = Some(true);
                count += 1;
            }
            "h" | "horas" | "hrs" if !bare || clock.minute == 0 => count += 1,
            _ => {}
        }
        // «y media», «y cuarto», «menos cuarto».
        match (self.word(i + count), self.word(i + count + 1)) {
            ("y", "media") if clock.minute == 0 => {
                clock.minute = 30;
                count += 2;
            }
            ("y", "cuarto") if clock.minute == 0 => {
                clock.minute = 15;
                count += 2;
            }
            ("menos", "cuarto") if clock.minute == 0 && clock.hour > 0 => {
                clock.hour -= 1;
                clock.minute = 45;
                count += 2;
            }
            _ => {}
        }
        // «de la mañana», «de la tarde», «de la noche», «de la madrugada».
        if self.word(i + count) == "de" && self.word(i + count + 1) == "la" && clock.meridiem.is_none() {
            let pm = match self.word(i + count + 2) {
                "manana" | "madrugada" => Some(false),
                "tarde" => Some(true),
                "noche" => Some(!(clock.hour == 12 || clock.hour <= 4)),
                _ => None,
            };
            if let Some(pm) = pm {
                clock.meridiem = Some(pm);
                if clock.hour == 12 && !pm {
                    clock.hour = 12;
                }
                count += 3;
            }
        }
        if matches!(self.word(i + count), "in") && self.word(i + count + 1) == "the" {
            let pm = match self.word(i + count + 2) {
                "morning" => Some(false),
                "afternoon" | "evening" => Some(true),
                _ => None,
            };
            if let Some(pm) = pm {
                clock.meridiem = Some(pm);
                count += 3;
            }
        }
        Some((clock, count))
    }

    // ----- Resultado -----

    fn finish(mut self) -> QuickEntry {
        let today = self.today;
        let found = std::mem::take(&mut self.found);
        let location = self.take_location();
        let title = self.title();
        let start_minutes = if found.all_day { None } else { found.start.or(found.part_of_day) };
        let start = start_minutes.and_then(|minutes| NaiveTime::from_hms_opt(minutes / 60, minutes % 60, 0));
        let duration = match (found.start, found.end) {
            (Some(start), Some(end)) if end > start => (end - start) as i64,
            (Some(start), Some(end)) => (end + 24 * 60 - start) as i64,
            _ => found.duration.map_or(DEFAULT_MINUTES, i64::from),
        };
        let date_given = found.date.is_some();
        let recurrence = found.recurrence.map(|(frequency, interval, weekdays)| Recurrence {
            frequency,
            interval: interval.max(1),
            weekdays,
            until: found.until,
        });
        let mut date = match (found.date, &recurrence) {
            (Some(date), _) => date,
            // «cada lunes» empieza el primer lunes que llegue.
            (None, Some(rule)) if !rule.weekdays.is_empty() => {
                (0..7).map(|offset| today + Duration::days(offset)).find(|day| rule.weekdays.contains(&day.weekday())).unwrap_or(today)
            }
            _ => today,
        };
        // Sin fecha y con una hora que ya ha pasado: mañana (o la siguiente repeticion).
        if !date_given
            && date == today
            && let Some(start) = start
            && start <= self.now
        {
            date = match &recurrence {
                Some(rule) if !rule.weekdays.is_empty() => (1..=7)
                    .map(|offset| today + Duration::days(offset))
                    .find(|day| rule.weekdays.contains(&day.weekday()))
                    .unwrap_or(today + Duration::days(1)),
                _ => today + Duration::days(1),
            };
        }
        // «el lunes hasta el miércoles»: el miércoles de despues del lunes.
        let mut until_day = found.until;
        if let Some(until) = until_day
            && until < date
            && (date - until).num_days() < 7
        {
            until_day = Some(until + Duration::days(7));
        }
        let recurrence = recurrence.map(|rule| Recurrence { until: until_day, ..rule });
        let mut end_date = found.end_date.unwrap_or(date).max(date);
        // «hasta el viernes» sin repeticion: un evento de varios dias.
        if recurrence.is_none()
            && let Some(until) = until_day
            && until > date
        {
            end_date = until;
        }
        let start = if end_date > date && found.start.is_none() { None } else { start };
        QuickEntry {
            kind: found.kind,
            title,
            date,
            end_date: if start.is_some() { date } else { end_date },
            date_given: date_given || found.end_date.is_some(),
            start,
            duration_minutes: duration,
            location,
            calendar: found.calendar,
            recurrence,
        }
    }

    /// Lo que va tras «en», «at», «in» o «@» hasta la siguiente expresion reconocida.
    fn take_location(&mut self) -> String {
        for index in 1..self.tokens.len() {
            let token = &self.tokens[index];
            if token.used {
                continue;
            }
            // «@Bilbao» pegado.
            if let Some(place) = token.raw.strip_prefix('@').filter(|place| !place.is_empty()) {
                let place = place.to_string();
                self.tokens[index].used = true;
                return place;
            }
            if !matches!(token.norm.as_str(), "en" | "at" | "in" | "@") {
                continue;
            }
            let run: Vec<usize> = (index + 1..self.tokens.len()).take_while(|at| !self.tokens[*at].used).collect();
            if run.is_empty() {
                continue;
            }
            let place = run.iter().map(|at| self.tokens[*at].raw.as_str()).collect::<Vec<_>>().join(" ");
            self.tokens[index].used = true;
            for at in run {
                self.tokens[at].used = true;
            }
            return place.trim_matches(|ch: char| ch == ',' || ch == '.').to_string();
        }
        String::new()
    }

    fn title(&self) -> String {
        let mut words: Vec<&Token> = self.tokens.iter().filter(|token| !token.used).collect();
        while words.last().is_some_and(|token| DANGLING.contains(&token.norm.as_str())) {
            words.pop();
        }
        while words.first().is_some_and(|token| matches!(token.norm.as_str(), "-" | "–" | ":" | "@")) {
            words.remove(0);
        }
        let text = words.iter().map(|token| token.raw.as_str()).collect::<Vec<_>>().join(" ");
        let text = text.trim_matches(|ch: char| ch == ',' || ch == ':' || ch.is_whitespace());
        let mut chars = text.chars();
        chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
    }
}

/// «1h», «90min», «1h30», «2hrs».
fn compact_duration(word: &str) -> Option<u32> {
    if let Some((hours, rest)) = word.split_once('h') {
        let hours: u32 = hours.parse().ok()?;
        let rest = rest.trim_start_matches("rs").trim_start_matches('r');
        let minutes: u32 = if rest.is_empty() { 0 } else { rest.trim_end_matches("min").parse().ok()? };
        return Some(hours * 60 + minutes);
    }
    let digits = word.strip_suffix("mins").or_else(|| word.strip_suffix("min"))?;
    digits.parse().ok()
}

/// Inicio y fin de un rango. «de 10 a 12» son las 10:00 y las 12:00, no las 22:00: la parte del
/// dia del final se aplica al principio («from 9 to 11pm» son las 21:00 a las 23:00).
fn range_minutes(first: Clock, last: Clock) -> Option<(u32, u32)> {
    let mut first = first;
    let mut last = last;
    if first.meridiem.is_none() && last.meridiem.is_some() && first.hour <= last.hour {
        first.meridiem = last.meridiem;
    }
    if last.meridiem.is_none() && first.meridiem.is_some() {
        last.meridiem = first.meridiem;
    }
    let start = first.minutes()?;
    let mut end = last.minutes()?;
    // «de 10 a 2»: el final es por la tarde.
    if end <= start && last.meridiem.is_none() && !last.literal && last.hour < 12 {
        end = (last.hour + 12) * 60 + last.minute;
    }
    if end <= start {
        // «de 11 a 1» sin heuristica previa: el final al dia siguiente no tiene sentido en un alta rapida.
        end = start + DEFAULT_MINUTES as u32;
    }
    Some((start, end.min(24 * 60)))
}

fn upcoming(today: NaiveDate, day: Weekday, strict: bool) -> NaiveDate {
    let ahead = (day.num_days_from_monday() as i64 - today.weekday().num_days_from_monday() as i64).rem_euclid(7);
    let ahead = if strict && ahead == 0 { 7 } else { ahead };
    today + Duration::days(ahead)
}

fn next_monday(today: NaiveDate) -> NaiveDate {
    upcoming(today, Weekday::Mon, true)
}

fn first_of_next_month(today: NaiveDate) -> NaiveDate {
    today.with_day(1).and_then(|day| day.checked_add_months(Months::new(1))).unwrap_or(today)
}

/// Dia 1 del proximo mes con ese numero (este, si aun no ha terminado).
fn month_start(today: NaiveDate, month: u32) -> NaiveDate {
    let this_year = NaiveDate::from_ymd_opt(today.year(), month, 1).unwrap_or(today);
    if month >= today.month() { this_year } else { NaiveDate::from_ymd_opt(today.year() + 1, month, 1).unwrap_or(today) }
}

/// Dia y mes, con el año dado o el primero en que aun no ha pasado.
fn dated(today: NaiveDate, day: u32, month: u32, year: Option<i32>) -> Option<NaiveDate> {
    match year {
        Some(year) => NaiveDate::from_ymd_opt(year, month, day),
        None => {
            let this_year = NaiveDate::from_ymd_opt(today.year(), month, day);
            match this_year {
                Some(date) if date >= today => Some(date),
                _ => NaiveDate::from_ymd_opt(today.year() + 1, month, day),
            }
        }
    }
}

/// «el 15»: este mes si aun no ha pasado; si no, el siguiente que tenga ese dia.
fn day_of_month(today: NaiveDate, day: u32) -> Option<NaiveDate> {
    let first = today.with_day(1)?;
    (0..14).filter_map(|months| first.checked_add_months(Months::new(months))?.with_day(day)).find(|date| *date >= today)
}

/// 15/3, 15/03/2027, 15-3. Dia y mes, salvo que el segundo numero no pueda ser un mes (3/15).
fn numeric_date(word: &str, today: NaiveDate) -> Option<NaiveDate> {
    let separator = if word.contains('/') { '/' } else if word.matches('-').count() >= 1 && !word.contains(':') { '-' } else { return None };
    let parts: Vec<&str> = word.split(separator).collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|part| part.is_empty() || !part.chars().all(|ch| ch.is_ascii_digit())) {
        return None;
    }
    // «10-12» es un rango de horas, no el 10 de diciembre.
    if separator == '-' && parts.len() == 2 {
        return None;
    }
    let first: u32 = parts[0].parse().ok()?;
    let second: u32 = parts[1].parse().ok()?;
    let (day, month) = if second > 12 && first <= 12 { (second, first) } else { (first, second) };
    let year = match parts.get(2) {
        Some(year) => {
            let value: i32 = year.parse().ok()?;
            Some(if value < 100 { 2000 + value } else { value })
        }
        None => None,
    };
    dated(today, day, month, year)
}

// ---------- Textos de la vista previa ----------

const WEEKDAY_NAMES: [&str; 7] = ["lunes", "martes", "miércoles", "jueves", "viernes", "sábado", "domingo"];
const MONTH_NAMES: [&str; 12] = [
    "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre",
    "diciembre",
];

fn long_date(day: NaiveDate, today: NaiveDate) -> String {
    let base = format!(
        "{} {} de {}",
        WEEKDAY_NAMES[day.weekday().num_days_from_monday() as usize],
        day.day(),
        MONTH_NAMES[day.month0() as usize]
    );
    let base = if day.year() != today.year() { format!("{base} de {}", day.year()) } else { base };
    match (day - today).num_days() {
        0 => format!("Hoy, {base}"),
        1 => format!("Mañana, {base}"),
        _ => {
            let mut chars = base.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    }
}

/// «Mañana, jueves 10 de diciembre · 14:00 – 15:00».
pub fn when_text(entry: &QuickEntry, today: NaiveDate) -> String {
    if entry.kind == EntryKind::Task {
        return if entry.date_given { format!("Vence: {}", long_date(entry.date, today)) } else { "Sin fecha".to_string() };
    }
    let (from, to) = entry.span();
    match entry.start {
        Some(_) => {
            let end = if to.date() == from.date() { to.format("%H:%M").to_string() } else { format!("{} {}", to.format("%H:%M"), "del día siguiente") };
            format!("{} · {} – {}", long_date(entry.date, today), from.format("%H:%M"), end)
        }
        None if entry.end_date > entry.date => format!(
            "{} – {} · todo el día",
            long_date(entry.date, today),
            long_date(entry.end_date, today).to_lowercase()
        ),
        None => format!("{} · todo el día", long_date(entry.date, today)),
    }
}

/// «Cada lunes y miércoles hasta el 5 de mayo».
pub fn recurrence_text(rule: &Recurrence) -> String {
    let unit = |one: &str, many: &str| {
        if rule.interval == 1 { format!("Cada {one}") } else { format!("Cada {} {many}", rule.interval) }
    };
    let mut text = match rule.frequency {
        Frequency::Daily => unit("día", "días"),
        Frequency::Weekly if rule.weekdays.len() == 5 && !rule.weekdays.contains(&Weekday::Sat) && !rule.weekdays.contains(&Weekday::Sun) => {
            "De lunes a viernes".to_string()
        }
        Frequency::Weekly if !rule.weekdays.is_empty() => {
            let names: Vec<&str> = rule.weekdays.iter().map(|day| WEEKDAY_NAMES[day.num_days_from_monday() as usize]).collect();
            let list = match names.split_last() {
                Some((last, [])) => last.to_string(),
                Some((last, rest)) => format!("{} y {last}", rest.join(", ")),
                None => String::new(),
            };
            if rule.interval == 1 { format!("Cada {list}") } else { format!("Cada {} semanas: {list}", rule.interval) }
        }
        Frequency::Weekly => unit("semana", "semanas"),
        Frequency::Monthly => unit("mes", "meses"),
        Frequency::Yearly => unit("año", "años"),
    };
    if let Some(until) = rule.until {
        text.push_str(&format!(" hasta el {} de {}", until.day(), MONTH_NAMES[until.month0() as usize]));
    }
    text
}

/// Calendario cuyo nombre empieza por lo escrito tras «/», sin distinguir tildes ni mayusculas.
/// Si ninguno empieza asi, el primero que lo contiene.
pub fn match_calendar<'a, T>(hint: &str, items: &'a [T], name: impl Fn(&T) -> &str) -> Option<&'a T> {
    let hint = fold(hint.trim());
    if hint.is_empty() {
        return None;
    }
    items
        .iter()
        .find(|item| fold(name(item)) == hint)
        .or_else(|| items.iter().find(|item| fold(name(item)).starts_with(&hint)))
        .or_else(|| items.iter().find(|item| fold(name(item)).contains(&hint)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Miercoles 9 de diciembre de 2026, a las 10:00.
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 9).unwrap().and_hms_opt(10, 0, 0).unwrap()
    }

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn time(h: u32, m: u32) -> Option<NaiveTime> {
        NaiveTime::from_hms_opt(h, m, 0)
    }

    #[test]
    fn spanish_lunch_with_place() {
        let entry = parse("Comida con Ana mañana a las 14 en Bilbao", now());
        assert_eq!(entry.kind, EntryKind::Event);
        assert_eq!(entry.title, "Comida con Ana");
        assert_eq!(entry.date, date(2026, 12, 10));
        assert_eq!(entry.start, time(14, 0));
        assert_eq!(entry.duration_minutes, 60);
        assert_eq!(entry.location, "Bilbao");
        assert!(entry.recurrence.is_none());
        assert_eq!(when_text(&entry, now().date()), "Mañana, jueves 10 de diciembre · 14:00 – 15:00");
    }

    #[test]
    fn weekly_meeting_with_calendar() {
        let entry = parse("reunión cada lunes 9:00 /trabajo", now());
        assert_eq!(entry.title, "Reunión");
        assert_eq!(entry.calendar.as_deref(), Some("trabajo"));
        assert_eq!(entry.start, time(9, 0));
        assert_eq!(entry.date, date(2026, 12, 14), "primer lunes que llega");
        let rule = entry.recurrence.clone().unwrap();
        assert_eq!((rule.frequency, rule.interval, rule.weekdays.clone()), (Frequency::Weekly, 1, vec![Weekday::Mon]));
        assert_eq!(recurrence_text(&rule), "Cada lunes");
    }

    #[test]
    fn english_sentences() {
        let entry = parse("Lunch with Tom tomorrow at 1pm at Joe's Cafe", now());
        assert_eq!(entry.title, "Lunch with Tom");
        assert_eq!(entry.date, date(2026, 12, 10));
        assert_eq!(entry.start, time(13, 0));
        assert_eq!(entry.location, "Joe's Cafe");

        let entry = parse("Standup every weekday at 9:30am /work", now());
        assert_eq!(entry.title, "Standup");
        assert_eq!(entry.start, time(9, 30));
        assert_eq!(entry.calendar.as_deref(), Some("work"));
        assert_eq!(recurrence_text(entry.recurrence.as_ref().unwrap()), "De lunes a viernes");

        let entry = parse("Dentist next friday 4:15pm for 30 minutes", now());
        assert_eq!(entry.title, "Dentist");
        assert_eq!(entry.date, date(2026, 12, 11));
        assert_eq!(entry.start, time(16, 15));
        assert_eq!(entry.duration_minutes, 30);

        let entry = parse("Conference from march 3 to march 5", now());
        assert_eq!((entry.date, entry.end_date, entry.start), (date(2027, 3, 3), date(2027, 3, 5), None));
    }

    #[test]
    fn dates_in_many_shapes() {
        let today = now().date();
        assert_eq!(parse("Cena hoy", now()).date, today);
        assert_eq!(parse("Viaje pasado mañana", now()).date, date(2026, 12, 11));
        assert_eq!(parse("Cita el viernes", now()).date, date(2026, 12, 11));
        assert_eq!(parse("Cita el miércoles", now()).date, today, "hoy es miércoles");
        assert_eq!(parse("Cita el próximo miércoles", now()).date, date(2026, 12, 16));
        assert_eq!(parse("Cita el miércoles que viene", now()).date, date(2026, 12, 16));
        assert_eq!(parse("Cumple 15 de marzo", now()).date, date(2027, 3, 15));
        assert_eq!(parse("Cumple el 15 de marzo de 2028", now()).date, date(2028, 3, 15));
        assert_eq!(parse("Pago el 20", now()).date, date(2026, 12, 20));
        assert_eq!(parse("Pago el 5", now()).date, date(2027, 1, 5), "el 5 ya ha pasado este mes");
        assert_eq!(parse("Revisión 24/12", now()).date, date(2026, 12, 24));
        assert_eq!(parse("Revisión 3/2/2027", now()).date, date(2027, 2, 3));
        assert_eq!(parse("Review 2027-01-20", now()).date, date(2027, 1, 20));
        assert_eq!(parse("Llamar en 3 días", now()).date, date(2026, 12, 12));
        assert_eq!(parse("Llamar dentro de 2 semanas", now()).date, date(2026, 12, 23));
        assert_eq!(parse("Plan la semana que viene", now()).date, date(2026, 12, 14));
        assert_eq!(parse("Plan next week", now()).date, date(2026, 12, 14));
        assert_eq!(parse("Excursión este fin de semana", now()).date, date(2026, 12, 12));
        assert_eq!(parse("Party on the 31st", now()).date, date(2026, 12, 31));
    }

    #[test]
    fn times_ranges_and_parts_of_day() {
        let at = |text: &str| {
            let entry = parse(text, now());
            (entry.start, entry.duration_minutes)
        };
        assert_eq!(at("Café mañana a las 5"), (time(17, 0), 60), "las 5 son por la tarde");
        assert_eq!(at("Correr mañana a las 7 de la mañana"), (time(7, 0), 60));
        assert_eq!(at("Correr mañana 07:00"), (time(7, 0), 60));
        assert_eq!(at("Cena mañana a las 9 de la noche"), (time(21, 0), 60));
        assert_eq!(at("Clase mañana de 10 a 12"), (time(10, 0), 120));
        assert_eq!(at("Clase mañana de 10:30 a 11:15"), (time(10, 30), 45));
        assert_eq!(at("Clase mañana 10:00-11:30"), (time(10, 0), 90));
        assert_eq!(at("Taller mañana a las 4 y media durante 2 horas"), (time(16, 30), 120));
        assert_eq!(at("Taller mañana a las 10 menos cuarto"), (time(9, 45), 60));
        assert_eq!(at("Café mañana a las tres"), (time(15, 0), 60));
        assert_eq!(at("Yoga mañana por la tarde"), (time(16, 0), 60));
        assert_eq!(at("Comida mañana al mediodía"), (time(12, 0), 60));
        assert_eq!(at("Gym tomorrow 6pm for 1h30"), (time(18, 0), 90));
        assert_eq!(at("Meeting tomorrow from 9 to 11am"), (time(9, 0), 120));
        assert_eq!(at("Viaje mañana 14h"), (time(14, 0), 60));
        // Sin fecha y con la hora ya pasada: mañana.
        let entry = parse("Llamada a las 9", now());
        assert_eq!((entry.date, entry.start), (date(2026, 12, 10), time(9, 0)));
        let entry = parse("Llamada a las 11", now());
        assert_eq!((entry.date, entry.start), (now().date(), time(11, 0)));
        let entry = parse("Cine esta noche", now());
        assert_eq!((entry.date, entry.start), (now().date(), time(20, 0)));
    }

    #[test]
    fn all_day_and_multi_day() {
        let entry = parse("Vacaciones del 22 al 26 de diciembre", now());
        assert_eq!(entry.title, "Vacaciones");
        assert!(entry.all_day());
        assert_eq!((entry.date, entry.end_date), (date(2026, 12, 22), date(2026, 12, 26)));
        let (from, to) = entry.span();
        assert_eq!((from.date(), to.date()), (date(2026, 12, 22), date(2026, 12, 27)));
        let entry = parse("Congreso el lunes hasta el miércoles", now());
        assert_eq!((entry.date, entry.end_date), (date(2026, 12, 14), date(2026, 12, 16)));
        let entry = parse("Mudanza mañana todo el día", now());
        assert!(entry.all_day());
        assert_eq!(when_text(&entry, now().date()), "Mañana, jueves 10 de diciembre · todo el día");
        assert!(parse("Sin nada", now()).all_day());
    }

    #[test]
    fn repetitions() {
        let rule = |text: &str| parse(text, now()).recurrence.unwrap();
        assert_eq!(rule("Pastilla todos los días a las 8").frequency, Frequency::Daily);
        assert_eq!(rule("Pastilla diario 8:00").frequency, Frequency::Daily);
        let both = rule("Inglés los martes y jueves a las 7 de la tarde");
        assert_eq!(both.weekdays, vec![Weekday::Tue, Weekday::Thu]);
        assert_eq!(recurrence_text(&both), "Cada martes y jueves");
        let two = rule("Nómina cada 2 semanas");
        assert_eq!((two.frequency, two.interval), (Frequency::Weekly, 2));
        assert_eq!(recurrence_text(&two), "Cada 2 semanas");
        assert_eq!(rule("Rent every month on the 1st").frequency, Frequency::Monthly);
        assert_eq!(rule("Review every other week").interval, 2);
        assert_eq!(rule("Gym mondays, wednesdays and fridays 7am").weekdays, vec![Weekday::Mon, Weekday::Wed, Weekday::Fri]);
        let until = rule("Clase cada jueves hasta el 31 de diciembre");
        assert_eq!(until.until, Some(date(2026, 12, 31)));
        assert_eq!(recurrence_text(&until), "Cada jueves hasta el 31 de diciembre");
        // «cada lunes a las 9» ya pasado hoy no aplica: hoy es miércoles; el primero es el lunes 14.
        let entry = parse("Reunión cada miércoles a las 9", now());
        assert_eq!(entry.date, date(2026, 12, 16), "hoy a las 9 ya ha pasado");
    }

    #[test]
    fn tasks_keep_only_a_due_day() {
        let entry = parse("tarea llamar al banco el viernes", now());
        assert_eq!(entry.kind, EntryKind::Task);
        assert_eq!(entry.title, "Llamar al banco");
        assert_eq!(entry.date, date(2026, 12, 11));
        assert!(entry.date_given);
        let entry = parse("todo: buy milk", now());
        assert_eq!((entry.kind, entry.title.as_str(), entry.date_given), (EntryKind::Task, "Buy milk", false));
        assert_eq!(when_text(&entry, now().date()), "Sin fecha");
        let entry = parse("Remind me to call mom tomorrow", now());
        assert_eq!((entry.kind, entry.title.as_str()), (EntryKind::Task, "Call mom"));
        let entry = parse("recuérdame que pague la luz el 20", now());
        assert_eq!((entry.title.as_str(), entry.date), ("Pague la luz", date(2026, 12, 20)));
    }

    #[test]
    fn places_and_titles_stay_clean() {
        let entry = parse("Cena en casa de Ana el sábado a las 21:30", now());
        assert_eq!(entry.title, "Cena");
        assert_eq!(entry.location, "casa de Ana");
        assert_eq!(entry.start, time(21, 30));
        let entry = parse("Café @Starbucks mañana", now());
        assert_eq!((entry.title.as_str(), entry.location.as_str()), ("Café", "Starbucks"));
        let entry = parse("Revisar el informe", now());
        assert_eq!((entry.title.as_str(), entry.location.as_str()), ("Revisar el informe", ""));
        // «en 3 días» es una fecha, no un lugar.
        assert_eq!(parse("Llamar en 3 días", now()).location, "");
        // Una cifra suelta no es una hora.
        let entry = parse("Comprar 3 libros", now());
        assert_eq!((entry.title.as_str(), entry.start), ("Comprar 3 libros", None));
    }

    #[test]
    fn calendars_match_by_prefix_without_accents() {
        let names = ["Calendario", "Trabajo", "Cumpleaños"];
        assert_eq!(match_calendar("trab", &names, |name| name), Some(&"Trabajo"));
        assert_eq!(match_calendar("cumpleanos", &names, |name| name), Some(&"Cumpleaños"));
        assert_eq!(match_calendar("xyz", &names, |name| name), None);
    }

    #[test]
    fn the_same_words_give_the_same_result() {
        let text = "Comida con Ana mañana a las 14 en Bilbao";
        assert_eq!(parse(text, now()), parse(text, now()));
    }
}
