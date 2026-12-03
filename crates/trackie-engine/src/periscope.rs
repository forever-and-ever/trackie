//! Reads a carrier's own tracking page through a private browser.

mod browser;
mod ups;
mod usps;

use std::env::{split_paths, var_os};
use std::time::{Duration, Instant};

use anyhow::Context as _;

use self::browser::{Berth, Browser};
use crate::{Carrier, Failure, History, Provider, TrackingNumber, paths};

const BROWSERS: [&str; 5] = [
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "chrome",
];
/// Bounds one lookup: both browser launches and every wait on the carrier.
const BOUND: Duration = Duration::from_secs(45);

/// A carrier whose own tracking page Trackie reads.
#[derive(Clone, Copy)]
enum Quarry {
    Ups,
    Usps,
}

impl Quarry {
    fn of(carrier: &Carrier) -> Option<Self> {
        match carrier.name.as_str() {
            "UPS" => Some(Self::Ups),
            "United States Postal Service" => Some(Self::Usps),
            _ => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Ups => ups::NAME,
            Self::Usps => usps::NAME,
        }
    }
}

pub struct Periscope;

impl Provider for Periscope {
    fn source(&self, carrier: &Carrier) -> Option<&'static str> {
        Quarry::of(carrier).map(Quarry::name)
    }

    fn lookup(&self, number: &TrackingNumber, carrier: &Carrier) -> Result<History, Failure> {
        let quarry = Quarry::of(carrier).context("Trackie reads no page of this carrier")?;
        let path = var_os("PATH").unwrap_or_default();
        let binary = BROWSERS
            .iter()
            .flat_map(|name| split_paths(&path).map(move |directory| directory.join(name)))
            .find(|candidate| candidate.is_file())
            .context("no Chromium or Chrome browser on PATH")?;
        let berth = Berth::claim(paths()?.cache_dir())?;
        let deadline = Instant::now() + BOUND;
        // Both carriers refuse a browser whose user agent says it is headless, and only a
        // running browser reports its user agent: the first launch asks for it, the second
        // presents it without that word.
        let agent = Browser::launch(&binary, &berth, None, deadline)?
            .user_agent()?
            .replace("Headless", "");
        let mut browser = Browser::launch(&binary, &berth, Some(&agent), deadline)?;
        let mut tab = browser.open()?;
        match quarry {
            Quarry::Ups => ups::sight(&mut tab, number),
            Quarry::Usps => usps::sight(&mut tab, number),
        }
    }
}
