use objc2::{
    define_class, msg_send,
    rc::{Retained, Weak},
    AnyThread, DefinedClass, MainThreadOnly, Message,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::RefCell;

use crate::{
    telemetry::{Metric, ReadingScope, Series, Telemetry},
    track::Section,
    PreviewController,
};

const HEADER: f64 = 31.;
const FOOTER: f64 = 22.;
const INSET: f64 = 12.;
const AXIS_WIDTH: f64 = 42.;

#[derive(Default)]
struct ChartData {
    telemetry: Option<Telemetry>,
    scope: ReadingScope,
    distance_label: &'static str,
    selected: Option<usize>,
    paths: Vec<Retained<NSBezierPath>>,
    size: Option<NSSize>,
}

pub(crate) struct ChartState {
    data: RefCell<ChartData>,
    controller: Weak<PreviewController>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrackPeekCharts"]
    #[ivars = ChartState]
    pub(crate) struct ChartView;

    unsafe impl NSObjectProtocol for ChartView {}

    impl ChartView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_focus(&self) -> bool { true }

        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidMoveToWindow]; }
            if let Some(window) = self.window() {
                window.setAcceptsMouseMovedEvents(true);
            }
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            self.draw_charts();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) { self.select_from_event(event); }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) { self.select_from_event(event); }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) { self.select(None); }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
            self.select_from_event(event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) { self.select_from_event(event); }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                123 => self.step(-1),
                124 => self.step(1),
                53 => self.select(None),
                _ => unsafe { let _: () = msg_send![super(self), keyDown: event]; },
            }
        }

        #[unsafe(method(accessibilityPerformIncrement))]
        fn accessibility_increment(&self) -> bool {
            self.step(1);
            true
        }

        #[unsafe(method(accessibilityPerformDecrement))]
        fn accessibility_decrement(&self) -> bool {
            self.step(-1);
            true
        }
    }
);

impl ChartView {
    pub(crate) fn new(controller: &PreviewController) -> Retained<Self> {
        let this = Self::alloc(controller.mtm()).set_ivars(ChartState {
            data: RefCell::default(),
            controller: Weak::new(controller),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilitySliderRole }));
        view.setAccessibilityLabel(Some(ns_string!("Activity charts by distance")));
        view.setAccessibilityHelp(Some(ns_string!(
            "Use the left and right arrows to inspect a point on the route."
        )));
        view.setHidden(true);
        view
    }

    pub(crate) fn set_telemetry(&self, telemetry: Option<Telemetry>) {
        self.select(None);
        self.setHidden(telemetry.is_none());
        let scope = telemetry
            .as_ref()
            .map(|telemetry| telemetry.scope(None))
            .unwrap_or_default();
        self.ivars().data.replace(ChartData {
            telemetry,
            scope,
            distance_label: "From track start",
            ..Default::default()
        });
        self.update_overview();
    }

    pub(crate) fn set_section(&self, section: Option<&Section>) {
        self.select(None);
        {
            let mut data = self.ivars().data.borrow_mut();
            let Some(telemetry) = &data.telemetry else {
                return;
            };
            let range = section.map(|section| section.readings.clone().unwrap_or(0..0));
            data.scope = telemetry.scope(range);
            data.distance_label = match section {
                Some(section) if section.name.starts_with("Lap ") => "From lap start",
                Some(_) => "From section start",
                None => "From track start",
            };
            data.paths.clear();
            data.size = None;
        }
        self.update_overview();
    }

    fn update_overview(&self) {
        let overview = {
            let data = self.ivars().data.borrow();
            data.telemetry
                .as_ref()
                .map(|_| accessible_overview(&data.scope))
        };
        let overview = overview.as_deref().map(NSString::from_str);
        self.setAccessibilityValueDescription(overview.as_deref());
        unsafe { self.setAccessibilityValue(overview.as_deref().map(AsRef::as_ref)) };
        self.setNeedsDisplay(true);
    }

    fn select_from_event(&self, event: &NSEvent) {
        let point = self.convertPoint_fromView(event.locationInWindow(), None);
        let size = self.bounds().size;
        let index = {
            let data = self.ivars().data.borrow();
            data.telemetry.as_ref().and_then(|telemetry| {
                if data.scope.series.is_empty()
                    || !(HEADER..=size.height - FOOTER).contains(&point.y)
                    || !(AXIS_WIDTH..=size.width - INSET).contains(&point.x)
                {
                    return None;
                }
                let fraction = ((point.x - AXIS_WIDTH) / plot_width(size)).clamp(0., 1.);
                telemetry.nearest_reading(&data.scope, fraction * data.scope.distance)
            })
        };
        self.select(index);
    }

    fn step(&self, direction: isize) {
        let index = {
            let state = self.ivars().data.borrow();
            let range = &state.scope.range;
            if range.is_empty() || state.scope.series.is_empty() {
                return;
            }
            state.selected.map_or(range.start, |index| {
                index
                    .saturating_add_signed(direction)
                    .clamp(range.start, range.end - 1)
            })
        };
        self.select(Some(index));
    }

    fn select(&self, index: Option<usize>) {
        let (coordinate, description) = {
            let mut data = self.ivars().data.borrow_mut();
            if data.selected == index {
                return;
            }
            let Some(telemetry) = &data.telemetry else {
                return;
            };
            let coordinate = index.and_then(|index| telemetry.coordinate(&data.scope, index));
            let description = index.map_or_else(
                || accessible_overview(&data.scope),
                |index| {
                    let reading = &telemetry.readings[index];
                    let mut parts = vec![format!(
                        "{:.2} km",
                        (reading.distance - data.scope.origin) / 1000.
                    )];
                    for series in &data.scope.series {
                        let (label, unit) = series.metric.label();
                        if let Some(value) = reading.value(series.metric) {
                            parts.push(format!("{label}, {} {unit}", series.metric.format(value)));
                        }
                    }
                    parts.join(". ")
                },
            );
            data.selected = index;
            (coordinate, description)
        };
        let description = NSString::from_str(&description);
        self.setAccessibilityValueDescription(Some(&description));
        unsafe { self.setAccessibilityValue(Some(&description)) };
        self.setNeedsDisplay(true);
        if let Some(controller) = self.ivars().controller.load() {
            controller.show_chart_position(coordinate);
        }
    }

    fn draw_charts(&self) {
        let bounds = self.bounds();
        let size = bounds.size;
        let mut data = self.ivars().data.borrow_mut();
        let Some(telemetry) = data.telemetry.as_ref() else {
            return;
        };
        if size.height <= HEADER + FOOTER || size.width <= AXIS_WIDTH + INSET {
            return;
        }
        if data.size != Some(size) {
            data.paths = data
                .scope
                .series
                .iter()
                .enumerate()
                .map(|(i, series)| {
                    chart_path(
                        telemetry,
                        &data.scope,
                        series,
                        Plot::new(size, i, data.scope.series.len()),
                    )
                })
                .collect();
            data.size = Some(size);
        }
        let telemetry = data.telemetry.as_ref().unwrap();
        NSColor::controlBackgroundColor().setFill();
        NSBezierPath::fillRect(bounds);
        let grid = NSColor::separatorColor();
        grid.setStroke();
        NSBezierPath::strokeLineFromPoint_toPoint(
            NSPoint::new(0.5, 0.),
            NSPoint::new(0.5, size.height),
        );
        let foreground = NSColor::labelColor();
        let secondary = NSColor::secondaryLabelColor();
        let heading = NSFont::boldSystemFontOfSize(11.);
        let digits =
            NSFont::monospacedDigitSystemFontOfSize_weight(10., unsafe { NSFontWeightRegular });
        draw_text(
            data.distance_label,
            INSET,
            10.,
            false,
            &heading,
            &foreground,
        );
        if data.scope.series.is_empty() {
            draw_text(
                "No measurements in this section.",
                INSET,
                HEADER,
                false,
                &digits,
                &secondary,
            );
            return;
        }
        let selected = data.selected.map(|index| &telemetry.readings[index]);
        if let Some(reading) = selected {
            draw_text(
                &format!("{:.2} km", (reading.distance - data.scope.origin) / 1000.),
                size.width - INSET,
                10.,
                true,
                &heading,
                &foreground,
            );
        }
        let x_ticks = axis_ticks(
            0.,
            data.scope.distance / 1000.,
            (plot_width(size) / 44.).clamp(2., 5.),
            0.01,
        );
        draw_distance_ticks(&x_ticks, data.scope.distance, size, &digits, &secondary);

        let grid_color = foreground.colorWithAlphaComponent(0.19);
        for (index, (series, path)) in data.scope.series.iter().zip(&data.paths).enumerate() {
            let plot = Plot::new(size, index, data.scope.series.len());
            let (label, unit) = series.metric.label();
            let color = metric_color(series.metric);
            let value = selected.and_then(|reading| reading.value(series.metric));
            let unit_or_value = match (selected, value) {
                (_, Some(value)) => format!("{} {unit}", series.metric.format(value)),
                (Some(_), None) => format!("— {unit}"),
                (None, None) => unit.to_owned(),
            };
            draw_text(label, INSET, plot.title, false, &heading, &foreground);
            draw_text(
                &unit_or_value,
                plot.right,
                plot.title,
                true,
                &digits,
                &secondary,
            );
            let grid = NSBezierPath::bezierPath();
            grid.setLineWidth(0.75);
            for km in &x_ticks {
                let x = plot.x(km * 1000., data.scope.distance);
                grid.moveToPoint(NSPoint::new(x, plot.top));
                grid.lineToPoint(NSPoint::new(x, plot.bottom));
            }
            let intervals = ((plot.bottom - plot.top) / 18.).clamp(2., 4.);
            let ticks = axis_ticks(series.min.into(), series.max.into(), intervals, 1.);
            for &tick in &ticks {
                let y = plot.y(tick as f32, series);
                grid.moveToPoint(NSPoint::new(AXIS_WIDTH, y));
                grid.lineToPoint(NSPoint::new(plot.right, y));
            }
            grid_color.setStroke();
            grid.stroke();
            for tick in ticks {
                draw_text(
                    &series.metric.format(tick as f32),
                    AXIS_WIDTH - 5.,
                    plot.y(tick as f32, series) - 6.,
                    true,
                    &digits,
                    &secondary,
                );
            }
            color.setStroke();
            path.stroke();
            if let Some(reading) = selected {
                let x = plot.x(reading.distance - data.scope.origin, data.scope.distance);
                NSColor::labelColor().setStroke();
                NSBezierPath::strokeLineFromPoint_toPoint(
                    NSPoint::new(x, plot.top),
                    NSPoint::new(x, plot.bottom),
                );
                if let Some(value) = value {
                    let y = plot.y(value, series);
                    NSColor::controlBackgroundColor().setFill();
                    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                        NSPoint::new(x - 4., y - 4.),
                        NSSize::new(8., 8.),
                    ))
                    .fill();
                    color.setFill();
                    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                        NSPoint::new(x - 3., y - 3.),
                        NSSize::new(6., 6.),
                    ))
                    .fill();
                }
            }
        }
    }
}

fn accessible_overview(scope: &ReadingScope) -> String {
    if scope.series.is_empty() {
        return "No measurements in this section.".into();
    }
    let ranges = scope
        .series
        .iter()
        .map(|series| {
            let (label, unit) = series.metric.label();
            format!(
                "{label}, {} to {} {unit}",
                series.metric.format(series.min),
                series.metric.format(series.max)
            )
        })
        .collect::<Vec<_>>()
        .join(". ");
    format!("0 to {:.2} km. {ranges}", scope.distance / 1000.)
}

fn axis_ticks(min: f64, max: f64, intervals: f64, minimum_step: f64) -> Vec<f64> {
    if max <= min {
        return vec![min];
    }
    let target = ((max - min) / intervals).max(minimum_step);
    let magnitude = 10_f64.powf(target.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .map(|factor| factor * magnitude)
        .find(|step| *step >= target)
        .unwrap_or(target);
    let mut ticks = vec![min];
    for offset in 0..=intervals.ceil() as usize {
        let value = ((min / step).ceil() + offset as f64) * step;
        if value > min + step * 0.45 && value < max - step * 0.45 {
            ticks.push(value);
        }
    }
    ticks.push(max);
    ticks
}

fn decimal_label(value: f64) -> String {
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn distance_fraction(distance: f64, total: f64) -> f64 {
    if total > 0. {
        (distance / total).clamp(0., 1.)
    } else {
        0.
    }
}

fn metric_color(metric: Metric) -> Retained<NSColor> {
    match metric {
        Metric::HeartRate => NSColor::systemRedColor(),
        Metric::Cadence => NSColor::systemTealColor(),
        Metric::Power => NSColor::systemOrangeColor(),
        Metric::Speed => NSColor::systemBlueColor(),
        Metric::Elevation => NSColor::systemGreenColor(),
    }
}

fn draw_text(text: &str, x: f64, y: f64, align_right: bool, font: &NSFont, color: &NSColor) {
    let text = styled_text(text, font, color);
    let x = if align_right {
        x - text.size().width
    } else {
        x
    };
    text.drawAtPoint(NSPoint::new(x, y));
}

fn styled_text(text: &str, font: &NSFont, color: &NSColor) -> Retained<NSAttributedString> {
    let attributes = NSDictionary::from_retained_objects(
        &[unsafe { NSFontAttributeName }, unsafe {
            NSForegroundColorAttributeName
        }],
        &[
            font.retain().into_super().into_super(),
            color.retain().into_super().into_super(),
        ],
    );
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attributes),
        )
    }
}

fn draw_distance_ticks(ticks: &[f64], total: f64, size: NSSize, font: &NSFont, color: &NSColor) {
    let y = size.height - 16.;
    let [_, interior @ .., end] = ticks else {
        draw_text("0 km", AXIS_WIDTH, y, false, font, color);
        return;
    };
    let start_label = styled_text("0", font, color);
    start_label.drawAtPoint(NSPoint::new(AXIS_WIDTH, y));
    let end_label = styled_text(&format!("{} km", decimal_label(*end)), font, color);
    let end_x = size.width - INSET - end_label.size().width;
    end_label.drawAtPoint(NSPoint::new(end_x, y));
    let mut previous_end = AXIS_WIDTH + start_label.size().width;
    for &km in interior {
        let label = styled_text(&decimal_label(km), font, color);
        let center = AXIS_WIDTH + distance_fraction(km * 1000., total) * plot_width(size);
        let width = label.size().width;
        let left = center - width / 2.;
        if left >= previous_end + 7. && left + width <= end_x - 7. {
            label.drawAtPoint(NSPoint::new(left, y));
            previous_end = left + width;
        }
    }
}

fn plot_width(size: NSSize) -> f64 {
    (size.width - AXIS_WIDTH - INSET).max(1.)
}

struct Plot {
    title: f64,
    top: f64,
    bottom: f64,
    right: f64,
}

impl Plot {
    fn new(size: NSSize, index: usize, count: usize) -> Self {
        let height = (size.height - HEADER - FOOTER) / count as f64;
        let title = HEADER + height * index as f64;
        let top = title + 17.;
        Self {
            title,
            top,
            bottom: (title + height - 8.).max(top + 1.),
            right: size.width - INSET,
        }
    }

    fn x(&self, distance: f64, total: f64) -> f64 {
        AXIS_WIDTH + distance_fraction(distance, total) * (self.right - AXIS_WIDTH)
    }

    fn y(&self, value: f32, series: &Series) -> f64 {
        let range = f64::from(series.max) - f64::from(series.min);
        let fraction = if range > 0. {
            (f64::from(value) - f64::from(series.min)) / range
        } else {
            0.5
        };
        self.bottom - fraction * (self.bottom - self.top)
    }
}

fn chart_path(
    telemetry: &Telemetry,
    scope: &ReadingScope,
    series: &Series,
    plot: Plot,
) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(1.5);
    let mut continuous = false;
    let mut index = 0;
    let readings = &telemetry.readings[scope.range.clone()];
    let x_at = |distance| plot.x(distance - scope.origin, scope.distance);
    while index < readings.len() {
        let reading = &readings[index];
        let Some(value) = reading.value(series.metric) else {
            continuous = false;
            index += 1;
            continue;
        };
        if reading.new_segment {
            continuous = false;
        }
        let column = x_at(reading.distance).floor();
        let first = (index, value);
        let (mut min, mut max, mut last) = (first, first, first);
        index += 1;
        // Preserve the endpoints and extremes in each screen column, in recording order.
        while let Some(next) = readings.get(index) {
            let Some(value) = next.value(series.metric) else {
                break;
            };
            if next.new_segment || x_at(next.distance).floor() > column {
                break;
            }
            last = (index, value);
            if value < min.1 {
                min = last;
            }
            if value > max.1 {
                max = last;
            }
            index += 1;
        }
        let mut vertices = [first, min, max, last];
        vertices.sort_unstable_by_key(|vertex| vertex.0);
        let mut previous = None;
        for (index, value) in vertices {
            if previous == Some(index) {
                continue;
            }
            previous = Some(index);
            let point = NSPoint::new(x_at(readings[index].distance), plot.y(value, series));
            if continuous {
                path.lineToPoint(point);
            } else {
                path.moveToPoint(NSPoint::new(point.x - 0.5, point.y));
                path.lineToPoint(point);
                continuous = true;
            }
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_keeps_track_ends_and_uses_round_internal_distances() {
        assert_eq!(
            axis_ticks(0., 98.7, 5., 0.01),
            [0., 20., 40., 60., 80., 98.7]
        );
        assert_eq!(axis_ticks(0., 0., 5., 0.01), [0.]);
        assert_eq!(axis_ticks(0., 100., 5., 1.), [0., 20., 40., 60., 80., 100.]);
    }
}
