mod book;
mod gazetteer;
mod radar;

use std::fmt::{Display, Formatter};

use anyhow::{Context as _, Result, ensure};
use directories::ProjectDirs;
use jiff::civil::DateTime;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use trackie_contract::PRODUCT_IDENTIFIER;

pub use book::Book;
pub use gazetteer::{Gazetteer, Place};
pub use radar::Radar;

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

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scan {
    pub when: DateTime,
    pub description: String,
    pub place: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct History {
    pub source: String,
    pub source_url: String,
    pub status: String,
    pub detail: Option<String>,
    pub delivered: bool,
    /// Oldest scan first; the source order breaks ties between local times.
    pub scans: Vec<Scan>,
}

#[derive(Clone, Debug)]
pub struct Parcel {
    pub id: i64,
    pub number: TrackingNumber,
    pub carrier: Carrier,
    pub history: Option<History>,
    pub fault: Option<String>,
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
    fn lookup(&self, number: &TrackingNumber) -> Result<History, Failure>;
}

pub struct Sources<'a>(&'a [&'a dyn Provider]);

impl<'a> Sources<'a> {
    pub fn new(chain: &'a [&'a dyn Provider]) -> Self {
        Self(chain)
    }

    fn lookup(&self, number: &TrackingNumber) -> Result<History, Failure> {
        let mut fault = None;
        for provider in self.0 {
            match provider.lookup(number) {
                answer @ (Ok(_) | Err(Failure::Refused(_))) => return answer,
                Err(error) => fault = fault.or(Some(error)),
            }
        }
        Err(fault
            .unwrap_or_else(|| Failure::Other(anyhow::anyhow!("no tracking source configured"))))
    }
}

pub fn register(raw: &str, sources: &Sources<'_>) -> Result<()> {
    let number = TrackingNumber::parse(raw)?;
    Book::open(paths()?.data_dir())?.add(&number, sources)
}
