use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::scope;
use std::time::Duration;

use crate::{
    Book, Carrier, Failure, History, NumberFault, Provider, Scan, Sources, TrackingNumber, When,
};
use anyhow::{Context as _, anyhow};
use tempfile::tempdir;

struct Delayed {
    reserved: SyncSender<()>,
    complete: Receiver<()>,
}

impl Provider for Delayed {
    fn source(&self, _: &Carrier) -> Option<&'static str> {
        Some("Fixture")
    }

    fn lookup(&self, _: &TrackingNumber, _: &Carrier) -> Result<History, Failure> {
        self.reserved.send(()).context("reservation")?;
        self.complete
            .recv_timeout(Duration::from_secs(10))
            .context("release")?;
        Ok(delivered("Stale"))
    }
}

struct Delivered(&'static str);
impl Provider for Delivered {
    fn source(&self, _: &Carrier) -> Option<&'static str> {
        Some(self.0)
    }

    fn lookup(&self, _: &TrackingNumber, _: &Carrier) -> Result<History, Failure> {
        Ok(delivered("Fresh"))
    }
}

struct Refusing(&'static str);
impl Provider for Refusing {
    fn source(&self, _: &Carrier) -> Option<&'static str> {
        Some(self.0)
    }

    fn lookup(&self, _: &TrackingNumber, _: &Carrier) -> Result<History, Failure> {
        Err(Failure::Refused(self.0))
    }
}

struct Unreachable(&'static str);
impl Provider for Unreachable {
    fn source(&self, _: &Carrier) -> Option<&'static str> {
        Some(self.0)
    }

    fn lookup(&self, _: &TrackingNumber, _: &Carrier) -> Result<History, Failure> {
        Err(anyhow!("unexpected provider request").into())
    }
}

const WHENS: [&str; 2] = ["2025-12-04", "2025-12-05T10:20:00"];

fn delivered(status: &str) -> History {
    History {
        source: "Fixture".to_owned(),
        source_url: "https://example.invalid/parcel".to_owned(),
        status: status.to_owned(),
        detail: None,
        delivered: true,
        expected: None,
        origin: None,
        destination: None,
        scans: WHENS
            .iter()
            .map(|when| Scan {
                when: Some(When::try_from((*when).to_owned()).expect("fixture time")),
                description: String::new(),
                place: None,
            })
            .collect(),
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
            .add(&number, &Sources::new(&[&Unreachable("Fixture")]))
            .expect_err("reservation excludes CLI duplicate");
        assert!(pending.to_string().contains("current check"));
        let first_id = second.parcels().expect("read book")[0].id;
        second
            .remove(first_id)
            .expect("remove parcel during refresh");
        second
            .add(&number, &Sources::new(&[&Delivered("Fixture")]))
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
    let history = parcels[0].history.as_ref().expect("history");
    assert_eq!(history.status, "Fresh");
    // jiff reads a day as midnight and a time as its day, so each must return in its own shape.
    assert_eq!(
        history
            .scans
            .iter()
            .filter_map(|scan| scan.when)
            .collect::<Vec<_>>(),
        [
            When::Day("2025-12-04".parse().expect("day")),
            When::Moment("2025-12-05T10:20:00".parse().expect("time")),
        ]
    );
    second.hasten().expect("hasten the book");
    assert!(reopened.next_check().expect("deadline").is_none());
    let bad_digit = TrackingNumber::parse("1Z999AA10123456785").expect("number format");
    let error = second
        .add(&bad_digit, &Sources::new(&[&Unreachable("Fixture")]))
        .expect_err("invalid checksum");
    assert!(matches!(
        error.downcast_ref::<NumberFault>(),
        Some(NumberFault::Unrecognized)
    ));
}

#[test]
fn a_refusal_pauses_its_source_alone_across_connections() {
    let state = tempdir().expect("temporary store");
    let mut book = Book::open(state.path()).expect("first connection");
    let one = TrackingNumber::parse("1Z999AA10123456784").expect("sample number");
    let two = TrackingNumber::parse("1Z5R89390357567127").expect("sample number");
    let three = TrackingNumber::parse("9405511899223197428490").expect("sample number");
    book.add(
        &one,
        &Sources::new(&[&Refusing("Carrier"), &Delivered("Fixture")]),
    )
    .expect("the next source answers after a refusal");

    let mut other = Book::open(state.path()).expect("second connection");
    let error = other
        .add(
            &two,
            &Sources::new(&[&Unreachable("Carrier"), &Refusing("Fixture")]),
        )
        .expect_err("refusal by the last source");
    assert!(format!("{error:#}").contains("Fixture refused"));
    let error = other
        .add(
            &three,
            &Sources::new(&[&Unreachable("Carrier"), &Unreachable("Fixture")]),
        )
        .expect_err("every source paused");
    assert!(error.to_string().contains("pause"));
    assert!(
        !other
            .refresh_one(&Sources::new(&[
                &Unreachable("Carrier"),
                &Unreachable("Fixture")
            ]))
            .expect("no due parcel")
    );
    assert_eq!(other.parcels().expect("read book").len(), 3);
    assert!(
        other
            .next_check()
            .expect("deadline")
            .expect("paused parcels")
            > Duration::from_hours(23)
    );
}

#[test]
fn a_failed_check_is_retried_sooner_with_each_wait_doubling_up_to_the_interval() {
    let state = tempdir().expect("temporary store");
    let mut book = Book::open(state.path()).expect("book");
    let number = TrackingNumber::parse("1Z999AA10123456784").expect("sample number");
    let wait = |book: &Book| book.next_check().expect("deadline").expect("undelivered");

    book.add(&number, &Sources::new(&[&Unreachable("Fixture")]))
        .expect_err("failed first check");
    let id = book.parcels().expect("read book")[0].id;
    assert!(wait(&book) <= Duration::from_mins(15));
    let mut again = || {
        book.check_now(id, &Sources::new(&[&Unreachable("Fixture")]))
            .expect("the parcel keeps the fault");
        wait(&book)
    };
    let second = again();
    assert!(Duration::from_mins(15) < second && second <= Duration::from_mins(30));
    let settled = (0..5).map(|_| again()).last().expect("later checks");
    assert!(Duration::from_hours(2) < settled && settled <= Duration::from_hours(4));
    assert_eq!(book.due().expect("due parcels"), 0);
    book.hasten().expect("hasten the book");
    assert_eq!(book.due().expect("due parcels"), 1);
}
