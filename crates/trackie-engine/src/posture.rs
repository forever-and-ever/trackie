use crate::History;

/// What a parcel is doing, as far as its carrier's latest words tell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Posture {
    /// The carrier knows of the parcel but does not hold it yet.
    Awaited,
    AtFacility,
    InTransit,
    InFlight,
    InCustoms,
    OutForDelivery,
    Delivered,
    /// Something went wrong that the recipient may have to act on.
    Exception,
}

/// Carriers' phrases, lowercase. An earlier row wins: "departed from facility" is in transit,
/// and "delivery attempted" is an exception.
const PHRASES: [(Posture, &[&str]); 7] = [
    (
        Posture::Exception,
        &[
            "exception",
            "attempt",
            "notice left",
            "unable",
            "undeliverable",
            "return",
            "damage",
            "refused",
            "held",
            "delay",
        ],
    ),
    (
        Posture::InCustoms,
        &[
            "customs",
            "clearance",
            "clearing",
            "import scan",
            "export scan",
        ],
    ),
    (
        Posture::OutForDelivery,
        &[
            "out for delivery",
            "delivery vehicle",
            "vehicle for delivery",
        ],
    ),
    (Posture::InFlight, &["flight", "airport", "aircraft"]),
    (
        Posture::Awaited,
        &[
            "label",
            "awaiting",
            "not received",
            "pre-shipment",
            "information received",
        ],
    ),
    (
        Posture::InTransit,
        &[
            "depart",
            "transit",
            "on the way",
            "en route",
            "picked up",
            "forward",
        ],
    ),
    (
        Posture::AtFacility,
        &[
            "arriv",
            "facility",
            "process",
            "sort",
            "accept",
            "received",
            "warehouse",
            "post office",
            "pickup",
            "hub",
        ],
    ),
];

impl History {
    /// Sorts the latest scan, or the status where no scan is listed, by the carrier's phrases;
    /// words it does not know leave the parcel in transit.
    #[must_use]
    pub fn posture(&self) -> Posture {
        if self.delivered {
            return Posture::Delivered;
        }
        let words = self
            .scans
            .last()
            .map_or(&self.status, |scan| &scan.description)
            .to_lowercase();
        PHRASES
            .iter()
            .find(|(_, phrases)| phrases.iter().any(|phrase| words.contains(phrase)))
            .map_or(Posture::InTransit, |(posture, _)| *posture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scan;

    #[test]
    fn carriers_phrases_sort_into_postures() {
        let posture = |words: &str| {
            History {
                source: String::new(),
                source_url: String::new(),
                status: String::new(),
                detail: None,
                delivered: false,
                expected: None,
                origin: None,
                destination: None,
                scans: vec![Scan {
                    when: None,
                    description: words.to_owned(),
                    place: None,
                }],
            }
            .posture()
        };
        for (words, expected) in [
            (
                "Shipper created a label, UPS has not received the package yet.",
                Posture::Awaited,
            ),
            ("Arrived at Facility", Posture::AtFacility),
            ("Departed from Facility", Posture::InTransit),
            ("In Transit to Next Facility", Posture::InTransit),
            ("USPS picked up item", Posture::InTransit),
            ("Out For Delivery Today", Posture::OutForDelivery),
            ("Delivery Attempted", Posture::Exception),
            (
                "Your package is being processed at the clearance agency.",
                Posture::InCustoms,
            ),
            ("Flight departed", Posture::InFlight),
            ("Words no carrier has said before", Posture::InTransit),
        ] {
            assert_eq!(posture(words), expected, "{words}");
        }
    }
}
