use std::collections::HashMap;

use brass_poolrooms::chrome;
use egui::{Id, Modal, ScrollArea, TextEdit, Ui};
use jiff::tz::TimeZone;
use trackie_engine::Proposal;

use crate::{bookkeeper::Amendment, canvas};

/// The review of what the mail proposes: the descriptions as the reader has rewritten them,
/// by tracking number.
#[derive(Default)]
pub struct Review(HashMap<String, String>);

pub enum Verdict {
    Stay,
    Close,
    Settle(Amendment),
}

impl Review {
    pub fn draw(&mut self, ui: &Ui, proposals: &[Proposal]) -> Verdict {
        if proposals.is_empty() {
            return Verdict::Close;
        }
        let response = Modal::new(Id::new("proposals")).show(ui.ctx(), |ui| {
            ui.set_width(380.0_f32.min(ui.ctx().content_rect().width() - 40.0));
            ui.heading("Proposed parcels");
            ScrollArea::vertical()
                .max_height(440.0)
                .show(ui, |ui| {
                    let mut verdict = Verdict::Stay;
                    for proposal in proposals {
                        ui.separator();
                        let number = proposal.number.as_str();
                        let draft = self
                            .0
                            .entry(number.to_owned())
                            .or_insert_with(|| proposal.description.clone().unwrap_or_default());
                        ui.add(
                            TextEdit::singleline(draft)
                                .id_salt(number)
                                .hint_text("Describe this parcel")
                                .desired_width(ui.available_width()),
                        );
                        ui.monospace(format!(
                            "{} {number}",
                            canvas::designation(&proposal.carrier.name)
                        ));
                        ui.label(chrome::muted(format!(
                            "From {} · {}",
                            proposal.sender,
                            proposal
                                .sent
                                .to_zoned(TimeZone::system())
                                .strftime("%b %-d")
                        )));
                        ui.horizontal(|ui| {
                            let accept = ui.button("Track");
                            #[cfg(feature = "egui-test")]
                            eternalist_apps::witness::anchor(
                                ui,
                                trackie_contract::proposal(number),
                                accept.rect,
                            );
                            if accept.clicked() {
                                verdict = Verdict::Settle(Amendment::Accept(
                                    proposal.number.clone(),
                                    draft.clone(),
                                ));
                            } else if ui.button("Dismiss").clicked() {
                                verdict =
                                    Verdict::Settle(Amendment::Decline(proposal.number.clone()));
                            }
                        });
                    }
                    verdict
                })
                .inner
        });
        if response.should_close() {
            return Verdict::Close;
        }
        response.inner
    }
}
