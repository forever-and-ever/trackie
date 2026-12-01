use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::scope;
use std::time::Duration;

use crate::{Book, Failure, History, NumberFault, Provider, Sources, TrackingNumber};
use anyhow::{Context as _, anyhow};
use tempfile::tempdir;

struct Delayed {
    reserved: SyncSender<()>,
    complete: Receiver<()>,
}

impl Provider for Delayed {
    fn lookup(&self, _: &TrackingNumber) -> Result<History, Failure> {
        self.reserved.send(()).context("reservation")?;
        self.complete
            .recv_timeout(Duration::from_secs(10))
            .context("release")?;
        Ok(delivered("Stale"))
    }
}

struct Delivered;
impl Provider for Delivered {
    fn lookup(&self, _: &TrackingNumber) -> Result<History, Failure> {
        Ok(delivered("Fresh"))
    }
}

struct Refusing;
impl Provider for Refusing {
    fn lookup(&self, _: &TrackingNumber) -> Result<History, Failure> {
        Err(Failure::Refused("Fixture"))
    }
}

struct Unreachable;
impl Provider for Unreachable {
    fn lookup(&self, _: &TrackingNumber) -> Result<History, Failure> {
        Err(anyhow!("unexpected provider request").into())
    }
}

fn delivered(status: &str) -> History {
    History {
        source: "Fixture".to_owned(),
        source_url: "https://example.invalid/parcel".to_owned(),
        status: status.to_owned(),
        detail: None,
        delivered: true,
        scans: Vec::new(),
    }
}

#[test]
fn reservations_are_cross_process_and_cannot_resurrect_removed_parcels() {
    let state = tempdir().expect("temporary store");
    let mut second = Book::open(state.path()).expect("second connection");
    let number = TrackingNumber::parse("1z 999aa10123456784").expect("sample number");

    scope(|workers| {
        let (reserved, entered) = sync_channel(0);
        let (release, complete) = sync_channel(0);
        let worker = workers.spawn(|| {
            let delayed = Delayed { reserved, complete };
            let mut first = Book::open(state.path()).expect("first connection");
            first.add(&number, &Sources::new(&[&delayed]))
        });
        entered
            .recv_timeout(Duration::from_secs(10))
            .expect("reserved attempt");
        let pending = second
            .add(&number, &Sources::new(&[&Unreachable]))
            .expect_err("reservation excludes CLI duplicate");
        assert!(pending.to_string().contains("current check"));
        let first_id = second.parcels().expect("read book")[0].id;
        second
            .remove(first_id)
            .expect("remove parcel during refresh");
        second
            .add(&number, &Sources::new(&[&Delivered]))
            .expect("replace parcel");
        release.send(()).expect("release stale lookup");
        worker
            .join()
            .expect("lookup thread")
            .expect("settle stale lookup");
    });

    let reopened = Book::open(state.path()).expect("reopen store");
    let parcels = reopened.parcels().expect("read book");
    assert_eq!(parcels.len(), 1);
    assert_eq!(parcels[0].carrier.name, "UPS");
    assert!(
        parcels[0]
            .carrier
            .tracking_url
            .as_ref()
            .expect("carrier tracking link")
            .contains(number.as_str())
    );
    assert_eq!(
        parcels[0].history.as_ref().expect("history").status,
        "Fresh"
    );
    assert!(reopened.next_check().expect("deadline").is_none());
    let bad_digit = TrackingNumber::parse("1Z999AA10123456785").expect("number format");
    let error = second
        .add(&bad_digit, &Sources::new(&[&Unreachable]))
        .expect_err("invalid checksum");
    assert!(matches!(
        error.downcast_ref::<NumberFault>(),
        Some(NumberFault::Unrecognized)
    ));
}

#[test]
fn refusal_pauses_other_parcels_across_connections() {
    let state = tempdir().expect("temporary store");
    let mut book = Book::open(state.path()).expect("first connection");
    let one = TrackingNumber::parse("1Z999AA10123456784").expect("sample number");
    let two = TrackingNumber::parse("1Z5R89390357567127").expect("sample number");
    let error = book
        .add(&one, &Sources::new(&[&Refusing]))
        .expect_err("provider refusal");
    assert!(format!("{error:#}").contains("refused"));

    let mut other = Book::open(state.path()).expect("second connection");
    let error = other
        .add(&two, &Sources::new(&[&Unreachable]))
        .expect_err("global pause");
    assert!(error.to_string().contains("pause"));
    assert!(
        !other
            .refresh_one(&Sources::new(&[&Unreachable]))
            .expect("no due parcel")
    );
    assert_eq!(other.parcels().expect("read book").len(), 2);
    assert!(
        other
            .next_check()
            .expect("deadline")
            .expect("paused parcel")
            > Duration::from_hours(23)
    );
}
