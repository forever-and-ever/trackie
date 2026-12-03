use std::time::{Duration, Instant};

use brass_poolrooms::chrome::{self, ForgePin, MechanismSize};
use egui::{Area, Color32, Frame as Card, Id, Order, Pos2, Rect, Sense, Stroke, Ui, vec2};
use eternalist_apps::{Capabilities, LivingWait};
use eternalist_cartography::{
    ArchiveState, Basemap, Camera, Envelope, Frame, ScaleBar, ScaleStyle, Zoom,
};

use crate::{bookkeeper::Tracked, detail::Selection, trace::INK};

pub const ENVELOPE: Envelope = match Envelope::new(1.0, 14.85) {
    Some(envelope) => envelope,
    None => panic!("invalid Trackie zoom range"),
};

const DRIFT_TICK: Duration = Duration::from_millis(125);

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

impl Pin {
    fn die(&self) -> ForgePin {
        ForgePin::new(self.at).size(MechanismSize::Medium)
    }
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
        let response = ui.interact(rect, Id::new("trackie-map"), Sense::CLICK | Sense::DRAG);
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
                tracks.iter().flat_map(|track| track.trace.positions()),
                rect,
                fit_envelope,
            );
            self.refit = false;
        }

        // The first drag pass can also contain motion from before the press.
        let pan = if response.drag_started() {
            response.total_drag_delta().unwrap_or_default()
        } else {
            response.drag_delta()
        };
        if pan != egui::Vec2::ZERO {
            self.camera = self.camera.pan(pan);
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
        let time = ui
            .input(|input| input.focused.then_some(input.time))
            .filter(|_| Capabilities::of(ui.ctx()).power_unconstrained);
        let mut inbound_visible = false;
        for track in tracks {
            inbound_visible |= track
                .trace
                .paint_inbound(&painter, frame, time.unwrap_or_default());
        }
        if inbound_visible && time.is_some() {
            ui.ctx().request_repaint_after(DRIFT_TICK);
        }
        for stroke in [
            Stroke::new(4.5, Color32::from_white_alpha(220)),
            Stroke::new(2.2, INK),
        ] {
            for track in tracks {
                track.trace.paint_arcs(&painter, frame, stroke);
            }
        }
        for track in tracks {
            track.trace.paint_stops(&painter, frame);
            #[cfg(feature = "egui-test")]
            record_track_marks(ui, frame, track);
        }
        self.map.paint_lettering(&painter, frame);
        self.scale.paint(&painter, frame, ScaleStyle::Outlined);
        let font = plate_font(ui.ctx());
        for track in tracks {
            let plate = track.trace.paint_expected(&painter, frame, &font);
            #[cfg(feature = "egui-test")]
            if let Some(plate) = plate {
                eternalist_apps::witness::rect(
                    ui.ctx(),
                    trackie_contract::expected(track.parcel.id),
                    plate,
                );
            }
            #[cfg(not(feature = "egui-test"))]
            let _ = plate;
        }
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
            .filter(|track| track.trace.stops().is_empty())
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

#[cfg(feature = "egui-test")]
fn record_track_marks(ui: &Ui, frame: Frame, track: &Tracked) {
    let id = track.parcel.id;
    let stops = track.trace.stops();
    let first_stop = stops
        .split_last()
        .and_then(|(_, past)| past.first().copied());
    for (world, target) in [
        (first_stop, trackie_contract::first_stop(id)),
        (track.trace.destination(), trackie_contract::destination(id)),
    ] {
        if let Some(at) = world.map(|world| frame.screen_at(world))
            && frame.rect.contains(at)
        {
            eternalist_apps::witness::rect(
                ui.ctx(),
                target,
                Rect::from_center_size(at, vec2(12.0, 12.0)),
            );
        }
    }
}

fn markers(ui: &mut Ui, frame: Frame, tracks: &[Tracked]) -> Presentation {
    let mut grouped: Vec<Pin> = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let Some(&world) = track.trace.stops().last() else {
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
    for group in &grouped {
        let nearby = &group.tracks;
        let first = &tracks[nearby[0]].parcel;
        let pin = group.die();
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
                INK,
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
    if Capabilities::of(ui.ctx()).keyboard && ui.input(|input| input.focused && input.modifiers.alt)
    {
        tracking_labels(ui, frame.rect, tracks, &grouped);
    }
    Presentation {
        selected,
        pins: grouped.len(),
    }
}

/// The lettering of every dark plate set over the map.
fn plate_font(ctx: &egui::Context) -> egui::FontId {
    chrome::spatial_font(ctx, 12.0, egui::FontFamily::Monospace)
}

fn tracking_labels(ui: &Ui, sheet: Rect, tracks: &[Tracked], pins: &[Pin]) {
    let painter = ui.painter_at(sheet);
    let font = plate_font(ui.ctx());
    let mut occupied: Vec<_> = pins
        .iter()
        .map(|pin| pin.die().grip().expand(1.0))
        .collect();
    for pin in pins {
        let grip = pin.die().grip();
        if !sheet.intersects(grip) {
            continue;
        }
        let mut above = grip.top() - 2.0;
        let mut below = grip.bottom() + 2.0;
        for &index in &pin.tracks {
            let parcel = &tracks[index].parcel;
            let galley = painter.layout_no_wrap(
                parcel.number.as_str().to_owned(),
                font.clone(),
                Color32::PLACEHOLDER,
            );
            let size = galley.size() + vec2(8.0, 4.0);
            if size.x > sheet.width() {
                continue;
            }
            let x = grip.center().x;
            // Center the number if it fits; try aligning either end before moving below the pin.
            let available = |top: f32| {
                [x - size.x * 0.5, x, x - size.x]
                    .into_iter()
                    .map(|left| {
                        let left = left.clamp(sheet.left(), sheet.right() - size.x);
                        Rect::from_min_size(egui::pos2(left, top), size)
                    })
                    .find(|rect| {
                        sheet.contains_rect(*rect)
                            && !occupied.iter().any(|prior| prior.intersects(*rect))
                    })
            };
            let rect = if let Some(rect) = available(above - size.y) {
                above = rect.top() - 1.0;
                rect
            } else if let Some(rect) = available(below) {
                below = rect.bottom() + 1.0;
                rect
            } else {
                continue;
            };
            occupied.push(rect);
            let mut underline = Stroke::NONE;
            let ink = if parcel.carrier.tracking_url.is_some() {
                chrome::HOT
            } else {
                chrome::TEXT
            };
            if let Some(url) = &parcel.carrier.tracking_url {
                // Claim dragging too, so a slip starting on the link cannot pan the map.
                let link = ui.interact(
                    rect,
                    Id::new(("tracking-number", parcel.id)),
                    Sense::click_and_drag(),
                );
                link.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Link,
                        ui.is_enabled(),
                        galley.text(),
                    )
                });
                if link.hovered() || link.has_focus() {
                    underline = Stroke::new(1.0, ink);
                }
                if link.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if link.clicked() || link.middle_clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
            painter.rect_filled(rect, 0.0, chrome::PAGE);
            let pos = rect.min + vec2(4.0, 2.0);
            painter.add(egui::epaint::TextShape::new(pos, galley, ink).with_underline(underline));
            #[cfg(feature = "egui-test")]
            eternalist_apps::witness::rect(
                ui.ctx(),
                trackie_contract::tracking_label(parcel.id),
                rect,
            );
        }
    }
}
