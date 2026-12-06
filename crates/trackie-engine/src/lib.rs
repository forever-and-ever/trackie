mod book;
mod gazetteer;
#[cfg(all(unix, not(target_os = "android")))]
pub mod mail;
#[cfg(unix)]
mod periscope;
mod posture;
mod radar;

use std::fmt::{Display, Formatter};

use anyhow::{Context as _, Result, ensure};
use directories::ProjectDirs;
use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use trackie_contract::PRODUCT_IDENTIFIER;

pub use book::{Book, Cursor};
pub use gazetteer::{Gazetteer, Place};
pub use posture::Posture;

#[cfg(unix)]
use crate::periscope::Periscope;
use crate::radar::Radar;

pub fn paths() -> Result<ProjectDirs> {
    let (qualifier, suffix) = PRODUCT_IDENTIFIER
        .split_once('.')
        .context("invalid product identifier")?;
    let (organization, application) = suffix
        .split_once('.')
        .context("invalid product identifier")?;
    ProjectDirs::from(qualifier, organization, application)
        .context("this platform exposes no home directory")
}

#[derive(Debug, Error)]
enum NumberFault {
    #[error("Enter a valid tracking number.")]
    Invalid,
    #[error("No supported carrier matches this tracking number. Check it and try again.")]
    Unrecognized,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TrackingNumber(String);

impl TrackingNumber {
    pub fn parse(raw: &str) -> Result<Self> {
        let normalized: String = raw
            .chars()
            .filter(|character| !character.is_ascii_whitespace())
            .map(|character| character.to_ascii_uppercase())
            .collect();
        ensure!(
            (2..=64).contains(&normalized.len())
                && normalized.bytes().all(|byte| byte.is_ascii_alphanumeric()),
            NumberFault::Invalid
        );
        Ok(Self(normalized))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn carrier(&self) -> Result<Carrier> {
        let found = tracking_numbers::track(&self.0).ok_or(NumberFault::Unrecognized)?;
        Ok(Carrier {
            name: found.courier,
            tracking_url: (!found.tracking_url.is_empty()).then_some(found.tracking_url),
        })
    }
}

impl Display for TrackingNumber {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Carrier {
    pub name: String,
    pub tracking_url: Option<String>,
}

/// A time on the carrier's own clock, which names no zone; some scans carry only a day.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(into = "String", try_from = "String")]
pub enum When {
    Moment(DateTime),
    Day(Date),
}

impl Display for When {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Moment(moment) => moment.fmt(f),
            Self::Day(day) => day.fmt(f),
        }
    }
}

impl From<When> for String {
    fn from(when: When) -> Self {
        when.to_string()
    }
}

impl TryFrom<String> for When {
    type Error = jiff::Error;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        // Either parser accepts the other's text; the time separator tells them apart.
        if text.contains('T') {
            text.parse().map(Self::Moment)
        } else {
            text.parse().map(Self::Day)
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scan {
    /// Absent where the carrier dates no such row, as UPS may leave its label's.
    pub when: Option<When>,
    pub description: String,
    pub place: Option<String>,
}

/// The carrier's delivery estimate.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Expected {
    pub day: Date,
    /// The hours in the carrier's words, such as "6:00 P.M. - 8:00 P.M.".
    pub window: Option<String>,
}

impl Display for Expected {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.day.strftime("%a %Y-%m-%d"))?;
        match &self.window {
            Some(window) => write!(formatter, ", {window}"),
            None => Ok(()),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct History {
    pub source: String,
    pub source_url: String,
    pub status: String,
    pub delivered: bool,
    pub expected: Option<Expected>,
    pub destination: Option<String>,
    /// Oldest scan first; the source order breaks ties between local times.
    pub scans: Vec<Scan>,
}

#[derive(Clone, Debug)]
pub struct Parcel {
    pub id: i64,
    pub number: TrackingNumber,
    pub carrier: Carrier,
    /// What the reader calls the parcel.
    pub description: Option<String>,
    pub history: Option<History>,
    pub fault: Option<String>,
    /// Off the map, though still in the book.
    pub archived: bool,
}

/// A parcel the mail suggests, awaiting the reader's verdict.
#[derive(Clone, Debug)]
pub struct Proposal {
    pub number: TrackingNumber,
    pub carrier: Carrier,
    pub description: Option<String>,
    /// Who sent the mail that named the number.
    pub sender: String,
    pub sent: Timestamp,
}

#[derive(Debug, Error)]
pub enum Failure {
    #[error("{0} has no scans for this parcel")]
    NoHistory(&'static str),
    #[error("{0} refused tracking requests; Trackie will wait before trying again")]
    Refused(&'static str),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub trait Provider {
    /// Names the party this provider asks about the carrier's parcels, if it serves the
    /// carrier. A refusal pauses requests to that party alone.
    fn source(&self, carrier: &Carrier) -> Option<&'static str>;

    fn lookup(&self, number: &TrackingNumber, carrier: &Carrier) -> Result<History, Failure>;
}

pub struct Sources<'a>(&'a [&'a dyn Provider]);

impl<'a> Sources<'a> {
    pub fn new(chain: &'a [&'a dyn Provider]) -> Self {
        Self(chain)
    }

    /// The providers serving the carrier, in order, each with the source it asks.
    fn serving(&self, carrier: &Carrier) -> impl Iterator<Item = (&'a dyn Provider, &'static str)> {
        self.0
            .iter()
            .filter_map(move |provider| Some((*provider, provider.source(carrier)?)))
    }
}

/// Runs `ask` with Trackie's sources: the carrier's own tracking page where Trackie reads
/// one, then `PackageRadar`.
pub fn with_sources<R>(ask: impl FnOnce(&Sources<'_>) -> R) -> R {
    ask(&Sources::new(&[
        #[cfg(unix)]
        &Periscope,
        &Radar::new(),
    ]))
}

pub fn register(raw: &str, description: Option<&str>, sources: &Sources<'_>) -> Result<()> {
    let number = TrackingNumber::parse(raw)?;
    Book::open(paths()?.data_dir())?.add(&number, description, sources)
}
