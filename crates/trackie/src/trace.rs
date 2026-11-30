use egui::{Painter, Stroke};
use eternalist_cartography::{Frame, World};
use geographiclib_rs::{Geodesic, GeodesicLine, InverseGeodesic, capability as cap};
use trackie_engine::Place;

const MAP_ERROR: f64 = 0.000_000_08;

#[derive(Default)]
pub struct Trace {
    pub scans: Vec<World>,
    arcs: Vec<Vec<[f64; 2]>>,
}

impl Trace {
    pub fn from_places(places: impl IntoIterator<Item = Place>) -> Self {
        let scans: Vec<_> = places
            .into_iter()
            .filter_map(
                |Place {
                     longitude,
                     latitude,
                 }| World::from_lon_lat(longitude, latitude),
            )
            .collect();
        let arcs = scans
            .windows(2)
            .filter_map(|pair| GeodesicPath::between(pair[0], pair[1]))
            .collect();
        Self { scans, arcs }
    }

    pub fn paint(&self, painter: &Painter, frame: Frame, stroke: Stroke) {
        let [west, north, east, south] = frame.world_bounds();
        for arc in &self.arcs {
            for pair in arc.windows(2) {
                let ([a, ya], [b, yb]) = (pair[0], pair[1]);
                if ya.max(yb) < north || ya.min(yb) > south {
                    continue;
                }
                // Copy the continuous geodesic across every visible wrap. Project each
                // copy together so a seam never connects opposite edges of the canvas.
                let start = (west - a.max(b)).ceil();
                let end = (east - a.min(b)).floor();
                let mut wrap = start;
                while wrap <= end {
                    painter.line_segment(
                        [
                            frame.screen_at_raw([a + wrap, ya]),
                            frame.screen_at_raw([b + wrap, yb]),
                        ],
                        stroke,
                    );
                    wrap += 1.0;
                }
            }
        }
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
