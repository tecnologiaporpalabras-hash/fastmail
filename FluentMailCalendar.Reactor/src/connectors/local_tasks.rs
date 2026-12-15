//! Tareas guardadas solo en este equipo, para las cuentas que no tienen donde guardarlas o cuyo
//! proveedor no se quiere usar.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::oauth;
use crate::model::{MailAccount, TaskItem, TaskList};
use crate::storage;

const FILE: &str = "local-tasks.json";
pub const LIST_ID: &str = "este-equipo";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    id: String,
    title: String,
    completed: bool,
    due: Option<String>,
}

/// Tareas de cada cuenta, por su id.
type Book = BTreeMap<String, Vec<Stored>>;

static WRITE: Mutex<()> = Mutex::new(());

fn path() -> PathBuf {
    storage::data_dir().join(FILE)
}

/// Un archivo que no se puede leer es un error, no una lista vacia: guardar encima lo perderia todo.
fn load(path: &Path) -> Result<Book, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|error| format!("No se pueden leer las tareas de este equipo ({FILE}): {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Book::new()),
        Err(error) => Err(format!("No se pueden leer las tareas de este equipo: {error}")),
    }
}

fn change<T>(path: &Path, edit: impl FnOnce(&mut Book) -> T) -> Result<T, String> {
    let _guard = WRITE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut book = load(path)?;
    let result = edit(&mut book);
    storage::write_json(path, &book)?;
    Ok(result)
}

fn to_item(stored: &Stored) -> TaskItem {
    TaskItem {
        id: stored.id.clone(),
        list_id: LIST_ID.to_string(),
        title: stored.title.clone(),
        completed: stored.completed,
        due: stored.due.as_deref().and_then(|day| day.parse().ok()),
    }
}

pub fn list_tasks(account: &MailAccount) -> Result<(Vec<TaskList>, Vec<TaskItem>), String> {
    let items = load(&path())?.get(&account.id).map(|items| items.iter().map(to_item).collect()).unwrap_or_default();
    Ok((vec![TaskList { id: LIST_ID.to_string(), name: "En este equipo".to_string() }], items))
}

pub fn add_task(account: &MailAccount, title: &str, due: Option<NaiveDate>) -> Result<TaskItem, String> {
    let stored = Stored {
        id: oauth::random_token()?.get(..24).unwrap_or_default().to_string(),
        title: title.to_string(),
        completed: false,
        due: due.map(|day| day.to_string()),
    };
    let item = to_item(&stored);
    change(&path(), |book| book.entry(account.id.clone()).or_default().insert(0, stored))?;
    Ok(item)
}

pub fn set_task_completed(account: &MailAccount, task: &TaskItem, completed: bool) -> Result<(), String> {
    change(&path(), |book| set_completed(book, &account.id, &task.id, completed))
}

fn set_completed(book: &mut Book, account_id: &str, task_id: &str, completed: bool) {
    if let Some(stored) = book.get_mut(account_id).and_then(|items| items.iter_mut().find(|item| item.id == task_id)) {
        stored.completed = completed;
    }
}

pub fn delete_task(account: &MailAccount, task: &TaskItem) -> Result<(), String> {
    change(&path(), |book| {
        if let Some(items) = book.get_mut(&account.id) {
            items.retain(|item| item.id != task.id);
        }
    })
}

/// Cuantas tareas solo existen aqui: se avisa antes de borrar la cuenta.
pub fn count(account_id: &str) -> usize {
    load(&path()).ok().and_then(|book| book.get(account_id).map(Vec::len)).unwrap_or(0)
}

pub fn forget_account(account_id: &str) -> Result<(), String> {
    if !path().exists() {
        return Ok(());
    }
    change(&path(), |book| book.remove(account_id)).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_survive_on_disk_and_belong_to_their_account() {
        let folder = std::env::temp_dir().join(format!("pulse-local-tasks-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("carpeta");
        let file = folder.join(FILE);
        assert!(load(&file).expect("sin archivo").is_empty());
        let task = |id: &str| Stored { id: id.into(), title: "Pagar".into(), due: Some("2026-07-06".into()), ..Stored::default() };
        change(&file, |book| {
            book.entry("a".into()).or_default().push(task("1"));
            book.entry("b".into()).or_default().push(task("1"));
        })
        .expect("guardar");
        change(&file, |book| set_completed(book, "a", "1", true)).expect("completar");
        let book = load(&file).expect("leer");
        assert!(to_item(&book["a"][0]).completed && !to_item(&book["b"][0]).completed);
        assert_eq!(to_item(&book["b"][0]).due, NaiveDate::from_ymd_opt(2026, 7, 6));

        std::fs::write(&file, "{roto").expect("romper");
        assert!(change(&file, |book| book.clear()).is_err());
        assert_eq!(std::fs::read_to_string(&file).expect("intacto"), "{roto");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
