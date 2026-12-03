use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context as _, Result};
use jiff::civil::{Date, DateTime};
use scraper::{Html, Selector};

use super::browser::Tab;
use crate::{Failure, History, Scan, TrackingNumber, When, radar::text};

pub const NAME: &str = "USPS";
/// `null` while the document is still being parsed; then its markup if it shows a
/// tracking number, else an empty string.
const PROBE: &str = "document.readyState === 'loading' ? null : \
    document.querySelector('#trackingNum') ? document.documentElement.outerHTML : ''";

pub fn sight(tab: &mut Tab<'_, '_>, number: &TrackingNumber) -> Result<History, Failure> {
    let address = format!("https://tools.usps.com/go/TrackConfirmAction?tLabels={number}");
    // USPS answers a new browser with a page of scripts alone; the tracking page comes
    // on a later navigation. Three navigations without it are a refusal.
    for navigation in 0..3 {
        if navigation > 0 {
            tab.rest(Duration::from_secs(2))?;
        }
        tab.navigate(&address)?;
        let page = loop {
            match tab.evaluate::<Option<String>>(PROBE)? {
                Some(page) => break page,
                None => tab.rest(Duration::from_millis(200))?,
            }
        };
        if !page.is_empty() {
            return decode(&page, address);
        }
    }
    Err(Failure::Refused(NAME))
}

fn decode(page: &str, address: String) -> Result<History, Failure> {
    let document = Html::parse_document(page);
    let mut status = None;
    let mut scans = Vec::new();
    // The page lists the newest step first.
    for step in document.select(&SELECTORS.steps) {
        let part = |selector| {
            step.select(selector)
                .next()
                .map(text)
                .filter(|text| !text.is_empty())
        };
        let Some(date) = part(&SELECTORS.date) else {
            continue;
        };
        let headline = part(&SELECTORS.status);
        let description = part(&SELECTORS.event)
            .or_else(|| headline.clone())
            .context("a USPS scan has no description")?;
        if scans.is_empty() {
            status = headline;
        }
        scans.push(Scan {
            when: Some(moment(&date)?),
            description,
            place: part(&SELECTORS.place),
        });
    }
    scans.reverse();
    let status = status
        .or_else(|| scans.last().map(|scan| scan.description.clone()))
        .ok_or(Failure::NoHistory(NAME))?;
    Ok(History {
        source: NAME.to_owned(),
        source_url: address,
        delivered: status.to_ascii_lowercase().starts_with("delivered"),
        status,
        detail: document.select(&SELECTORS.summary).next().map(text),
        expected: None,
        origin: None,
        destination: None,
        scans,
    })
}

/// USPS writes "December 2, 2026 5:55 AM", and a date alone for a scan without a time.
fn moment(words: &str) -> Result<When> {
    let plain = words.replace(',', "");
    DateTime::strptime("%B %d %Y %I:%M %p", &plain)
        .map(When::Moment)
        .or_else(|_| Date::strptime("%B %d %Y", &plain).map(When::Day))
        .with_context(|| format!("unrecognized USPS scan time: {words}"))
}

struct Selectors {
    steps: Selector,
    status: Selector,
    event: Selector,
    place: Selector,
    date: Selector,
    summary: Selector,
}

#[expect(
    clippy::expect_used,
    reason = "static CSS selectors are product source, not carrier input"
)]
static SELECTORS: LazyLock<Selectors> = LazyLock::new(|| {
    let selector = |source| Selector::parse(source).expect("static CSS selector");
    Selectors {
        steps: selector(".tb-step"),
        status: selector(".tb-status"),
        event: selector(".tb-status-detail"),
        place: selector(".tb-location"),
        date: selector(".tb-date"),
        summary: selector(".banner-content"),
    }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_status_summary_and_dated_steps() {
        let history = decode(
            include_str!("../../tests/fixtures/usps-tracking.html"),
            String::new(),
        )
        .expect("recorded USPS page");
        assert_eq!(history.status, "USPS Awaiting Item");
        assert!(!history.delivered);
        assert!(
            history
                .detail
                .expect("latest update")
                .starts_with("A shipping label has been prepared for your item.")
        );
        let [scan] = &history.scans[..] else {
            panic!("expected the one recorded step");
        };
        assert_eq!(scan.description, "Shipping Label Created");
        assert_eq!(scan.place.as_deref(), Some("LONGVIEW, TX 75601"));
        assert_eq!(
            scan.when.expect("dated scan").to_string(),
            "2026-12-02T05:55:00"
        );
        assert_eq!(
            moment("December 3, 2026").expect("dated step").to_string(),
            "2026-12-03"
        );
    }
}
