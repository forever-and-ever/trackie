use brass_poolrooms::chrome::{self, ForgePin, MechanismSize};
use egui::{Area, Color32, Frame as Card, Id, Order, Pos2, Rect, Sense, Stroke, Ui, vec2};
use eternalist_apps::LivingWait;
use eternalist_cartography::ArchiveState;
use eternalist_cartography::{Basemap, Camera, Envelope, Frame, ScaleBar, ScaleStyle, Zoom};
use std::time::Instant;

use crate::{bookkeeper::Tracked, detail::Selection};

pub const ENVELOPE: Envelope = match Envelope::new(1.0, 14.85) {
    Some(envelope) => envelope,
    None => panic!("invalid Trackie zoom range"),
};

const TRACE: Color32 = Color32::from_rgb(147, 57, 41);

pub struct Canvas {
    map: Basemap,
    camera: Camera,
    prior_rect: Option<Rect>,
    follow: bool,
    refit: bool,
    scale: ScaleBar,
}

pub struct Presentation {
    pub selected: Option<Selection>,
    pub pins: usize,
}

struct Pin {
    at: Pos2,
    tracks: Vec<usize>,
}

impl Canvas {
    pub fn new(map: Basemap) -> Self {
        Self {
            map,
            camera: Camera::WORLD,
            prior_rect: None,
            follow: true,
            refit: true,
            scale: ScaleBar::default(),
        }
    }

    pub fn update_fit(&mut self) {
        self.refit |= self.follow;
    }

    pub fn service_deadline(&self) -> Option<Instant> {
        self.map.service_deadline()
    }

    pub fn tend(&mut self, now: Instant) -> bool {
        self.map.service_deadline_reached(now)
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        tracks: &[Tracked],
        wait: &mut LivingWait,
        notice: Option<&str>,
    ) -> Presentation {
        let rect = ui.max_rect();
        let response = ui.interact(rect, Id::new("trackie-map"), Sense::drag());
        let envelope = ENVELOPE.vertical_span(rect.height(), 1.0);
        if let Some(prior) = self.prior_rect.replace(rect) {
            self.camera = self.camera.preserve_visible_extent(prior, rect, envelope);
        }
        if self.refit {
            let fit_envelope = Envelope::between(
                envelope.min(),
                envelope.clamp(Zoom::new(8.0).unwrap_or(envelope.max())),
            );
            self.camera = Camera::fit(
                tracks
                    .iter()
                    .flat_map(|track| track.trace.scans.iter().copied()),
                rect,
                fit_envelope,
            );
            self.refit = false;
        }

        if response.dragged() {
            self.camera = self.camera.pan(response.drag_delta());
            self.follow = false;
        }
        if let Some(pointer) = response.hover_pos() {
            let (touch, wheel) =
                ui.input(|input| (input.multi_touch(), input.smooth_scroll_delta.y));
            if let Some(touch) = touch {
                self.camera = self.camera.pinch(
                    rect,
                    touch.center_pos,
                    touch.translation_delta,
                    touch.zoom_delta,
                    envelope,
                );
                self.follow = false;
            } else if wheel != 0.0 {
                self.camera = self.camera.wheel(rect, pointer, wheel, envelope);
                self.follow = false;
            }
        }

        let frame = Frame::new(self.camera, rect);
        let painter = ui.painter_at(rect);
        self.map.survey(frame, ui.ctx());
        self.map.paint_paper(&painter, frame);
        self.map.paint_fills(&painter, frame);
        self.map.paint_strokes(&painter, frame);
        for track in tracks {
            track.trace.paint(
                &painter,
                frame,
                Stroke::new(4.5, Color32::from_white_alpha(220)),
            );
            track.trace.paint(&painter, frame, Stroke::new(2.2, TRACE));
        }
        self.map.paint_lettering(&painter, frame);
        self.scale.paint(&painter, frame, ScaleStyle::Outlined);
        let mut presentation = markers(ui, frame, tracks);
        let map_fault = match self.map.archive_state() {
            ArchiveState::Pending => {
                wait.bouncer_with(ui, rect, "Preparing map");
                None
            }
            ArchiveState::Failed(fault) => Some(fault.clone()),
            ArchiveState::Absent | ArchiveState::Open => self.map.fault().map(str::to_owned),
        };
        if let Some(selected) = self.tools(ui, rect, tracks, notice.or(map_fault.as_deref())) {
            presentation.selected = Some(selected);
        }
        presentation
    }

    fn tools(
        &mut self,
        ui: &Ui,
        rect: Rect,
        tracks: &[Tracked],
        notice: Option<&str>,
    ) -> Option<Selection> {
        let unknown: Vec<_> = tracks
            .iter()
            .filter(|track| track.trace.scans.is_empty())
            .map(|track| track.parcel.id)
            .collect();
        let can_refit = !self.follow && tracks.len() > unknown.len();
        if unknown.is_empty() && !can_refit && notice.is_none() {
            return None;
        }
        let mut selection = None;
        Area::new(Id::new("trackie-map-tools"))
            .order(Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, vec2(-10.0, 10.0))
            .constrain_to(rect)
            .show(ui.ctx(), |ui| {
                Card::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(340.0);
                    if let Some(notice) = notice {
                        ui.colored_label(chrome::HOT, notice);
                    }
                    if can_refit && ui.button("Show all parcels").clicked() {
                        self.follow = true;
                        self.refit = true;
                        ui.ctx().request_repaint();
                    }
                    if !unknown.is_empty() && ui.button("Parcels without a location").clicked() {
                        selection = Some(Selection::from_ids(&unknown));
                    }
                });
            });
        selection
    }
}

fn markers(ui: &mut Ui, frame: Frame, tracks: &[Tracked]) -> Presentation {
    let mut grouped: Vec<Pin> = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let Some(&world) = track.trace.scans.last() else {
            continue;
        };
        let at = frame.screen_at(world);
        if !frame.rect.expand(18.0).contains(at) {
            continue;
        }
        if let Some(pin) = grouped
            .iter_mut()
            .find(|pin| pin.at.distance_sq(at) <= 15.0 * 15.0)
        {
            pin.tracks.push(index);
        } else {
            grouped.push(Pin {
                at,
                tracks: vec![index],
            });
        }
    }

    let mut selected = None;
    for Pin { at, tracks: nearby } in &grouped {
        let first = &tracks[nearby[0]].parcel;
        let pin = ForgePin::new(*at).size(MechanismSize::Medium);
        let rect = pin.grip().intersect(frame.rect);
        if !rect.is_positive() {
            continue;
        }
        let response = ui.interact(rect, Id::new(("parcel", first.id)), Sense::click());
        pin.paint(ui.painter(), response.hovered());
        if nearby.len() > 1 {
            ui.painter().text(
                rect.center() + vec2(11.0, -6.0),
                egui::Align2::CENTER_CENTER,
                nearby.len().to_string(),
                egui::FontId::proportional(12.0),
                TRACE,
            );
        }
        #[cfg(feature = "egui-test")]
        for &index in nearby {
            eternalist_apps::witness::anchor(
                ui,
                trackie_contract::pin(tracks[index].parcel.id),
                rect,
            );
        }
        if response.clicked() {
            selected = Some(Selection::from_ids(
                &nearby
                    .iter()
                    .map(|&index| tracks[index].parcel.id)
                    .collect::<Vec<_>>(),
            ));
        }
    }
    Presentation {
        selected,
        pins: grouped.len(),
    }
}
