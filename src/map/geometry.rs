use objc2_foundation::{NSPoint, NSRect, NSSize};
use std::ops::Range;

use crate::track::Track;

const MAX_SCALE: f64 = 256. * (1 << 19) as f64;

pub(super) fn project(lat: f64, lon: f64) -> NSPoint {
    let latitude = lat.clamp(-85.05112878, 85.05112878).to_radians();
    NSPoint::new(
        (lon + 180.) / 360.,
        (0.5 - latitude.tan().asinh() / std::f64::consts::TAU).clamp(0., 1.),
    )
}

fn near(x: f64, reference: f64) -> f64 {
    x + (reference - x).round()
}

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    min: NSPoint,
    max: NSPoint,
}

impl Bounds {
    fn enclosing(mut points: impl Iterator<Item = NSPoint>) -> Option<Self> {
        let first = points.next()?;
        let mut bounds = Self {
            min: first,
            max: first,
        };
        for point in points {
            bounds.min.x = bounds.min.x.min(point.x);
            bounds.min.y = bounds.min.y.min(point.y);
            bounds.max.x = bounds.max.x.max(point.x);
            bounds.max.y = bounds.max.y.max(point.y);
        }
        Some(bounds)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Camera {
    pub center: NSPoint,
    pub scale: f64,
    pub size: NSSize,
}

impl Camera {
    pub fn fit(bounds: Bounds, size: NSSize) -> Self {
        let x_scale = (size.width - 80.).max(1.) / (bounds.max.x - bounds.min.x).max(0.0000075);
        let y_scale = (size.height - 80.).max(1.) / (bounds.max.y - bounds.min.y).max(0.0000075);
        let mut camera = Self {
            center: NSPoint::new(
                (bounds.min.x + bounds.max.x) / 2.,
                (bounds.min.y + bounds.max.y) / 2.,
            ),
            scale: x_scale.min(y_scale),
            size,
        };
        camera.resize(size);
        camera
    }

    pub fn resize(&mut self, size: NSSize) {
        self.size = size;
        self.scale = self
            .scale
            .clamp(size.width.max(size.height).max(256.), MAX_SCALE);
        let half_height = size.height / (2. * self.scale);
        self.center.y = self.center.y.clamp(half_height, 1. - half_height);
    }

    pub fn point(&self, point: NSPoint) -> NSPoint {
        self.unwrapped_point(NSPoint::new(near(point.x, self.center.x), point.y))
    }

    pub fn unwrapped_point(&self, point: NSPoint) -> NSPoint {
        NSPoint::new(
            (point.x - self.center.x) * self.scale + self.size.width / 2.,
            (point.y - self.center.y) * self.scale + self.size.height / 2.,
        )
    }

    pub fn zoom(&mut self, factor: f64, anchor: NSPoint) {
        let offset_x = anchor.x - self.size.width / 2.;
        let offset_y = anchor.y - self.size.height / 2.;
        let previous_scale = self.scale;
        self.scale =
            (self.scale * factor).clamp(self.size.width.max(self.size.height).max(256.), MAX_SCALE);
        let delta = 1. / previous_scale - 1. / self.scale;
        self.center.x += offset_x * delta;
        self.center.y += offset_y * delta;
        self.resize(self.size);
    }

    pub fn pan(&mut self, dx: f64, dy: f64) {
        self.center.x -= dx / self.scale;
        self.center.y -= dy / self.scale;
        self.resize(self.size);
    }

    pub fn tiles(&self, compact: bool) -> Vec<(Tile, NSRect)> {
        let level = (self.scale / 256.).log2();
        let mut z = if compact {
            level.floor()
        } else {
            level.round()
        } as u8;
        let limit = if compact { 16 } else { 32 };
        loop {
            let count = 1_i32 << z;
            let cells = f64::from(count);
            let half_width = self.size.width / (2. * self.scale);
            let half_height = self.size.height / (2. * self.scale);
            let xs = ((self.center.x - half_width) * cells).floor() as i32
                ..((self.center.x + half_width) * cells).ceil() as i32;
            let ys = (((self.center.y - half_height) * cells).floor() as i32).max(0)
                ..(((self.center.y + half_height) * cells).ceil() as i32).min(count);
            if xs.len() * ys.len() <= limit || z == 0 {
                let side = self.scale / cells;
                let size = NSSize::new(side, side);
                return xs
                    .flat_map(|x| {
                        ys.clone().map(move |y| {
                            let origin = self.unwrapped_point(NSPoint::new(
                                f64::from(x) / cells,
                                f64::from(y) / cells,
                            ));
                            let pixel = NSPoint::new(origin.x.round(), origin.y.round());
                            let size = NSSize::new(
                                (origin.x + size.width).round() - pixel.x,
                                (origin.y + size.height).round() - pixel.y,
                            );
                            (
                                Tile {
                                    z,
                                    x: x.rem_euclid(count),
                                    y,
                                },
                                NSRect::new(pixel, size),
                            )
                        })
                    })
                    .collect();
            }
            z -= 1;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Tile {
    pub z: u8,
    pub x: i32,
    pub y: i32,
}

pub(super) struct Geometry {
    pub segments: Vec<Vec<NSPoint>>,
    pub waypoints: Vec<NSPoint>,
    pub overview: Bounds,
}

impl Geometry {
    pub fn new(track: &Track) -> Option<Self> {
        let anchor = track
            .segments
            .iter()
            .flatten()
            .next()
            .map(|point| point.lon)
            .or_else(|| track.markers.first().map(|marker| marker.lon))?;
        let anchor = (anchor + 180.) / 360.;
        let segments: Vec<Vec<_>> = track
            .segments
            .iter()
            .map(|segment| {
                let mut previous = anchor;
                segment
                    .iter()
                    .map(|point| {
                        let mut projected = project(point.lat, point.lon);
                        projected.x = near(projected.x, previous);
                        previous = projected.x;
                        projected
                    })
                    .collect()
            })
            .collect();
        let waypoints: Vec<_> = track
            .markers
            .iter()
            .map(|marker| {
                let mut point = project(marker.lat, marker.lon);
                point.x = near(point.x, anchor);
                point
            })
            .collect();
        let overview = Bounds::enclosing(segments.iter().flatten().chain(&waypoints).copied())?;
        Some(Self {
            segments,
            waypoints,
            overview,
        })
    }

    pub fn pieces<'a>(
        &'a self,
        range: Option<&Range<usize>>,
    ) -> impl Iterator<Item = &'a [NSPoint]> {
        // A section's range refers to the concatenated point indices, across segment breaks.
        let range = range.cloned().unwrap_or(0..usize::MAX);
        let mut offset = 0;
        self.segments.iter().filter_map(move |segment| {
            let start = offset;
            offset += segment.len();
            let a = range.start.max(start);
            let b = range.end.min(offset);
            if a < b {
                Some(&segment[a - start..b - start])
            } else {
                None
            }
        })
    }

    pub fn section_bounds(&self, range: &Range<usize>) -> Option<Bounds> {
        Bounds::enclosing(self.pieces(Some(range)).flatten().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dateline_sections_fit_locally_and_request_wrapped_tiles() {
        let route = [
            project(5., 179.96),
            NSPoint::new(near(project(5.01, -179.96).x, 1.), project(5.01, 0.).y),
        ];
        let geometry = Geometry {
            segments: vec![vec![route[0]], vec![route[1]]],
            waypoints: Vec::new(),
            overview: Bounds::enclosing(route.into_iter()).unwrap(),
        };
        let range = 0..2;
        assert_eq!(geometry.pieces(Some(&range)).count(), 2);
        let camera = Camera::fit(
            geometry.section_bounds(&range).unwrap(),
            NSSize::new(600., 580.),
        );
        let tiles = camera.tiles(true);
        assert!(tiles.len() <= 16);
        assert!(tiles.iter().any(|(tile, _)| tile.x == 0));
        assert!(tiles.iter().any(|(tile, _)| tile.x == (1 << tile.z) - 1));
        assert!(camera.point(route[1]).x - camera.point(route[0]).x > 300.);
    }

    #[test]
    fn zoom_preserves_the_anchor_and_stays_within_tile_budget() {
        let mut camera = Camera {
            center: project(20., 35.),
            scale: 262_144.,
            size: NSSize::new(3300., 1900.),
        };
        let world = project(20.1, 35.2);
        let anchor = camera.point(world);
        camera.zoom(2., anchor);
        let after = camera.point(world);
        assert!((after.x - anchor.x).abs().max((after.y - anchor.y).abs()) < 1e-6);
        assert!(camera.tiles(true).len() <= 16);
        assert!(camera.tiles(false).len() <= 32);
    }
}
