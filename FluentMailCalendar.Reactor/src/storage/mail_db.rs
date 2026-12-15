//! Persistencia de carpetas, cabeceras y cuerpos descargados.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use super::{MailCache, MailCacheInfo};
use crate::model::{MailMessage, MessageBody};
use crate::services::mail_search::MailSearch;

pub mod moves;
pub mod semantic;

static DB: Mutex<Option<Connection>> = Mutex::new(None);

fn open(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let db = Connection::open(path).map_err(|error| error.to_string())?;
    initialize(&db).map_err(|error| format!("No se pudo abrir la caché SQLite: {error}"))?;
    Ok(db)
}

fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 3000;",
    )?;
    let version: u32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    match version {
        0 => db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE IF NOT EXISTS accounts (
                 id TEXT PRIMARY KEY NOT NULL,
                 saved_at INTEGER NOT NULL,
                 folders TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS messages (
                 account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                 id TEXT NOT NULL,
                 folder_id TEXT NOT NULL,
                 received_at INTEGER NOT NULL,
                 data TEXT NOT NULL,
                 body TEXT,
                 PRIMARY KEY (account_id, id)
             );
             CREATE INDEX IF NOT EXISTS mail_received ON messages(account_id, received_at DESC);
             PRAGMA user_version = 1;
             COMMIT;",
        )?,
        1..=7 => {}
        _ => return Err(rusqlite::Error::InvalidQuery),
    }
    if version < 2 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             ALTER TABLE accounts ADD COLUMN graph_cursors TEXT NOT NULL DEFAULT '{}';
             PRAGMA user_version = 2;
             COMMIT;",
        )?;
    }
    if version < 3 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE VIRTUAL TABLE mail_fts USING fts5(sender, recipient, subject, content, attachments,
                 tokenize = 'unicode61 remove_diacritics 2');
             CREATE VIEW mail_index_content AS
                 SELECT m.rowid AS id, json_extract(m.data,'$.sender'),
                     COALESCE(json_extract(m.data,'$.to'), '') || ' ' || COALESCE(json_extract(m.data,'$.cc'), ''),
                     json_extract(m.data,'$.subject'),
                     COALESCE(json_extract(m.data,'$.preview'), '') || ' ' || COALESCE(json_extract(m.body,'$.text'), ''),
                     (SELECT group_concat(json_extract(value,'$.name'), ' ') FROM json_each(m.body,'$.attachments'))
                 FROM messages m;
             CREATE TRIGGER search_insert AFTER INSERT ON messages BEGIN
                 INSERT INTO mail_fts(rowid, sender, recipient, subject, content, attachments)
                     SELECT * FROM mail_index_content WHERE id = NEW.rowid;
             END;
             CREATE TRIGGER search_update AFTER UPDATE OF data, body ON messages BEGIN
                 DELETE FROM mail_fts WHERE rowid = OLD.rowid;
                 INSERT INTO mail_fts(rowid, sender, recipient, subject, content, attachments)
                     SELECT * FROM mail_index_content WHERE id = NEW.rowid;
             END;
             CREATE TRIGGER search_delete AFTER DELETE ON messages BEGIN
                 DELETE FROM mail_fts WHERE rowid = OLD.rowid;
             END;
             INSERT INTO mail_fts(rowid, sender, recipient, subject, content, attachments) SELECT * FROM mail_index_content;
             PRAGMA user_version = 3;
             COMMIT;",
        )?;
    }
    if version < 4 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE pending_reads (
                 account_id TEXT NOT NULL,
                 message_id TEXT NOT NULL,
                 message TEXT NOT NULL,
                 is_read INTEGER NOT NULL,
                 revision INTEGER NOT NULL DEFAULT 1,
                 PRIMARY KEY (account_id, message_id)
             );
             PRAGMA user_version = 4;
             COMMIT;",
        )?;
    }
    if version < 5 {
        moves::migrate(db)?;
    }
    if version < 6 {
        semantic::migrate(db)?;
    }
    if version < 7 {
        moves::migrate_automatic(db)?;
    }
    semantic::initialize_granite(db)?;
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS snapshot_ids (id TEXT PRIMARY KEY NOT NULL);
         CREATE TABLE IF NOT EXISTS message_activity (
            account_id TEXT NOT NULL,
            message_key TEXT NOT NULL,
            sent_actions INTEGER NOT NULL,
            PRIMARY KEY (account_id, message_key)
         );",
    )
}

fn with_db<R>(work: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R, String> {
    let mut slot = DB.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_none() {
        *slot = Some(open(&super::data_dir().join("mail.sqlite"))?);
    }
    work(slot.as_ref().expect("conexión SQLite inicializada")).map_err(|error| error.to_string())
}

fn encode(value: &impl Serialize) -> rusqlite::Result<String> {
    serde_json::to_string(value)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn decode<T: DeserializeOwned>(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<T> {
    serde_json::from_str(row.get_ref(column)?.as_str()?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

pub fn load(account: &str) -> Result<Option<MailCache>, String> {
    with_db(|db| load_in(db, account))
}

fn load_in(db: &Connection, account: &str) -> rusqlite::Result<Option<MailCache>> {
    let metadata = db
        .query_row(
            "SELECT folders, graph_cursors FROM accounts WHERE id = ?1",
            [account],
            |row| Ok((decode(row, 0)?, decode(row, 1)?)),
        )
        .optional()?;
    let Some((folders, graph_cursors)) = metadata else {
        return Ok(None);
    };
    let mut stmt = db.prepare_cached(
        "SELECT data FROM messages WHERE account_id = ?1 ORDER BY received_at DESC",
    )?;
    let messages = stmt
        .query_map([account], |row| decode(row, 0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(MailCache {
        folders,
        messages,
        graph_cursors,
    }))
}

pub fn save(account: &str, timestamp: u64, cache: &MailCache) -> Result<(), String> {
    with_db(|db| save_in(db, account, timestamp, cache))
}

fn save_in(
    db: &Connection,
    account: &str,
    timestamp: u64,
    cache: &MailCache,
) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO accounts (id, saved_at, folders, graph_cursors) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET saved_at = excluded.saved_at, folders = excluded.folders, graph_cursors = excluded.graph_cursors",
        params![account, i64::try_from(timestamp).unwrap_or(i64::MAX), encode(&cache.folders)?, encode(&cache.graph_cursors)?],
    )?;
    tx.execute("DELETE FROM snapshot_ids", [])?;
    {
        let mut keep = tx.prepare_cached("INSERT OR IGNORE INTO snapshot_ids VALUES (?1)")?;
        let mut upsert = tx.prepare_cached(
            "INSERT INTO messages (account_id, id, folder_id, received_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(account_id, id) DO UPDATE SET folder_id = excluded.folder_id,
                received_at = excluded.received_at, data = excluded.data
             WHERE messages.data <> excluded.data",
        )?;
        for message in &cache.messages {
            keep.execute([&message.id])?;
            upsert.execute(params![
                account,
                message.id,
                message.folder_id,
                message.date_epoch,
                encode(message)?
            ])?;
        }
    }
    tx.execute(
        "DELETE FROM messages WHERE account_id = ?1 AND id NOT IN (SELECT id FROM snapshot_ids)
         AND id NOT IN (SELECT message_id FROM pending_moves WHERE account_id = ?1)",
        [account],
    )?;
    tx.commit()
}

pub fn info(account: &str) -> Result<Option<MailCacheInfo>, String> {
    with_db(|db| {
        db.query_row(
            "SELECT saved_at, (SELECT count(*) FROM messages WHERE account_id = a.id) FROM accounts a WHERE id = ?1",
            [account],
            |row| Ok(MailCacheInfo {
                saved_at_epoch_secs: u64::try_from(row.get::<_, i64>(0)?).ok(),
                message_count: usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
            }),
        ).optional()
    })
}

pub fn load_body(account: &str, message: &str) -> Result<Option<MessageBody>, String> {
    with_db(|db| load_body_in(db, account, message))
}

/// Como [`load_body`], para el hilo de la interfaz: si la base esta ocupada o sin abrir, no espera.
pub fn load_body_now(account: &str, message: &str) -> Option<MessageBody> {
    let slot = DB.try_lock().ok()?;
    load_body_in(slot.as_ref()?, account, message).ok().flatten()
}

fn load_body_in(
    db: &Connection,
    account: &str,
    message: &str,
) -> rusqlite::Result<Option<MessageBody>> {
    db.query_row(
        "SELECT body FROM messages WHERE account_id = ?1 AND id = ?2 AND body IS NOT NULL",
        params![account, message],
        |row| decode(row, 0),
    )
    .optional()
}

pub fn save_body(account: &str, message: &str, body: &MessageBody) -> Result<bool, String> {
    with_db(|db| save_body_in(db, account, message, body))
}

fn save_body_in(
    db: &Connection,
    account: &str,
    message: &str,
    body: &MessageBody,
) -> rusqlite::Result<bool> {
    let updated = db.execute(
        "UPDATE messages SET body = ?1 WHERE account_id = ?2 AND id = ?3",
        params![encode(body)?, account, message],
    )?;
    Ok(updated != 0)
}

pub fn clear(account: Option<&str>) -> Result<(), String> {
    with_db(|db| {
        if let Some(account) = account {
            let tx = db.unchecked_transaction()?;
            tx.execute("DELETE FROM accounts WHERE id = ?1", [account])?;
            tx.execute("DELETE FROM pending_reads WHERE account_id = ?1", [account])?;
            tx.execute("DELETE FROM pending_moves WHERE account_id = ?1", [account])?;
            tx.execute("DELETE FROM auto_archive_receipts WHERE account_id = ?1", [account])?;
            tx.execute("DELETE FROM message_activity WHERE account_id = ?1", [account])?;
            tx.commit()?;
        } else {
            db.execute("DELETE FROM accounts", [])?;
        }
        Ok(())
    })
}

pub fn sent_actions(account: &str) -> Result<HashMap<String, u8>, String> {
    with_db(|db| {
        let mut query = db.prepare_cached("SELECT message_key, sent_actions FROM message_activity WHERE account_id = ?1")?;
        query.query_map([account], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
    })
}

pub fn remember_sent_action(account: &str, message_key: &str, action: crate::model::MailAction) -> Result<(), String> {
    with_db(|db| update_sent_action(db, account, message_key, action))
}

fn update_sent_action(db: &Connection, account: &str, message_key: &str, action: crate::model::MailAction) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO message_activity (account_id, message_key, sent_actions) VALUES (?1, ?2, ?3)
         ON CONFLICT(account_id, message_key) DO UPDATE SET sent_actions = sent_actions | excluded.sent_actions",
        params![account, message_key, action.bit()],
    )?;
    Ok(())
}

pub struct PendingRead {
    pub message: MailMessage,
    pub read: bool,
    pub revision: i64,
}

pub fn queue_reads(account_id: &str, changed: &[MailMessage], read: bool) -> Result<(), String> {
    with_db(|db| {
        let tx = db.unchecked_transaction()?;
        {
            let mut statement = tx.prepare_cached(
                "INSERT INTO pending_reads (account_id, message_id, message, is_read)
                 VALUES (?1, ?2, ?3, ?4) ON CONFLICT(account_id, message_id) DO UPDATE
                 SET is_read = excluded.is_read, message = excluded.message, revision = pending_reads.revision + 1"
            )?;
            for message in changed {
                statement.execute(params![account_id, message.id, encode(message)?, read])?;
            }
        }
        tx.commit()
    })
}

pub fn pending_reads(account_id: &str) -> Result<Vec<PendingRead>, String> {
    with_db(|db| {
        let mut statement = db.prepare_cached(
            "SELECT message, is_read, revision FROM pending_reads WHERE account_id = ?1",
        )?;
        let rows = statement.query_map([account_id], |row| {
            Ok(PendingRead {
                message: decode(row, 0)?,
                read: row.get(1)?,
                revision: row.get(2)?,
            })
        })?;
        rows.collect()
    })
}

pub fn acknowledge_read(account_id: &str, item: &PendingRead) -> Result<(), String> {
    with_db(|db| {
        db.execute(
            "DELETE FROM pending_reads WHERE account_id = ?1 AND message_id = ?2 AND revision = ?3",
            params![account_id, item.message.id, item.revision],
        )?;
        Ok(())
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub account_id: String,
    pub message: MailMessage,
    pub has_files: bool,
}

pub fn search(
    query: &MailSearch,
    account_ids: &[String],
    limit: u32,
) -> Result<Vec<SearchHit>, String> {
    if query.is_empty() || account_ids.is_empty() {
        return Ok(Vec::new());
    }
    with_db(|db| search_in(db, query, account_ids, limit))
}

fn search_in(
    db: &Connection,
    query: &MailSearch,
    account_ids: &[String],
    limit: u32,
) -> rusqlite::Result<Vec<SearchHit>> {
    let from = if query.expression.is_empty() {
        "FROM messages m WHERE (?1 IS NULL)"
    } else {
        "FROM mail_fts JOIN messages m ON m.rowid = mail_fts.rowid WHERE mail_fts MATCH ?1"
    };
    let sql = format!(
        "SELECT m.account_id, m.data, (COALESCE(json_extract(m.data,'$.has_attachments'), 0) = 1
            OR COALESCE(json_array_length(m.body,'$.attachments'), 0) > 0) AS has_files
         {from}
           AND (?2 IS NULL OR m.received_at >= ?2)
           AND (?3 IS NULL OR m.received_at < ?3)
           AND (?4 IS NULL OR has_files = ?4)
           AND m.account_id IN (SELECT value FROM json_each(?5))
         ORDER BY m.received_at DESC, m.account_id, m.id LIMIT ?6"
    );
    let term = (!query.expression.is_empty()).then_some(query.expression.as_str());
    let mut statement = db.prepare_cached(&sql)?;
    let rows = statement.query_map(
        params![
            term,
            query.after,
            query.before,
            query.attachments,
            encode(&account_ids)?,
            limit
        ],
        |row| {
            Ok(SearchHit {
                account_id: row.get(0)?,
                message: decode(row, 1)?,
                has_files: row.get(2)?,
            })
        },
    )?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{GraphCursor, MailAction};

    #[test]
    fn sent_activity_accumulates_and_survives_cache_refresh() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let key = "message-id:same@example.test";
        update_sent_action(&db, "a", key, MailAction::Reply).unwrap();
        update_sent_action(&db, "a", key, MailAction::Forward).unwrap();
        update_sent_action(&db, "a", key, MailAction::Reply).unwrap();
        update_sent_action(&db, "b", key, MailAction::Forward).unwrap();
        save_in(&db, "a", 1, &MailCache::default()).unwrap();
        initialize(&db).unwrap();
        let load = |account: &str| db.query_row(
            "SELECT sent_actions FROM message_activity WHERE account_id = ?1 AND message_key = ?2",
            params![account, key], |row| row.get::<_, u8>(0),
        ).unwrap();
        assert_eq!(load("a"), MailAction::Reply.bit() | MailAction::Forward.bit());
        assert_eq!(load("b"), MailAction::Forward.bit());
    }

    #[test]
    #[ignore = "mide una búsqueda sobre 100.000 cabeceras sintéticas"]
    fn indexed_search_handles_100k_cached_headers() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let messages = (1..=100_000)
            .map(|id| MailMessage {
                id: id.to_string(),
                date_epoch: id,
                subject: if id % 1_000 == 0 {
                    format!("Presupuesto de mantenimiento {id}")
                } else {
                    format!("Aviso de biblioteca {id}")
                },
                sender: "Ana <ana@ejemplo.es>".into(),
                ..MailMessage::default()
            })
            .collect();
        let cache = MailCache {
            messages,
            ..MailCache::default()
        };
        let start = std::time::Instant::now();
        save_in(&db, "a", 1, &cache).unwrap();
        let index_time = start.elapsed();
        assert_eq!(
            db.query_row("SELECT count(*) FROM mail_fts", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            100_000
        );
        let query = MailSearch::parse("de:ana asunto:presupuesto").unwrap();
        let start = std::time::Instant::now();
        let hits = search_in(&db, &query, &["a".into()], 150).unwrap();
        let search_time = start.elapsed();
        assert_eq!(hits.len(), 100);
        assert_eq!(hits[0].message.id, "100000");
        eprintln!(
            "100.000 cabeceras: indexación {index_time:?}, búsqueda {search_time:?} (SQLite en memoria)"
        );
    }

    #[test]
    fn snapshot_refresh_preserves_bodies_and_removes_only_vanished_messages_in_the_account() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let mut message = MailMessage {
            id: "1".into(),
            unread: true,
            ..Default::default()
        };
        let mut cache = MailCache {
            messages: vec![message.clone()],
            ..MailCache::default()
        };
        save_in(&db, "a", 1, &cache).unwrap();
        save_in(&db, "b", 1, &cache).unwrap();
        let body = MessageBody {
            text: "Disponible sin conexión".into(),
            ..Default::default()
        };
        save_body_in(&db, "a", "1", &body).unwrap();
        message.unread = false;
        cache.messages = vec![message];
        cache.graph_cursors.insert(
            "inbox".into(),
            GraphCursor {
                link: "next".into(),
                floor_epoch: 1,
            },
        );
        save_in(&db, "a", 2, &cache).unwrap();
        assert_eq!(load_in(&db, "a").unwrap(), Some(cache));
        assert_eq!(load_body_in(&db, "a", "1").unwrap(), Some(body));
        assert_eq!(load_body_in(&db, "b", "1").unwrap(), None);
        save_in(&db, "a", 3, &MailCache::default()).unwrap();
        assert_eq!(load_body_in(&db, "a", "1").unwrap(), None);
        assert_eq!(load_in(&db, "b").unwrap().unwrap().messages.len(), 1);
    }

    #[test]
    fn indexes_cached_body_words_and_attachment_names_and_removes_deleted_hits() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let message = MailMessage {
            id: "1".into(),
            sender: "Lucía <lucia@ejemplo.es>".into(),
            date_epoch: 25,
            ..Default::default()
        };
        let cache = MailCache {
            messages: vec![message],
            ..MailCache::default()
        };
        save_in(&db, "a", 1, &cache).unwrap();
        save_in(&db, "b", 1, &cache).unwrap();
        let body = MessageBody {
            text: "Reunión de coordinación".into(),
            attachments: vec![crate::model::AttachmentInfo {
                name: "Presupuesto anual.pdf".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        save_body_in(&db, "a", "1", &body).unwrap();
        let query =
            MailSearch::parse("de:lucia texto:reunion adjunto:\"presupuesto anual.pdf\"").unwrap();
        let ids = vec!["a".into(), "b".into()];
        let results = search_in(&db, &query, &ids, 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].account_id, "a");
        assert!(results[0].has_files);
        save_in(&db, "a", 2, &MailCache::default()).unwrap();
        assert!(search_in(&db, &query, &ids, 10).unwrap().is_empty());
    }
}
