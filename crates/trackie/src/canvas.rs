use std::time::{Duration, Instant};

use brass_poolrooms::chrome;
use egui::{
    Align2, Area, Color32, Frame as Card, Id, Order, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2,
};
use eternalist_apps::{Capabilities, LivingWait};
use eternalist_cartography::{
    ArchiveState, Basemap, Camera, Envelope, Frame, Intaglio, ScaleBar, ScaleStyle, Zoom,
};

use trackie_engine::Parcel;

use crate::{
    bookkeeper::Tracked,
    detail::Selection,
    symbol::{self, Symbol},
};

pub const ENVELOPE: Envelope = match Envelope::new(1.0, 14.85) {
    Some(envelope) => envelope,
    None => panic!("invalid Trackie zoom range"),
};

const DRIFT_TICK: Duration = Duration::from_millis(125);

pub struct Canvas {
    map: Basemap,
    camera: Camera,
    /// The sheet and zoom the reader last chose. A smaller sheet, such as one a soft keyboard
    /// leaves, shows the same extent from further out; the sheet's return restores the zoom.
    basis: Option<(Rect, Zoom)>,
    follow: bool,
    refit: bool,
    scale: ScaleBar,
}

pub struct Presentation {
    pub selected: Option<Selection>,
    pub plots: usize,
    /// The reader asked to review the proposed parcels.
    pub review: bool,
    /// The reader asked for the delivered parcels to be archived.
    pub archive: bool,
}

/// Parcels whose latest stops fall within this many points share one symbol.
const CLUSTER: f32 = 22.0;
/// The least target a fingertip can be asked to hit.
const FINGERTIP: egui::Vec2 = vec2(44.0, 44.0);

struct Plot {
    symbol: Symbol,
    tracks: Vec<usize>,
}

/// What the reader chose from the map's tools.
enum Tool {
    Open(Selection),
    Review,
    Archive,
}

impl Canvas {
    pub fn new(map: Basemap) -> Self {
        Self {
            map,
            camera: Camera::WORLD,
            basis: None,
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
        archive: &[Parcel],
        proposed: usize,
        wait: &mut LivingWait,
        notice: Option<&str>,
    ) -> Presentation {
        let rect = ui.max_rect();
        let response = ui.interact(rect, Id::new("trackie-map"), Sense::CLICK | Sense::DRAG);
        let envelope = ENVELOPE.vertical_span(rect.height(), 1.0);
        match self.basis {
            Some((sheet, _)) if self.follow && sheet != rect => self.refit = true,
            Some((sheet, zoom)) if !self.follow => {
                self.camera = Camera {
                    zoom,
                    ..self.camera
                }
                .preserve_visible_extent(sheet, rect, envelope);
            }
            _ => {}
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
            self.basis = Some((rect, self.camera.zoom));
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
                self.basis = Some((rect, self.camera.zoom));
            } else if wheel != 0.0 {
                self.camera = self.camera.wheel(rect, pointer, wheel, envelope);
                self.follow = false;
                self.basis = Some((rect, self.camera.zoom));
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
        for track in tracks {
            track.trace.paint_arcs(&painter, frame);
        }
        for track in tracks {
            track.trace.paint_stops(&painter, frame);
            #[cfg(feature = "egui-test")]
            record_track_marks(ui, frame, track);
        }
        self.map.paint_lettering(&painter, frame);
        self.scale.paint(&painter, frame, ScaleStyle::Outlined);
        // Held Alt sets the symbols' fields, the expected day among them, where captions lie.
        let amplified = Capabilities::of(ui.ctx()).keyboard
            && ui.input(|input| input.focused && input.modifiers.alt);
        if !amplified {
            let font = chrome::spatial_font(ui.ctx(), 12.0, egui::FontFamily::Monospace);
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
        }
        if !tracks.is_empty() {
            symbol::legend(&painter, rect);
        }
        let mut presentation = markers(ui, frame, tracks, amplified);
        let map_fault = match self.map.archive_state() {
            ArchiveState::Pending => {
                wait.bouncer_with(ui, rect, "Preparing map");
                None
            }
            ArchiveState::Failed(fault) => Some(fault.clone()),
            ArchiveState::Absent | ArchiveState::Open => self.map.fault().map(str::to_owned),
        };
        let notice = notice.or(map_fault.as_deref());
        match self.tools(ui, rect, tracks, archive, proposed, notice) {
            Some(Tool::Open(selected)) => presentation.selected = Some(selected),
            Some(Tool::Review) => presentation.review = true,
            Some(Tool::Archive) => presentation.archive = true,
            None => {}
        }
        presentation
    }

    fn tools(
        &mut self,
        ui: &Ui,
        rect: Rect,
        tracks: &[Tracked],
        archive: &[Parcel],
        proposed: usize,
        notice: Option<&str>,
    ) -> Option<Tool> {
        let unknown: Vec<_> = tracks
            .iter()
            .filter(|track| track.trace.stops().is_empty())
            .map(|track| track.parcel.id)
            .collect();
        let can_refit = !self.follow && tracks.len() > unknown.len();
        let delivered = tracks.iter().any(|track| {
            track
                .parcel
                .history
                .as_ref()
                .is_some_and(|history| history.delivered)
        });
        if unknown.is_empty()
            && !can_refit
            && notice.is_none()
            && proposed == 0
            && !delivered
            && archive.is_empty()
        {
            return None;
        }
        let mut chosen = None;
        Area::new(Id::new("trackie-map-tools"))
            .order(Order::Foreground)
            .anchor(Align2::RIGHT_TOP, vec2(-10.0, 10.0))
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
                        chosen = Some(Tool::Open(Selection::from_ids(&unknown)));
                    }
                    if delivered {
                        let archive = ui.button("Archive delivered parcels");
                        #[cfg(feature = "egui-test")]
                        eternalist_apps::witness::anchor(
                            ui,
                            trackie_contract::ARCHIVE,
                            archive.rect,
                        );
                        if archive.clicked() {
                            chosen = Some(Tool::Archive);
                        }
                    }
                    if !archive.is_empty() {
                        let archived = ui.button("Archived parcels");
                        #[cfg(feature = "egui-test")]
                        eternalist_apps::witness::anchor(
                            ui,
                            trackie_contract::ARCHIVED,
                            archived.rect,
                        );
                        if archived.clicked() {
                            let ids: Vec<_> = archive.iter().map(|parcel| parcel.id).collect();
                            chosen = Some(Tool::Open(Selection::from_ids(&ids)));
                        }
                    }
                    if proposed > 0 {
                        let review = ui.button(match proposed {
                            1 => "1 proposed parcel".to_owned(),
                            _ => format!("{proposed} proposed parcels"),
                        });
                        #[cfg(feature = "egui-test")]
                        eternalist_apps::witness::anchor(
                            ui,
                            trackie_contract::PROPOSALS,
                            review.rect,
                        );
                        if review.clicked() {
                            chosen = Some(Tool::Review);
                        }
                    }
                });
            });
        chosen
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

fn markers(ui: &mut Ui, frame: Frame, tracks: &[Tracked], amplified: bool) -> Presentation {
    let mut grouped: Vec<Plot> = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let (Some(&world), Some(history)) = (track.trace.stops().last(), &track.parcel.history)
        else {
            continue;
        };
        let at = frame.screen_at(world);
        if !frame.rect.expand(40.0).contains(at) {
            continue;
        }
        if let Some(plot) = grouped
            .iter_mut()
            .find(|plot| plot.symbol.at.distance_sq(at) <= CLUSTER * CLUSTER)
        {
            plot.tracks.push(index);
        } else {
            grouped.push(Plot {
                symbol: Symbol {
                    at,
                    posture: history.posture(),
                    ink: track.trace.ink(),
                },
                tracks: vec![index],
            });
        }
    }

    let reach = if Capabilities::of(ui.ctx()).touch {
        FINGERTIP
    } else {
        egui::Vec2::ZERO
    };
    let mut selected = None;
    for group in &grouped {
        let nearby = &group.tracks;
        let first = &tracks[nearby[0]].parcel;
        let grip = group.symbol.grip();
        let rect =
            Rect::from_center_size(grip.center(), grip.size().max(reach)).intersect(frame.rect);
        if !rect.is_positive() {
            continue;
        }
        let response = ui.interact(rect, Id::new(("parcel", first.id)), Sense::click());
        group
            .symbol
            .paint(ui.painter(), response.hovered(), nearby.len());
        #[cfg(feature = "egui-test")]
        for &index in nearby {
            eternalist_apps::witness::anchor(
                ui,
                trackie_contract::plot(tracks[index].parcel.id),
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
    if amplified {
        amplifiers(ui, frame.rect, tracks, &grouped);
    }
    Presentation {
        selected,
        plots: grouped.len(),
        review: false,
        archive: false,
    }
}

/// A carrier's name as a unit designation: its initials where it runs to three words.
pub fn designation(name: &str) -> String {
    let words: Vec<_> = name.split_whitespace().collect();
    if words.len() < 3 {
        return name.to_uppercase();
    }
    words
        .iter()
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

/// Sets each symbol's amplifier fields: the tracking numbers to its right, the carrier at its
/// lower left, the expected day at its upper left.
fn amplifiers(ui: &Ui, sheet: Rect, tracks: &[Tracked], plots: &[Plot]) {
    let painter = ui.painter_at(sheet);
    let font = chrome::spatial_font(ui.ctx(), symbol::LETTERING, egui::FontFamily::Monospace);
    let line = font.size + 2.0;
    let [r, g, b] = Intaglio::PAPER;
    let paper = Color32::from_rgb(r, g, b).gamma_multiply(0.85);
    let mut occupied: Vec<_> = plots.iter().map(|plot| plot.symbol.grip()).collect();
    // A field that would leave the sheet or cover a symbol or another field is left out.
    let mut field = |anchor: Align2, at: Pos2, text: String| {
        let galley = painter.layout_no_wrap(text, font.clone(), chrome::PAGE);
        let rect = anchor.anchor_size(at, galley.size());
        if !sheet.contains_rect(rect) || occupied.iter().any(|prior| prior.intersects(rect)) {
            return None;
        }
        occupied.push(rect);
        painter.rect_filled(rect.expand2(vec2(2.0, 0.0)), 0.0, paper);
        Some((rect, galley))
    };
    for plot in plots {
        let grip = plot.symbol.grip();
        if !sheet.intersects(grip) {
            continue;
        }
        let parcels: Vec<_> = plot
            .tracks
            .iter()
            .map(|&index| &tracks[index].parcel)
            .collect();
        let mut carriers: Vec<_> = parcels
            .iter()
            .map(|parcel| designation(&parcel.carrier.name))
            .collect();
        carriers.dedup();
        let left = grip.left() - 1.0;
        if let Some((rect, galley)) = field(
            Align2::RIGHT_TOP,
            pos2(left, grip.bottom() - 7.0),
            carriers.join("/"),
        ) {
            painter.galley(rect.min, galley, chrome::PAGE);
        }
        if let [parcel] = parcels[..]
            && let Some(expected) = parcel
                .history
                .as_ref()
                .and_then(|history| history.expected.as_ref())
            && let Some((rect, galley)) = field(
                Align2::RIGHT_BOTTOM,
                pos2(left, grip.top() + 7.0),
                expected.day.strftime("%d%b%y").to_string().to_uppercase(),
            )
        {
            painter.galley(rect.min, galley, chrome::PAGE);
        }
        let mut top = grip.center().y - parcels.iter().map(|_| line).sum::<f32>() * 0.5;
        for parcel in parcels {
            let at = pos2(grip.right() + 1.0, top);
            top += line;
            let Some((rect, galley)) =
                field(Align2::LEFT_TOP, at, parcel.number.as_str().to_owned())
            else {
                continue;
            };
            let mut underline = Stroke::NONE;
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
                    underline = Stroke::new(1.0, chrome::PAGE);
                }
                if link.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if link.clicked() || link.middle_clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
            painter.add(
                egui::epaint::TextShape::new(rect.min, galley, chrome::PAGE)
                    .with_underline(underline),
            );
            #[cfg(feature = "egui-test")]
            eternalist_apps::witness::rect(
                ui.ctx(),
                trackie_contract::tracking_label(parcel.id),
                rect,
            );
        }
    }
}
