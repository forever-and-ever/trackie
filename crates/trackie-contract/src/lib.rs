//! Tester-independent names crossing Trackie's native UI boundary.

pub const PRODUCT_IDENTIFIER: &str = "moe.eternalist.trackie";
pub const PRODUCT_NAME: &str = "Trackie";

#[cfg(feature = "observe")]
pub const POPUP: &str = "trackie.parcel";
#[cfg(feature = "observe")]
pub const REMOVE: &str = "trackie.remove";

pub fn pin(id: i64) -> String {
    format!("trackie.pin/{id}")
}

#[cfg(feature = "observe")]
#[derive(Debug, serde::Deserialize, serde::Serialize)]
pub struct Observation {
    pub parcels: usize,
    pub pins: usize,
    pub popup: bool,
}
