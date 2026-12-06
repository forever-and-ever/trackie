use brass_poolrooms::chrome;
use egui::{Id, Modal, ScrollArea, TextEdit, TextFormat, TextStyle, Ui, text::LayoutJob};
use trackie_engine::{Parcel, When};

use crate::canvas;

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
    Describe(i64, String),
}

/// The description being written for one parcel, kept while its details stay open.
#[derive(Default)]
pub struct Draft {
    parcel: i64,
    text: String,
}

/// `parcels` is the book in its own order, archive included.
pub fn draw(
    ui: &Ui,
    parcels: &[&Parcel],
    selection: &mut Selection,
    draft: &mut Draft,
    removing: bool,
    checking: Option<i64>,
    fault: Option<&str>,
) -> Decision {
    let response = Modal::new(Id::new("parcel-detail")).show(ui.ctx(), |ui| {
        ui.set_width(360.0_f32.min(ui.ctx().content_rect().width() - 40.0));
        match selection {
            Selection::Parcel(id) => {
                if let Some(parcel) = parcels.iter().find(|parcel| parcel.id == *id) {
                    show_parcel(ui, parcel, draft, removing, checking, fault)
                } else {
                    Decision::Close
                }
            }
            Selection::Group(ids) => {
                ui.heading("Parcels");
                let chosen = ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        parcels
                            .iter()
                            .filter(|parcel| ids.contains(&parcel.id))
                            .find_map(|parcel| {
                                ui.button(entry(ui, parcel)).clicked().then_some(parcel.id)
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

/// A parcel's line in a list: what the reader calls it, then its carrier and number.
fn entry(ui: &Ui, parcel: &Parcel) -> LayoutJob {
    let mut job = LayoutJob::default();
    if let Some(description) = &parcel.description {
        job.append(
            &format!("{description}\n"),
            0.0,
            TextFormat::simple(
                TextStyle::Button.resolve(ui.style()),
                ui.visuals().text_color(),
            ),
        );
    }
    job.append(
        &format!(
            "{} · {}",
            canvas::designation(&parcel.carrier.name),
            parcel.number
        ),
        0.0,
        TextFormat::simple(
            TextStyle::Monospace.resolve(ui.style()),
            if parcel.description.is_some() {
                chrome::MUTED
            } else {
                ui.visuals().text_color()
            },
        ),
    );
    job
}

fn show_parcel(
    ui: &mut Ui,
    parcel: &Parcel,
    draft: &mut Draft,
    removing: bool,
    checking: Option<i64>,
    fault: Option<&str>,
) -> Decision {
    let title = ui.heading(canvas::designation(&parcel.carrier.name));
    #[cfg(feature = "egui-test")]
    if ui.is_visible() {
        eternalist_apps::witness::anchor(ui, trackie_contract::POPUP, title.rect);
    }
    #[cfg(not(feature = "egui-test"))]
    let _ = title;
    ui.monospace(parcel.number.as_str());
    let kept = parcel.description.as_deref().unwrap_or_default();
    if draft.parcel != parcel.id {
        *draft = Draft {
            parcel: parcel.id,
            text: kept.to_owned(),
        };
    }
    let described = ui.add(
        TextEdit::singleline(&mut draft.text)
            .hint_text("Describe this parcel")
            .desired_width(ui.available_width()),
    );
    let describe = (described.lost_focus() && draft.text.trim() != kept)
        .then(|| Decision::Describe(parcel.id, draft.text.clone()));

    if parcel.archived {
        ui.label(chrome::muted("Archived"));
    }
    if let Some(history) = &parcel.history {
        ui.strong(&history.status);
        if let Some(expected) = &history.expected {
            ui.label(format!("Expected {expected}"));
        }
        ScrollArea::vertical()
            .id_salt(parcel.id)
            .max_height(330.0)
            .show(ui, |ui| {
                for scan in history.scans.iter().rev() {
                    ui.separator();
                    ui.label(&scan.description);
                    let when = scan.when.map(|when| match when {
                        When::Moment(moment) => moment.strftime("%b %-d, %H:%M").to_string(),
                        When::Day(day) => day.strftime("%b %-d").to_string(),
                    });
                    let whereabouts: Vec<_> = scan.place.iter().cloned().chain(when).collect();
                    if !whereabouts.is_empty() {
                        ui.label(chrome::muted(whereabouts.join(" · ")));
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
            describe.unwrap_or(Decision::Stay)
        }
    })
    .inner
}
