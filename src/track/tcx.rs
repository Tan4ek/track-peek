use chrono::DateTime;
use quick_xml::{events::Event, Reader};

use super::{
    display_description, flush, valid_coordinate, Marker, Point, Section, Summary, Track,
    MAX_POINTS,
};
use crate::telemetry::{Metric, TelemetryBuilder};

#[derive(Clone, Copy)]
enum Node {
    Root,
    Activities,
    History,
    SportFolder,
    MultisportFolder,
    Multisport,
    Sport,
    Activity,
    Courses,
    CourseFolder,
    Course,
    Lap,
    CourseLap,
    Track,
    Trackpoint,
    CoursePoint,
    Position,
    HeartRate,
    Extensions,
    TrackpointExtension,
    Field(Field),
    Ignore,
}

#[derive(Clone, Copy)]
enum Field {
    Time,
    Start,
    Latitude,
    Longitude,
    Distance,
    LapDistance,
    LapTime,
    Metric(Metric),
    Name,
    Notes,
    PointName,
    PointNotes,
    PointType,
}

impl Node {
    fn child(self, name: &[u8]) -> Self {
        use Node::*;
        match (self, name) {
            (Root, b"Activities") => Activities,
            (Root, b"History") => History,
            (History, b"Running" | b"Biking" | b"Other") | (SportFolder, b"Folder") => SportFolder,
            (History, b"MultiSport") | (MultisportFolder, b"Folder") => MultisportFolder,
            (Activities | MultisportFolder, b"MultiSportSession") => Multisport,
            (Multisport, b"FirstSport" | b"NextSport") => Sport,
            (Activities | Sport, b"Activity") | (SportFolder | Sport, b"Run") => Activity,
            (Root, b"Courses") => Courses,
            (Courses, b"CourseFolder") | (CourseFolder, b"Folder") => CourseFolder,
            (Courses | CourseFolder, b"Course") => Course,
            (Activity, b"Lap") | (Sport, b"Transition") => Lap,
            (Course, b"Lap") => CourseLap,
            (Lap | Course, b"Track") => Track,
            (Track, b"Trackpoint") => Trackpoint,
            (Course, b"CoursePoint") => CoursePoint,
            (Trackpoint | CoursePoint, b"Position") => Position,
            (Trackpoint, b"HeartRateBpm") => HeartRate,
            (Trackpoint, b"Extensions") => Extensions,
            (Extensions, b"TPX" | b"ActivityTrackpointExtension") => TrackpointExtension,
            (Position, b"LatitudeDegrees") => Field(self::Field::Latitude),
            (Position, b"LongitudeDegrees") => Field(self::Field::Longitude),
            (Trackpoint, b"Time") => Field(self::Field::Time),
            (Activity, b"Id") => Field(self::Field::Start),
            (Trackpoint, b"DistanceMeters") => Field(self::Field::Distance),
            (Lap | CourseLap, b"DistanceMeters") => Field(self::Field::LapDistance),
            (Lap | CourseLap, b"TotalTimeSeconds") => Field(self::Field::LapTime),
            (Trackpoint, b"AltitudeMeters") => Field(self::Field::Metric(Metric::Elevation)),
            (Trackpoint, b"Cadence") | (TrackpointExtension, b"RunCadence") => {
                Field(self::Field::Metric(Metric::Cadence))
            }
            (HeartRate, b"Value") => Field(self::Field::Metric(Metric::HeartRate)),
            (TrackpointExtension, b"Speed") => Field(self::Field::Metric(Metric::Speed)),
            (TrackpointExtension, b"Watts") => Field(self::Field::Metric(Metric::Power)),
            (Course, b"Name") => Field(self::Field::Name),
            (Activity | Course, b"Notes") => Field(self::Field::Notes),
            (CoursePoint, b"Name") => Field(self::Field::PointName),
            (CoursePoint, b"Notes") => Field(self::Field::PointNotes),
            (CoursePoint, b"PointType") => Field(self::Field::PointType),
            _ => Ignore,
        }
    }
}

pub(super) fn read(mut reader: Reader<&[u8]>) -> Result<Track, String> {
    let mut decoder = Decoder::default();
    let mut path = vec![Node::Root];
    let mut text = String::new();
    loop {
        let captures_text = matches!(path.last(), Some(Node::Field(_) | Node::HeartRate));
        match reader
            .read_event()
            .map_err(|error| format!("Invalid TCX: {error}"))?
        {
            Event::Start(event) => {
                let parent = path.last().ok_or("TCX has more than one root element.")?;
                let node = parent.child(event.local_name().as_ref());
                match node {
                    Node::Field(_) | Node::HeartRate => text.clear(),
                    Node::Activity | Node::Course => decoder.telemetry.start_segment(),
                    Node::Track => decoder.telemetry.break_track(),
                    Node::Lap => {
                        decoder.lap_start = (decoder.points, decoder.readings);
                        decoder.lap_has_metrics = false;
                        for attr in event.attributes() {
                            let attr = attr.map_err(|error| error.to_string())?;
                            if attr.key.as_ref() == b"StartTime" {
                                decoder.lap_started_at = timestamp(
                                    &attr.unescape_value().map_err(|error| error.to_string())?,
                                );
                                decoder.update_time(decoder.lap_started_at);
                            }
                        }
                    }
                    _ => {}
                }
                path.push(node);
            }
            Event::Text(event) if captures_text => {
                text.push_str(&event.decode().map_err(|e| e.to_string())?)
            }
            Event::CData(event) if captures_text => {
                text.push_str(&event.decode().map_err(|e| e.to_string())?)
            }
            Event::GeneralRef(event) if captures_text => {
                if let Some(character) = event.resolve_char_ref().map_err(|e| e.to_string())? {
                    text.push(character);
                } else {
                    let entity = event.decode().map_err(|e| e.to_string())?;
                    text.push_str(
                        quick_xml::escape::resolve_xml_entity(&entity)
                            .ok_or("Unknown TCX entity.")?,
                    );
                }
            }
            Event::End(_) => match path.pop().ok_or("Invalid TCX nesting.")? {
                Node::Field(field) => {
                    decoder.field(field, text.trim());
                    text.clear();
                }
                Node::HeartRate => {
                    // TCX v1 stores BPM directly; TCX v2 wraps it in Value.
                    decoder.field(Field::Metric(Metric::HeartRate), text.trim());
                    text.clear();
                }
                Node::Trackpoint => decoder.finish_sample()?,
                Node::CoursePoint => decoder.finish_marker()?,
                Node::Track => flush(&mut decoder.segments, &mut decoder.segment),
                Node::Lap => decoder.finish_lap(),
                Node::CourseLap => decoder.recording_laps.add(std::mem::take(&mut decoder.lap)),
                Node::Activity | Node::Course => decoder.finish_recording(),
                _ => {}
            },
            Event::DocType(_) => return Err("TCX document types are not supported.".into()),
            Event::Text(event)
                if path.is_empty() && !event.as_ref().iter().all(u8::is_ascii_whitespace) =>
            {
                return Err("Unexpected text after the TCX document.".into());
            }
            Event::Eof if path.is_empty() => return decoder.finish(),
            Event::Eof => return Err("Incomplete TCX document.".into()),
            _ => {}
        }
    }
}

#[derive(Default)]
struct Sample {
    lat: Option<f64>,
    lon: Option<f64>,
    time: Option<i64>,
    distance: Option<f64>,
    values: [Option<f32>; Metric::ALL.len()],
}

impl Sample {
    fn coordinate(&self) -> Option<(f64, f64)> {
        self.lat
            .zip(self.lon)
            .filter(|&(lat, lon)| valid_coordinate(lat, lon))
    }
}

#[derive(Default)]
struct Totals {
    distance: Option<f64>,
    time: Option<f64>,
}

impl Totals {
    fn zero() -> Self {
        Self {
            distance: Some(0.),
            time: Some(0.),
        }
    }

    fn add(&mut self, next: Self) {
        let add = |a: Option<f64>, b: Option<f64>| {
            a.zip(b).map(|(a, b)| a + b).filter(|sum| sum.is_finite())
        };
        self.distance = add(self.distance, next.distance);
        self.time = add(self.time, next.time);
    }
}

struct Decoder {
    segments: Vec<Vec<Point>>,
    segment: Vec<Point>,
    sections: Vec<Section>,
    markers: Vec<Marker>,
    telemetry: TelemetryBuilder,
    sample: Sample,
    marker_name: Option<String>,
    marker_notes: Option<String>,
    marker_type: Option<String>,
    description: Option<String>,
    points: usize,
    readings: usize,
    lap_start: (usize, usize),
    lap_started_at: Option<i64>,
    lap_number: usize,
    lap_has_metrics: bool,
    lap: Totals,
    recording_laps: Totals,
    total: Totals,
    recording_time: Option<(i64, f64)>,
    previous_recording_distance: f64,
    start: Option<i64>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            segments: Vec::new(),
            segment: Vec::new(),
            sections: Vec::new(),
            markers: Vec::new(),
            telemetry: TelemetryBuilder::default(),
            sample: Sample::default(),
            marker_name: None,
            marker_notes: None,
            marker_type: None,
            description: None,
            points: 0,
            readings: 0,
            lap_start: (0, 0),
            lap_started_at: None,
            lap_number: 0,
            lap_has_metrics: false,
            lap: Totals::default(),
            recording_laps: Totals::zero(),
            total: Totals::zero(),
            recording_time: None,
            previous_recording_distance: 0.,
            start: None,
        }
    }
}

impl Decoder {
    fn field(&mut self, field: Field, text: &str) {
        let number = || text.parse::<f64>().ok().filter(|value| value.is_finite());
        let nonnegative = || number().filter(|value| *value >= 0.);
        match field {
            Field::Time => self.sample.time = timestamp(text),
            Field::Start => self.update_time(timestamp(text)),
            Field::Latitude => self.sample.lat = number(),
            Field::Longitude => self.sample.lon = number(),
            Field::Distance => self.sample.distance = nonnegative(),
            Field::LapDistance => self.lap.distance = nonnegative(),
            Field::LapTime => self.lap.time = nonnegative(),
            Field::Metric(metric) => {
                let value = match metric {
                    Metric::Elevation => number(),
                    Metric::HeartRate => nonnegative().filter(|value| *value > 0.),
                    Metric::Speed => nonnegative().map(|value| value * 3.6),
                    _ => nonnegative(),
                };
                if let Some(value) = value
                    .map(|value| value as f32)
                    .filter(|value| value.is_finite())
                {
                    self.sample.values[metric as usize] = Some(value);
                }
            }
            Field::Name | Field::Notes => {
                if self.description.is_none() {
                    self.description = display_description(text);
                }
            }
            Field::PointName => self.marker_name = display_description(text),
            Field::PointNotes => self.marker_notes = display_description(text),
            Field::PointType => {
                self.marker_type =
                    display_description(text).filter(|kind| !kind.eq_ignore_ascii_case("generic"))
            }
        }
    }

    fn finish_sample(&mut self) -> Result<(), String> {
        if self.readings == MAX_POINTS {
            return Err("TCX files with more than 300,000 samples are not supported.".into());
        }
        let sample = std::mem::take(&mut self.sample);
        let coordinate = sample.coordinate();
        if let Some((lat, lon)) = coordinate {
            self.points += 1;
            self.segment.push(Point {
                lat,
                lon,
                elevation: sample.values[Metric::Elevation as usize].map(f64::from),
                time: sample.time,
            });
        } else {
            flush(&mut self.segments, &mut self.segment);
        }
        self.update_time(sample.time);
        self.lap_has_metrics |= sample.values.iter().any(Option::is_some);
        self.telemetry
            .push_reading(sample.distance, coordinate, sample.values);
        self.readings += 1;
        Ok(())
    }

    fn finish_marker(&mut self) -> Result<(), String> {
        let (name, kind, notes) = (
            self.marker_name.take(),
            self.marker_type.take(),
            self.marker_notes.take(),
        );
        if let Some((lat, lon)) = std::mem::take(&mut self.sample).coordinate() {
            if self.markers.len() == MAX_POINTS {
                return Err("TCX files with more than 300,000 waypoints are not supported.".into());
            }
            self.markers.push(Marker {
                lat,
                lon,
                name: name
                    .or_else(|| kind.clone())
                    .unwrap_or_else(|| "Waypoint".into()),
                detail: kind.or(notes),
                section_boundary: false,
            });
        }
        Ok(())
    }

    fn finish_lap(&mut self) {
        self.lap_number += 1;
        let lap = std::mem::take(&mut self.lap);
        if let Some((start, duration)) = self.lap_started_at.take().zip(lap.time) {
            if let Some((_, end)) = self.recording_time.as_mut() {
                // A summary-only lap can end after the last recorded sample.
                *end = end.max(start as f64 + duration);
            }
        }
        self.recording_laps.add(lap);
        let points = self.lap_start.0..self.points;
        let readings = self.lap_start.1..self.readings;
        let has_metrics = std::mem::take(&mut self.lap_has_metrics);
        if !points.is_empty() || has_metrics {
            self.sections.push(Section {
                name: format!("Lap {}", self.lap_number),
                points,
                readings: (!readings.is_empty()).then_some(readings),
            });
        }
    }

    fn update_time(&mut self, time: Option<i64>) {
        if let Some(time) = time {
            let (first, last) = self.recording_time.unwrap_or((time, time as f64));
            self.recording_time = Some((first.min(time), last.max(time as f64)));
        }
    }

    fn finish_recording(&mut self) {
        let mut stats = std::mem::replace(&mut self.recording_laps, Totals::zero());
        let distance = self.telemetry.distance();
        stats.distance = stats
            .distance
            .filter(|metres| *metres > 0.)
            .or(Some(distance - self.previous_recording_distance));
        self.previous_recording_distance = distance;
        if let Some((first, last)) = self.recording_time.take() {
            self.start = Some(self.start.map_or(first, |start| start.min(first)));
            if last > first as f64 {
                stats.time = Some(last - first as f64);
            }
        }
        self.total.add(stats);
    }

    fn finish(mut self) -> Result<Track, String> {
        if self.recording_time.is_some()
            || self.recording_laps.time != Some(0.)
            || self.recording_laps.distance != Some(0.)
        {
            // A multisport transition is stored beside its following activity.
            self.finish_recording();
        }
        let telemetry = self.telemetry.finish();
        if telemetry.is_none() {
            self.sections.retain(|section| !section.points.is_empty());
        }
        let summary = Summary {
            distance_m: self
                .total
                .distance
                .filter(|value| *value > 0.)
                .or_else(|| telemetry.as_ref().map(|data| data.distance))
                .unwrap_or_default(),
            elapsed_s: self.total.time.filter(|value| *value > 0.),
            start: self.start,
            ..Summary::default()
        };
        let mut track = Track::finish(self.segments, self.markers, telemetry, summary)?;
        track.sections = self.sections;
        track.description = self.description;
        Ok(track)
    }
}

fn timestamp(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcx_v2_ride_preserves_laps_distance_and_sensor_series() {
        let track = Track::decode(include_bytes!("../../demo/Ridge-ride.tcx")).unwrap();
        assert_eq!(
            track.description.as_deref(),
            Some("Synthetic ride above the valley.")
        );
        assert_eq!(track.summary.points, 8);
        assert_eq!(track.summary.distance_m, 2500.);
        assert_eq!(track.summary.elapsed_s, Some(720.));
        assert_eq!(track.summary.ascent_m, Some(602.));
        assert_eq!(track.segments.len(), 2);
        assert_eq!(track.sections[0].points, 0..4);
        assert_eq!(track.sections[1].points, 4..8);
        let telemetry = track.telemetry.unwrap();
        let lap = telemetry.scope(track.sections[1].readings.clone());
        assert_eq!(lap.range, 4..8);
        assert_eq!(lap.distance, 1300.);
        assert_eq!(lap.series.len(), 5);
        assert_eq!(telemetry.distance, 2500.);
        assert_eq!(telemetry.readings[5].value(Metric::HeartRate), Some(171.));
        assert_eq!(telemetry.readings[5].value(Metric::Power), Some(270.));
        assert_eq!(telemetry.readings[5].value(Metric::Speed), Some(10.8));
        assert_eq!(telemetry.coordinate(&lap, 5), Some((46.3271, 7.7184)));
    }

    #[test]
    fn tcx_v1_history_reads_direct_bpm_and_original_extension() {
        let track = Track::decode(br#"
        <tc:TrainingCenterDatabase xmlns:tc="http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v1"
          xmlns:ae="http://www.garmin.com/xmlschemas/ActivityExtension/v1">
          <tc:History>
            <tc:Running Name="Running"><tc:Folder Name="Archive"><tc:Run>
              <tc:Lap StartTime="2026-06-01T08:00:00Z">
                <tc:TotalTimeSeconds>120</tc:TotalTimeSeconds><tc:DistanceMeters>200</tc:DistanceMeters>
                <tc:Calories>40</tc:Calories><tc:Intensity>Active</tc:Intensity><tc:TriggerMethod>Manual</tc:TriggerMethod>
                <tc:Track>
                  <tc:Trackpoint><tc:Time>2026-06-01T08:00:00Z</tc:Time><tc:DistanceMeters>0</tc:DistanceMeters>
                    <tc:HeartRateBpm>128</tc:HeartRateBpm></tc:Trackpoint>
                  <tc:Trackpoint><tc:Time>2026-06-01T08:02:00Z</tc:Time><tc:DistanceMeters>200</tc:DistanceMeters>
                    <tc:HeartRateBpm>145</tc:HeartRateBpm>
                    <tc:Extensions><ae:ActivityTrackpointExtension><ae:Speed>2</ae:Speed><ae:RunCadence>78</ae:RunCadence>
                    </ae:ActivityTrackpointExtension></tc:Extensions></tc:Trackpoint>
                </tc:Track>
              </tc:Lap>
            </tc:Run></tc:Folder></tc:Running>
            <tc:Biking Name="Biking"/><tc:Other Name="Other"/><tc:MultiSport Name="Multisport"/>
          </tc:History>
        </tc:TrainingCenterDatabase>"#).unwrap();
        assert!(track.segments.is_empty());
        assert_eq!(track.summary.distance_m, 200.);
        assert_eq!(track.summary.elapsed_s, Some(120.));
        let telemetry = track.telemetry.unwrap();
        assert_eq!(telemetry.readings[1].value(Metric::HeartRate), Some(145.));
        assert_eq!(telemetry.readings[1].value(Metric::Cadence), Some(78.));
        assert_eq!(telemetry.readings[1].value(Metric::Speed), Some(7.2));
        assert_eq!(track.sections[0].readings, Some(0..2));
    }

    #[test]
    fn tcx_course_cues_are_kept_out_of_the_track() {
        let course = r#"<Course><Name>Hill &amp; valley</Name>
          <Track>
            <Trackpoint><Time>2026-06-01T08:00:00Z</Time><Position><LatitudeDegrees>46.31</LatitudeDegrees><LongitudeDegrees>7.73</LongitudeDegrees></Position></Trackpoint>
            <Trackpoint><Time>2026-06-01T08:01:00Z</Time><Position><LatitudeDegrees>46.32</LatitudeDegrees><LongitudeDegrees>7.72</LongitudeDegrees></Position></Trackpoint>
          </Track>
          <CoursePoint><Name><![CDATA[Take left]]></Name><Time>2026-06-01T08:00:30Z</Time>
            <Position><LatitudeDegrees>46.315</LatitudeDegrees><LongitudeDegrees>7.725</LongitudeDegrees></Position>
            <PointType>Left</PointType></CoursePoint></Course>"#;
        for (version, before, after) in [
            (
                1,
                "<CourseFolder Name='Courses'><Folder Name='Archive'>",
                "</Folder></CourseFolder>",
            ),
            (2, "", ""),
        ] {
            let xml = format!("<TrainingCenterDatabase xmlns='http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v{version}'><Courses>{before}{course}{after}</Courses></TrainingCenterDatabase>");
            let track = Track::decode(xml.as_bytes()).unwrap();
            assert_eq!(track.description.as_deref(), Some("Hill & valley"));
            assert_eq!(track.summary.points, 2);
            assert_eq!(track.markers.len(), 1);
            assert_eq!(track.markers[0].name, "Take left");
            assert_eq!(track.markers[0].detail.as_deref(), Some("Left"));
            assert!(!track.markers[0].section_boundary);
        }
    }

    #[test]
    fn tcx_summary_only_activity_and_invalid_documents() {
        let track = Track::decode(
            br#"<TrainingCenterDatabase><Activities><Activity>
          <Lap StartTime="2026-06-01T08:00:00Z">
            <TotalTimeSeconds>180</TotalTimeSeconds><DistanceMeters>500</DistanceMeters>
            <Track><Trackpoint/></Track>
          </Lap>
          <Lap StartTime="2026-06-01T08:03:00Z">
            <TotalTimeSeconds>188.5</TotalTimeSeconds><DistanceMeters>600</DistanceMeters>
          </Lap>
        </Activity></Activities></TrainingCenterDatabase>"#,
        )
        .unwrap();
        assert_eq!(track.summary.elapsed_s, Some(368.5));
        assert_eq!(track.summary.distance_m, 1100.);
        assert!(track.telemetry.is_none());
        assert!(track.segments.is_empty());
        assert!(track.sections.is_empty());
        for bytes in [
            b"<TrainingCenterDatabase><Activities>".as_slice(),
            b"<TrainingCenterDatabase/>",
            b"<!DOCTYPE TrainingCenterDatabase><TrainingCenterDatabase/>",
            b"<TrainingCenterDatabase><Workouts><Track><Trackpoint/></Track></Workouts></TrainingCenterDatabase>",
        ] {
            assert!(Track::decode(bytes).is_err());
        }
    }

    #[test]
    fn tcx_combines_recorded_and_gps_distance_across_courses() {
        let track = Track::decode(br#"<TrainingCenterDatabase><Courses>
          <Course><Name>First</Name><Lap><TotalTimeSeconds>120</TotalTimeSeconds><DistanceMeters>1000</DistanceMeters><Intensity>Active</Intensity></Lap></Course>
          <Course><Name>Second</Name><Track>
            <Trackpoint><Time>2026-06-01T08:00:00Z</Time><Position><LatitudeDegrees>0</LatitudeDegrees><LongitudeDegrees>0</LongitudeDegrees></Position></Trackpoint>
            <Trackpoint><Time>2026-06-01T08:01:00Z</Time><Position><LatitudeDegrees>0</LatitudeDegrees><LongitudeDegrees>0.01</LongitudeDegrees></Position></Trackpoint>
          </Track></Course>
        </Courses></TrainingCenterDatabase>"#).unwrap();
        assert!((track.summary.distance_m - 2111.95).abs() < 1.);
        assert_eq!(track.summary.elapsed_s, Some(180.));
    }

    #[test]
    fn tcx_lap_number_includes_summary_only_laps() {
        let track = Track::decode(br#"<TrainingCenterDatabase><Activities><Activity>
          <Lap StartTime="2026-06-01T08:00:00Z"><TotalTimeSeconds>60</TotalTimeSeconds><DistanceMeters>200</DistanceMeters></Lap>
          <Lap StartTime="2026-06-01T08:01:00Z"><TotalTimeSeconds>60</TotalTimeSeconds><DistanceMeters>200</DistanceMeters>
            <Track><Trackpoint><Time>2026-06-01T08:01:00Z</Time><Position><LatitudeDegrees>0</LatitudeDegrees><LongitudeDegrees>0</LongitudeDegrees></Position></Trackpoint></Track>
          </Lap></Activity></Activities></TrainingCenterDatabase>"#).unwrap();
        assert_eq!(track.summary.elapsed_s, Some(120.));
        assert_eq!(track.sections.len(), 1);
        assert_eq!(track.sections[0].name, "Lap 2");
    }
}
