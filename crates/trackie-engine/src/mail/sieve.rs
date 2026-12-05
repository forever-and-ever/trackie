//! The dumb filter: finds the tracking numbers a message names, by format, checksum and the
//! words around them. Nothing here understands the message.

use std::collections::HashSet;
use std::sync::LazyLock;

use mail_parser::{MessageParser, decoders::html::html_to_text};
use scraper::{Html, Selector};

use crate::{Carrier, TrackingNumber};

/// Hosts whose links name a parcel of their own.
const CARRIERS: [&str; 9] = [
    "ups.com",
    "usps.com",
    "fedex.com",
    "dhl.com",
    "dhl.de",
    "ontrac.com",
    "lasership.com",
    "canadapost-postescanada.ca",
    "royalmail.com",
];
/// Words that make a number beside them a tracking number rather than an order or a phone.
const CUES: [&str; 6] = [
    "track", "shipment", "shipped", "shipping", "carrier", "courier",
];
/// How far before a number, in bytes, a cue still speaks of it.
const BEFORE: usize = 240;
/// How far after.
const AFTER: usize = 80;
/// The most of a message's text that is kept for describing it.
const KEPT: usize = 6000;

pub struct Sighting {
    pub number: TrackingNumber,
    pub carrier: Carrier,
}

/// A message that names at least one tracking number.
pub struct Letter {
    /// The sender's name, or address where it gives none.
    pub sender: String,
    /// When it was sent, in seconds since the epoch.
    pub sent: Option<i64>,
    pub subject: String,
    /// The start of its text, with runs of blank space collapsed.
    pub text: String,
    pub sightings: Vec<Sighting>,
}

pub fn sift(raw: &[u8]) -> Option<Letter> {
    let message = MessageParser::default().parse(raw)?;
    let mut text = String::new();
    let mut links = Vec::new();
    for body in message.text_bodies() {
        text.push_str(&body);
        text.push('\n');
    }
    for body in message.html_bodies() {
        text.push_str(&html_to_text(&body));
        text.push('\n');
        links.extend(
            Html::parse_document(&body)
                .select(&ANCHOR)
                .filter_map(|anchor| anchor.value().attr("href"))
                .map(str::to_owned),
        );
    }
    links.extend(
        text.split_whitespace()
            .filter(|word| word.starts_with("http"))
            .map(str::to_owned),
    );

    let mut seen = HashSet::new();
    let mut sightings = Vec::new();
    let lowered = text.to_ascii_lowercase();
    // Whether the candidate is a tracking number, which is sighted once. Many a figure passes
    // for some carrier's all-digit number, so outside a carrier's link such a number counts
    // only where the letter names that carrier.
    let mut sight = |candidate: &str, linked: bool| {
        let Some((number, carrier)) = TrackingNumber::parse(candidate)
            .ok()
            .and_then(|number| Some((number.clone(), number.carrier().ok()?)))
            .filter(|(number, carrier)| {
                linked
                    || number
                        .as_str()
                        .bytes()
                        .any(|byte| byte.is_ascii_alphabetic())
                    || names(&lowered, &carrier.name)
            })
        else {
            return false;
        };
        if seen.insert(number.as_str().to_owned()) {
            sightings.push(Sighting { number, carrier });
        }
        true
    };
    // A carrier's own link names its parcel outright.
    for link in &links {
        let Some((host, path)) = link.split_once("://").and_then(|(_, rest)| {
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            Some((rest.get(..end)?, rest.get(end..)?))
        }) else {
            continue;
        };
        let host = host.to_ascii_lowercase();
        if CARRIERS
            .iter()
            .any(|carrier| host == *carrier || host.ends_with(&format!(".{carrier}")))
        {
            path.replace("%2C", ",")
                .replace("%2c", ",")
                .split(|character: char| !character.is_ascii_alphanumeric())
                .filter(|word| plausible(word))
                .for_each(|word| {
                    sight(word, true);
                });
        }
    }
    // Elsewhere a number needs a cue beside it.
    for (at, readings) in candidates(&text) {
        let window = lowered
            .get(
                lowered.floor_char_boundary(at.saturating_sub(BEFORE))
                    ..lowered
                        .ceil_char_boundary((at + readings[0].len() + AFTER).min(lowered.len())),
            )
            .unwrap_or_default();
        if CUES.iter().any(|cue| window.contains(cue)) {
            readings.iter().any(|reading| sight(reading, false));
        }
    }
    if sightings.is_empty() {
        return None;
    }
    let sender = message
        .from()
        .and_then(|from| from.first())
        .and_then(|sender| {
            sender
                .name()
                .map(|name| unaliased(name.trim()))
                .filter(|name| !name.is_empty())
                .or(sender.address())
                .map(str::to_owned)
        });
    let mut kept = String::new();
    for word in text.split_whitespace() {
        if kept.len() + word.len() >= KEPT {
            break;
        }
        if !kept.is_empty() {
            kept.push(' ');
        }
        kept.push_str(word);
    }
    Some(Letter {
        sender: sender.unwrap_or_default(),
        sent: message.date().map(|date| date.to_timestamp()),
        subject: message.subject().unwrap_or_default().to_owned(),
        text: kept,
        sightings,
    })
}

/// Whether the lowered text names the carrier, in full or, where its name runs to three words,
/// by its initials.
fn names(lowered: &str, carrier: &str) -> bool {
    let name = carrier.to_ascii_lowercase();
    let words: Vec<_> = name.split_whitespace().collect();
    let initials: String = words
        .iter()
        .filter_map(|word| word.chars().next())
        .collect();
    let word = |needle: &str| {
        lowered.match_indices(needle).any(|(at, _)| {
            let bounded = |byte: Option<&u8>| byte.is_none_or(|byte| !byte.is_ascii_alphanumeric());
            bounded(
                at.checked_sub(1)
                    .and_then(|before| lowered.as_bytes().get(before)),
            ) && bounded(lowered.as_bytes().get(at + needle.len()))
        })
    };
    word(&name) || (words.len() >= 3 && word(&initials))
}

/// Whether a run of letters and digits has the makings of a tracking number.
fn plausible(word: &str) -> bool {
    (8..=40).contains(&word.len()) && word.bytes().filter(u8::is_ascii_digit).count() >= 7
}

/// Where each run of letters and digits begins, with its readings, longest first. Carriers
/// print long numbers in groups, so digit groups that single spaces divide read as one number;
/// since the last groups may be other figures, the reading shrinks a group at a time.
fn candidates(text: &str) -> Vec<(usize, Vec<String>)> {
    let bytes = text.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    for (at, byte) in bytes.iter().enumerate() {
        match (byte.is_ascii_alphanumeric(), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                runs.push((from, at));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        runs.push((from, bytes.len()));
    }
    let digits = |(from, to): (usize, usize)| bytes[from..to].iter().all(u8::is_ascii_digit);
    let mut found = Vec::new();
    let mut index = 0;
    while let Some(&(from, mut to)) = runs.get(index) {
        let mut readings = vec![text[from..to].to_owned()];
        index += 1;
        if digits((from, to)) {
            while let Some(&(next, end)) = runs.get(index)
                && digits((next, end))
                && &bytes[to..next] == b" "
                && readings[0].len() + end - next <= 40
            {
                readings.insert(0, format!("{}{}", readings[0], &text[next..end]));
                to = end;
                index += 1;
            }
        }
        readings.retain(|reading| plausible(reading));
        if !readings.is_empty() {
            found.push((from, readings));
        }
    }
    found
}

#[expect(
    clippy::expect_used,
    reason = "a static CSS selector is product source, not mail"
)]
static ANCHOR: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a[href]").expect("static CSS selector"));

/// A forwarding alias writes its sender as `Name - user at host`; the name alone.
fn unaliased(name: &str) -> &str {
    name.rsplit_once(" - ")
        .filter(|(_, relayed)| {
            let mut words = relayed.split(' ');
            matches!(
                [words.next(), words.next(), words.next(), words.next()],
                [Some(_), Some("at"), Some(host), None] if host.contains('.')
            )
        })
        .map_or(name, |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::sift;

    #[test]
    fn sights_grouped_and_linked_numbers_but_no_order_phone_or_stranger_link() {
        let letter = sift(include_bytes!("../../tests/fixtures/shipping-notice.eml"))
            .expect("a letter naming parcels");
        let mut sighted: Vec<_> = letter
            .sightings
            .iter()
            .map(|sighting| (sighting.number.as_str(), sighting.carrier.name.as_str()))
            .collect();
        sighted.sort_unstable();
        assert_eq!(
            sighted,
            [
                ("1Z999AA10123456784", "UPS"),
                ("9405511899223197428490", "United States Postal Service"),
            ]
        );
        assert_eq!(letter.sender, "Hollow Reed Instruments");
    }
}
