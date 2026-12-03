use std::collections::HashMap;
use std::fs::{DirBuilder, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};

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
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        let schema = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        schema.execute_batch(
            "CREATE TABLE IF NOT EXISTS parcel (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                number TEXT NOT NULL UNIQUE,
                carrier TEXT NOT NULL,
                history TEXT,
                fault TEXT,
                next_check INTEGER
            ) STRICT;
            CREATE TABLE IF NOT EXISTS pause (
                source TEXT PRIMARY KEY,
                until INTEGER NOT NULL
            ) STRICT;",
        )?;
        // Earlier books paused every request in `refusal`; PackageRadar was then the one source.
        if schema.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE name = 'refusal')",
            [],
            |row| row.get(0),
        )? {
            schema.execute_batch(
                "INSERT OR REPLACE INTO pause SELECT 'PackageRadar', until FROM refusal;
                 DROP TABLE refusal;",
            )?;
        }
        schema.commit()?;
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
        let carrier = number.carrier()?;
        let now = Timestamp::now().as_second();
        let transaction = self.0.transaction()?;
        let (id, history, fault) = transaction.query_row(
            "INSERT INTO parcel (number, carrier, next_check) VALUES (?1, ?2, ?3)
             ON CONFLICT(number) DO UPDATE SET number = excluded.number
             RETURNING id, history IS NOT NULL, fault",
            params![number.as_str(), serde_json::to_string(&carrier)?, now],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )?;
        let reserved = transaction.execute(
            "UPDATE parcel SET next_check = ?2 + ?3 WHERE id = ?1 AND next_check <= ?2",
            params![id, now, INTERVAL],
        )? > 0;
        transaction.commit()?;
        if reserved && self.check(id, number, &carrier, sources)? {
            return Ok(());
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
        let seconds: Option<i64> =
            self.0
                .query_row("SELECT MIN(next_check) FROM parcel", [], |row| row.get(0))?;
        let now = Timestamp::now().as_second();
        Ok(seconds.map(|deadline| {
            Duration::from_secs(u64::try_from(deadline.saturating_sub(now)).unwrap_or(0))
        }))
    }

    pub fn refresh_one(&mut self, sources: &Sources<'_>) -> Result<bool> {
        let now = Timestamp::now().as_second();
        let due: Option<(i64, String, String)> = self
            .0
            .query_row(
                "UPDATE parcel SET next_check = ?1 + ?2 WHERE id = (
                SELECT id FROM parcel WHERE next_check <= ?1
                ORDER BY next_check, id LIMIT 1
            ) RETURNING id, number, carrier",
                params![now, INTERVAL],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((id, number, carrier)) = due else {
            return Ok(false);
        };
        self.check(
            id,
            &TrackingNumber::parse(&number)?,
            &serde_json::from_str(&carrier)?,
            sources,
        )?;
        Ok(true)
    }

    /// Asks the parcel's sources in order, passing over paused ones, until one answers.
    /// `false` when all of them are paused.
    fn check(
        &mut self,
        id: i64,
        number: &TrackingNumber,
        carrier: &Carrier,
        sources: &Sources<'_>,
    ) -> Result<bool> {
        let mut pauses: HashMap<String, i64> = self
            .0
            .prepare("SELECT source, until FROM pause WHERE until > ?1")?
            .query_map([Timestamp::now().as_second()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut faults: Vec<(&str, Failure)> = Vec::new();
        for (provider, source) in sources.serving(carrier) {
            if pauses.contains_key(source) {
                continue;
            }
            match provider.lookup(number, carrier) {
                Ok(history) => {
                    self.0.execute(
                        "UPDATE parcel SET history = ?2, fault = NULL, next_check = ?3 WHERE id = ?1",
                        params![
                            id,
                            serde_json::to_string(&history)?,
                            (!history.delivered).then_some(Timestamp::now().as_second() + INTERVAL)
                        ],
                    )?;
                    // The parcel keeps the answering source's word; earlier failures are only
                    // logged.
                    for (source, fault) in faults {
                        eprintln!("{source}: {fault:#}");
                    }
                    return Ok(true);
                }
                Err(error) => {
                    if matches!(error, Failure::Refused(_)) {
                        let until = Timestamp::now().as_second() + BACKOFF;
                        self.0.execute(
                            "INSERT INTO pause VALUES (?1, ?2)
                             ON CONFLICT(source) DO UPDATE SET until = excluded.until",
                            params![source, until],
                        )?;
                        pauses.insert(source.to_owned(), until);
                    }
                    faults.push((source, error));
                }
            }
        }
        // A parcel whose every source is paused sleeps until the first of them resumes.
        let resume = sources
            .serving(carrier)
            .map(|(_, source)| pauses.get(source).copied())
            .collect::<Option<Vec<_>>>()
            .and_then(|pauses| pauses.into_iter().min());
        if let Some(resume) = resume {
            self.0.execute(
                "UPDATE parcel SET next_check = MAX(next_check, ?2) WHERE id = ?1",
                params![id, resume],
            )?;
        }
        if faults.is_empty() {
            return Ok(false);
        }
        // Every source that failed is named: the last one alone can hide the carrier's own.
        let told = |fault: fn(&Failure) -> String| {
            faults
                .iter()
                .map(|(_, failure)| fault(failure))
                .collect::<Vec<_>>()
                .join("; ")
        };
        self.0.execute(
            "UPDATE parcel SET fault = ?2 WHERE id = ?1",
            params![id, told(Failure::to_string)],
        )?;
        bail!(
            "parcel saved, but tracking could not be updated: {}",
            told(|failure| format!("{failure:#}"))
        );
    }
}

#[cfg(test)]
mod tests;
