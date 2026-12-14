use rusqlite::{Connection, OptionalExtension, params};

use super::{decode, encode, with_db};
use crate::model::{MailFolder, MailMessage};

pub(super) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "BEGIN IMMEDIATE;
         CREATE TABLE pending_moves (
             sequence INTEGER PRIMARY KEY AUTOINCREMENT,
             account_id TEXT NOT NULL,
             message_id TEXT NOT NULL,
             mailbox TEXT NOT NULL,
             message TEXT NOT NULL,
             destination TEXT NOT NULL,
             status TEXT NOT NULL DEFAULT 'queued',
             detail TEXT NOT NULL DEFAULT '',
             UNIQUE (account_id, message_id)
         );
         PRAGMA user_version = 5;
         COMMIT;",
    )
}

pub(super) fn migrate_automatic(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "BEGIN IMMEDIATE;
        ALTER TABLE pending_moves ADD COLUMN automatic INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE messages ADD COLUMN local_first_seen INTEGER NOT NULL DEFAULT 0;
        CREATE TRIGGER first_seen_insert AFTER INSERT ON messages BEGIN
            UPDATE messages SET local_first_seen=unixepoch() WHERE account_id=NEW.account_id AND id=NEW.id;
        END;
        CREATE TABLE auto_archive_receipts (
            account_id TEXT NOT NULL, mailbox TEXT NOT NULL, stable_key TEXT NOT NULL,
            PRIMARY KEY(account_id,mailbox,stable_key)
        );
        PRAGMA user_version=7;
        COMMIT;",
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStatus {
    Queued,
    Sending,
    Review,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingMove {
    pub sequence: i64,
    pub mailbox: String,
    pub message: MailMessage,
    pub destination: MailFolder,
    pub status: MoveStatus,
    pub detail: String,
    pub automatic: bool,
}

pub fn recover() -> Result<(), String> {
    with_db(recover_in)
}

fn recover_in(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE pending_moves SET status = 'review', detail = ?1 WHERE status = 'sending'",
        ["Pulse Mail se cerró antes de confirmar el movimiento. Comprueba el buzón antes de repetirlo."],
    )?;
    Ok(())
}

pub fn pending(account: &str) -> Result<Vec<PendingMove>, String> {
    with_db(|db| pending_in(db, account))
}

fn pending_in(db: &Connection, account: &str) -> rusqlite::Result<Vec<PendingMove>> {
    let mut statement = db.prepare_cached(
        "SELECT sequence, mailbox, message, destination, status, detail, automatic FROM pending_moves
         WHERE account_id = ?1 ORDER BY sequence",
    )?;
    let items = statement.query_map([account], |row| {
        let status: String = row.get(4)?;
        Ok(PendingMove {
            sequence: row.get(0)?,
            mailbox: row.get(1)?,
            message: decode(row, 2)?,
            destination: decode(row, 3)?,
            status: match status.as_str() {
                "queued" => MoveStatus::Queued,
                "sending" => MoveStatus::Sending,
                _ => MoveStatus::Review,
            },
            detail: row.get(5)?,
            automatic: row.get(6)?,
        })
    })?;
    items.collect()
}

pub fn stage(
    account: &str,
    mailbox: &str,
    messages: &[MailMessage],
    target: &MailFolder,
) -> Result<usize, String> {
    with_db(|db| stage_in(db, account, mailbox, messages, target))
}

fn stage_in(
    db: &Connection,
    account: &str,
    mailbox: &str,
    messages: &[MailMessage],
    target: &MailFolder,
) -> rusqlite::Result<usize> {
    let tx = db.unchecked_transaction()?;
    let mut updated = 0;
    for message in messages {
        if message.folder_id == target.id {
            updated += tx.execute(
                "DELETE FROM pending_moves WHERE account_id = ?1 AND message_id = ?2 AND status = 'queued'",
                params![account, message.id],
            )?;
        } else {
            updated += tx.execute(
                "INSERT INTO pending_moves (account_id, message_id, mailbox, message, destination) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(account_id, message_id) DO UPDATE SET destination = excluded.destination,
                    message = excluded.message, detail = '', automatic = 0
                 WHERE pending_moves.status = 'queued' AND pending_moves.mailbox = excluded.mailbox",
                params![account, message.id, mailbox, encode(message)?, encode(target)?],
            )?;
        }
    }
    tx.commit()?;
    Ok(updated)
}

pub type AutoCandidate = (String, MailMessage, i64);

pub fn stage_automatic(
    account: &str,
    mailbox: &str,
    messages: &[AutoCandidate],
    target: &MailFolder,
) -> Result<usize, String> {
    with_db(|db| stage_automatic_in(db, account, mailbox, messages, target))
}

fn stage_automatic_in(
    db: &Connection,
    account: &str,
    mailbox: &str,
    messages: &[AutoCandidate],
    target: &MailFolder,
) -> rusqlite::Result<usize> {
    let tx = db.unchecked_transaction()?;
    let mut staged = 0;
    for (key, message, after) in messages {
        let fresh = tx.execute(
            "INSERT OR IGNORE INTO auto_archive_receipts
             SELECT ?1,?2,?3 FROM messages WHERE account_id=?1 AND id=?4 AND local_first_seen>?5",
            params![account, mailbox, key, message.id, after],
        )?;
        if fresh != 0 {
            staged += tx.execute("INSERT OR IGNORE INTO pending_moves
                (account_id,message_id,mailbox,message,destination,automatic) VALUES (?1,?2,?3,?4,?5,1)",
                params![account,message.id,mailbox,encode(message)?,encode(target)?])?;
        }
    }
    tx.commit()?;
    Ok(staged)
}

pub fn claim(account: &str, item: &PendingMove) -> Result<bool, String> {
    with_db(|db| claim_in(db, account, item))
}

fn claim_in(db: &Connection, account: &str, item: &PendingMove) -> rusqlite::Result<bool> {
    Ok(db.execute(
        "UPDATE pending_moves SET status = 'sending', detail = ''
         WHERE account_id = ?1 AND sequence = ?2 AND status = 'queued' AND destination = ?3 AND automatic = ?4",
        params![account, item.sequence, encode(&item.destination)?, item.automatic],
    )? == 1)
}

pub fn fail(account: &str, item: &PendingMove, review: bool, detail: &str) -> Result<(), String> {
    with_db(|db| {
        db.execute(
            "UPDATE pending_moves SET status = ?3, detail = ?4 WHERE account_id = ?1 AND sequence = ?2 AND status = 'sending'",
            params![account, item.sequence, if review { "review" } else { "queued" }, detail],
        )?;
        Ok(())
    })
}

pub fn cancel(account: &str, id: i64) -> Result<bool, String> {
    with_db(|db| cancel_in(db, account, id))
}

pub fn cancel_automatic(account: &str, id: i64) -> Result<bool, String> {
    with_db(|db| {
        Ok(db.execute(
            "DELETE FROM pending_moves WHERE account_id=?1 AND sequence=?2
        AND automatic=1 AND status='queued'",
            params![account, id],
        )? == 1)
    })
}

fn cancel_in(db: &Connection, account: &str, id: i64) -> rusqlite::Result<bool> {
    Ok(db.execute(
        "DELETE FROM pending_moves WHERE account_id = ?1 AND sequence = ?2 AND status <> 'sending'",
        params![account, id],
    )? == 1)
}

pub fn complete(
    account: &str,
    item: &PendingMove,
    replacement: Option<&MailMessage>,
) -> Result<(), String> {
    with_db(|db| complete_in(db, account, item, replacement))
}

fn complete_in(
    db: &Connection,
    account: &str,
    item: &PendingMove,
    replacement: Option<&MailMessage>,
) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    let deleted = tx.execute(
        "DELETE FROM pending_moves WHERE account_id = ?1 AND sequence = ?2 AND status = 'sending'",
        params![account, item.sequence],
    )?;
    if deleted == 0 {
        return Ok(());
    }
    if let Some(new) = replacement {
        let body: Option<String> = tx
            .query_row(
                "SELECT body FROM messages WHERE account_id = ?1 AND id = ?2",
                params![account, item.message.id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        tx.execute(
            "INSERT INTO messages (account_id, id, folder_id, received_at, data, body)
             SELECT id, ?2, ?3, ?4, ?5, ?6 FROM accounts WHERE id = ?1
             ON CONFLICT(account_id, id) DO UPDATE SET
               folder_id = excluded.folder_id, received_at = excluded.received_at,
               data = excluded.data, body = COALESCE(messages.body, excluded.body)",
            params![
                account,
                new.id,
                new.folder_id,
                new.date_epoch,
                encode(new)?,
                body
            ],
        )?;
        if new.id != item.message.id {
            tx.execute(
                "INSERT INTO pending_reads (account_id, message_id, message, is_read, revision)
                 SELECT account_id, ?3, ?4, is_read, revision FROM pending_reads
                 WHERE account_id = ?1 AND message_id = ?2
                 ON CONFLICT(account_id, message_id) DO NOTHING",
                params![account, item.message.id, new.id, encode(new)?],
            )?;
            tx.execute(
                "DELETE FROM pending_reads WHERE account_id = ?1 AND message_id = ?2",
                params![account, item.message.id],
            )?;
        } else {
            tx.execute(
                "UPDATE pending_reads SET message = ?3 WHERE account_id = ?1 AND message_id = ?2",
                params![account, item.message.id, encode(new)?],
            )?;
        }
    }
    if replacement.is_none_or(|new| new.id != item.message.id) {
        tx.execute(
            "DELETE FROM messages WHERE account_id = ?1 AND id = ?2",
            params![account, item.message.id],
        )?;
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MessageBody;
    use crate::storage::MailCache;
    use crate::storage::mail_db::{initialize, load_body_in, load_in, save_body_in, save_in};

    #[test]
    fn autoarchive_reserves_only_new_mail_and_does_not_repeat_a_restored_message() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let original = MailMessage {
            id: "original".into(),
            folder_id: "inbox".into(),
            ..Default::default()
        };
        let resumed = MailMessage {
            id: "restored-with-new-id".into(),
            ..original.clone()
        };
        let archive = MailFolder {
            id: "archive".into(),
            ..Default::default()
        };
        let cache = MailCache {
            messages: vec![original.clone(), resumed.clone()],
            ..Default::default()
        };
        save_in(&db, "a", 0, &cache).unwrap();
        db.execute("UPDATE messages SET local_first_seen=200", [])
            .unwrap();
        let key = "rfc:original@example.test";
        assert_eq!(
            stage_automatic_in(
                &db,
                "a",
                "mailbox",
                &[(key.into(), original.clone(), 200)],
                &archive
            )
            .unwrap(),
            0
        );
        assert_eq!(
            stage_automatic_in(
                &db,
                "a",
                "mailbox",
                &[(key.into(), original, 199)],
                &archive
            )
            .unwrap(),
            1
        );
        let pending = pending_in(&db, "a").unwrap().remove(0);
        assert!(pending.automatic);
        assert!(cancel_in(&db, "a", pending.sequence).unwrap());
        assert_eq!(
            stage_automatic_in(&db, "a", "mailbox", &[(key.into(), resumed, 199)], &archive)
                .unwrap(),
            0
        );
        assert!(pending_in(&db, "a").unwrap().is_empty());
    }

    #[test]
    fn pending_move_can_be_retargeted_and_is_not_replayed_after_an_unconfirmed_send() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let message = MailMessage {
            id: "original".into(),
            folder_id: "inbox".into(),
            ..MailMessage::default()
        };
        let archive = MailFolder {
            id: "archive".into(),
            ..MailFolder::default()
        };
        let trash = MailFolder {
            id: "trash".into(),
            ..MailFolder::default()
        };
        let messages = std::slice::from_ref(&message);
        assert_eq!(
            stage_in(&db, "a", "mailbox", messages, &archive).unwrap(),
            1
        );
        let original_order = pending_in(&db, "a").unwrap().remove(0);
        assert_eq!(stage_in(&db, "a", "mailbox", messages, &trash).unwrap(), 1);
        assert!(!claim_in(&db, "a", &original_order).unwrap());
        let order = pending_in(&db, "a").unwrap().remove(0);
        assert_eq!(order.sequence, original_order.sequence);
        assert_eq!(order.destination.id, "trash");
        assert!(claim_in(&db, "a", &order).unwrap());
        assert!(!cancel_in(&db, "a", order.sequence).unwrap());
        recover_in(&db).unwrap();
        let unconfirmed = pending_in(&db, "a").unwrap().remove(0);
        assert_eq!(unconfirmed.status, MoveStatus::Review);
        assert!(!claim_in(&db, "a", &unconfirmed).unwrap());
        assert_eq!(
            stage_in(&db, "a", "mailbox", messages, &archive).unwrap(),
            0
        );
        assert!(cancel_in(&db, "a", order.sequence).unwrap());
        assert!(pending_in(&db, "a").unwrap().is_empty());
    }

    #[test]
    fn queued_move_preserves_the_downloaded_body_when_the_provider_changes_the_id() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        let original = MailMessage {
            id: "original".into(),
            folder_id: "inbox".into(),
            ..MailMessage::default()
        };
        let archive = MailFolder {
            id: "archive".into(),
            ..MailFolder::default()
        };
        let body = MessageBody {
            text: "El cuerpo descargado".into(),
            ..MessageBody::default()
        };
        let cache = MailCache {
            messages: vec![original.clone()],
            ..MailCache::default()
        };
        save_in(&db, "a", 1, &cache).unwrap();
        assert!(save_body_in(&db, "a", &original.id, &body).unwrap());
        stage_in(
            &db,
            "a",
            "mailbox",
            std::slice::from_ref(&original),
            &archive,
        )
        .unwrap();
        save_in(&db, "a", 2, &MailCache::default()).unwrap();
        assert!(load_body_in(&db, "a", &original.id).unwrap().is_some());

        let order = pending_in(&db, "a").unwrap().remove(0);
        assert!(claim_in(&db, "a", &order).unwrap());
        let moved = MailMessage {
            id: "new".into(),
            folder_id: "archive".into(),
            ..original
        };
        complete_in(&db, "a", &order, Some(&moved)).unwrap();
        assert!(pending_in(&db, "a").unwrap().is_empty());
        assert_eq!(load_in(&db, "a").unwrap().unwrap().messages, [moved]);
        assert!(load_body_in(&db, "a", "original").unwrap().is_none());
        assert_eq!(load_body_in(&db, "a", "new").unwrap(), Some(body));
    }
}
