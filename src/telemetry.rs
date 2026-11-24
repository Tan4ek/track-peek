use fitparser::FitDataRecord;
use std::ops::Range;

use crate::track::{distance_between, number};

#[derive(Clone, Copy, Debug)]
pub(crate) enum Metric {
    HeartRate,
    Cadence,
    Power,
    Speed,
    Elevation,
}

impl Metric {
    pub(crate) const ALL: [Self; 5] = [
        Self::HeartRate,
        Self::Cadence,
        Self::Power,
        Self::Speed,
        Self::Elevation,
    ];

    pub(crate) fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::HeartRate => ("Heart rate", "bpm"),
            Self::Cadence => ("Cadence", "rpm"),
            Self::Power => ("Power", "W"),
            Self::Speed => ("Speed", "km/h"),
            Self::Elevation => ("Elevation", "m"),
        }
    }

    pub(crate) fn format(self, value: f32) -> String {
        if matches!(self, Self::Speed) {
            format!("{value:.1}")
        } else {
            format!("{value:.0}")
        }
    }
}

#[derive(Debug)]
pub(crate) struct Reading {
    pub(crate) distance: f64,
    pub(crate) coordinate: Option<(f64, f64)>,
    values: [Option<f32>; Metric::ALL.len()],
    pub(crate) new_segment: bool,
}

impl Reading {
    pub(crate) fn value(&self, metric: Metric) -> Option<f32> {
        self.values[metric as usize]
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Series {
    pub(crate) metric: Metric,
    pub(crate) min: f32,
    pub(crate) max: f32,
}

#[derive(Debug)]
pub(crate) struct Telemetry {
    pub(crate) readings: Vec<Reading>,
    pub(crate) series: Vec<Series>,
    pub(crate) distance: f64,
    positioned: Vec<usize>,
}

impl Telemetry {
    pub(crate) fn scope(&self, range: Option<Range<usize>>) -> ReadingScope {
        let Some(range) = range else {
            return ReadingScope {
                range: 0..self.readings.len(),
                series: self.series.clone(),
                origin: 0.,
                distance: self.distance,
            };
        };
        let Some(readings) = self
            .readings
            .get(range.clone())
            .filter(|slice| !slice.is_empty())
        else {
            return ReadingScope::default();
        };
        let origin = readings[0].distance;
        ReadingScope {
            range,
            series: series_for(readings),
            origin,
            distance: readings.last().unwrap().distance - origin,
        }
    }

    pub(crate) fn nearest_reading(&self, scope: &ReadingScope, distance: f64) -> Option<usize> {
        let readings = &self.readings[scope.range.clone()];
        if readings.is_empty() {
            return None;
        }
        let absolute = scope.origin + distance;
        let next = readings.partition_point(|reading| reading.distance < absolute);
        let index = nearest_index(next, readings.len(), absolute, |i| readings[i].distance);
        Some(scope.range.start + index)
    }

    pub(crate) fn coordinate(&self, scope: &ReadingScope, index: usize) -> Option<(f64, f64)> {
        let reading = &self.readings[index];
        if reading.coordinate.is_some() {
            return reading.coordinate;
        }
        let start = self
            .positioned
            .partition_point(|&position| position < scope.range.start);
        let end = self
            .positioned
            .partition_point(|&position| position < scope.range.end);
        let positioned = &self.positioned[start..end];
        if positioned.is_empty() {
            return None;
        }
        let next = positioned.partition_point(|&position| position < index);
        let nearest = nearest_index(next, positioned.len(), reading.distance, |i| {
            self.readings[positioned[i]].distance
        });
        self.readings[positioned[nearest]].coordinate
    }
}

#[derive(Default)]
pub(crate) struct ReadingScope {
    pub(crate) range: Range<usize>,
    pub(crate) series: Vec<Series>,
    pub(crate) origin: f64,
    pub(crate) distance: f64,
}

fn series_for(readings: &[Reading]) -> Vec<Series> {
    Metric::ALL
        .into_iter()
        .filter_map(|metric| {
            let (min, max) = readings
                .iter()
                .filter_map(|reading| reading.value(metric))
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), value| {
                    (min.min(value), max.max(value))
                });
            min.is_finite().then_some(Series { metric, min, max })
        })
        .collect()
}

fn nearest_index(next: usize, len: usize, distance: f64, value: impl Fn(usize) -> f64) -> usize {
    if next == 0 {
        return 0;
    }
    let previous = next - 1;
    if next == len || distance - value(previous) <= value(next) - distance {
        previous
    } else {
        next
    }
}

#[derive(Default)]
pub(crate) struct TelemetryBuilder {
    readings: Vec<Reading>,
    distance: f64,
    previous_coordinate: Option<(f64, f64)>,
    device_anchor: Option<(f64, f64)>,
    new_segment: bool,
}

impl TelemetryBuilder {
    pub(crate) fn distance(&self) -> f64 {
        self.distance
    }

    pub(crate) fn start_segment(&mut self) {
        self.break_track();
        self.device_anchor = None;
    }

    pub(crate) fn break_track(&mut self) {
        self.previous_coordinate = None;
        self.new_segment = true;
    }

    pub(crate) fn push(
        &mut self,
        record: &FitDataRecord,
        coordinate: Option<(f64, f64)>,
        elevation: Option<f64>,
    ) -> usize {
        let speed = number(record, "enhanced_speed")
            .or_else(|| number(record, "speed"))
            .filter(|value| *value >= 0.)
            .map(|value| value * 3.6);
        self.push_reading(
            number(record, "distance").filter(|value| *value >= 0.),
            coordinate,
            [
                number(record, "heart_rate").filter(|value| *value > 0.),
                number(record, "cadence").filter(|value| *value >= 0.),
                number(record, "power").filter(|value| *value >= 0.),
                speed,
                elevation,
            ]
            .map(|value| {
                value
                    .map(|value| value as f32)
                    .filter(|value| value.is_finite())
            }),
        )
    }

    pub(crate) fn push_reading(
        &mut self,
        device_distance: Option<f64>,
        coordinate: Option<(f64, f64)>,
        values: [Option<f32>; Metric::ALL.len()],
    ) -> usize {
        let index = self.readings.len();
        let step = self
            .previous_coordinate
            .zip(coordinate)
            .map_or(0., |(a, b)| distance_between(a, b));
        self.previous_coordinate = coordinate;
        match device_distance {
            Some(raw) => match self.device_anchor {
                // The file's distance is cumulative. GPS estimates between recorded values
                // should not be counted a second time when the next recorded value arrives.
                Some((previous, offset)) if raw >= previous => {
                    let adjusted = raw + offset;
                    if adjusted.is_finite() {
                        self.distance = self.distance.max(adjusted);
                        self.device_anchor = Some((raw, offset));
                    } else {
                        self.distance += step;
                    }
                }
                _ => {
                    self.distance += step;
                    self.device_anchor = Some((raw, self.distance - raw));
                }
            },
            None => self.distance += step,
        }
        self.readings.push(Reading {
            distance: self.distance,
            coordinate,
            values,
            new_segment: std::mem::take(&mut self.new_segment),
        });
        index
    }

    pub(crate) fn finish(self) -> Option<Telemetry> {
        if self.distance <= 0. {
            return None;
        }
        let series = series_for(&self.readings);
        if series.is_empty() {
            return None;
        }
        let positioned = self
            .readings
            .iter()
            .enumerate()
            .filter_map(|(index, reading)| reading.coordinate.map(|_| index))
            .collect();
        Some(Telemetry {
            readings: self.readings,
            series,
            distance: self.distance,
            positioned,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_distance_stays_finite_after_device_reset() {
        let mut builder = TelemetryBuilder::default();
        for distance in [0., 1e308, 0., 1e308] {
            builder.push_reading(Some(distance), None, [Some(120.), None, None, None, None]);
        }
        let telemetry = builder.finish().unwrap();
        assert_eq!(telemetry.distance, 1e308);
        assert!(telemetry
            .readings
            .iter()
            .all(|reading| reading.distance.is_finite()));
    }

    #[test]
    fn distance_prefers_device_preserves_breaks_and_locates_unpositioned_readings() {
        let mut builder = TelemetryBuilder::default();
        let values = [Some(130.), Some(0.), Some(210.), None, None];
        builder.push_reading(Some(20.), Some((0., 0.)), values);
        builder.push_reading(None, Some((0., 0.001)), values);
        builder.push_reading(Some(260.), None, values);
        builder.push_reading(Some(380.), Some((0., 0.003)), values);
        builder.start_segment();
        builder.push_reading(Some(0.), Some((20., 20.)), values);
        builder.push_reading(Some(40.), Some((20., 20.001)), values);
        let data = builder.finish().unwrap();

        assert!((data.readings[1].distance - 111.19).abs() < 0.1);
        assert_eq!(data.readings[2].distance, 240.);
        assert!(data.readings[4].new_segment);
        assert_eq!(data.distance, 400.);
        assert_eq!(data.series.len(), 3);
        let scope = data.scope(None);
        assert_eq!(data.nearest_reading(&scope, 245.), Some(2));
        assert_eq!(data.coordinate(&scope, 2), Some((0., 0.003)));
        assert_eq!(data.readings[2].value(Metric::Cadence), Some(0.));
    }

    #[test]
    fn lap_scope_limits_series_distance_and_marker_to_the_lap() {
        let mut builder = TelemetryBuilder::default();
        builder.push_reading(
            Some(0.),
            Some((0., 0.)),
            [Some(190.), None, Some(320.), None, None],
        );
        builder.push_reading(Some(1000.), None, [Some(132.), None, None, None, None]);
        builder.push_reading(
            Some(1400.),
            Some((1., 1.)),
            [Some(140.), None, None, None, None],
        );
        builder.push_reading(
            Some(2000.),
            Some((2., 2.)),
            [Some(170.), None, Some(190.), None, None],
        );
        let data = builder.finish().unwrap();
        let lap = data.scope(Some(1..3));
        assert_eq!(lap.origin, 1000.);
        assert_eq!(lap.distance, 400.);
        assert_eq!(lap.series.len(), 1);
        assert_eq!((lap.series[0].min, lap.series[0].max), (132., 140.));
        assert_eq!(data.nearest_reading(&lap, 0.), Some(1));
        assert_eq!(data.nearest_reading(&lap, 9999.), Some(2));
        assert_eq!(data.coordinate(&lap, 1), Some((1., 1.)));
    }
}
