use anyhow::{Context as _, Result, anyhow};
use jiff::civil::{Date, Time};
use serde::Deserialize;

use super::browser::{Event, Response, Tab};
use crate::{Expected, Failure, History, Scan, TrackingNumber, When};

pub const NAME: &str = "UPS";
const PAGE: &str = "https://www.ups.com/track";
const API: &str = "https://webapis.ups.com/track/api/Track/GetStatus";

pub fn sight(tab: &mut Tab<'_, '_>, number: &TrackingNumber) -> Result<History, Failure> {
    let address = format!("{PAGE}?loc=en_US&tracknum={number}&requester=ST/trackdetails");
    tab.watch()?;
    tab.navigate(&address)?;
    // The page asks the tracking API itself; only the answer to that request is read.
    let request = loop {
        let Event::Response {
            request_id,
            r#type,
            response: Response { url, status },
        } = tab.event()?
        else {
            continue;
        };
        let answer = url.starts_with(API) && r#type != "Preflight";
        match status {
            200 if answer => break request_id,
            403 | 429 if answer || (r#type == "Document" && url.starts_with(PAGE)) => {
                return Err(Failure::Refused(NAME));
            }
            _ if answer => return Err(anyhow!("UPS tracking answered HTTP {status}").into()),
            _ => {}
        }
    };
    loop {
        match tab.event()? {
            Event::Finished { request_id } if request_id == request => break,
            Event::Failed { request_id } if request_id == request => {
                return Err(anyhow!("the UPS tracking answer did not arrive").into());
            }
            _ => {}
        }
    }
    decode(&tab.body(&request)?, address)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    track_details: Option<Vec<Details>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    error_code: Option<String>,
    package_status: Option<String>,
    is_delivered: bool,
    /// The scheduled delivery day, `YYYYMMDD`.
    sdd: Option<String>,
    package_status_time: Option<String>,
    /// The estimate as a template: placeholders, then any words UPS spells out itself.
    sdd_msg: Option<String>,
    ship_from_address: Option<Address>,
    ship_to_address: Option<Address>,
    shipment_progress_activities: Option<Vec<Activity>>,
}

#[derive(Deserialize)]
struct Address {
    city: Option<String>,
    state: Option<String>,
    country: Option<String>,
}

impl Address {
    fn place(self) -> Option<String> {
        let parts: Vec<_> = [self.city, self.state, self.country]
            .into_iter()
            .filter_map(said)
            .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Activity {
    date: Option<String>,
    time: Option<String>,
    location: Option<String>,
    activity_scan: Option<String>,
}

/// UPS writes an absent text as `null` or as blanks.
fn said(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn decode(body: &str, address: String) -> Result<History, Failure> {
    let Answer { track_details } =
        serde_json::from_str(body).context("unrecognized UPS tracking answer")?;
    let Details {
        error_code,
        package_status,
        is_delivered,
        sdd,
        package_status_time,
        sdd_msg,
        ship_from_address,
        ship_to_address,
        shipment_progress_activities,
    } = track_details
        .into_iter()
        .flatten()
        .next()
        .context("the UPS tracking answer names no parcel")?;
    if said(error_code).is_some() {
        return Err(Failure::NoHistory(NAME));
    }
    let mut scans = shipment_progress_activities
        .into_iter()
        .flatten()
        .map(|activity| {
            let Activity {
                date,
                time,
                location,
                activity_scan,
            } = activity;
            let when = said(date)
                .map(|date| {
                    let day = Date::strptime("%m/%d/%Y", &date)?;
                    Ok::<_, jiff::Error>(match said(time) {
                        // UPS writes "7:40 P.M.".
                        Some(time) => When::Moment(
                            day.to_datetime(Time::strptime("%I:%M %p", time.replace('.', ""))?),
                        ),
                        None => When::Day(day),
                    })
                })
                .transpose()?;
            Ok(Scan {
                when,
                description: said(activity_scan).unwrap_or_default(),
                place: said(location),
            })
        })
        .collect::<Result<Vec<_>>>()
        .context("unrecognized UPS scan time")?;
    scans.reverse();
    let status = said(package_status)
        .or_else(|| scans.last().map(|scan| scan.description.clone()))
        .ok_or(Failure::NoHistory(NAME))?;
    let expected = said(sdd)
        .filter(|_| !is_delivered)
        .map(|day| {
            Ok::<_, anyhow::Error>(Expected {
                day: Date::strptime("%Y%m%d", &day).context("unrecognized UPS delivery day")?,
                window: said(package_status_time).and_then(|time| {
                    // In place of the hours UPS may send a key into its page's phrase book;
                    // the words then close the estimate's template.
                    if time.starts_with("cms.") {
                        let (_, words) = sdd_msg.as_deref()?.rsplit_once("&gt;")?;
                        said(Some(words.to_owned()))
                    } else {
                        Some(time)
                    }
                }),
            })
        })
        .transpose()?;
    Ok(History {
        source: NAME.to_owned(),
        source_url: address,
        status,
        detail: None,
        delivered: is_delivered,
        expected,
        origin: ship_from_address.and_then(Address::place),
        destination: ship_to_address.and_then(Address::place),
        scans,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_estimate_destination_and_wall_clock_scans() {
        let history = decode(
            include_str!("../../tests/fixtures/ups-status.json"),
            String::new(),
        )
        .expect("recorded UPS answer");
        assert_eq!(history.status, "On the Way");
        assert!(!history.delivered);
        let expected = history.expected.expect("delivery estimate");
        assert_eq!(expected.day.to_string(), "2026-12-07");
        assert_eq!(expected.window.as_deref(), Some("6:00 P.M. - 8:00 P.M."));
        assert_eq!(history.origin, None);
        assert_eq!(history.destination.as_deref(), Some("SPRINGFIELD, IL, US"));
        let scans: Vec<_> = history
            .scans
            .iter()
            .map(|scan| {
                (
                    scan.when.expect("dated scan").to_string(),
                    scan.description.as_str(),
                    scan.place.as_deref(),
                )
            })
            .collect();
        // Oldest first, in the scan's own wall-clock time, not the answer's GMT fields.
        assert_eq!(
            scans,
            [
                (
                    "2026-11-29T13:20:00".to_owned(),
                    "Shipper created a label, UPS has not received the package yet.",
                    Some("United States")
                ),
                (
                    "2026-11-29T18:19:00".to_owned(),
                    "Arrived at Facility",
                    Some("Longview, TX, United States")
                ),
                (
                    "2026-11-30T19:40:00".to_owned(),
                    "Departed from Facility",
                    Some("Longview, TX, United States")
                ),
            ]
        );
    }

    #[test]
    fn reads_an_undated_label_and_an_estimate_given_as_a_page_key() {
        let history = decode(
            r#"{"trackDetails": [{
                "isDelivered": false,
                "packageStatus": "On the Way",
                "sdd": "20261207",
                "packageStatusTime": "cms.stapp.by9pm",
                "sddMsg": "&lt;&lt;Day&gt;&gt;, &lt;&lt;Month&gt;&gt; &lt;&lt;Date&gt;&gt; by 9:00 P.M.",
                "shipmentProgressActivities": [
                    {"date": "11/30/2026", "time": "5:09 P.M.", "location": "Longview, TX, United States", "activityScan": "Arrived at Facility"},
                    {"date": "", "time": "", "location": "United States", "activityScan": "Shipper created a label, UPS has not received the package yet. "}
                ]
            }]}"#,
            String::new(),
        )
        .expect("recorded UPS answer");
        let expected = history.expected.expect("delivery estimate");
        assert_eq!(expected.window.as_deref(), Some("by 9:00 P.M."));
        let whens: Vec<_> = history.scans.iter().map(|scan| scan.when).collect();
        assert_eq!(
            whens,
            [
                None,
                Some(When::Moment("2026-11-30T17:09:00".parse().expect("time")))
            ]
        );
    }
}
