//! Base de datos de la bandeja inteligente (`smart-inbox.sqlite` en la carpeta de datos): analisis
//! por mensaje y preferencias aprendidas. Separada por cuenta: cada fila lleva su `account_id`.
//!
//! El analisis se guarda entero como JSON junto a las columnas que se consultan. Asi, anadir un
//! campo al analisis no exige migrar la tabla; solo cambiar lo que se filtra en SQL.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use rusqlite::{Connection, OptionalExtension, params};

use crate::intelligence::smart_inbox::{Preference, SmartEmailAnalysis};
use crate::intelligence::smart_inbox::interest::Interest;
use crate::storage;

const SCHEMA_VERSION: i32 = 2;

static DB: OnceLock<Mutex<Option<Connection>>> = OnceLock::new();

fn migrate(connection: &Connection) -> rusqlite::Result<()> {
    let version: i32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        // Base de una version mas nueva de la app: no se toca para no estropearla.
        return Err(rusqlite::Error::InvalidQuery);
    }
    if version < 1 {
        connection.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS analysis (
                 account_id TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 content_hash TEXT NOT NULL,
                 classifier_version TEXT NOT NULL,
                 manually_overridden INTEGER NOT NULL DEFAULT 0,
                 analyzed_at INTEGER NOT NULL,
                 data TEXT NOT NULL,
                 PRIMARY KEY (account_id, message_id)
             );
             CREATE TABLE IF NOT EXISTS preference (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 account_id TEXT NOT NULL,
                 scope TEXT NOT NULL,
                 value TEXT NOT NULL,
                 data TEXT NOT NULL,
                 UNIQUE (account_id, scope, value)
             );
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
             PRAGMA user_version = 1;
             COMMIT;",
        )?;
    }
    if version < 2 {
        connection.execute_batch("BEGIN IMMEDIATE;
            CREATE TABLE interest_feedback (
                account_id TEXT NOT NULL, message_key TEXT NOT NULL, interesting INTEGER NOT NULL,
                updated_at INTEGER NOT NULL, PRIMARY KEY(account_id,message_key)
            );
            PRAGMA user_version=2;
            COMMIT;")?;
    }
    Ok(())
}

pub fn open_at(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let connection = Connection::open(path).map_err(|error| error.to_string())?;
    // WAL: la interfaz lee mientras el hilo de analisis escribe.
    connection
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 3000;")
        .map_err(|error| error.to_string())?;
    migrate(&connection).map_err(|error| format!("No se pudo preparar la base de datos: {error}"))?;
    Ok(connection)
}

/// Ejecuta `work` con la conexion compartida, abriendola la primera vez.
fn with_db<R>(work: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R, String> {
    let lock = DB.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        *guard = Some(open_at(&storage::data_dir().join("smart-inbox.sqlite"))?);
    }
    work(guard.as_ref().expect("abierta")).map_err(|error| error.to_string())
}

pub fn load_analyses(account_id: &str) -> Result<HashMap<String, SmartEmailAnalysis>, String> {
    with_db(|db| load_analyses_in(db, account_id))
}

pub fn load_analyses_in(db: &Connection, account_id: &str) -> rusqlite::Result<HashMap<String, SmartEmailAnalysis>> {
    let mut statement = db.prepare_cached("SELECT message_id, data FROM analysis WHERE account_id = ?1")?;
    let rows = statement.query_map([account_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut map = HashMap::new();
    for row in rows {
        let (id, data) = row?;
        // Un analisis ilegible (de una version futura, por ejemplo) se ignora y se rehace.
        if let Ok(analysis) = serde_json::from_str::<SmartEmailAnalysis>(&data) {
            map.insert(id, analysis);
        }
    }
    Ok(map)
}

/// Guarda analisis automaticos. Nunca sustituye uno corregido a mano.
pub fn save_analyses(analyses: &[SmartEmailAnalysis]) -> Result<(), String> {
    with_db(|db| save_analyses_in(db, analyses))
}

pub fn save_analyses_in(db: &Connection, analyses: &[SmartEmailAnalysis]) -> rusqlite::Result<()> {
    let transaction = db.unchecked_transaction()?;
    {
        let mut statement = transaction.prepare_cached(
            "INSERT INTO analysis (account_id, message_id, content_hash, classifier_version, manually_overridden, analyzed_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (account_id, message_id) DO UPDATE SET
                 content_hash = excluded.content_hash,
                 classifier_version = excluded.classifier_version,
                 manually_overridden = excluded.manually_overridden,
                 analyzed_at = excluded.analyzed_at,
                 data = excluded.data
             WHERE analysis.manually_overridden = 0 OR excluded.manually_overridden = 1",
        )?;
        for analysis in analyses {
            let data = serde_json::to_string(analysis).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            statement.execute(params![
                analysis.account_id,
                analysis.message_id,
                analysis.content_hash.to_string(),
                analysis.classifier_version,
                analysis.manually_overridden as i32,
                analysis.analyzed_at,
                data
            ])?;
        }
    }
    transaction.commit()
}

/// Quita la correccion manual: el siguiente analisis automatico vuelve a mandar.
pub fn clear_override(account_id: &str, message_id: &str) -> Result<(), String> {
    with_db(|db| {
        db.execute("DELETE FROM analysis WHERE account_id = ?1 AND message_id = ?2", params![account_id, message_id])
            .map(|_| ())
    })
}

pub fn load_preferences() -> Result<(Vec<Preference>, u64), String> {
    with_db(load_preferences_in)
}

pub fn load_preferences_in(db: &Connection) -> rusqlite::Result<(Vec<Preference>, u64)> {
    let mut statement = db.prepare_cached("SELECT id, data FROM preference ORDER BY id")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
    let mut preferences = Vec::new();
    for row in rows {
        let (id, data) = row?;
        if let Ok(mut preference) = serde_json::from_str::<Preference>(&data) {
            preference.id = id;
            preferences.push(preference);
        }
    }
    Ok((preferences, revision(db)?))
}

fn revision(db: &Connection) -> rusqlite::Result<u64> {
    Ok(db
        .query_row("SELECT value FROM meta WHERE key = 'preferences_revision'", [], |row| row.get::<_, i64>(0))
        .optional()?
        .unwrap_or(0) as u64)
}

fn bump_revision(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO meta (key, value) VALUES ('preferences_revision', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1",
        [],
    )
    .map(|_| ())
}

/// Crea o combina la preferencia de ese remitente o dominio.
pub fn upsert_preference(change: &Preference) -> Result<(), String> {
    with_db(|db| upsert_preference_in(db, change))
}

pub fn upsert_preference_in(db: &Connection, change: &Preference) -> rusqlite::Result<()> {
    let scope = serde_json::to_value(change.scope).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
    let existing: Option<String> = db
        .query_row(
            "SELECT data FROM preference WHERE account_id = ?1 AND scope = ?2 AND value = ?3",
            params![change.account_id, scope, change.value],
            |row| row.get(0),
        )
        .optional()?;
    let mut merged = existing.and_then(|data| serde_json::from_str::<Preference>(&data).ok()).unwrap_or_else(|| Preference {
        account_id: change.account_id.clone(),
        scope: change.scope,
        value: change.value.clone(),
        ..Default::default()
    });
    if change.category.is_some() {
        merged.category = change.category;
    }
    if change.priority.is_some() {
        merged.priority = change.priority;
    }
    merged.vip |= change.vip;
    merged.no_reply |= change.no_reply;
    if change.auto_archive.is_some() && !merged.vip {
        merged.auto_archive.clone_from(&change.auto_archive);
    }
    if merged.vip { merged.auto_archive = None; }
    let data = serde_json::to_string(&merged).map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    db.execute(
        "INSERT INTO preference (account_id, scope, value, data) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, scope, value) DO UPDATE SET data = excluded.data",
        params![change.account_id, scope, change.value, data],
    )?;
    bump_revision(db)
}

pub fn disable_auto_archive(preference_id: i64) -> Result<(), String> {
    with_db(|db| {
        db.execute("UPDATE preference SET data=json_set(data,'$.auto_archive',NULL) WHERE id=?1", [preference_id])?;
        bump_revision(db)
    })
}

pub fn interest(account: &str) -> Result<HashMap<String, Interest>, String> {
    with_db(|db| {
        let mut statement = db.prepare_cached("SELECT message_key,interesting FROM interest_feedback WHERE account_id=?1")?;
        statement.query_map([account], |row| {
            Ok((row.get(0)?, if row.get::<_, bool>(1)? { Interest::Interesting } else { Interest::Other }))
        })?.collect()
    })
}

pub fn set_interest(account: &str, key: &str, value: Option<Interest>) -> Result<(), String> {
    with_db(|db| match value {
        Some(interest) => db.execute("INSERT INTO interest_feedback VALUES (?1,?2,?3,unixepoch())
            ON CONFLICT(account_id,message_key) DO UPDATE SET interesting=excluded.interesting,updated_at=excluded.updated_at",
            params![account, key, interest == Interest::Interesting]).map(drop),
        None => db.execute("DELETE FROM interest_feedback WHERE account_id=?1 AND message_key=?2", params![account,key]).map(drop),
    })
}

pub fn delete_preference(id: i64) -> Result<(), String> {
    with_db(|db| {
        db.execute("DELETE FROM preference WHERE id = ?1", [id])?;
        bump_revision(db)
    })
}

/// Al quitar una cuenta se borra todo lo suyo.
pub fn forget_account(account_id: &str) -> Result<(), String> {
    with_db(|db| {
        db.execute("DELETE FROM analysis WHERE account_id = ?1", [account_id])?;
        db.execute("DELETE FROM preference WHERE account_id = ?1", [account_id])?;
        db.execute("DELETE FROM interest_feedback WHERE account_id = ?1", [account_id])?;
        bump_revision(db)
    })
}

/// «Borrar lo aprendido»: preferencias y correcciones de todas las cuentas.
pub fn forget_everything() -> Result<(), String> {
    with_db(|db| {
        db.execute_batch("DELETE FROM analysis; DELETE FROM preference; DELETE FROM interest_feedback;")?;
        bump_revision(db)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intelligence::rules::Category;
    use crate::intelligence::smart_inbox::PreferenceScope;

    fn db() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        migrate(&connection).unwrap();
        connection
    }

    fn analysis(id: &str, overridden: bool, category: Category) -> SmartEmailAnalysis {
        SmartEmailAnalysis {
            account_id: "a".into(),
            message_id: id.into(),
            categories: vec![category],
            manually_overridden: overridden,
            content_hash: u64::MAX,
            ..Default::default()
        }
    }

    #[test]
    fn analyses_round_trip_and_are_separated_by_account() {
        let db = db();
        save_analyses_in(&db, &[analysis("m1", false, Category::Facturas)]).unwrap();
        let loaded = load_analyses_in(&db, "a").unwrap();
        assert_eq!(loaded["m1"].categories, vec![Category::Facturas]);
        assert_eq!(loaded["m1"].content_hash, u64::MAX, "el hash de 64 bits sobrevive");
        assert!(load_analyses_in(&db, "b").unwrap().is_empty());
    }

    #[test]
    fn automatic_analysis_never_replaces_a_manual_correction() {
        let db = db();
        save_analyses_in(&db, &[analysis("m1", true, Category::Clientes)]).unwrap();
        save_analyses_in(&db, &[analysis("m1", false, Category::Newsletters)]).unwrap();
        assert_eq!(load_analyses_in(&db, "a").unwrap()["m1"].categories, vec![Category::Clientes]);
        save_analyses_in(&db, &[analysis("m1", true, Category::Proveedores)]).unwrap();
        assert_eq!(load_analyses_in(&db, "a").unwrap()["m1"].categories, vec![Category::Proveedores]);
    }

    #[test]
    fn preferences_merge_and_bump_the_revision() {
        let db = db();
        let base = Preference { scope: PreferenceScope::Domain, value: "acme.com".into(), ..Default::default() };
        upsert_preference_in(&db, &Preference { vip: true, ..base.clone() }).unwrap();
        upsert_preference_in(&db, &Preference { category: Some(Category::Clientes), ..base }).unwrap();
        let (preferences, revision) = load_preferences_in(&db).unwrap();
        assert_eq!(preferences.len(), 1);
        assert!(preferences[0].vip);
        assert_eq!(preferences[0].category, Some(Category::Clientes));
        assert!(preferences[0].id > 0);
        assert_eq!(revision, 2);
    }

    #[test]
    fn schema_migration_is_idempotent() {
        let db = db();
        migrate(&db).unwrap();
        let version: i32 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }
}
