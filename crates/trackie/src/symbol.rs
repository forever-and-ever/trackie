//! A parcel's latest position, plotted as a frame in the manner of APP-6: the frame's shape
//! tells the medium, the icon inside the business, marks above and below whether it is fixed
//! or rolling.

use std::f32::consts::{PI, SQRT_2};

use brass_poolrooms::chrome;
use egui::{Align2, Color32, FontFamily, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};
use eternalist_cartography::Intaglio;
use trackie_engine::Posture;

const HALF: Vec2 = vec2(15.0, 10.0);
/// A delivered parcel's frame stands on a staff; the staff's foot is the address.
const STAFF: f32 = 14.0;
const LINE: f32 = 1.6;
/// Perpendicular distance between the rules of the hatching, and their width.
const PITCH: f32 = 2.0;
const RULE: f32 = 0.8;
/// The size of every word set beside a symbol: its fields, its count, its name in the key.
pub const LETTERING: f32 = 12.0;

pub struct Symbol {
    pub at: Pos2,
    pub posture: Posture,
    pub ink: Color32,
}

impl Symbol {
    /// From the place a symbol marks to the middle of its frame.
    fn offset(posture: Posture) -> Vec2 {
        match posture {
            Posture::Delivered => vec2(HALF.x, -HALF.y - STAFF),
            _ => Vec2::ZERO,
        }
    }

    fn center(&self) -> Pos2 {
        self.at.round() + Self::offset(self.posture)
    }

    /// Where the pointer takes hold of the symbol.
    pub fn grip(&self) -> Rect {
        Rect::from_center_size(self.center(), HALF * 2.0).expand(4.0)
    }

    /// `count` above one says how many parcels the symbol stands for.
    pub fn paint(&self, painter: &Painter, hovered: bool, count: usize) {
        let center = self.center();
        let ink = self.ink;
        let stroke = Stroke::new(if hovered { 2.4 } else { LINE }, ink);
        let [r, g, b] = Intaglio::PAPER;
        let paper = Color32::from_rgb(r, g, b);
        let frame = Rect::from_center_size(center, HALF * 2.0);
        let corners = |rect: Rect| {
            vec![
                rect.left_top(),
                rect.right_top(),
                rect.right_bottom(),
                rect.left_bottom(),
            ]
        };
        let outline = match self.posture {
            // Open below: an air track stands on nothing.
            Posture::InFlight => {
                let spring = center + vec2(0.0, -1.0);
                std::iter::once(frame.left_bottom())
                    .chain((0_u8..=12).map(|step| {
                        let turn = PI * (1.0 + f32::from(step) / 12.0);
                        spring + vec2(HALF.x * turn.cos(), (HALF.y - 1.0) * turn.sin())
                    }))
                    .chain([frame.right_bottom()])
                    .collect()
            }
            Posture::Exception => vec![
                center + vec2(0.0, -14.0),
                center + vec2(17.5, 0.0),
                center + vec2(0.0, 14.0),
                center + vec2(-17.5, 0.0),
            ],
            _ => corners(frame),
        };

        if count > 1 {
            let behind: Vec<_> = outline
                .iter()
                .map(|&point| point + vec2(4.0, -4.0))
                .collect();
            painter.add(Shape::convex_polygon(behind.clone(), paper, Stroke::NONE));
            painter.add(Shape::closed_line(behind, Stroke::new(LINE, ink)));
        }
        painter.add(Shape::convex_polygon(
            outline.clone(),
            paper.gamma_multiply(0.9),
            Stroke::NONE,
        ));
        hatch(painter, &outline, center, ink);
        match self.posture {
            Posture::Awaited => {
                let mut ring = outline;
                ring.push(ring[0]);
                painter.extend(Shape::dashed_line(&ring, stroke, 4.0, 2.75));
            }
            Posture::InFlight => {
                painter.add(Shape::line(outline, stroke));
            }
            _ => {
                painter.add(Shape::closed_line(outline, stroke));
            }
        }

        let supply = || {
            let y = center.y + HALF.y * 0.44;
            painter.line_segment([pos2(frame.left(), y), pos2(frame.right(), y)], stroke);
        };
        let wheels = || {
            for x in [-8.0, 8.0] {
                painter.circle_filled(center + vec2(x, HALF.y + 4.6), 2.4, ink);
            }
        };
        // Letters are drawn, not set: type this small does not survive the ruling.
        let clear = |size: Vec2| {
            painter.rect_filled(Rect::from_center_size(center, size), 0.0, paper);
        };
        let strokes = |paths: &[&[[f32; 2]]]| {
            for path in paths {
                painter.add(Shape::line(
                    path.iter().map(|&[x, y]| center + vec2(x, y)).collect(),
                    stroke,
                ));
            }
        };
        match self.posture {
            Posture::Awaited => supply(),
            Posture::AtFacility => {
                supply();
                painter.rect_filled(
                    Rect::from_center_size(
                        pos2(center.x, frame.top() - 3.1),
                        vec2(HALF.x * 1.16, 4.2),
                    ),
                    0.0,
                    ink,
                );
            }
            Posture::InTransit => {
                supply();
                wheels();
            }
            Posture::InFlight => {
                for side in [-1.0, 1.0] {
                    painter.add(Shape::convex_polygon(
                        vec![
                            center + vec2(side * 8.75, -4.4),
                            center + vec2(side * 8.75, 4.4),
                            center,
                        ],
                        ink,
                        Stroke::NONE,
                    ));
                }
            }
            Posture::InCustoms => {
                clear(vec2(24.0, 13.0));
                strokes(&[
                    &[[-5.0, -4.0], [-10.0, -4.0], [-10.0, 4.0], [-5.0, 4.0]],
                    &[[-2.5, -4.0], [-2.5, 4.0], [2.5, 4.0], [2.5, -4.0]],
                    &[
                        [10.0, -4.0],
                        [5.0, -4.0],
                        [5.0, 0.0],
                        [10.0, 0.0],
                        [10.0, 4.0],
                        [5.0, 4.0],
                    ],
                ]);
            }
            Posture::OutForDelivery => {
                painter.line_segment([frame.left_top(), frame.right_bottom()], stroke);
                painter.line_segment([frame.left_bottom(), frame.right_top()], stroke);
                wheels();
            }
            Posture::Delivered => {
                supply();
                painter.line_segment(
                    [frame.left_bottom(), frame.left_bottom() + vec2(0.0, STAFF)],
                    stroke,
                );
            }
            Posture::Exception => {
                clear(vec2(7.0, 17.0));
                painter.line_segment(
                    [center + vec2(0.0, -7.0), center + vec2(0.0, 2.0)],
                    Stroke::new(2.4, ink),
                );
                painter.circle_filled(center + vec2(0.0, 6.0), 1.5, ink);
            }
        }
        if count > 1 {
            // Where APP-6 writes a quantity.
            painter.text(
                pos2(center.x + 2.0, frame.top() - 7.0),
                Align2::CENTER_BOTTOM,
                count.to_string(),
                chrome::spatial_font(painter.ctx(), LETTERING, FontFamily::Monospace),
                chrome::PAGE,
            );
        }
    }
}

/// Every posture with its name, in the order a parcel meets them, but for the last: its staff
/// needs the room no row beneath would leave.
const KEY: [(Posture, &str); 8] = [
    (Posture::Awaited, "AWAITED"),
    (Posture::AtFacility, "AT FACILITY"),
    (Posture::InTransit, "IN TRANSIT"),
    (Posture::InFlight, "IN FLIGHT"),
    (Posture::InCustoms, "IN CUSTOMS"),
    (Posture::OutForDelivery, "OUT FOR DELIVERY"),
    (Posture::Exception, "EXCEPTION"),
    (Posture::Delivered, "DELIVERED"),
];
const ROW: f32 = 34.0;

/// Paints the key to the symbols in the sheet's upper-left corner, where the sheet has room.
pub fn legend(painter: &Painter, sheet: Rect) {
    let font = chrome::spatial_font(painter.ctx(), LETTERING, FontFamily::Monospace);
    let names: Vec<_> = KEY
        .iter()
        .map(|(_, name)| painter.layout_no_wrap((*name).to_owned(), font.clone(), chrome::PAGE))
        .collect();
    let widest = names.iter().map(|name| name.size().x).fold(0.0, f32::max);
    let rows = KEY.iter().skip(1).map(|_| ROW).sum::<f32>();
    let size = vec2(62.0 + widest, 56.0 + rows);
    if sheet.width() < size.x * 3.0 || sheet.height() < size.y * 1.5 {
        return;
    }
    let panel = Rect::from_min_size(sheet.left_top() + vec2(10.0, 10.0), size);
    let [r, g, b] = Intaglio::PAPER;
    painter.rect_filled(panel, 0.0, Color32::from_rgb(r, g, b).gamma_multiply(0.9));
    painter.rect_stroke(
        panel,
        0.0,
        Stroke::new(1.0, chrome::PAGE),
        egui::StrokeKind::Inside,
    );
    let mut center = panel.left_top() + vec2(27.0, 24.0);
    for (&(posture, _), name) in KEY.iter().zip(names) {
        let symbol = Symbol {
            at: center - Symbol::offset(posture),
            posture,
            ink: chrome::PAGE,
        };
        symbol.paint(painter, false, 1);
        painter.galley(
            pos2(center.x + 27.0, center.y - name.size().y * 0.5),
            name,
            chrome::PAGE,
        );
        center.y += ROW;
    }
}

/// Rules a convex outline with rising diagonals, laid from `origin` so that they move with it.
fn hatch(painter: &Painter, outline: &[Pos2], origin: Pos2, ink: Color32) {
    // A rule is the points whose coordinates sum to one value.
    let sum = |point: Pos2| point.x + point.y - origin.x - origin.y;
    let step = PITCH * SQRT_2;
    let (low, high) = outline
        .iter()
        .fold((f32::MAX, f32::MIN), |(low, high), &point| {
            (low.min(sum(point)), high.max(sum(point)))
        });
    let mut rule = (low / step).ceil() * step;
    while rule < high {
        let ends: Vec<_> = outline
            .iter()
            .zip(outline.iter().cycle().skip(1))
            .filter_map(|(&a, &b)| {
                let (before, after) = (sum(a) - rule, sum(b) - rule);
                ((before < 0.0) != (after < 0.0)).then(|| a + (b - a) * (before / (before - after)))
            })
            .collect();
        if let [from, to] = ends[..] {
            painter.line_segment([from, to], Stroke::new(RULE, ink));
        }
        rule += step;
    }
}
