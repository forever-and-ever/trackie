use std::sync::LazyLock;
use std::time::Duration;
use ureq::ResponseExt as _;
use ureq::http::header::LOCATION;

use anyhow::{Context as _, Result};
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use ureq::{Agent, Error, http::StatusCode};

use crate::{Carrier, Failure, History, Provider, Scan, TrackingNumber, When};

const ORIGIN: &str = "https://packageradar.com";
const NAME: &str = "PackageRadar";

pub(super) const USER_AGENT: &str = concat!(
    "Trackie/",
    env!("CARGO_PKG_VERSION"),
    " (parcel tracking client)"
);

pub struct Radar(Agent);

impl Radar {
    pub fn new() -> Self {
        Self(
            Agent::config_builder()
                .user_agent(USER_AGENT)
                .timeout_global(Some(Duration::from_secs(30)))
                .max_redirects(0)
                .max_redirects_will_error(false)
                .build()
                .into(),
        )
    }
}

impl Default for Radar {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider for Radar {
    fn source(&self, _: &Carrier) -> Option<&'static str> {
        Some(NAME)
    }

    fn lookup(&self, number: &TrackingNumber, _: &Carrier) -> Result<History, Failure> {
        let mut page = self
            .0
            .post(format!("{ORIGIN}/form"))
            .send_form([("tracking_form[tracking_number]", number.as_str())])
            .map_err(connection_failure)?;
        if page.status().is_redirection() {
            let location = page
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .context("PackageRadar supplied no tracking address")?;
            let target = if location.starts_with("/courier/") {
                format!("{ORIGIN}{location}")
            } else if location.starts_with("https://packageradar.com/courier/") {
                location.to_owned()
            } else {
                return Err(Failure::Refused(NAME));
            };
            page = self.0.get(target).call().map_err(connection_failure)?;
        }
        let address = page.get_uri().to_string();
        let body = page
            .body_mut()
            .with_config()
            .limit(2_000_000)
            .read_to_string()
            .context("read PackageRadar tracking page")?;
        match decode(&body, &address)? {
            Page::Tracked(history) => Ok(history),
            Page::Queued(id) => {
                let mut response = self
                    .0
                    .get(format!("{ORIGIN}/ajax/track/{id}/check"))
                    .header("X-Requested-With", "XMLHttpRequest")
                    .call()
                    .map_err(connection_failure)?;
                let Reply { result, data } = response
                    .body_mut()
                    .with_config()
                    .limit(2_000_000)
                    .read_json()
                    .context("read PackageRadar check response")?;
                match (result.as_str(), data) {
                    ("ok", Some(fragment)) => match decode(&fragment, &address)? {
                        Page::Tracked(history) => Ok(history),
                        _ => Err(Failure::NoHistory(NAME)),
                    },
                    ("waiting" | "not_found", _) => Err(Failure::NoHistory(NAME)),
                    ("captcha", _) => Err(Failure::Refused(NAME)),
                    _ => Err(Failure::Other(anyhow::anyhow!(
                        "unrecognized PackageRadar check result: {result}"
                    ))),
                }
            }
            Page::Empty => Err(Failure::NoHistory(NAME)),
        }
    }
}

fn connection_failure(error: Error) -> Failure {
    match error {
        Error::StatusCode(status)
            if matches!(
                StatusCode::from_u16(status),
                Ok(StatusCode::FORBIDDEN
                    | StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::UNAUTHORIZED)
            ) =>
        {
            Failure::Refused(NAME)
        }
        error => Failure::Other(anyhow::Error::new(error).context("contact PackageRadar")),
    }
}

#[derive(Deserialize)]
struct Reply {
    result: String,
    data: Option<String>,
}

enum Page {
    Tracked(History),
    Queued(u64),
    Empty,
}

fn decode(body: &str, address: &str) -> Result<Page, Failure> {
    let document = Html::parse_document(body);
    let mut scans = Vec::new();
    let mut delivered = false;
    for row in document.select(&SELECTORS.rows) {
        let Some(summary) = row.select(&SELECTORS.description).next() else {
            continue;
        };
        let time = row
            .select(&SELECTORS.time)
            .next()
            .and_then(|element| element.attr("datetime"))
            .context("PackageRadar scan has no timestamp")?;
        // The source stamps all carrier-local times with its own UTC offset.
        let when = time
            .get(..19)
            .context("malformed PackageRadar timestamp")?
            .parse()
            .context("malformed PackageRadar local time")?;
        if scans.is_empty() {
            delivered = row.select(&SELECTORS.delivery).next().is_some();
        }
        scans.push(Scan {
            when: Some(When::Moment(when)),
            description: text(summary),
            place: row
                .select(&SELECTORS.place)
                .next()
                .map(text)
                .filter(|place| !place.is_empty()),
        });
    }

    if !scans.is_empty() {
        if !address.starts_with("https://packageradar.com/courier/") {
            return Err(anyhow::anyhow!("unexpected PackageRadar tracking URL").into());
        }
        let detail = document.select(&SELECTORS.detail).next().map(text);
        scans.reverse();
        return Ok(Page::Tracked(History {
            source: NAME.to_owned(),
            source_url: address.to_owned(),
            status: checkpoint_status(&scans).to_owned(),
            detail,
            delivered,
            expected: None,
            origin: None,
            destination: None,
            scans,
        }));
    }

    if document.select(&SELECTORS.challenge).next().is_some()
        || body.contains("cf-chl-")
        || body.contains("Access Denied")
        || body.contains("Verify you are human")
    {
        return Err(Failure::Refused(NAME));
    }
    Ok(document
        .select(&SELECTORS.id)
        .next()
        .and_then(|element| element.attr("data-tid"))
        .and_then(|id| id.parse().ok())
        .map_or(Page::Empty, Page::Queued))
}

pub(super) fn restore_checkpoint_status(mut history: History) -> History {
    if history.source == NAME {
        // Older books stored banner copy, including subscription prompts.
        let status = checkpoint_status(&history.scans);
        if status != history.status {
            status.clone_into(&mut history.status);
        }
    }
    history
}

fn checkpoint_status(scans: &[Scan]) -> &str {
    scans
        .iter()
        .rev()
        .map(|scan| scan.description.as_str())
        .find(|description| !description.is_empty())
        .unwrap_or_default()
}

pub(super) fn text(element: ElementRef<'_>) -> String {
    element
        .text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

struct Selectors {
    rows: Selector,
    description: Selector,
    time: Selector,
    place: Selector,
    delivery: Selector,
    detail: Selector,
    challenge: Selector,
    id: Selector,
}

#[expect(
    clippy::expect_used,
    reason = "static CSS selectors are product source, not provider input"
)]
static SELECTORS: LazyLock<Selectors> = LazyLock::new(|| {
    let selector = |source| Selector::parse(source).expect("static CSS selector");
    Selectors {
        rows: selector("ul.checkpoints > li"),
        description: selector("strong.checkpoint-status"),
        time: selector("time[datetime]"),
        place: selector("em.text-muted"),
        delivery: selector("i.icon.delivered"),
        detail: selector(".status .additional-info"),
        challenge: selector(".g-recaptcha, #challenge-form, input[name=captcha]"),
        id: selector(".page-track[data-tid]"),
    }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_local_times_and_source_order() {
        let address = "https://packageradar.com/courier/ups/tracking/1Z999AA10123456784";
        let Page::Tracked(history) = decode(
            include_str!("../tests/fixtures/packageradar-ups.html"),
            address,
        )
        .expect("recorded UPS page") else {
            panic!("expected tracked UPS parcel");
        };
        assert!(history.delivered);
        // The banner can contain subscription copy; only a checkpoint is a status.
        assert_eq!(history.status, "Package delivered");
        assert_eq!(history.scans.len(), 2);
        assert_eq!(
            history.scans[0].when.expect("dated scan").to_string(),
            "2025-12-05T10:20:00"
        );
        assert_eq!(
            history.scans[0].place.as_deref(),
            Some("Longview, TX, United States")
        );
        assert_eq!(history.scans[1].description, "Package delivered");
        assert_eq!(
            history.scans[1].when.expect("dated scan").to_string(),
            "2025-12-05T10:29:00"
        );
    }
}
