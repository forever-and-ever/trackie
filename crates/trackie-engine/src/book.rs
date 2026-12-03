use std::fs::{DirBuilder, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension as _, params};

use crate::{
    Carrier, Failure, History, Parcel, Sources, TrackingNumber, radar::restore_checkpoint_status,
};

const INTERVAL: i64 = 4 * 60 * 60;
const BACKOFF: i64 = 24 * 60 * 60;

pub struct Book(Connection);

impl Book {
    pub fn open(data: &Path) -> Result<Self> {
        let mut directory = DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        directory.mode(0o700);
        directory
            .create(data)
            .with_context(|| format!("create {}", data.display()))?;

        let path = data.join("parcels.sqlite3");
        let mut database = OpenOptions::new();
        database.write(true).create(true).truncate(false);
        #[cfg(unix)]
        database.mode(0o600);
        database
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS parcel (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                number TEXT NOT NULL UNIQUE,
                carrier TEXT NOT NULL,
                history TEXT,
                fault TEXT,
                next_check INTEGER
            ) STRICT;
            CREATE TABLE IF NOT EXISTS refusal (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                until INTEGER NOT NULL
            ) STRICT;",
        )?;
        Ok(Self(connection))
    }

    pub fn parcels(&self) -> Result<Vec<Parcel>> {
        let mut statement = self
            .0
            .prepare("SELECT id, number, carrier, history, fault FROM parcel ORDER BY id")?;
        let mut rows = statement.query([])?;
        let mut parcels = Vec::new();
        while let Some(row) = rows.next()? {
            let number: String = row.get(1)?;
            let carrier: String = row.get(2)?;
            let history: Option<String> = row.get(3)?;
            parcels.push(Parcel {
                id: row.get(0)?,
                number: TrackingNumber::parse(&number)?,
                carrier: serde_json::from_str::<Carrier>(&carrier)?,
                history: history
                    .as_deref()
                    .map(serde_json::from_str::<History>)
                    .transpose()?
                    .map(restore_checkpoint_status),
                fault: row.get(4)?,
            });
        }
        Ok(parcels)
    }

    pub fn add(&mut self, number: &TrackingNumber, sources: &Sources<'_>) -> Result<()> {
        let carrier = serde_json::to_string(&number.carrier()?)?;
        let now = Timestamp::now().as_second();
        let transaction = self.0.transaction()?;
        let (id, history, fault) = transaction.query_row(
            "INSERT INTO parcel (number, carrier, next_check) VALUES (?1, ?2, ?3)
             ON CONFLICT(number) DO UPDATE SET number = excluded.number
             RETURNING id, history IS NOT NULL, fault",
            params![number.as_str(), carrier, now],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )?;
        let reserved = transaction.execute(
            "UPDATE parcel SET next_check = ?2 + ?3
             WHERE id = ?1 AND next_check <= ?2
             AND NOT EXISTS (SELECT 1 FROM refusal WHERE until > ?2)",
            params![id, now, INTERVAL],
        )? > 0;
        transaction.commit()?;
        if reserved {
            return self.check(id, number, sources);
        }
        if history {
            return Ok(());
        }
        if let Some(fault) = fault {
            bail!("parcel saved; {fault}");
        }
        bail!("parcel saved; tracking will resume after the current check or pause");
    }

    pub fn remove(&mut self, id: i64) -> Result<()> {
        self.0.execute("DELETE FROM parcel WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn next_check(&self) -> Result<Option<Duration>> {
        let seconds: Option<i64> = self.0.query_row(
            "SELECT MAX(MIN(next_check), COALESCE((SELECT until FROM refusal), 0)) FROM parcel",
            [],
            |row| row.get(0),
        )?;
        let now = Timestamp::now().as_second();
        Ok(seconds.map(|deadline| {
            Duration::from_secs(u64::try_from(deadline.saturating_sub(now)).unwrap_or(0))
        }))
    }

    pub fn refresh_one(&mut self, sources: &Sources<'_>) -> Result<bool> {
        let now = Timestamp::now().as_second();
        let due: Option<(i64, String)> = self
            .0
            .query_row(
                "UPDATE parcel SET next_check = ?1 + ?2 WHERE id = (
                SELECT id FROM parcel WHERE next_check <= ?1
                AND NOT EXISTS (SELECT 1 FROM refusal WHERE until > ?1)
                ORDER BY next_check, id LIMIT 1
            ) RETURNING id, number",
                params![now, INTERVAL],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((id, number)) = due else {
            return Ok(false);
        };
        self.check(id, &TrackingNumber::parse(&number)?, sources)?;
        Ok(true)
    }

    fn check(&mut self, id: i64, number: &TrackingNumber, sources: &Sources<'_>) -> Result<()> {
        match sources.lookup(number) {
            Ok(history) => {
                let now = Timestamp::now().as_second();
                self.0.execute(
                    "UPDATE parcel SET history = ?2, fault = NULL, next_check = ?3 WHERE id = ?1",
                    params![
                        id,
                        serde_json::to_string(&history)?,
                        (!history.delivered).then_some(now + INTERVAL)
                    ],
                )?;
                Ok(())
            }
            Err(fault) => {
                let transaction = self.0.transaction()?;
                if matches!(fault, Failure::Refused(_)) {
                    transaction.execute(
                        "INSERT INTO refusal VALUES (1, ?1)
                         ON CONFLICT(singleton) DO UPDATE SET until = excluded.until",
                        [Timestamp::now().as_second() + BACKOFF],
                    )?;
                }
                transaction.execute(
                    "UPDATE parcel SET fault = ?2 WHERE id = ?1",
                    params![id, fault.to_string()],
                )?;
                transaction.commit()?;
                Err(fault).context("parcel saved, but tracking could not be updated")
            }
        }
    }
}

#[cfg(test)]
mod tests;
