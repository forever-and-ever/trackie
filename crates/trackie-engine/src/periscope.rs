//! Reads a carrier's own tracking page through a private browser: a headless Chromium on a
//! desktop, the system `WebView` on Android.

#[cfg(not(target_os = "android"))]
mod browser;
mod ups;
mod usps;
#[cfg(target_os = "android")]
mod webview;

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde::de::DeserializeOwned;

use crate::{Carrier, Failure, History, Provider, TrackingNumber};

/// Bounds one lookup: starting the browser and every wait on the carrier.
const BOUND: Duration = Duration::from_secs(45);

/// What a carrier's reader asks of a browser tab. Every wait ends at the lookup's deadline.
trait Lens {
    /// Runs `script` at the start of every later document, before the page's own scripts.
    fn prelude(&mut self, script: &str) -> Result<()>;
    /// Returns once the document at `address` replaces the current one.
    fn navigate(&mut self, address: &str) -> Result<()>;
    /// The value of `expression` in the current document.
    fn evaluate<T: DeserializeOwned>(&mut self, expression: &str) -> Result<T>;
    fn rest(&self, pause: Duration) -> Result<()>;
}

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

    fn sight(self, lens: &mut impl Lens, number: &TrackingNumber) -> Result<History, Failure> {
        match self {
            Self::Ups => ups::sight(lens, number),
            Self::Usps => usps::sight(lens, number),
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
        let deadline = Instant::now() + BOUND;
        #[cfg(not(target_os = "android"))]
        return browser::peer(deadline, |tab| quarry.sight(tab, number));
        #[cfg(target_os = "android")]
        return quarry.sight(&mut webview::WebLens::open(deadline)?, number);
    }
}

/// Waits `pause` unless that would outlast `deadline`.
fn rest(pause: Duration, deadline: Instant) -> Result<()> {
    anyhow::ensure!(
        Instant::now() + pause < deadline,
        "the browser did not finish in time"
    );
    std::thread::sleep(pause);
    Ok(())
}
