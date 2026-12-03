use brass_poolrooms::chrome;
use egui::{Id, Modal, ScrollArea, Ui};
use trackie_engine::{Parcel, When};

use crate::bookkeeper::Tracked;

pub enum Selection {
    Parcel(i64),
    Group(Vec<i64>),
}

impl Selection {
    pub fn from_ids(ids: &[i64]) -> Self {
        match ids {
            [id] => Self::Parcel(*id),
            _ => Self::Group(ids.to_vec()),
        }
    }
}

pub enum Decision {
    Stay,
    Close,
    Check(i64),
    Remove(i64),
}

pub fn draw(
    ui: &Ui,
    tracks: &[Tracked],
    selection: &mut Selection,
    removing: bool,
    checking: Option<i64>,
    fault: Option<&str>,
) -> Decision {
    let response = Modal::new(Id::new("parcel-detail")).show(ui.ctx(), |ui| {
        ui.set_width(360.0_f32.min(ui.ctx().content_rect().width() - 40.0));
        match selection {
            Selection::Parcel(id) => {
                if let Some(track) = tracks.iter().find(|track| track.parcel.id == *id) {
                    show_parcel(ui, &track.parcel, removing, checking, fault)
                } else {
                    Decision::Close
                }
            }
            Selection::Group(ids) => {
                ui.heading("Parcels");
                let chosen = ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        tracks
                            .iter()
                            .filter(|track| ids.contains(&track.parcel.id))
                            .find_map(|track| {
                                let parcel = &track.parcel;
                                ui.button(format!("{} · {}", parcel.carrier.name, parcel.number))
                                    .clicked()
                                    .then_some(parcel.id)
                            })
                    })
                    .inner;
                if let Some(id) = chosen {
                    *selection = Selection::Parcel(id);
                }
                Decision::Stay
            }
        }
    });
    if removing {
        return Decision::Stay;
    }
    if response.should_close() {
        return Decision::Close;
    }
    response.inner
}

fn show_parcel(
    ui: &mut Ui,
    parcel: &Parcel,
    removing: bool,
    checking: Option<i64>,
    fault: Option<&str>,
) -> Decision {
    let title = ui.heading(&parcel.carrier.name);
    #[cfg(feature = "egui-test")]
    if ui.is_visible() {
        eternalist_apps::witness::anchor(ui, trackie_contract::POPUP, title.rect);
    }
    #[cfg(not(feature = "egui-test"))]
    let _ = title;
    ui.monospace(parcel.number.as_str());

    if let Some(history) = &parcel.history {
        ui.strong(&history.status);
        if let Some(expected) = &history.expected {
            ui.label(format!("Expected {expected}"));
        }
        if let Some(origin) = &history.origin {
            ui.label(format!("From {origin}"));
        }
        if let Some(destination) = &history.destination {
            ui.label(format!("To {destination}"));
        }
        ui.label(format!("Source: {}", history.source));
        if let Some(detail) = &history.detail {
            ui.label(detail);
        }
        ScrollArea::vertical()
            .id_salt(parcel.id)
            .max_height(330.0)
            .show(ui, |ui| {
                for scan in history.scans.iter().rev() {
                    ui.separator();
                    ui.strong(&scan.description);
                    if let Some(place) = &scan.place {
                        ui.label(place);
                    }
                    if let Some(when) = scan.when {
                        ui.monospace(match when {
                            When::Moment(moment) => {
                                moment.strftime("%Y-%m-%d %H:%M:%S").to_string()
                            }
                            When::Day(day) => day.to_string(),
                        });
                    }
                }
            });
    } else if parcel.fault.is_none() {
        ui.label("Waiting for tracking scans.");
    }
    if let Some(url) = &parcel.carrier.tracking_url {
        ui.hyperlink_to("Open carrier tracking", url);
    } else if let Some(history) = &parcel.history {
        ui.hyperlink_to("Open source tracking", &history.source_url);
    }
    if let Some(fault) = &parcel.fault {
        ui.colored_label(chrome::HOT, fault);
    }
    if let Some(fault) = fault {
        ui.colored_label(chrome::HOT, fault);
    }
    ui.horizontal(|ui| {
        // A delivered parcel has nothing further to report. One check runs at a time.
        let check = parcel
            .history
            .as_ref()
            .is_none_or(|history| !history.delivered)
            .then(|| {
                ui.add_enabled(
                    checking.is_none(),
                    egui::Button::new(if checking == Some(parcel.id) {
                        "Checking…"
                    } else {
                        "Check now"
                    }),
                )
            });
        let removal = ui.add_enabled(
            !removing,
            egui::Button::new(if removing {
                "Removing…"
            } else {
                "Remove parcel"
            }),
        );
        #[cfg(feature = "egui-test")]
        if ui.is_visible() {
            eternalist_apps::witness::anchor(ui, trackie_contract::REMOVE, removal.rect);
        }
        if removal.clicked() {
            Decision::Remove(parcel.id)
        } else if check.is_some_and(|check| check.clicked()) {
            Decision::Check(parcel.id)
        } else {
            Decision::Stay
        }
    })
    .inner
}
