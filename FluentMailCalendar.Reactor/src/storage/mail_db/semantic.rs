use std::collections::HashMap;

use rusqlite::{Connection, params};

use super::{SearchHit, decode, with_db};
use crate::intelligence::{npu, rules::Category};
use crate::services::mail_search::MailSearch;

const TEXT: &str = "trim(substr(COALESCE(json_extract(m.data,'$.subject'),''),1,180)
    || char(10) || substr(COALESCE(NULLIF(trim(json_extract(m.body,'$.text')),''),
    json_extract(m.data,'$.preview'),''),1,1000))";
const ELIGIBLE: &str = "EXISTS (SELECT 1 FROM accounts a, json_each(a.folders) f
    WHERE a.id=m.account_id AND json_extract(f.value,'$.id')=m.folder_id
    AND lower(json_extract(f.value,'$.role')) NOT IN ('trash','junk','drafts'))";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Index {
    MiniLm,
    Granite,
}

impl Index {
    fn table(self) -> &'static str {
        match self {
            Self::MiniLm => "local_embeddings",
            Self::Granite => "granite_embeddings",
        }
    }

    pub fn model(self) -> &'static str {
        match self {
            Self::MiniLm => npu::MODEL,
            Self::Granite => npu::GRANITE,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::MiniLm => "MiniLM-v2",
            Self::Granite => "Granite 97M",
        }
    }
}

pub(super) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "BEGIN IMMEDIATE;
         CREATE TABLE local_embeddings (
             account_id TEXT NOT NULL, message_id TEXT NOT NULL, model TEXT NOT NULL,
             vector BLOB NOT NULL CHECK(length(vector) = 1536), category TEXT,
             PRIMARY KEY(account_id, message_id),
             FOREIGN KEY(account_id, message_id) REFERENCES messages(account_id,id) ON DELETE CASCADE
         );
         CREATE TRIGGER local_embedding_update AFTER UPDATE OF folder_id,data,body ON messages
         WHEN OLD.folder_id IS NOT NEW.folder_id
           OR json_extract(OLD.data,'$.subject') IS NOT json_extract(NEW.data,'$.subject')
           OR json_extract(OLD.data,'$.preview') IS NOT json_extract(NEW.data,'$.preview')
           OR json_extract(OLD.body,'$.text') IS NOT json_extract(NEW.body,'$.text')
         BEGIN
           DELETE FROM local_embeddings WHERE account_id=NEW.account_id AND message_id=NEW.id;
         END;
         PRAGMA user_version=6;
         COMMIT;",
    )
}

// Este índice adicional permite volver a abrir la caché desde versiones anteriores.
pub(super) fn initialize_granite(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "BEGIN IMMEDIATE;
         CREATE TABLE IF NOT EXISTS granite_embeddings (
             account_id TEXT NOT NULL, message_id TEXT NOT NULL, model TEXT NOT NULL,
             vector BLOB NOT NULL CHECK(length(vector) = 1536), category TEXT,
             PRIMARY KEY(account_id, message_id),
             FOREIGN KEY(account_id, message_id) REFERENCES messages(account_id,id) ON DELETE CASCADE
         );
         CREATE TRIGGER IF NOT EXISTS granite_embedding_update AFTER UPDATE OF folder_id,data,body ON messages
         WHEN OLD.folder_id IS NOT NEW.folder_id
           OR json_extract(OLD.data,'$.subject') IS NOT json_extract(NEW.data,'$.subject')
           OR json_extract(OLD.data,'$.preview') IS NOT json_extract(NEW.data,'$.preview')
           OR json_extract(OLD.body,'$.text') IS NOT json_extract(NEW.body,'$.text')
         BEGIN
           DELETE FROM granite_embeddings WHERE account_id=NEW.account_id AND message_id=NEW.id;
         END;
         COMMIT;",
    )
}

pub struct Document {
    pub id: String,
    pub text: String,
}

pub fn pending(account: &str, index: Index) -> Result<Vec<Document>, String> {
    with_db(|db| {
        let sql = format!(
            "SELECT m.id,{TEXT} FROM messages m
            LEFT JOIN {} e ON e.account_id=m.account_id AND e.message_id=m.id AND e.model=?2
            WHERE m.account_id=?1 AND e.message_id IS NULL AND {ELIGIBLE} AND {TEXT}<>''
            ORDER BY m.received_at DESC,m.id LIMIT ?3",
            index.table()
        );
        let mut statement = db.prepare_cached(&sql)?;
        statement
            .query_map(params![account, index.model(), npu::BATCH as u32], |row| {
                Ok(Document {
                    id: row.get(0)?,
                    text: row.get(1)?,
                })
            })?
            .collect()
    })
}

pub fn save(
    account: &str,
    index: Index,
    documents: &[Document],
    vectors: &[Vec<f32>],
    categories: Option<&[Option<Category>]>,
) -> Result<usize, String> {
    with_db(|db| {
        let tx = db.unchecked_transaction()?;
        let mut saved = 0;
        {
            let sql = format!("INSERT INTO {} (account_id,message_id,model,vector,category)
                SELECT m.account_id,m.id,?4,?5,?6 FROM messages m
                WHERE m.account_id=?1 AND m.id=?2 AND {TEXT}=?3 AND {ELIGIBLE}
                ON CONFLICT(account_id,message_id) DO UPDATE SET model=excluded.model,vector=excluded.vector,category=excluded.category", index.table());
            let mut statement = tx.prepare_cached(&sql)?;
            for (position, (document, vector)) in documents.iter().zip(vectors).enumerate() {
                let bytes: Vec<u8> = vector
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect();
                saved += statement.execute(params![
                    account,
                    document.id,
                    document.text,
                    index.model(),
                    bytes,
                    categories
                        .and_then(|items| items[position])
                        .map(Category::key)
                ])?;
            }
        }
        tx.commit()?;
        Ok(saved)
    })
}

pub fn categories(account: &str) -> Result<HashMap<String, Category>, String> {
    with_db(|db| {
        let sql = format!(
            "SELECT m.id,e.category FROM local_embeddings e JOIN messages m
            ON m.account_id=e.account_id AND m.id=e.message_id
            WHERE m.account_id=?1 AND e.model=?2 AND e.category IS NOT NULL AND {ELIGIBLE}"
        );
        let mut statement = db.prepare_cached(&sql)?;
        let rows = statement.query_map(params![account, npu::MODEL], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut result = HashMap::new();
        for row in rows {
            let (id, name) = row?;
            if let Some(category) = Category::ALL
                .into_iter()
                .find(|category| category.key() == name)
            {
                result.insert(id, category);
            }
        }
        Ok(result)
    })
}

pub fn clear(account: Option<&str>) -> Result<(), String> {
    with_db(|db| {
        let tx = db.unchecked_transaction()?;
        for index in [Index::MiniLm, Index::Granite] {
            tx.execute(
                &format!(
                    "DELETE FROM {} WHERE ?1 IS NULL OR account_id=?1",
                    index.table()
                ),
                [account],
            )?;
        }
        tx.commit()
    })
}

pub fn vectors(account: &str, ids: &[String]) -> Result<HashMap<String, Vec<f32>>, String> {
    with_db(|db| {
        let ids = serde_json::to_string(ids).expect("identificadores de mensajes");
        let mut statement = db.prepare_cached(
            "SELECT message_id,vector FROM local_embeddings
            WHERE account_id=?1 AND model=?2 AND message_id IN (SELECT value FROM json_each(?3))",
        )?;
        statement
            .query_map(params![account, npu::MODEL, ids], |row| {
                let bytes: Vec<u8> = row.get(1)?;
                let vector = bytes
                    .chunks_exact(4)
                    .map(|part| f32::from_le_bytes(part.try_into().expect("cuatro bytes")))
                    .collect();
                Ok((row.get(0)?, vector))
            })?
            .collect()
    })
}

pub fn counts(accounts: &[String], index: Index) -> Result<(usize, usize), String> {
    with_db(|db| {
        let ids = serde_json::to_string(accounts).expect("IDs de cuentas");
        let sql = format!(
            "SELECT count(e.message_id),count(*) FROM messages m
            LEFT JOIN {} e ON e.account_id=m.account_id AND e.message_id=m.id AND e.model=?2
            WHERE m.account_id IN (SELECT value FROM json_each(?1)) AND {ELIGIBLE} AND {TEXT}<>''",
            index.table()
        );
        db.query_row(&sql, params![ids, index.model()], |row| {
            Ok((
                row.get::<_, u32>(0)? as usize,
                row.get::<_, u32>(1)? as usize,
            ))
        })
    })
}

pub fn search(
    accounts: &[String],
    filters: &MailSearch,
    index: Index,
    vector: &[f32],
) -> Result<Vec<SearchHit>, String> {
    with_db(|db| {
        let ids = serde_json::to_string(accounts).expect("IDs de cuentas");
        let sql = format!(
            "SELECT m.account_id,m.data,e.vector,
            (COALESCE(json_extract(m.data,'$.has_attachments'),0)=1
            OR COALESCE(json_array_length(m.body,'$.attachments'),0)>0) has_files FROM {} e
            JOIN messages m ON m.account_id=e.account_id AND m.id=e.message_id
            WHERE m.account_id IN (SELECT value FROM json_each(?1)) AND e.model=?2 AND {ELIGIBLE}
            AND (?3 IS NULL OR m.received_at>=?3) AND (?4 IS NULL OR m.received_at<?4)
            AND (?5 IS NULL OR has_files=?5)",
            index.table()
        );
        let mut statement = db.prepare_cached(&sql)?;
        let mut rows = statement.query(params![
            ids,
            index.model(),
            filters.after,
            filters.before,
            filters.attachments
        ])?;
        let minimum = match index {
            Index::MiniLm => 0.24,
            Index::Granite => 0.78,
        };
        let mut results = Vec::new();
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(2)?;
            let score: f32 = bytes
                .chunks_exact(4)
                .zip(vector)
                .map(|(bytes, value)| {
                    f32::from_le_bytes(bytes.try_into().expect("cuatro bytes")) * value
                })
                .sum();
            if !score.is_finite() || score < minimum {
                continue;
            }
            let message: crate::model::MailMessage = decode(row, 1)?;
            results.push((
                score,
                SearchHit {
                    account_id: row.get(0)?,
                    has_files: row.get(3)?,
                    message,
                },
            ));
        }
        results.sort_by(|(a, left), (b, right)| {
            b.total_cmp(a)
                .then_with(|| right.message.date_epoch.cmp(&left.message.date_epoch))
                .then_with(|| left.account_id.cmp(&right.account_id))
                .then_with(|| left.message.id.cmp(&right.message.id))
        });
        Ok(results.into_iter().take(30).map(|(_, hit)| hit).collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FolderRole, MailFolder, MailMessage, MessageBody};
    use crate::storage::MailCache;
    use crate::storage::mail_db::{initialize, save_body_in, save_in};

    #[test]
    fn vectors_survive_read_flags_and_cascade_on_new_content_or_message_removal() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let folder = MailFolder {
            id: "in".into(),
            role: FolderRole::Inbox,
            ..Default::default()
        };
        let mut message = MailMessage {
            id: "m".into(),
            folder_id: folder.id.clone(),
            subject: "Acta".into(),
            unread: true,
            ..Default::default()
        };
        let save = |message: &MailMessage| {
            save_in(
                &db,
                "a",
                0,
                &MailCache {
                    folders: vec![folder.clone()],
                    messages: vec![message.clone()],
                    ..Default::default()
                },
            )
            .unwrap();
        };
        let insert = || {
            for index in [Index::MiniLm, Index::Granite] {
                db.execute(
                    &format!(
                        "INSERT INTO {} VALUES ('a','m',?1,zeroblob(1536),NULL)",
                        index.table()
                    ),
                    [index.model()],
                )
                .unwrap();
            }
        };
        let count = || {
            [Index::MiniLm, Index::Granite].map(|index| {
                db.query_row(
                    &format!("SELECT count(*) FROM {}", index.table()),
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
            })
        };
        save(&message);
        insert();
        message.unread = false;
        save(&message);
        assert_eq!(count(), [1, 1]);
        save_body_in(
            &db,
            "a",
            "m",
            &MessageBody {
                text: "Cuerpo descargado".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(count(), [0, 0]);
        insert();
        db.execute("DELETE FROM accounts WHERE id='a'", []).unwrap();
        assert_eq!(count(), [0, 0]);
    }
}
