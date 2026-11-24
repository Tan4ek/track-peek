use chrono::{DateTime, Local};
use fitparser::{
    de::{FitObject, FitStreamProcessor},
    profile::MesgNum,
    FitDataRecord, Value,
};
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};
use std::{io::Read, ops::Range, path::Path};

use crate::telemetry::{Telemetry, TelemetryBuilder};

mod tcx;

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_POINTS: usize = 300_000;
const MAX_FIT_MESSAGES: usize = 600_000;

#[derive(Clone, Debug)]
pub struct Point {
    pub lat: f64,
    pub lon: f64,
    pub elevation: Option<f64>,
    pub time: Option<i64>,
}

#[derive(Debug)]
pub struct Marker {
    pub lat: f64,
    pub lon: f64,
    pub name: String,
    pub detail: Option<String>,
    pub(crate) section_boundary: bool,
}

#[derive(Debug)]
pub struct Section {
    pub name: String,
    // Point indices across the original segments, in file order.
    pub points: Range<usize>,
    pub(crate) readings: Option<Range<usize>>,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub distance_m: f64,
    pub elapsed_s: Option<f64>,
    pub ascent_m: Option<f64>,
    pub start: Option<i64>,
    pub points: usize,
}

impl Summary {
    pub(crate) fn has_statistics(&self) -> bool {
        self.points > 0 || self.distance_m > 0. || self.elapsed_s.is_some() || self.start.is_some()
    }

    pub fn label(&self) -> String {
        let mut parts = vec![format!("{:.2} km", self.distance_m / 1000.)];
        if let Some(seconds) = self.elapsed_s {
            let seconds = seconds.round() as u64;
            parts.push(format!(
                "Elapsed {}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ));
        }
        if let Some(ascent) = self.ascent_m {
            parts.push(format!("↑ ≈{:.0} m", ascent));
        }
        if let Some(date) = self.start.and_then(|s| DateTime::from_timestamp(s, 0)) {
            parts.push(
                date.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string(),
            );
        }
        if self.points > 0 {
            parts.push(format!("{} points", self.points));
        }
        parts.join("   ·   ")
    }
}

#[derive(Debug)]
pub struct Track {
    pub segments: Vec<Vec<Point>>,
    pub sections: Vec<Section>,
    pub markers: Vec<Marker>,
    pub summary: Summary,
    pub description: Option<String>,
    pub(crate) telemetry: Option<Telemetry>,
}

impl Track {
    pub fn read(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("Files larger than 16 MB are not supported.".into());
        }
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.get(8..12) == Some(b".FIT") {
            return Self::fit(bytes);
        }
        let mut reader = Reader::from_reader(bytes);
        reader.config_mut().expand_empty_elements = true;
        loop {
            match reader
                .read_event()
                .map_err(|e| format!("Invalid XML: {e}"))?
            {
                Event::Start(event) => {
                    return match event.local_name().as_ref() {
                        b"gpx" => Self::gpx(bytes),
                        b"TrainingCenterDatabase" => tcx::read(reader),
                        _ => Err("This is not a FIT, GPX or TCX document.".into()),
                    };
                }
                Event::DocType(_) => return Err("XML document types are not supported.".into()),
                Event::Eof => return Err("No track document found.".into()),
                _ => {}
            }
        }
    }

    fn finish(
        segments: Vec<Vec<Point>>,
        markers: Vec<Marker>,
        telemetry: Option<Telemetry>,
        mut summary: Summary,
    ) -> Result<Self, String> {
        let points = segments.iter().map(Vec::len).sum();
        if points > MAX_POINTS || markers.len() > MAX_POINTS {
            return Err("Tracks with more than 300,000 points are not supported.".into());
        }
        if points == 0 && markers.is_empty() && telemetry.is_none() && !summary.has_statistics() {
            return Err("No track, waypoints or activity data in this file.".into());
        }
        summary.points = points;
        let mut gps_distance = 0.;
        let mut first_time = None;
        let mut last_time = None;
        let mut ordered = true;
        for segment in &segments {
            for p in segment {
                if let Some(time) = p.time {
                    first_time.get_or_insert(time);
                    if last_time.is_some_and(|previous| time < previous) {
                        ordered = false;
                    }
                    last_time = Some(time);
                }
            }
            for pair in segment.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                gps_distance += distance_between((a.lat, a.lon), (b.lat, b.lon));
                if let Some((a, b)) = a.elevation.zip(b.elevation) {
                    *summary.ascent_m.get_or_insert(0.) += (b - a).max(0.);
                }
            }
        }
        if summary.distance_m == 0. {
            summary.distance_m = if points == 0 {
                telemetry
                    .as_ref()
                    .map_or(0., |telemetry| telemetry.distance)
            } else {
                gps_distance
            };
        }
        summary.start = summary.start.or(first_time);
        if summary.elapsed_s.is_none() && ordered {
            summary.elapsed_s = first_time
                .zip(last_time)
                .filter(|(a, b)| b > a)
                .map(|(a, b)| (b - a) as f64);
        }
        Ok(Self {
            segments,
            sections: Vec::new(),
            markers,
            summary,
            description: None,
            telemetry,
        })
    }

    fn gpx(bytes: &[u8]) -> Result<Self, String> {
        let mut reader = Reader::from_reader(bytes);
        reader.config_mut().expand_empty_elements = true;
        let mut segments = Vec::new();
        let mut segment = Vec::new();
        let mut markers = Vec::new();
        let mut point: Option<Point> = None;
        let mut point_depth = None;
        let mut point_labels = [None, None, None];
        let mut group = b"".as_slice();
        let mut in_track_segment = false;
        let mut depth = 0usize;
        let mut root_seen = false;
        let mut text_field = Vec::new();
        let mut text = String::new();
        let mut description_parent = None;
        let mut description_depth = None;
        let mut document_description = None;
        let mut route_description = None;
        loop {
            match reader
                .read_event()
                .map_err(|e| format!("Invalid GPX: {e}"))?
            {
                Event::Start(e) => {
                    let name = e.local_name();
                    if depth == 0 {
                        if root_seen || name.as_ref() != b"gpx" {
                            return Err("This is not a GPX document.".into());
                        }
                        root_seen = true;
                    }
                    if depth == 1 {
                        group = match name.as_ref() {
                            b"trk" => b"trk",
                            b"rte" => b"rte",
                            b"metadata" => b"metadata",
                            _ => b"",
                        };
                        description_parent = match group {
                            b"metadata" => Some(true),
                            b"trk" | b"rte" => Some(false),
                            _ => None,
                        };
                    }
                    match name.as_ref() {
                        b"desc" if depth == 1 || (depth == 2 && description_parent.is_some()) => {
                            description_depth = Some(depth);
                            text_field = b"desc".to_vec();
                            text.clear();
                        }
                        b"trkseg" if depth == 2 && group == b"trk" => in_track_segment = true,
                        b"wpt" if depth == 1 => {
                            point = Some(gpx_point(&e)?);
                            point_depth = Some(depth);
                        }
                        b"trkpt" | b"rtept"
                            if (name.as_ref() == b"trkpt" && depth == 3 && in_track_segment)
                                || (name.as_ref() == b"rtept" && depth == 2 && group == b"rte") =>
                        {
                            point = Some(gpx_point(&e)?);
                            point_depth = Some(depth);
                        }
                        b"ele" | b"time" | b"name" | b"desc" | b"cmt" | b"sym" | b"type"
                            if point_depth == depth.checked_sub(1) =>
                        {
                            text_field = name.as_ref().to_vec();
                            text.clear();
                        }
                        _ => {}
                    }
                    depth += 1;
                }
                Event::Text(e) if !text_field.is_empty() => {
                    text.push_str(&e.decode().map_err(|e| e.to_string())?)
                }
                Event::CData(e) if !text_field.is_empty() => {
                    text.push_str(&e.decode().map_err(|e| e.to_string())?);
                }
                Event::GeneralRef(e) if !text_field.is_empty() => {
                    if let Some(character) = e.resolve_char_ref().map_err(|e| e.to_string())? {
                        text.push(character);
                    } else {
                        let entity = e.decode().map_err(|e| e.to_string())?;
                        text.push_str(
                            quick_xml::escape::resolve_xml_entity(&entity)
                                .ok_or("Unknown GPX entity.")?,
                        );
                    }
                }
                Event::End(e) => {
                    depth = depth.checked_sub(1).ok_or("Invalid GPX nesting.")?;
                    match e.local_name().as_ref() {
                        b"desc" if description_depth == Some(depth) => {
                            let description = display_description(&text);
                            if depth == 1 || description_parent == Some(true) {
                                document_description = document_description.or(description);
                            } else {
                                route_description = route_description.or(description);
                            }
                            description_depth = None;
                            text_field.clear();
                        }
                        b"ele" if text_field == b"ele" && point_depth == depth.checked_sub(1) => {
                            if let Some(p) = point.as_mut() {
                                p.elevation =
                                    text.trim().parse::<f64>().ok().filter(|v| v.is_finite());
                            }
                            text_field.clear();
                        }
                        b"time" if text_field == b"time" && point_depth == depth.checked_sub(1) => {
                            if let Some(p) = point.as_mut() {
                                p.time = DateTime::parse_from_rfc3339(text.trim())
                                    .ok()
                                    .map(|v| v.timestamp());
                            }
                            text_field.clear();
                        }
                        b"name" | b"desc" | b"cmt" | b"sym" | b"type"
                            if text_field == e.local_name().as_ref()
                                && point_depth == depth.checked_sub(1) =>
                        {
                            let index = match text_field.as_slice() {
                                b"name" => 0,
                                b"desc" | b"cmt" => 1,
                                _ => 2,
                            };
                            let value = display_description(&text);
                            if value.is_some()
                                && (point_labels[index].is_none()
                                    || matches!(text_field.as_slice(), b"desc" | b"sym"))
                            {
                                point_labels[index] = value;
                            }
                            text_field.clear();
                        }
                        b"trkpt" | b"rtept" | b"wpt" if point_depth == Some(depth) => {
                            point_depth = None;
                            if let Some(p) = point.take() {
                                let waypoint = e.local_name().as_ref() == b"wpt";
                                let [name, detail, kind] = std::mem::take(&mut point_labels);
                                if waypoint || name.is_some() || detail.is_some() || kind.is_some()
                                {
                                    markers.push(Marker {
                                        lat: p.lat,
                                        lon: p.lon,
                                        name: name
                                            .or_else(|| kind.clone())
                                            .unwrap_or_else(|| "Waypoint".into()),
                                        detail: detail.or(kind),
                                        section_boundary: false,
                                    });
                                }
                                if !waypoint {
                                    segment.push(p);
                                }
                            }
                        }
                        b"trkseg" if depth == 2 && in_track_segment => {
                            in_track_segment = false;
                            flush(&mut segments, &mut segment);
                        }
                        b"rte" if depth == 1 => flush(&mut segments, &mut segment),
                        _ => {}
                    }
                }
                Event::DocType(_) => return Err("GPX document types are not supported.".into()),
                Event::Eof => break,
                _ => {}
            }
        }
        if !root_seen || depth != 0 {
            return Err("Incomplete GPX document.".into());
        }
        flush(&mut segments, &mut segment);
        let mut track = Self::finish(segments, markers, None, Summary::default())?;
        if track.segments.len() > 1 {
            let mut start = 0;
            for (index, segment) in track.segments.iter().enumerate() {
                let end = start + segment.len();
                track.sections.push(Section {
                    name: format!("Segment {}", index + 1),
                    points: start..end,
                    readings: None,
                });
                start = end;
            }
        }
        track.description = document_description.or(route_description);
        Ok(track)
    }

    fn fit(bytes: &[u8]) -> Result<Self, String> {
        // fitparser may stop successfully before a missing footer; require complete frames first.
        let mut stream = bytes;
        while !stream.is_empty() {
            let header = usize::from(stream[0]);
            if header < 12 || stream.len() < header || stream.get(8..12) != Some(b".FIT") {
                return Err("Incomplete FIT header.".into());
            }
            let payload = u32::from_le_bytes([stream[4], stream[5], stream[6], stream[7]]) as usize;
            let frame = header
                .checked_add(payload)
                .and_then(|n| n.checked_add(2))
                .ok_or("Invalid FIT size.")?;
            stream = stream
                .get(frame..)
                .ok_or("The FIT file is truncated or missing its CRC.")?;
        }
        let mut segments = Vec::new();
        let mut segment = Vec::new();
        let mut sessions = 0;
        let mut totals = [Some(0.0); 3];
        let mut markers = Vec::new();
        let mut sections = Vec::new();
        let mut frame = FitFrame::default();
        let mut lap = 0;
        let mut segment_lap = 0;
        let mut processor = FitStreamProcessor::new();
        let mut cursor = bytes;
        let mut messages = 0;
        let mut points = 0;
        let mut description = None;
        let mut telemetry = TelemetryBuilder::default();
        while !cursor.is_empty() {
            messages += 1;
            if messages > MAX_FIT_MESSAGES {
                return Err("The FIT file exceeds the 600,000 message limit.".into());
            }
            let (next, object) = processor
                .deserialize_next(cursor)
                .map_err(|e| format!("Invalid FIT: {e}"))?;
            cursor = next;
            let record = match object {
                FitObject::Crc(_) => {
                    flush(&mut segments, &mut segment);
                    telemetry.start_segment();
                    if !frame.has_records && !frame.segment_points.is_empty() {
                        points += frame.segment_points.len();
                        if points > MAX_POINTS {
                            return Err(
                                "Tracks with more than 300,000 points are not supported.".into()
                            );
                        }
                        segments.push(std::mem::take(&mut frame.segment_points));
                    }
                    std::mem::take(&mut frame).resolve(&mut sections, &mut markers);
                    processor.reset();
                    continue;
                }
                FitObject::DataMessage(message) => processor
                    .decode_message(message)
                    .map_err(|e| format!("Invalid FIT: {e}"))?,
                _ => continue,
            };
            match record.kind() {
                MesgNum::Course | MesgNum::SegmentId if description.is_none() => {
                    description = fit_text(&record, "name");
                }
                MesgNum::Lap | MesgNum::SegmentLap => {
                    let name = if record.kind() == MesgNum::Lap {
                        lap += 1;
                        format!("Lap {lap}")
                    } else {
                        segment_lap += 1;
                        fit_text(&record, "name")
                            .unwrap_or_else(|| format!("Segment {segment_lap}"))
                    };
                    if let Some((start, end)) =
                        fit_time(&record, "start_time").zip(fit_time(&record, "timestamp"))
                    {
                        if end >= start {
                            frame.intervals.push((start, end, name));
                        }
                    }
                }
                MesgNum::CoursePoint => {
                    let kind = fit_text(&record, "type")
                        .filter(|kind| kind != "generic")
                        .map(|kind| kind.replace('_', " "));
                    let Some(name) = fit_text(&record, "name").or_else(|| kind.clone()) else {
                        continue;
                    };
                    if let Some((lat, lon)) =
                        fit_position(&record).filter(|(lat, lon)| valid_coordinate(*lat, *lon))
                    {
                        markers.push(fit_marker(lat, lon, name, kind));
                    } else if let Some(time) = fit_time(&record, "timestamp") {
                        frame.course_points.push((time, name, kind));
                    }
                }
                MesgNum::SegmentPoint => {
                    if let Some((lat, lon)) =
                        fit_position(&record).filter(|(lat, lon)| valid_coordinate(*lat, *lon))
                    {
                        frame.segment_points.push(Point {
                            lat,
                            lon,
                            time: None,
                            elevation: number(&record, "enhanced_altitude")
                                .or_else(|| number(&record, "altitude")),
                        });
                    }
                }
                MesgNum::Record => {
                    let position = fit_position(&record);
                    let time = fit_time(&record, "timestamp");
                    let elevation = number(&record, "enhanced_altitude")
                        .or_else(|| number(&record, "altitude"));
                    if let Some((lat, lon)) = position {
                        let index = points;
                        points += 1;
                        if points > MAX_POINTS {
                            return Err(
                                "Tracks with more than 300,000 points are not supported.".into()
                            );
                        }
                        if !valid_coordinate(lat, lon) {
                            return Err("Invalid FIT coordinate.".into());
                        }
                        frame.has_records = true;
                        if let Some(time) = time {
                            frame.samples.push((time, index, lat, lon));
                        }
                        segment.push(Point {
                            lat,
                            lon,
                            time,
                            elevation,
                        });
                    } else {
                        flush(&mut segments, &mut segment);
                    }
                    let reading = telemetry.push(&record, position, elevation);
                    if let Some(time) = time {
                        frame.readings.push((time, reading));
                    }
                }
                MesgNum::Session => {
                    flush(&mut segments, &mut segment);
                    telemetry.start_segment();
                    sessions += 1;
                    for (index, name) in ["total_distance", "total_elapsed_time", "total_ascent"]
                        .into_iter()
                        .enumerate()
                    {
                        totals[index] = totals[index]
                            .zip(number(&record, name).filter(|v| *v >= 0.))
                            .map(|(sum, value)| sum + value)
                            .filter(|v| v.is_finite());
                    }
                }
                _ => {}
            }
        }
        flush(&mut segments, &mut segment);
        mark_repeated_boundaries(&mut markers);
        let mut track = Self::finish(segments, markers, telemetry.finish(), Summary::default())?;
        track.sections = sections;
        track.description = description;
        if sessions > 0 {
            if let Some(value) = totals[0] {
                track.summary.distance_m = value;
            }
            track.summary.elapsed_s = totals[1].or(track.summary.elapsed_s);
            track.summary.ascent_m = totals[2].or(track.summary.ascent_m);
        }
        Ok(track)
    }
}

#[derive(Default)]
struct FitFrame {
    has_records: bool,
    samples: Vec<(i64, usize, f64, f64)>,
    readings: Vec<(i64, usize)>,
    intervals: Vec<(i64, i64, String)>,
    course_points: Vec<(i64, String, Option<String>)>,
    segment_points: Vec<Point>,
}

impl FitFrame {
    fn resolve(mut self, sections: &mut Vec<Section>, markers: &mut Vec<Marker>) {
        // Summary records may precede or follow GPS records. Resolve within this FIT frame.
        let gps_sorted = self.samples.is_sorted_by_key(|sample| sample.0);
        let readings_sorted = self.readings.is_sorted_by_key(|sample| sample.0);
        if gps_sorted || readings_sorted {
            self.intervals.sort_by_key(|interval| interval.0);
            for (start, end, name) in self.intervals {
                let mut points = 0..0;
                if gps_sorted {
                    let lo = self.samples.partition_point(|p| p.0 < start);
                    let hi = self.samples.partition_point(|p| p.0 <= end);
                    if lo < hi {
                        points = self.samples[lo].1..self.samples[hi - 1].1 + 1;
                    }
                }
                let readings = if readings_sorted {
                    let lo = self.readings.partition_point(|p| p.0 < start);
                    let hi = self.readings.partition_point(|p| p.0 <= end);
                    (lo < hi).then(|| self.readings[lo].1..self.readings[hi - 1].1 + 1)
                } else {
                    None
                };
                if !points.is_empty() || readings.is_some() {
                    sections.push(Section {
                        name,
                        points,
                        readings,
                    });
                }
            }
        }
        if !gps_sorted {
            // Looking up an exact waypoint timestamp does not require contiguous samples.
            self.samples.sort_by_key(|sample| sample.0);
        }
        for (time, name, detail) in self.course_points {
            let index = self.samples.partition_point(|p| p.0 < time);
            if let Some(&(_, _, lat, lon)) = self.samples.get(index).filter(|p| p.0 == time) {
                markers.push(fit_marker(lat, lon, name, detail));
            }
        }
    }
}

fn fit_marker(lat: f64, lon: f64, name: String, detail: Option<String>) -> Marker {
    let section_boundary = matches!(detail.as_deref(), Some("segment start" | "segment end"));
    Marker {
        lat,
        lon,
        name,
        detail,
        section_boundary,
    }
}

fn mark_repeated_boundaries(markers: &mut [Marker]) {
    // Some exporters use repeated generic Start/End pairs without a FIT course point type.
    let is_start =
        |marker: &Marker| marker.detail.is_none() && marker.name.eq_ignore_ascii_case("start");
    let is_end =
        |marker: &Marker| marker.detail.is_none() && marker.name.eq_ignore_ascii_case("end");
    if markers
        .iter()
        .filter(|marker| is_start(marker))
        .take(2)
        .count()
        == 2
        && markers
            .iter()
            .filter(|marker| is_end(marker))
            .take(2)
            .count()
            == 2
    {
        for marker in markers {
            marker.section_boundary |= is_start(marker) || is_end(marker);
        }
    }
}

fn fit_time(record: &FitDataRecord, name: &str) -> Option<i64> {
    match record
        .fields()
        .iter()
        .find(|field| field.name() == name)?
        .value()
    {
        Value::Timestamp(time) => Some(time.timestamp()),
        _ => None,
    }
}

fn fit_text(record: &FitDataRecord, name: &str) -> Option<String> {
    match record
        .fields()
        .iter()
        .find(|field| field.name() == name)?
        .value()
    {
        Value::String(text) => display_description(text),
        _ => None,
    }
}

fn fit_position(record: &FitDataRecord) -> Option<(f64, f64)> {
    let (lat, lon) = number(record, "position_lat").zip(number(record, "position_long"))?;
    Some((lat * 180. / 2_f64.powi(31), lon * 180. / 2_f64.powi(31)))
}

fn display_description(text: &str) -> Option<String> {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let mut description: String = chars.by_ref().take(320).collect();
    if chars.next().is_some() {
        description.push('…');
    }
    (!description.is_empty()).then_some(description)
}

fn valid_coordinate(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && lat.abs() <= 90. && lon.abs() <= 180.
}

fn gpx_point(e: &BytesStart<'_>) -> Result<Point, String> {
    let (mut lat, mut lon) = (None, None);
    for a in e.attributes() {
        let a = a.map_err(|e| e.to_string())?;
        let value = a
            .unescape_value()
            .map_err(|e| e.to_string())?
            .parse::<f64>()
            .ok();
        match a.key.as_ref() {
            b"lat" => lat = value,
            b"lon" => lon = value,
            _ => {}
        }
    }
    let (lat, lon) = lat
        .zip(lon)
        .filter(|(a, b)| valid_coordinate(*a, *b))
        .ok_or("Invalid GPX coordinate.")?;
    Ok(Point {
        lat,
        lon,
        elevation: None,
        time: None,
    })
}

fn flush(segments: &mut Vec<Vec<Point>>, segment: &mut Vec<Point>) {
    if !segment.is_empty() {
        segments.push(std::mem::take(segment));
    }
}

pub(crate) fn distance_between(a: (f64, f64), b: (f64, f64)) -> f64 {
    let h = ((b.0 - a.0).to_radians() / 2.).sin().powi(2)
        + a.0.to_radians().cos()
            * b.0.to_radians().cos()
            * ((b.1 - a.1).to_radians() / 2.).sin().powi(2);
    12_742_000. * h.clamp(0., 1.).sqrt().asin()
}

pub(crate) fn number(record: &FitDataRecord, name: &str) -> Option<f64> {
    let value: f64 = record
        .fields()
        .iter()
        .find(|f| f.name() == name)?
        .value()
        .clone()
        .try_into()
        .ok()?;
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpx_stats_and_disconnected_segments() {
        let gpx = br#"<gpx><trk><trkseg><trkpt lat="0" lon="0"><ele>10</ele><time>2026-01-01T10:00:00Z</time></trkpt><trkpt lat="0" lon="0.01"><ele>25</ele><time>2026-01-01T10:01:00Z</time></trkpt></trkseg><trkseg><trkpt lat="45" lon="45"/></trkseg></trk></gpx>"#;
        let track = Track::gpx(gpx).unwrap();
        assert_eq!(track.segments.len(), 2);
        assert_eq!(track.sections[0].points, 0..2);
        assert_eq!(track.sections[0].readings, None);
        assert_eq!(track.sections[1].points, 2..3);
        assert!((track.summary.distance_m - 1111.95).abs() < 1.);
        assert_eq!(track.summary.elapsed_s, Some(60.));
        assert_eq!(track.summary.ascent_m, Some(15.));
    }
    #[test]
    fn rejects_bad_inputs() {
        for bytes in [
            b"<!DOCTYPE gpx><gpx/>".as_slice(),
            b"<html><trkpt lat='1' lon='1'/></html>",
            b"<gpx><trkpt lat='NaN' lon='1'/></gpx>",
            b"<gpx><trkpt lat='1' lon='1'>",
        ] {
            assert!(Track::gpx(bytes).is_err());
        }
        assert!(Track::fit(b"garbage").is_err());
    }
    #[test]
    fn fit_fixture_crc_and_units() {
        let bytes = include_bytes!("../demo/Synthetic.fit");
        let track = Track::fit(bytes).unwrap();
        assert_eq!(track.summary.points, 3);
        assert!((track.segments[0][0].lat - 46.32).abs() < 0.000001);
        assert!((track.segments[0][0].lon - 7.72).abs() < 0.000001);
        assert_eq!(track.summary.elapsed_s, Some(120.));
        assert!(track.description.is_none());
        let mut corrupt = bytes.to_vec();
        corrupt[30] ^= 1;
        assert!(Track::fit(&corrupt).is_err());
    }

    #[test]
    fn fit_protocol_versions_and_header_crc() {
        let sample = include_bytes!("../demo/Synthetic.fit");
        let data = &sample[12..sample.len() - 2];
        for (protocol, header_size, header_crc) in [
            (0x10, 12, false),
            (0x10, 14, true),
            (0x20, 14, false),
            (0x20, 14, true),
        ] {
            let mut bytes = vec![header_size, protocol, 0, 0];
            bytes.extend((data.len() as u32).to_le_bytes());
            bytes.extend(b".FIT");
            if header_size == 14 {
                let crc = if header_crc { fit_crc(&bytes) } else { 0 };
                bytes.extend(crc.to_le_bytes());
            }
            bytes.extend(data);
            let footer_start = if header_crc { header_size as usize } else { 0 };
            bytes.extend(fit_crc(&bytes[footer_start..]).to_le_bytes());
            let track = Track::decode(&bytes).unwrap();
            assert_eq!(track.summary.points, 3);
            assert_eq!(track.summary.elapsed_s, Some(120.));
        }
    }

    #[test]
    fn gpx_versions_read_root_metadata_and_namespaced_tracks() {
        for (version, namespace, description) in [
            ("1.0", "1/0", "<g:desc>Ridge walk</g:desc>"),
            (
                "1.1",
                "1/1",
                "<g:metadata><g:desc>Ridge walk</g:desc></g:metadata>",
            ),
        ] {
            let xml = format!(
                r#"<g:gpx version="{version}" creator="Track Peek" xmlns:g="http://www.topografix.com/GPX/{namespace}">
                {description}<g:wpt lat="0" lon="0"><g:name>Water</g:name></g:wpt>
                <g:trk><g:trkseg><g:trkpt lat="1" lon="2"/><g:trkpt lat="1.01" lon="2"/></g:trkseg></g:trk>
            </g:gpx>"#
            );
            let track = Track::decode(xml.as_bytes()).unwrap();
            assert_eq!(track.summary.points, 2);
            assert_eq!(track.markers[0].name, "Water");
            assert_eq!(track.description.as_deref(), Some("Ridge walk"));
        }
    }

    #[test]
    fn fit_requires_footer_crc_and_accepts_concatenated_streams() {
        let bytes = include_bytes!("../demo/Synthetic.fit");
        assert!(Track::fit(&bytes[..bytes.len() - 2]).is_err());
        let combined = [bytes.as_slice(), bytes.as_slice()].concat();
        let track = Track::fit(&combined).unwrap();
        assert_eq!(track.summary.points, 6);
        assert_eq!(track.segments.len(), 2);
    }

    #[test]
    fn fit_reads_course_name_from_metadata() {
        let sample = include_bytes!("../demo/Synthetic.fit");
        let mut data = vec![0x41, 0, 0, 31, 0, 1, 5, 11, 7, 1];
        data.extend(b"Ridge loop\0");
        data.extend(&sample[12..sample.len() - 2]);
        let track = Track::fit(&fit_frame(&data)).unwrap();
        assert_eq!(track.description.as_deref(), Some("Ridge loop"));
        assert_eq!(track.summary.points, 3);
    }

    #[test]
    fn fit_decodes_sensor_series_with_units_and_missing_values() {
        use crate::telemetry::Metric;

        let mut data = vec![
            0x40, 0, 0, 20, 0, 5, 3, 1, 2, 4, 1, 2, 5, 4, 134, 6, 2, 132, 7, 2, 132,
        ];
        for (heart, cadence, distance, speed, power) in [
            (132, 81, 0_u32, 6500_u16, 212_u16),
            (255, 0, 12500, 7000, 0),
        ] {
            data.extend([0, heart, cadence]);
            data.extend(distance.to_le_bytes());
            data.extend(speed.to_le_bytes());
            data.extend(power.to_le_bytes());
        }
        let track = Track::fit(&fit_frame(&data)).unwrap();
        assert!(track.segments.is_empty());
        assert_eq!(track.summary.distance_m, 125.);
        let telemetry = track.telemetry.unwrap();
        assert_eq!(telemetry.series.len(), 4);
        assert_eq!(telemetry.readings[0].value(Metric::HeartRate), Some(132.));
        assert_eq!(telemetry.readings[1].value(Metric::HeartRate), None);
        assert_eq!(telemetry.readings[1].value(Metric::Cadence), Some(0.));
        assert_eq!(telemetry.readings[1].value(Metric::Power), Some(0.));
        assert_eq!(telemetry.readings[1].value(Metric::Speed), Some(25.2));
        assert_eq!(telemetry.coordinate(&telemetry.scope(None), 1), None);
    }

    #[test]
    fn fit_resolves_lap_segment_and_course_point_messages() {
        let sample = include_bytes!("../demo/Synthetic.fit");
        let start = 0x43b7_c440_u32;
        let middle = start + 60;
        let end = middle + 60;
        // The lap is written before the GPS samples, the segment and course point after.
        let mut data = vec![0x41, 0, 0, 19, 0, 2, 2, 4, 134, 253, 4, 134, 1];
        data.extend(start.to_le_bytes());
        data.extend(middle.to_le_bytes());
        data.extend(&sample[12..sample.len() - 2]);
        data.extend([0x42, 0, 0, 142, 0, 3, 2, 4, 134, 253, 4, 134, 29, 6, 7, 2]);
        data.extend(middle.to_le_bytes());
        data.extend(end.to_le_bytes());
        data.extend(b"Ridge\0");
        data.extend([0x43, 0, 0, 32, 0, 3, 1, 4, 134, 5, 1, 0, 6, 6, 7, 3]);
        data.extend(middle.to_le_bytes());
        data.extend([3]);
        data.extend(b"Water\0");

        let frame = fit_frame(&data);
        let track = Track::fit(&[frame.as_slice(), sample.as_slice()].concat()).unwrap();
        assert_eq!(track.sections[0].name, "Lap 1");
        assert_eq!(track.sections[0].points, 0..2);
        assert_eq!(track.sections[0].readings, Some(0..2));
        assert_eq!(track.sections[1].name, "Ridge");
        assert_eq!(track.sections[1].points, 1..3);
        assert_eq!(track.sections[1].readings, Some(1..3));
        assert_eq!(track.sections.len(), 2);
        assert_eq!(track.markers.len(), 1);
        assert_eq!(track.markers[0].name, "Water");
        assert_eq!(track.markers[0].lat, track.segments[0][1].lat);
        assert_eq!(track.markers[0].lon, track.segments[0][1].lon);
        assert_eq!(track.summary.points, 6);
    }

    #[test]
    fn fit_keeps_more_than_thirteen_laps_and_maps_each_to_its_records() {
        let start = 0x43b7_c440_u32;
        let mut data = vec![
            0x40, 0, 0, 20, 0, 3, 253, 4, 134, 5, 4, 134, 3, 1, 2, 0x41, 0, 0, 19, 0, 2, 2, 4, 134,
            253, 4, 134,
        ];
        for index in 0..=20_u32 {
            data.push(0);
            data.extend((start + index * 60).to_le_bytes());
            data.extend((index * 10000).to_le_bytes());
            data.push(120 + index as u8);
        }
        for index in 0..20 {
            data.push(1);
            data.extend((start + index * 60).to_le_bytes());
            data.extend((start + (index + 1) * 60).to_le_bytes());
        }
        let track = Track::fit(&fit_frame(&data)).unwrap();
        assert!(track.segments.is_empty());
        assert_eq!(track.sections.len(), 20);
        assert_eq!(track.sections[19].name, "Lap 20");
        assert_eq!(track.sections[19].readings, Some(19..21));
        let telemetry = track.telemetry.unwrap();
        let lap = telemetry.scope(track.sections[19].readings.clone());
        assert_eq!(lap.distance, 100.);
        assert_eq!(lap.series[0].min, 139.);
    }

    #[test]
    fn fit_distinguishes_repeated_section_boundaries_from_waypoints() {
        let marker = |name: &str| fit_marker(0., 0., name.into(), None);
        let mut markers = [marker("Start"), marker("End"), marker("Aid Station")];
        mark_repeated_boundaries(&mut markers);
        assert!(markers.iter().all(|marker| !marker.section_boundary));
        let mut markers = [
            marker("Start"),
            marker("End"),
            marker("Start"),
            marker("End"),
            marker("Aid Station"),
            fit_marker(0., 0., "Ridge".into(), Some("segment start".into())),
        ];
        mark_repeated_boundaries(&mut markers);
        let visible: Vec<_> = markers
            .iter()
            .filter(|marker| !marker.section_boundary)
            .map(|marker| marker.name.as_str())
            .collect();
        assert_eq!(visible, ["Aid Station"]);
    }

    #[test]
    fn gpx_keeps_waypoints_and_named_points_out_of_path_totals() {
        let track = Track::gpx(br#"<gpx><wpt lat="2" lon="3"><name>Refill</name><desc>Drinking &amp; tap water</desc></wpt>
          <rte><rtept lat="4" lon="5"><sym>Summit</sym></rtept><rtept lat="4" lon="5.01"><extensions><name>Private extension</name></extensions></rtept></rte>
          <trk><trkseg><trkpt lat="5" lon="6"><name>Lookout</name></trkpt><trkpt lat="5" lon="6.01"/></trkseg></trk></gpx>"#).unwrap();
        assert_eq!(track.summary.points, 4);
        assert_eq!(track.markers.len(), 3);
        assert_eq!(track.markers[0].name, "Refill");
        assert_eq!(
            track.markers[0].detail.as_deref(),
            Some("Drinking & tap water")
        );
        assert_eq!(track.markers[1].name, "Summit");
        assert_eq!(track.markers[2].name, "Lookout");
        assert!(track.description.is_none());

        let waypoints = Track::gpx(br#"<gpx><wpt lat="2" lon="3"/></gpx>"#).unwrap();
        assert!(waypoints.segments.is_empty());
        assert_eq!(waypoints.markers[0].name, "Waypoint");
    }

    #[test]
    fn route_namespace_and_timestamp_offsets() {
        let track=Track::gpx(br#"<g:gpx xmlns:g="http://www.topografix.com/GPX/1/1"><g:rte><g:rtept lat="-1" lon="-2"><g:time>2026-01-01T12:00:00+02:00</g:time></g:rtept><g:rtept lat="-1.001" lon="-2"><g:time>2026-01-01T10:01:00Z</g:time></g:rtept></g:rte></g:gpx>"#).unwrap();
        assert_eq!(track.summary.points, 2);
        assert_eq!(track.summary.elapsed_s, Some(60.));
        assert!(track.summary.ascent_m.is_none());
        assert!((track.summary.distance_m - 111.2).abs() < 1.);
    }

    #[test]
    fn no_track_and_reversed_timestamps() {
        assert!(Track::gpx(b"<gpx/>").is_err());
        let track=Track::gpx(br#"<gpx><rte><rtept lat="1" lon="2"><time>2026-01-01T10:02:00Z</time></rtept><rtept lat="1" lon="2"><time>2026-01-01T10:00:00Z</time></rtept></rte></gpx>"#).unwrap();
        assert!(track.summary.elapsed_s.is_none());
        assert_eq!(track.summary.distance_m, 0.);
    }

    #[test]
    fn gpx_cdata_and_character_references() {
        let track=Track::gpx(br#"<gpx><rte><rtept lat="&#49;" lon="2"><ele><![CDATA[10]]></ele><time><![CDATA[2026-01-01T10:00:00Z]]></time></rtept><rtept lat="1" lon="2"><ele>2&#48;</ele><time>2026-01-01T10:01:&#48;&#48;Z</time></rtept></rte></gpx>"#).unwrap();
        assert_eq!(track.summary.ascent_m, Some(10.));
        assert_eq!(track.summary.elapsed_s, Some(60.));
        assert_eq!(track.segments[0][0].lat, 1.);
    }

    #[test]
    fn description_comes_from_document_or_route_metadata() {
        let demo = Track::gpx(include_bytes!("../demo/Ridge-loop.gpx")).unwrap();
        assert_eq!(
            demo.description.as_deref(),
            Some("A short loop above the valley.")
        );

        let route = Track::gpx(br#"<gpx><wpt lat="1" lon="2"><desc>Waypoint</desc></wpt><rte><desc>  A route &amp; a view  </desc><rtept lat="1" lon="2"/></rte></gpx>"#).unwrap();
        assert_eq!(route.description.as_deref(), Some("A route & a view"));
    }

    #[test]
    fn dense_fit_hits_message_limit_without_retaining_records() {
        let mut data = vec![0x40, 0, 0, 20, 0, 1, 3, 1, 2];
        for _ in 0..MAX_FIT_MESSAGES {
            data.extend([0, 120]);
        }
        assert!(Track::fit(&fit_frame(&data))
            .unwrap_err()
            .contains("message limit"));
    }

    fn fit_frame(data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![12, 0x20, 0, 0];
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(b".FIT");
        bytes.extend(data);
        bytes.extend(fit_crc(&bytes).to_le_bytes());
        bytes
    }

    fn fit_crc(bytes: &[u8]) -> u16 {
        let mut crc = 0_u16;
        for byte in bytes {
            crc ^= *byte as u16;
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xa001
                } else {
                    crc >> 1
                };
            }
        }
        crc
    }
}
