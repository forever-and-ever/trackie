use std::collections::HashMap;
use std::fs::{DirBuilder, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use jiff::{Timestamp, tz::TimeZone};
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};

use crate::{
    Carrier, Failure, History, Parcel, Sources, TrackingNumber, radar::restore_checkpoint_status,
};

/// From an answered check to the parcel's next.
const INTERVAL: i64 = 4 * 60 * 60;
/// From a first failed check to the next; each further failure doubles it, up to `INTERVAL`.
const RETRY: i64 = 15 * 60;
/// How long a source that refused is left alone.
const PAUSE: i64 = 24 * 60 * 60;

enum Checked {
    Answered,
    /// No source answered; the text is the fault the parcel now carries.
    Failed(String),
    /// Every source is paused, until the given time where any serves the carrier.
    Paused(Option<i64>),
}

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
                next_check INTEGER,
                retry INTEGER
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
        // Earlier books retried a failed check no sooner than an answered one.
        if !schema.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('parcel') WHERE name = 'retry')",
            [],
            |row| row.get(0),
        )? {
            schema.execute_batch("ALTER TABLE parcel ADD COLUMN retry INTEGER;")?;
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
        if reserved {
            match self.check(id, number, &carrier, sources)? {
                Checked::Answered => return Ok(()),
                Checked::Failed(fault) => {
                    bail!("parcel saved, but tracking could not be updated: {fault}")
                }
                Checked::Paused(_) => {}
            }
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

    /// How many parcels await a check that is due.
    pub fn due(&self) -> Result<u32> {
        Ok(self.0.query_row(
            "SELECT COUNT(*) FROM parcel WHERE next_check <= ?1",
            [Timestamp::now().as_second()],
            |row| row.get(0),
        )?)
    }

    /// Makes every undelivered parcel due now; the checks follow one at a time.
    pub fn hasten(&mut self) -> Result<()> {
        self.0.execute(
            "UPDATE parcel SET next_check = ?1 WHERE next_check > ?1",
            [Timestamp::now().as_second()],
        )?;
        Ok(())
    }

    pub fn refresh_one(&mut self, sources: &Sources<'_>) -> Result<bool> {
        let now = Timestamp::now().as_second();
        let due = self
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
        let Some(due) = due else {
            return Ok(false);
        };
        self.check_row(due, sources)?;
        Ok(true)
    }

    /// Checks one parcel at once, whenever it was next due. A paused source stays paused.
    pub fn check_now(&mut self, id: i64, sources: &Sources<'_>) -> Result<()> {
        let row = self
            .0
            .query_row(
                "UPDATE parcel SET next_check = ?2 + ?3 WHERE id = ?1
                 RETURNING id, number, carrier",
                params![id, Timestamp::now().as_second(), INTERVAL],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .context("the parcel is no longer in the book")?;
        match self.check_row(row, sources)? {
            // A failure is the parcel's own fault to show.
            Checked::Answered | Checked::Failed(_) => Ok(()),
            Checked::Paused(Some(resume)) => bail!(
                "every source for this carrier is paused until {}",
                Timestamp::from_second(resume)?
                    .to_zoned(TimeZone::system())
                    .strftime("%a %H:%M")
            ),
            Checked::Paused(None) => bail!("no source tracks this carrier"),
        }
    }

    fn check_row(
        &mut self,
        (id, number, carrier): (i64, String, String),
        sources: &Sources<'_>,
    ) -> Result<Checked> {
        self.check(
            id,
            &TrackingNumber::parse(&number)?,
            &serde_json::from_str(&carrier)?,
            sources,
        )
    }

    /// Asks the parcel's sources in order, passing over paused ones, until one answers.
    fn check(
        &mut self,
        id: i64,
        number: &TrackingNumber,
        carrier: &Carrier,
        sources: &Sources<'_>,
    ) -> Result<Checked> {
        let mut pauses: HashMap<String, i64> = self
            .0
            .prepare("SELECT source, until FROM pause WHERE until > ?1")?
            .query_map([Timestamp::now().as_second()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut faults = Vec::new();
        for (provider, source) in sources.serving(carrier) {
            if pauses.contains_key(source) {
                continue;
            }
            match provider.lookup(number, carrier) {
                Ok(history) => {
                    self.0.execute(
                        "UPDATE parcel SET history = ?2, fault = NULL, retry = NULL, next_check = ?3
                         WHERE id = ?1",
                        params![
                            id,
                            serde_json::to_string(&history)?,
                            (!history.delivered).then_some(Timestamp::now().as_second() + INTERVAL)
                        ],
                    )?;
                    return Ok(Checked::Answered);
                }
                Err(error) => {
                    // The log keeps the whole failure; the parcel, its headline.
                    eprintln!("{source}: {error:#}");
                    if matches!(error, Failure::Refused(_)) {
                        let until = Timestamp::now().as_second() + PAUSE;
                        self.0.execute(
                            "INSERT INTO pause VALUES (?1, ?2)
                             ON CONFLICT(source) DO UPDATE SET until = excluded.until",
                            params![source, until],
                        )?;
                        pauses.insert(source.to_owned(), until);
                    }
                    faults.push(error.to_string());
                }
            }
        }
        // A parcel whose every source is paused sleeps until the first of them resumes.
        let resume = sources
            .serving(carrier)
            .map(|(_, source)| pauses.get(source).copied())
            .collect::<Option<Vec<_>>>()
            .and_then(|pauses| pauses.into_iter().min());
        if faults.is_empty() {
            if let Some(resume) = resume {
                self.0.execute(
                    "UPDATE parcel SET next_check = MAX(next_check, ?2) WHERE id = ?1",
                    params![id, resume],
                )?;
            }
            return Ok(Checked::Paused(resume));
        }
        // Every source that failed is named: the last one alone can hide the carrier's own.
        let fault = faults.join("; ");
        let transaction = self.0.transaction()?;
        transaction.execute(
            "UPDATE parcel SET fault = ?2, retry = MIN(?3, COALESCE(retry * 2, ?4)) WHERE id = ?1",
            params![id, fault, INTERVAL, RETRY],
        )?;
        transaction.execute(
            "UPDATE parcel SET next_check = MAX(?2 + retry, ?3) WHERE id = ?1",
            params![id, Timestamp::now().as_second(), resume.unwrap_or(0)],
        )?;
        transaction.commit()?;
        Ok(Checked::Failed(fault))
    }
}

#[cfg(test)]
mod tests;
