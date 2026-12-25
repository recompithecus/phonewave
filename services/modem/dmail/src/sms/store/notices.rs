//! What becomes of an MMS notice: it waits, its message was fetched, or it was
//! given up. And the answers that the network still has to get.

use rusqlite::{OptionalExtension, params};

use super::{MmsNotice, Store, conversation_peer, is_blocked};

/// Kept beside `MIGRATIONS` and not as a step of it: these tables are this
/// fork's, and upstream's next step must find its number free.
pub(super) const TABLES: &str = "CREATE TABLE IF NOT EXISTS mms_fates (
         transaction_id TEXT PRIMARY KEY,
         refusals INTEGER NOT NULL DEFAULT 0,
         given_up INTEGER,
         reason TEXT NOT NULL DEFAULT '',
         dismissed INTEGER NOT NULL DEFAULT 0,
         people INTEGER NOT NULL DEFAULT 0
     );
     CREATE TABLE IF NOT EXISTS mms_answers (
         transaction_id TEXT PRIMARY KEY,
         attempts INTEGER NOT NULL DEFAULT 0,
         next_try INTEGER NOT NULL
     );";

/// The notices that nobody gave up, among those still to fetch.
const OPEN: &str = "message IS NULL AND transaction_id NOT IN
     (SELECT transaction_id FROM mms_fates WHERE given_up IS NOT NULL OR dismissed = 1)";

pub const WAITING: &str = "waiting";
pub const FETCHED: &str = "fetched";
pub const GIVEN_UP: &str = "given-up";

/// One row of `ListMmsNotices`: transaction id, the conversation's peer, state,
/// when it came, until when the network keeps the message, its size in octets
/// (0 if unknown), the id of the fetched message (0 before), and how many people
/// share it with its sender counted (0 before, 2 when it is his alone, more for a
/// group).
pub type NoticeRow = (String, String, String, i64, i64, u64, u64, u32);

impl Store {
    /// Every notice, oldest first; without those of blocked senders, those he
    /// dismissed and those whose fetched message was deleted.
    pub fn notices(&self, now: i64) -> rusqlite::Result<Vec<NoticeRow>> {
        let rows: Vec<NoticeRow> = self
            .db
            .prepare(
                "SELECT n.transaction_id, n.sender, n.arrived, n.expires, n.size, n.message,
                        f.given_up IS NOT NULL, coalesce(f.people, 0)
                 FROM mms_notices n LEFT JOIN mms_fates f USING (transaction_id)
                 WHERE coalesce(f.dismissed, 0) = 0
                   AND (n.message IS NULL OR n.message IN (SELECT id FROM messages))
                 ORDER BY n.arrived, n.transaction_id",
            )?
            .query_map([], |r| {
                let message = r.get::<_, Option<i64>>(5)?;
                let (expires, given_up) = (r.get::<_, i64>(3)?, r.get::<_, bool>(6)?);
                let state = match message {
                    Some(_) => FETCHED,
                    // No driver may be there that would give it up.
                    None if given_up || expires <= now => GIVEN_UP,
                    None => WAITING,
                };
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    state.to_owned(),
                    r.get(2)?,
                    expires,
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0) as u64,
                    message.unwrap_or(0) as u64,
                    r.get(7)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = vec![];
        for mut row in rows {
            if !is_blocked(&self.db, &row.1)? {
                row.1 = conversation_peer(&self.db, &row.1)?;
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Whose conversation a notice belongs to; None for a blocked sender.
    pub fn notice_peer(&self, transaction_id: &str) -> rusqlite::Result<Option<String>> {
        let sender: Option<String> = self
            .db
            .query_row(
                "SELECT sender FROM mms_notices WHERE transaction_id = ?1",
                [transaction_id],
                |r| r.get(0),
            )
            .optional()?;
        match sender {
            Some(sender) if !is_blocked(&self.db, &sender)? => {
                conversation_peer(&self.db, &sender).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// The notices to fetch at `now`, oldest first.
    pub fn mms_due(&self, now: i64) -> rusqlite::Result<Vec<MmsNotice>> {
        self.db
            .prepare(&format!(
                "SELECT transaction_id, location, sender, attempts, arrived FROM mms_notices
                 WHERE {OPEN} AND next_try <= ?1 AND expires > ?1 ORDER BY arrived"
            ))?
            .query_map([now], |r| {
                Ok(MmsNotice {
                    transaction_id: r.get(0)?,
                    location: r.get(1)?,
                    sender: r.get(2)?,
                    attempts: r.get(3)?,
                    arrived: r.get(4)?,
                })
            })?
            .collect()
    }

    /// When the next notice falls due, if any is waiting.
    pub fn mms_next(&self) -> rusqlite::Result<Option<i64>> {
        self.first("next_try")
    }

    /// When the first of the waiting notices expires.
    pub fn mms_next_expiry(&self) -> rusqlite::Result<Option<i64>> {
        self.first("expires")
    }

    fn first(&self, column: &str) -> rusqlite::Result<Option<i64>> {
        let sql = format!("SELECT MIN({column}) FROM mms_notices WHERE {OPEN}");
        self.db.query_row(&sql, [], |r| r.get(0))
    }

    /// The transaction ids of notices still to fetch.
    pub(super) fn mms_open(&self) -> rusqlite::Result<Vec<String>> {
        self.db
            .prepare(&format!(
                "SELECT transaction_id FROM mms_notices WHERE {OPEN}"
            ))?
            .query_map([], |r| r.get(0))?
            .collect()
    }

    /// Gives up the notices whose message the network keeps no longer. Returns
    /// their transaction ids.
    pub fn mms_expire(&self, now: i64) -> rusqlite::Result<Vec<String>> {
        let expired: Vec<String> = self
            .db
            .prepare(&format!(
                "SELECT transaction_id FROM mms_notices WHERE {OPEN} AND expires <= ?1"
            ))?
            .query_map([now], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in &expired {
            self.mms_give_up(id, "expired", now)?;
        }
        Ok(expired)
    }

    /// The end of a notice whose message will not come.
    pub fn mms_give_up(
        &self,
        transaction_id: &str,
        reason: &str,
        now: i64,
    ) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO mms_fates (transaction_id, given_up, reason) VALUES (?1, ?2, ?3)
             ON CONFLICT (transaction_id) DO UPDATE SET given_up = ?2, reason = ?3",
            params![transaction_id, now, reason],
        )?;
        Ok(())
    }

    /// How many people the fetched message is shared by.
    pub fn mms_shared_by(&self, transaction_id: &str, people: u32) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO mms_fates (transaction_id, people) VALUES (?1, ?2)
             ON CONFLICT (transaction_id) DO UPDATE SET people = ?2",
            params![transaction_id, people],
        )?;
        Ok(())
    }

    /// The server said no. Returns how often it has by now.
    pub fn mms_refused(&self, transaction_id: &str) -> rusqlite::Result<u32> {
        self.db.query_row(
            "INSERT INTO mms_fates (transaction_id, refusals) VALUES (?1, 1)
             ON CONFLICT (transaction_id) DO UPDATE SET refusals = refusals + 1
             RETURNING refusals",
            [transaction_id],
            |r| r.get(0),
        )
    }

    /// Takes a notice out of the list, and out of what is still to fetch.
    /// False when there is none.
    pub fn mms_dismiss(&self, transaction_id: &str) -> rusqlite::Result<bool> {
        Ok(self.db.execute(
            "INSERT INTO mms_fates (transaction_id, dismissed)
             SELECT transaction_id, 1 FROM mms_notices WHERE transaction_id = ?1
             ON CONFLICT (transaction_id) DO UPDATE SET dismissed = 1",
            [transaction_id],
        )? > 0)
    }

    /// The network has to hear that this one was fetched. Until it does, it
    /// sends the notice again.
    pub fn mms_owe_answer(&self, transaction_id: &str, now: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO mms_answers (transaction_id, next_try) VALUES (?1, ?2)
             ON CONFLICT (transaction_id) DO NOTHING",
            params![transaction_id, now],
        )?;
        Ok(())
    }

    /// Whether the message of this notice is here.
    pub fn mms_is_fetched(&self, transaction_id: &str) -> rusqlite::Result<bool> {
        self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM mms_notices
                 WHERE transaction_id = ?1 AND message IS NOT NULL)",
            [transaction_id],
            |r| r.get(0),
        )
    }

    /// The next answer to send at `now`, and how often it was tried.
    pub fn mms_answer_due(&self, now: i64) -> rusqlite::Result<Option<(String, u32)>> {
        self.db
            .query_row(
                "SELECT transaction_id, attempts FROM mms_answers
                 WHERE next_try <= ?1 ORDER BY next_try LIMIT 1",
                [now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    pub fn mms_next_answer(&self) -> rusqlite::Result<Option<i64>> {
        self.db
            .query_row("SELECT MIN(next_try) FROM mms_answers", [], |r| r.get(0))
    }

    /// The answer arrived, or nobody waits for it any more.
    pub fn mms_answered(&self, transaction_id: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "DELETE FROM mms_answers WHERE transaction_id = ?1",
            [transaction_id],
        )?;
        Ok(())
    }

    pub fn mms_answer_again(&self, transaction_id: &str, next_try: i64) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE mms_answers SET attempts = attempts + 1, next_try = ?2
             WHERE transaction_id = ?1",
            params![transaction_id, next_try],
        )?;
        Ok(())
    }
}
