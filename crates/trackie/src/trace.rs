use egui::{Color32, Painter, Pos2, Stroke, vec2};
use eternalist_cartography::{Frame, World};
use geographiclib_rs::{Geodesic, GeodesicLine, InverseGeodesic, capability as cap};
use trackie_engine::Place;

const MAP_ERROR: f64 = 0.000_000_08;
const DASH: f64 = 6.0;
const PERIOD: f64 = 11.0;
const DRIFT_POINTS_PER_SECOND: f64 = 4.0;
pub const INK: Color32 = Color32::from_rgb(147, 57, 41);

#[derive(Default)]
pub struct Trace {
    stops: Vec<World>,
    arcs: Vec<Vec<[f64; 2]>>,
    inbound: Option<Inbound>,
}

struct Inbound {
    to: World,
    vertices: Vec<[f64; 2]>,
}

impl Inbound {
    fn paint(&self, painter: &Painter, frame: Frame, time: f64) -> bool {
        let phase = (time * DRIFT_POINTS_PER_SECOND).rem_euclid(PERIOD);
        let bounds = frame.world_bounds();
        let scale = frame.world_points();
        let ink = Color32::from_rgba_unmultiplied(117, 73, 63, 160);
        let stroke = Stroke::new(1.1, ink);
        let mut distance = 0.0;
        let mut visible = false;
        for &[a, b] in self.vertices.array_windows() {
            let length = (b[0] - a[0]).hypot(b[1] - a[1]) * scale;
            for pair in wrapped_segment(bounds, a, b) {
                if length > 0.0
                    && let Some(span) = clip(bounds, pair)
                {
                    visible = true;
                    dash(painter, frame, stroke, pair, span, length, distance - phase);
                }
            }
            distance += length;
        }
        for at in wrapped_mark(frame, self.to, 5.0) {
            let tips = [
                vec2(0.0, -4.5),
                vec2(4.5, 0.0),
                vec2(0.0, 4.5),
                vec2(-4.5, 0.0),
            ];
            painter.add(egui::Shape::closed_line(
                tips.into_iter().map(|tip| at + tip).collect(),
                stroke,
            ));
        }
        visible
    }
}

fn project(
    Place {
        longitude,
        latitude,
    }: Place,
) -> Option<World> {
    World::from_lon_lat(longitude, latitude)
}

fn wraps(west: f64, east: f64, a: f64, b: f64) -> impl Iterator<Item = f64> {
    let last = (east - a.min(b)).floor();
    std::iter::successors(Some((west - a.max(b)).ceil()), |wrap| Some(wrap + 1.0))
        .take_while(move |wrap| *wrap <= last)
}

fn wrapped_mark(frame: Frame, at: World, radius: f32) -> impl Iterator<Item = Pos2> {
    let [x, y] = at.xy();
    let clip = frame.rect.expand(radius);
    let [west, north] = frame.world_at_raw(clip.min);
    let [east, south] = frame.world_at_raw(clip.max);
    wraps(west, east, x, x)
        .take_while(move |_| y >= north && y <= south)
        .map(move |wrap| frame.screen_at_raw([x + wrap, y]))
}

fn wrapped_segment(
    [west, north, east, south]: [f64; 4],
    [a, ya]: [f64; 2],
    [b, yb]: [f64; 2],
) -> impl Iterator<Item = [[f64; 2]; 2]> {
    // Copy the continuous arc, not its individual vertices, across the seam.
    wraps(west, east, a, b)
        .take_while(move |_| ya.max(yb) >= north && ya.min(yb) <= south)
        .map(move |wrap| [[a + wrap, ya], [b + wrap, yb]])
}

fn clip(
    [west, north, east, south]: [f64; 4],
    [[ax, ay], [bx, by]]: [[f64; 2]; 2],
) -> Option<(f64, f64)> {
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    for (start, end, min, max) in [(ax, bx, west, east), (ay, by, north, south)] {
        let delta = end - start;
        if delta == 0.0 {
            if !(min..=max).contains(&start) {
                return None;
            }
        } else {
            let enter = (min - start) / delta;
            let exit = (max - start) / delta;
            lo = lo.max(enter.min(exit));
            hi = hi.min(enter.max(exit));
        }
    }
    (lo < hi).then_some((lo, hi))
}

fn dash(
    painter: &Painter,
    frame: Frame,
    stroke: Stroke,
    [a, b]: [[f64; 2]; 2],
    (lo, hi): (f64, f64),
    length: f64,
    offset: f64,
) {
    let start = lo * length;
    let end = hi * length;
    // Start on the same pattern even after clipping or copying the arc across a world wrap.
    let mut at = start - (start + offset).rem_euclid(PERIOD);
    let point = |distance| {
        let t = distance / length;
        frame.screen_at_raw([
            (b[0] - a[0]).mul_add(t, a[0]),
            (b[1] - a[1]).mul_add(t, a[1]),
        ])
    };
    while at < end {
        let after = (at + DASH).min(end);
        if after > start {
            painter.line_segment([point(at.max(start)), point(after)], stroke);
        }
        at += PERIOD;
    }
}

impl Trace {
    pub fn from_places(
        places: impl IntoIterator<Item = Place>,
        destination: Option<Place>,
    ) -> Self {
        let mut stops: Vec<_> = places.into_iter().filter_map(project).collect();
        stops.dedup();
        let arcs = stops
            .array_windows()
            .filter_map(|&[a, b]| GeodesicPath::between(a, b))
            .collect();
        let inbound = stops
            .last()
            .zip(destination.and_then(project))
            .and_then(|(&from, to)| {
                GeodesicPath::between(from, to).map(|vertices| Inbound { to, vertices })
            });
        Self {
            stops,
            arcs,
            inbound,
        }
    }

    pub fn positions(&self) -> impl Iterator<Item = World> + '_ {
        self.stops.iter().copied().chain(self.destination())
    }

    pub fn stops(&self) -> &[World] {
        &self.stops
    }

    pub fn destination(&self) -> Option<World> {
        self.inbound.as_ref().map(|leg| leg.to)
    }

    pub fn paint_arcs(&self, painter: &Painter, frame: Frame, stroke: Stroke) {
        let bounds = frame.world_bounds();
        for arc in &self.arcs {
            for &[a, b] in arc.array_windows() {
                for pair in wrapped_segment(bounds, a, b) {
                    painter.line_segment(pair.map(|xy| frame.screen_at_raw(xy)), stroke);
                }
            }
        }
    }

    pub fn paint_stops(&self, painter: &Painter, frame: Frame) {
        for &stop in &self.stops {
            for point in wrapped_mark(frame, stop, 5.0) {
                painter.circle(
                    point,
                    3.4,
                    INK,
                    Stroke::new(1.2, Color32::from_white_alpha(235)),
                );
            }
        }
    }

    pub fn paint_inbound(&self, painter: &Painter, frame: Frame, time: f64) -> bool {
        self.inbound
            .as_ref()
            .is_some_and(|leg| leg.paint(painter, frame, time))
    }
}

struct GeodesicPath {
    line: GeodesicLine,
    vertices: Vec<[f64; 2]>,
}

impl GeodesicPath {
    fn between(a: World, b: World) -> Option<Vec<[f64; 2]>> {
        if a == b {
            return None;
        }
        let geoid = Geodesic::wgs84();
        let ([a_lon, a_lat], [b_lon, b_lat]) = (a.lon_lat(), b.lon_lat());
        let (length, bearing, _, _): (f64, f64, f64, f64) =
            geoid.inverse(a_lat, a_lon, b_lat, b_lon);
        let line = GeodesicLine::new(&geoid, a_lat, a_lon, bearing, None, None, None);
        let mut path = Self {
            line,
            vertices: vec![a.xy()],
        };
        let end = path.vertex(length)?;
        path.refine((0.0, a.xy()), (length, end), 0);
        Some(path.vertices)
    }

    fn vertex(&self, distance: f64) -> Option<[f64; 2]> {
        let (_, latitude, longitude, ..) = self.line._gen_position(
            false,
            distance,
            cap::LATITUDE | cap::LONGITUDE | cap::LONG_UNROLL,
        );
        let [_, y] = World::from_lon_lat(longitude, latitude)?.xy();
        Some([(longitude + 180.0) / 360.0, y])
    }

    fn refine(&mut self, (start, a): (f64, [f64; 2]), (end, b): (f64, [f64; 2]), depth: u8) {
        let half = f64::midpoint(start, end);
        if depth < 18
            && let Some(m) = self.vertex(half)
        {
            let x = [
                (m[0] - f64::midpoint(a[0], b[0])).abs(),
                (m[1] - f64::midpoint(a[1], b[1])).abs(),
            ];
            if end - start > 150_000.0 || x.into_iter().any(|error| error > MAP_ERROR) {
                self.refine((start, a), (half, m), depth + 1);
                self.refine((half, m), (end, b), depth + 1);
                return;
            }
        }
        self.vertices.push(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arc_crossing_the_antimeridian_stays_continuous() {
        let a = World::from_lon_lat(170.0, 60.0).expect("valid location");
        let b = World::from_lon_lat(-170.0, 60.0).expect("valid location");
        let arc = GeodesicPath::between(a, b).expect("nonzero arc");
        assert!(arc.last().expect("terminal point")[0] > 1.0);
        assert!(
            arc.windows(2)
                .all(|segment| (segment[1][0] - segment[0][0]).abs() < 0.01)
        );
        assert!(arc.iter().any(|point| point[1] < a.xy()[1] - 0.001));
    }
}
