//! Tester-independent names crossing Trackie's native UI boundary.

pub const PRODUCT_IDENTIFIER: &str = "moe.eternalist.trackie";
pub const PRODUCT_NAME: &str = "Trackie";

#[cfg(feature = "observe")]
pub const POPUP: &str = "trackie.parcel";
#[cfg(feature = "observe")]
pub const REMOVE: &str = "trackie.remove";
#[cfg(feature = "observe")]
pub const EMPTY_HINT: &str = "trackie.empty-hint";
#[cfg(feature = "observe")]
pub const ADD_NUMBER: &str = "trackie.add.number";
#[cfg(feature = "observe")]
pub const ADD_FAULT: &str = "trackie.add.fault";
#[cfg(feature = "observe")]
pub const GUIDE: &str = "trackie.guide";
/// The map tool that takes the delivered parcels off the map.
#[cfg(feature = "observe")]
pub const ARCHIVE: &str = "trackie.archive";
/// The map tool that lists the archived parcels.
#[cfg(feature = "observe")]
pub const ARCHIVED: &str = "trackie.archived";
/// The map tool that opens the review of proposed parcels.
#[cfg(feature = "observe")]
pub const PROPOSALS: &str = "trackie.proposals";

pub fn plot(id: i64) -> String {
    format!("trackie.plot/{id}")
}

#[cfg(feature = "observe")]
pub fn first_stop(id: i64) -> String {
    format!("trackie.first-stop/{id}")
}

#[cfg(feature = "observe")]
pub fn destination(id: i64) -> String {
    format!("trackie.destination/{id}")
}

#[cfg(feature = "observe")]
pub fn expected(id: i64) -> String {
    format!("trackie.expected/{id}")
}

#[cfg(feature = "observe")]
pub fn tracking_label(id: i64) -> String {
    format!("trackie.tracking-label/{id}")
}

/// The control that tracks the parcel proposed under the number.
#[cfg(feature = "observe")]
pub fn proposal(number: &str) -> String {
    format!("trackie.proposal/{number}")
}

#[cfg(feature = "observe")]
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct Observation {
    pub parcels: usize,
    pub plots: usize,
    pub popup: bool,
}
