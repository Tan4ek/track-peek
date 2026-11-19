mod charts;
mod telemetry;
pub mod track;

use charts::ChartView;

use block2::{DynBlock, RcBlock};
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject},
    sel, AnyThread, ClassType, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_core_location::CLLocationCoordinate2D;
use objc2_foundation::*;
use objc2_map_kit::*;
use objc2_quick_look_ui::QLPreviewingController;
use std::{
    cell::{Cell, RefCell},
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    ptr::{self, NonNull},
};

pub fn log(message: &str) {
    if std::env::var_os("TRACK_PEEK_DIAGNOSTICS").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    let directory = PathBuf::from(NSHomeDirectory().to_string()).join("Library/Caches/TrackPeek");
    if std::fs::create_dir_all(&directory).is_ok() {
        let path = directory.join("preview.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = std::fs::write(&path, []);
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "pid={} {}", std::process::id(), message);
        }
    }
}

struct TileState {
    session: Retained<NSURLSession>,
    cache: Retained<NSURLCache>,
}

impl Drop for TileState {
    fn drop(&mut self) {
        self.session.invalidateAndCancel();
    }
}

define_class!(
    #[unsafe(super(MKTileOverlay))]
    #[name = "TrackPeekOSMTiles"]
    #[ivars = TileState]
    struct OSMTiles;

    unsafe impl NSObjectProtocol for OSMTiles {}

    impl OSMTiles {
        #[unsafe(method(loadTileAtPath:result:))]
        unsafe fn load_tile(&self, path: MKTileOverlayPath, result: &DynBlock<dyn Fn(*mut NSData, *mut NSError)>) {
            let url = unsafe { self.URLForTilePath(path) };
            let request = NSMutableURLRequest::requestWithURL(&url);
            let agent = NSString::from_str(concat!("TrackPeek/",env!("CARGO_PKG_VERSION")," (+https://github.com/Tan4ek/track-peek)"));
            request.setValue_forHTTPHeaderField(Some(&agent), ns_string!("User-Agent"));
            let hit = self.ivars().cache.cachedResponseForRequest(&request).is_some();
            log(&format!("tile_request z={} x={} y={} cache_hit={}", path.z, path.x, path.y, hit));
            let callback = result.copy();
            let completion = RcBlock::new(move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                let status = unsafe { response.as_ref() }.and_then(|r| r.downcast_ref::<NSHTTPURLResponse>()).map(|r| r.statusCode()).unwrap_or(0);
                let length = unsafe { data.as_ref() }.map(|d| d.length()).unwrap_or(0);
                let reason = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
                log(&format!("tile_response z={} x={} y={} http={} bytes={} error={}", path.z, path.x, path.y, status, length, reason));
                complete_tile(data,length,status,error,&callback);
            });
            let task = unsafe { self.ivars().session.dataTaskWithRequest_completionHandler(&request, &completion) };
            task.resume();
        }
    }
);

impl OSMTiles {
    fn new() -> Retained<Self> {
        let cache_path =
            PathBuf::from(NSHomeDirectory().to_string()).join("Library/Caches/TrackPeek/tiles");
        let _ = std::fs::create_dir_all(&cache_path);
        let before = std::fs::read_dir(&cache_path)
            .map(|r| r.count())
            .unwrap_or(0);
        log(&format!(
            "tile_cache_before={} cache_path={}",
            before,
            cache_path.display()
        ));
        let directory = NSURL::fileURLWithPath(&NSString::from_str(&cache_path.to_string_lossy()));
        let cache = NSURLCache::initWithMemoryCapacity_diskCapacity_directoryURL(
            NSURLCache::alloc(),
            32 * 1024 * 1024,
            128 * 1024 * 1024,
            Some(&directory),
        );
        let configuration = NSURLSessionConfiguration::defaultSessionConfiguration();
        configuration.setURLCache(Some(&cache));
        configuration.setTimeoutIntervalForRequest(20.);
        let session = NSURLSession::sessionWithConfiguration(&configuration);
        let this = Self::alloc().set_ivars(TileState { session, cache });
        let overlay: Retained<Self> = unsafe {
            msg_send![super(this), initWithURLTemplate: ns_string!("https://tile.openstreetmap.org/{z}/{x}/{y}.png")]
        };
        unsafe {
            overlay.setCanReplaceMapContent(true);
            overlay.setMinimumZ(0);
            overlay.setMaximumZ(19);
        }
        overlay
    }
}

#[derive(Default)]
pub struct PreviewState {
    map: RefCell<Option<Retained<MKMapView>>>,
    detail: RefCell<Option<Retained<NSTextField>>>,
    stats: RefCell<Option<Retained<NSTextField>>>,
    charts: RefCell<Option<Retained<ChartView>>>,
    chart_marker: RefCell<Option<Retained<MKPointAnnotation>>>,
    charts_only: Cell<bool>,
    show_sections: Cell<bool>,
    section_picker: RefCell<Option<Retained<NSPopUpButton>>>,
    track: RefCell<Option<track::Track>>,
    overview: Cell<Option<MKMapRect>>,
    route: RefCell<Vec<Retained<MKPolyline>>>,
    highlight: RefCell<Vec<Retained<MKPolyline>>>,
    section_active: Cell<bool>,
    rendered: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSViewController))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrackPeekController"]
    #[ivars = PreviewState]
    pub struct PreviewController;

    unsafe impl NSObjectProtocol for PreviewController {}

    impl PreviewController {
        #[unsafe(method_id(initWithNibName:bundle:))]
        fn init_with_nib(this: objc2::rc::Allocated<Self>, name: Option<&NSString>, bundle: Option<&NSBundle>) -> Retained<Self> {
            let this = this.set_ivars(PreviewState::default());
            unsafe { msg_send![super(this), initWithNibName: name, bundle: bundle] }
        }

        #[unsafe(method(loadView))]
        fn load_view(&self) {
            let mtm = self.mtm();
            let root = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::new(0.,0.), NSSize::new(900.,620.)));
            let map = unsafe { MKMapView::initWithFrame(MKMapView::alloc(mtm), root.bounds()) };
            unsafe {
                map.setDelegate(Some(ProtocolObject::from_ref(self)));
                map.setShowsZoomControls(true);
                map.setHidden(true);
                root.addSubview(&map);
            }
            let detail = NSTextField::wrappingLabelWithString(ns_string!("Open a FIT or GPX file with File → Open… (⌘O)"), mtm);
            detail.setFont(Some(&NSFont::boldSystemFontOfSize(13.)));
            detail.setMaximumNumberOfLines(2);
            root.addSubview(&detail);
            let stats = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
            stats.setFont(Some(&NSFont::systemFontOfSize(13.)));
            root.addSubview(&stats);
            let charts = ChartView::new(self);
            root.addSubview(&charts);
            self.ivars().charts.replace(Some(charts));
            if self.ivars().show_sections.get() {
                let sections = NSPopUpButton::initWithFrame_pullsDown(
                    NSPopUpButton::alloc(mtm), NSRect::ZERO, false,
                );
                sections.setFont(Some(&NSFont::systemFontOfSize(12.)));
                sections.setAccessibilityLabel(Some(ns_string!("Track segment")));
                unsafe {
                    sections.setTarget(Some(self));
                    sections.setAction(Some(sel!(selectSection:)));
                }
                sections.setHidden(true);
                root.addSubview(&sections);
                self.ivars().section_picker.replace(Some(sections));
            }
            let attribution = unsafe { NSButton::buttonWithTitle_target_action(ns_string!("© OpenStreetMap contributors ↗"),Some(self),Some(sel!(showAttribution:)),mtm) };
            attribution.setBordered(false);
            // An explicit foreground and backing keep attribution readable over every tile.
            let attributes = NSDictionary::from_retained_objects(
                &[unsafe { NSForegroundColorAttributeName }, unsafe { NSFontAttributeName }],
                &[
                    NSColor::whiteColor().into_super().into_super(),
                    NSFont::systemFontOfSize(11.).into_super().into_super(),
                ],
            );
            let title = unsafe { NSAttributedString::initWithString_attributes(
                NSAttributedString::alloc(), &attribution.title(), Some(&attributes),
            ) };
            attribution.setAttributedTitle(&title);
            let button_size = attribution.fittingSize();
            let badge_size = NSSize::new(button_size.width + 12., button_size.height.max(22.));
            let map_size = map.bounds().size;
            let inset = 8.;
            let (y, vertical_mask) = if map.isFlipped() {
                (inset, NSAutoresizingMaskOptions::ViewMaxYMargin)
            } else {
                (map_size.height - badge_size.height - inset, NSAutoresizingMaskOptions::ViewMinYMargin)
            };
            let badge = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::new(
                NSPoint::new(map_size.width - badge_size.width - inset, y),
                badge_size,
            ));
            badge.setBoxType(NSBoxType::Custom);
            badge.setTitlePosition(NSTitlePosition::NoTitle);
            badge.setBorderWidth(0.);
            badge.setCornerRadius(6.);
            badge.setFillColor(&NSColor::blackColor().colorWithAlphaComponent(0.82));
            badge.setContentViewMargins(NSSize::new(6., 0.));
            badge.setContentView(Some(&attribution));
            badge.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | vertical_mask);
            map.addSubview(&badge);
            self.ivars().map.replace(Some(map));
            self.ivars().detail.replace(Some(detail));
            self.ivars().stats.replace(Some(stats));
            self.setView(&root);
            // The standalone window follows the display size in full screen.
            if !self.ivars().show_sections.get() {
                self.setPreferredContentSize(root.bounds().size);
            }
            self.layout_content();
            log("load_view");
        }

        #[unsafe(method(viewDidAppear))]
        fn appeared(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidAppear]; }
            self.render_if_ready();
        }

        #[unsafe(method(viewDidLayout))]
        fn laid_out(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidLayout]; }
            self.layout_content();
            self.render_if_ready();
        }

        #[unsafe(method(showAttribution:))]
        fn attribution(&self,_sender:Option<&NSObject>) {
            if let Some(url)=NSURL::URLWithString(ns_string!("https://www.openstreetmap.org/copyright")) { NSWorkspace::sharedWorkspace().openURL(&url); }
        }

        #[unsafe(method(selectSection:))]
        fn select_section(&self, sender: &NSPopUpButton) {
            self.show_section(sender.indexOfSelectedItem());
        }
    }

    unsafe impl QLPreviewingController for PreviewController {
        #[unsafe(method(preparePreviewOfFileAtURL:completionHandler:))]
        unsafe fn prepare(&self, url: &NSURL, handler: &DynBlock<dyn Fn(*mut NSError)>) {
            log("prepare_preview");
            self.open_url(url);
            handler.call((ptr::null_mut(),));
        }
    }

    unsafe impl MKMapViewDelegate for PreviewController {
        #[unsafe(method_id(mapView:rendererForOverlay:))]
        unsafe fn renderer(&self, _map: &MKMapView, overlay: &ProtocolObject<dyn MKOverlay>) -> Retained<MKOverlayRenderer> {
            let object: &AnyObject = overlay.as_ref();
            if let Some(tiles) = object.downcast_ref::<MKTileOverlay>() {
                unsafe { MKTileOverlayRenderer::initWithTileOverlay(MKTileOverlayRenderer::alloc(), tiles).into_super() }
            } else if let Some(line) = object.downcast_ref::<MKPolyline>() {
                let renderer = unsafe { MKPolylineRenderer::initWithPolyline(MKPolylineRenderer::alloc(), line) };
                let focused = self.ivars().highlight.borrow().iter().any(|item| std::ptr::eq(&**item, line));
                unsafe {
                    let color = route_color(focused, self.ivars().section_active.get());
                    renderer.setStrokeColor(Some(&color));
                    renderer.setLineWidth(if focused { 4.5 } else { 3.5 });
                }
                renderer.into_super().into_super()
            } else {
                unsafe { MKOverlayRenderer::initWithOverlay(MKOverlayRenderer::alloc(), overlay) }
            }
        }

        #[unsafe(method_id(mapView:viewForAnnotation:))]
        unsafe fn marker_view(&self, map: &MKMapView, annotation: &ProtocolObject<dyn MKAnnotation>) -> Option<Retained<MKAnnotationView>> {
            let object: &AnyObject = annotation.as_ref();
            let point = object.downcast_ref::<MKPointAnnotation>();
            if point.is_none() {
                None
            } else if self.ivars().chart_marker.borrow().as_ref().is_some_and(|marker| point.is_some_and(|point| std::ptr::eq(&**marker, point))) {
                Some(self.chart_marker_view(map, annotation))
            } else {
                point.map(|point| self.waypoint_view(map, annotation, point))
            }
        }
    }
);

impl PreviewController {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let controller: Retained<Self> = unsafe {
            msg_send![Self::alloc(mtm), initWithNibName: Option::<&NSString>::None, bundle: Option::<&NSBundle>::None]
        };
        controller.ivars().show_sections.set(true);
        controller
    }

    pub fn open_url(&self, url: &NSURL) {
        // shortcut: bounded files decode on the main thread; move decoding off-thread for larger recordings.
        let _ = self.view();
        self.ivars().charts_only.set(false);
        let charts = self.ivars().charts.borrow().clone();
        if let Some(charts) = &charts {
            charts.set_telemetry(None);
        }
        self.ivars().track.replace(None);
        self.ivars().overview.set(None);
        self.ivars().route.borrow_mut().clear();
        self.ivars().highlight.borrow_mut().clear();
        self.ivars().section_active.set(false);
        if let Some(sections) = self.ivars().section_picker.borrow().as_ref() {
            sections.removeAllItems();
            sections.setHidden(true);
        }
        if let Some(map) = self.ivars().map.borrow().as_ref() {
            map.setHidden(true);
            // MapKit returns nil before the first overlay, despite its nonnull declaration.
            let overlays: Option<Retained<NSArray<ProtocolObject<dyn MKOverlay>>>> =
                unsafe { msg_send![map, overlays] };
            if let Some(overlays) = overlays {
                unsafe {
                    map.removeOverlays(&overlays);
                }
            }
            let annotations: Option<Retained<NSArray<ProtocolObject<dyn MKAnnotation>>>> =
                unsafe { msg_send![map, annotations] };
            if let Some(annotations) = annotations {
                unsafe { map.removeAnnotations(&annotations) };
            }
        }
        if let Some(stats) = self.ivars().stats.borrow().as_ref() {
            stats.setStringValue(ns_string!(""));
        }
        let path = url.path().map(|s| PathBuf::from(s.to_string()));
        let loaded = path
            .as_deref()
            .ok_or_else(|| "Not a local file.".to_string())
            .and_then(track::Track::read);
        match loaded {
            Ok(mut track) => {
                if !self.ivars().show_sections.get() {
                    track.markers.retain(|marker| !marker.section_boundary);
                }
                let charts_only = track.segments.is_empty() && track.markers.is_empty();
                self.ivars().charts_only.set(charts_only);
                if let Some(detail) = self.ivars().detail.borrow().as_ref() {
                    let filename = url.lastPathComponent().map(|name| name.to_string());
                    let text = track
                        .description
                        .as_deref()
                        .filter(|text| Some(*text) != filename.as_deref())
                        .unwrap_or(if charts_only {
                            "No GPS track in this file."
                        } else {
                            ""
                        });
                    detail.setStringValue(&NSString::from_str(text));
                    detail.setToolTip(
                        (!text.is_empty())
                            .then(|| NSString::from_str(text))
                            .as_deref(),
                    );
                }
                if let Some(stats) = self.ivars().stats.borrow().as_ref() {
                    let mut label = if track.summary.points == 0 && track.telemetry.is_none() {
                        String::new()
                    } else {
                        track.summary.label()
                    };
                    if !track.markers.is_empty() {
                        if !label.is_empty() {
                            label.push_str("   ·   ");
                        }
                        let noun = if track.markers.len() == 1 {
                            "waypoint"
                        } else {
                            "waypoints"
                        };
                        label.push_str(&format!("{} {noun}", track.markers.len()));
                    }
                    stats.setStringValue(&NSString::from_str(&label));
                }
                if let Some(sections) = self.ivars().section_picker.borrow().as_ref() {
                    if !track.sections.is_empty() {
                        sections.addItemWithTitle(ns_string!("Entire track"));
                        if let Some(menu) = sections.menu() {
                            for section in &track.sections {
                                let item = unsafe {
                                    NSMenuItem::initWithTitle_action_keyEquivalent(
                                        NSMenuItem::alloc(self.mtm()),
                                        &NSString::from_str(&section.name),
                                        None,
                                        ns_string!(""),
                                    )
                                };
                                menu.addItem(&item);
                            }
                        }
                        sections.selectItemAtIndex(0);
                        sections.setHidden(false);
                    }
                }
                if let Some(charts) = charts {
                    charts.set_telemetry(track.telemetry.take());
                }
                self.ivars().track.replace(Some(track));
                self.ivars().rendered.set(false);
                self.layout_content();
                self.render_if_ready();
            }
            Err(error) => {
                log(&format!("file_error={}", error));
                if let Some(detail) = self.ivars().detail.borrow().as_ref() {
                    detail.setStringValue(&NSString::from_str(&error));
                    detail.setToolTip(None);
                }
                self.layout_content();
            }
        }
    }

    fn layout_content(&self) {
        let size = self.view().bounds().size;
        let margin = 12.;
        let width = (size.width - 2. * margin).max(1.);
        let mut top = size.height;
        let mut gap = margin;
        let picker = self
            .ivars()
            .section_picker
            .borrow()
            .clone()
            .filter(|picker| !picker.isHidden());
        for (index, field) in [&self.ivars().detail, &self.ivars().stats]
            .into_iter()
            .enumerate()
        {
            let field = field.borrow().as_ref().cloned();
            let Some(field) = field else { continue };
            let empty = field.stringValue().length() == 0;
            field.setHidden(empty);
            if empty {
                continue;
            }
            let row_picker = picker.as_ref().filter(|_| index == 1);
            let picker_width =
                row_picker.map_or(0., |control| control.fittingSize().width.clamp(116., 200.));
            let picker_height = row_picker.map_or(0., |control| control.fittingSize().height);
            let text_width = if picker_width > 0. {
                (width - picker_width - margin).max(1.)
            } else {
                width
            };
            let measure = NSRect::new(NSPoint::new(0., 0.), NSSize::new(text_width, size.height));
            let height = field.cell().map_or(18., |cell| {
                cell.cellSizeForBounds(measure).height.ceil().max(18.)
            });
            let row_height = height.max(picker_height);
            top -= gap + row_height;
            field.setFrame(NSRect::new(
                NSPoint::new(margin, top + (row_height - height) / 2.),
                NSSize::new(text_width, height),
            ));
            if let Some(control) = row_picker {
                control.setFrame(NSRect::new(
                    NSPoint::new(
                        size.width - picker_width - margin,
                        top + (row_height - picker_height) / 2.,
                    ),
                    NSSize::new(picker_width, picker_height),
                ));
            }
            gap = 4.;
        }
        let height = (top - margin).max(0.);
        let charts = self
            .ivars()
            .charts
            .borrow()
            .clone()
            .filter(|view| !view.isHidden());
        let chart_width = charts.as_ref().map_or(0., |_| {
            if self.ivars().charts_only.get() {
                size.width
            } else {
                (size.width / 3.).clamp(180., 312.).min(size.width / 2.)
            }
        });
        let map_width = size.width - chart_width;
        if let Some(map) = self.ivars().map.borrow().as_ref() {
            map.setFrame(NSRect::new(
                NSPoint::new(0., 0.),
                NSSize::new(map_width, height),
            ));
        }
        if let Some(charts) = charts {
            charts.setFrame(NSRect::new(
                NSPoint::new(map_width, 0.),
                NSSize::new(chart_width, height),
            ));
        }
    }

    fn chart_marker_view(
        &self,
        map: &MKMapView,
        annotation: &ProtocolObject<dyn MKAnnotation>,
    ) -> Retained<MKAnnotationView> {
        let id = ns_string!("Track distance selection");
        if let Some(view) = unsafe { map.dequeueReusableAnnotationViewWithIdentifier(id) } {
            unsafe { view.setAnnotation(Some(annotation)) };
            return view;
        }
        let draw = RcBlock::new(|rect: NSRect| {
            NSColor::whiteColor().setFill();
            NSBezierPath::bezierPathWithOvalInRect(rect).fill();
            NSColor::systemIndigoColor().setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(2., 2.),
                NSSize::new(rect.size.width - 4., rect.size.height - 4.),
            ))
            .fill();
            Bool::YES
        });
        let image: Retained<NSImage> = unsafe {
            msg_send![NSImage::class(), imageWithSize: NSSize::new(16., 16.), flipped: Bool::NO, drawingHandler: &*draw]
        };
        let view = unsafe {
            MKAnnotationView::initWithAnnotation_reuseIdentifier(
                MKAnnotationView::alloc(self.mtm()),
                Some(annotation),
                Some(id),
            )
        };
        unsafe {
            view.setImage(Some(&image));
            view.setEnabled(false);
            view.setDisplayPriority(MKFeatureDisplayPriorityRequired);
            view.setZPriority(MKAnnotationViewZPriorityMax);
        }
        view
    }

    fn waypoint_view(
        &self,
        map: &MKMapView,
        annotation: &ProtocolObject<dyn MKAnnotation>,
        point: &MKPointAnnotation,
    ) -> Retained<MKAnnotationView> {
        let title = unsafe { point.title() };
        let subtitle = unsafe { point.subtitle() };
        let kind = subtitle
            .as_ref()
            .or(title.as_ref())
            .map(|value| value.to_string().to_ascii_lowercase());
        let (symbol, reuse) = match kind.as_deref() {
            Some("start" | "segment start") => ("▶", ns_string!("Section start")),
            Some("end" | "segment end" | "finish") => ("■", ns_string!("Section finish")),
            Some("left" | "slight left" | "sharp left") => ("↰", ns_string!("Left turn")),
            Some("right" | "slight right" | "sharp right") => ("↱", ns_string!("Right turn")),
            Some("straight") => ("↑", ns_string!("Continue straight")),
            _ => ("◆", ns_string!("Track waypoint")),
        };
        let view = if let Some(view) =
            unsafe { map.dequeueReusableAnnotationViewWithIdentifier(reuse) }
        {
            unsafe { view.setAnnotation(Some(annotation)) };
            view
        } else {
            let draw = RcBlock::new(move |rect: NSRect| {
                NSColor::whiteColor().setFill();
                NSBezierPath::bezierPathWithOvalInRect(rect).fill();
                NSColor::colorWithSRGBRed_green_blue_alpha(0.08, 0.30, 0.35, 1.).setFill();
                NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                    NSPoint::new(1., 1.),
                    NSSize::new(14., 14.),
                ))
                .fill();
                let text = NSString::from_str(symbol);
                let font = NSFont::boldSystemFontOfSize(9.);
                let attrs = NSDictionary::from_retained_objects(
                    &[unsafe { NSFontAttributeName }, unsafe {
                        NSForegroundColorAttributeName
                    }],
                    &[
                        font.into_super().into_super(),
                        NSColor::whiteColor().into_super().into_super(),
                    ],
                );
                let text = unsafe {
                    NSAttributedString::initWithString_attributes(
                        NSAttributedString::alloc(),
                        &text,
                        Some(&attrs),
                    )
                };
                let size = text.size();
                text.drawAtPoint(NSPoint::new(
                    (rect.size.width - size.width) / 2.,
                    (rect.size.height - size.height) / 2.,
                ));
                Bool::YES
            });
            let image: Retained<NSImage> = unsafe {
                msg_send![NSImage::class(), imageWithSize: NSSize::new(16., 16.), flipped: Bool::NO, drawingHandler: &*draw]
            };
            let view = unsafe {
                MKAnnotationView::initWithAnnotation_reuseIdentifier(
                    MKAnnotationView::alloc(self.mtm()),
                    Some(annotation),
                    Some(reuse),
                )
            };
            unsafe {
                view.setImage(Some(&image));
                view.setCollisionMode(MKAnnotationViewCollisionMode::None);
                view.setDisplayPriority(MKFeatureDisplayPriorityRequired);
                view.setCanShowCallout(true);
            }
            view
        };
        view.setToolTip(title.as_deref());
        view
    }

    pub(crate) fn show_chart_position(&self, coordinate: Option<(f64, f64)>) {
        let Some(map) = self.ivars().map.borrow().as_ref().cloned() else {
            return;
        };
        let Some((latitude, longitude)) = coordinate else {
            let marker = self.ivars().chart_marker.borrow_mut().take();
            if let Some(marker) = marker {
                unsafe { map.removeAnnotation(ProtocolObject::from_ref(&*marker)) };
            }
            return;
        };
        let coordinate = CLLocationCoordinate2D {
            latitude,
            longitude,
        };
        let marker = self.ivars().chart_marker.borrow().clone();
        if let Some(marker) = marker {
            unsafe { marker.setCoordinate(coordinate) };
        } else {
            let marker = unsafe { MKPointAnnotation::new() };
            unsafe {
                marker.setCoordinate(coordinate);
                marker.setTitle(Some(ns_string!("Selected distance")));
            }
            self.ivars().chart_marker.replace(Some(marker.clone()));
            unsafe { map.addAnnotation(ProtocolObject::from_ref(&*marker)) };
        }
    }

    fn render_if_ready(&self) {
        let Some(map) = self.ivars().map.borrow().as_ref().cloned() else {
            return;
        };
        if map.window().is_none() || self.ivars().rendered.get() {
            return;
        }
        let Some(track) = self.ivars().track.borrow_mut().take() else {
            return;
        };
        self.ivars().rendered.set(true);
        if self.ivars().charts_only.get() {
            if self.ivars().show_sections.get() && !track.sections.is_empty() {
                self.ivars().track.replace(Some(track));
            }
            return;
        }
        log("render_in_window");
        let mut bounds: Option<MKMapRect> = None;
        let lines: Vec<_> = track
            .segments
            .iter()
            .map(|segment| polyline(segment, &mut bounds))
            .collect();
        let markers: Vec<_> = track
            .markers
            .iter()
            .map(|marker| {
                let annotation = unsafe { MKPointAnnotation::new() };
                let coordinate = CLLocationCoordinate2D {
                    latitude: marker.lat,
                    longitude: marker.lon,
                };
                let point = unsafe { MKMapPoint::for_coordinate(coordinate) };
                include_bounds(
                    &mut bounds,
                    MKMapRect {
                        origin: point,
                        size: MKMapSize {
                            width: 0.,
                            height: 0.,
                        },
                    },
                );
                let name = NSString::from_str(&marker.name);
                let detail = marker
                    .detail
                    .as_deref()
                    .filter(|text| *text != marker.name)
                    .map(NSString::from_str);
                unsafe {
                    annotation.setCoordinate(coordinate);
                    annotation.setTitle(Some(&name));
                    annotation.setSubtitle(detail.as_deref());
                }
                annotation
            })
            .collect();
        self.ivars().overview.set(bounds);
        if let Some(rect) = bounds {
            fit_map(&map, rect);
        }
        let tile = OSMTiles::new();
        unsafe {
            map.addOverlay_level(
                ProtocolObject::from_ref(tile.as_super()),
                MKOverlayLevel::AboveLabels,
            );
            for line in &lines {
                map.addOverlay_level(
                    ProtocolObject::from_ref(&**line),
                    MKOverlayLevel::AboveLabels,
                );
            }
            if !markers.is_empty() {
                let markers = markers
                    .into_iter()
                    .map(ProtocolObject::from_retained)
                    .collect::<Vec<_>>();
                map.addAnnotations(&NSArray::from_retained_slice(&markers));
            }
            map.setHidden(false);
        }
        self.ivars().route.replace(lines);
        if self.ivars().show_sections.get() && !track.sections.is_empty() {
            self.ivars().track.replace(Some(track));
        }
    }

    fn show_section(&self, index: isize) {
        if !self.ivars().show_sections.get() {
            return;
        }
        let Some(map) = self.ivars().map.borrow().as_ref().cloned() else {
            return;
        };
        let track = self.ivars().track.borrow();
        let Some(track) = track.as_ref() else { return };
        let section = usize::try_from(index - 1)
            .ok()
            .and_then(|index| track.sections.get(index));
        let charts = self.ivars().charts.borrow().clone();
        if let Some(charts) = charts {
            charts.set_section(section);
        }
        let has_geometry = section.is_some_and(|section| !section.points.is_empty());
        self.ivars().section_active.set(has_geometry);
        log(if has_geometry {
            "section_view"
        } else {
            "entire_track_view"
        });
        let previous = std::mem::take(&mut *self.ivars().highlight.borrow_mut());
        for line in previous {
            unsafe { map.removeOverlay(ProtocolObject::from_ref(&*line)) };
        }
        let color = route_color(false, has_geometry);
        for line in self.ivars().route.borrow().iter() {
            let renderer = unsafe { map.rendererForOverlay(ProtocolObject::from_ref(&**line)) };
            if let Some(renderer) =
                renderer.and_then(|renderer| renderer.downcast::<MKPolylineRenderer>().ok())
            {
                unsafe {
                    renderer.setStrokeColor(Some(&color));
                    renderer.setNeedsDisplay();
                }
            }
        }
        let Some(section) = section.filter(|section| !section.points.is_empty()) else {
            if let Some(rect) = self.ivars().overview.get() {
                fit_map(&map, rect);
            }
            return;
        };
        let mut offset = 0;
        let mut bounds = None;
        let mut lines = Vec::new();
        for segment in &track.segments {
            let start = offset;
            offset += segment.len();
            let from = section.points.start.max(start);
            let to = section.points.end.min(offset);
            if from < to {
                lines.push(polyline(&segment[from - start..to - start], &mut bounds));
            }
            if offset >= section.points.end {
                break;
            }
        }
        self.ivars().highlight.replace(lines.clone());
        for line in lines {
            unsafe {
                map.addOverlay_level(
                    ProtocolObject::from_ref(&*line),
                    MKOverlayLevel::AboveLabels,
                )
            };
        }
        if let Some(rect) = bounds {
            fit_map(&map, rect);
        }
    }
}

fn route_color(focused: bool, section_active: bool) -> Retained<NSColor> {
    if focused {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.02, 0.44, 0.51, 1.)
    } else {
        NSColor::systemBlueColor().colorWithAlphaComponent(if section_active { 0.30 } else { 1. })
    }
}

fn polyline(points: &[track::Point], bounds: &mut Option<MKMapRect>) -> Retained<MKPolyline> {
    let mut coordinates: Vec<_> = points
        .iter()
        .map(|p| CLLocationCoordinate2D {
            latitude: p.lat,
            longitude: p.lon,
        })
        .collect();
    let line = unsafe {
        MKPolyline::polylineWithCoordinates_count(
            NonNull::new(coordinates.as_mut_ptr()).unwrap(),
            coordinates.len(),
        )
    };
    include_bounds(bounds, unsafe { line.boundingMapRect() });
    line
}

fn include_bounds(bounds: &mut Option<MKMapRect>, rect: MKMapRect) {
    *bounds = Some(bounds.map_or(rect, |current| union_track_bounds(current, rect)));
}

fn fit_map(map: &MKMapView, mut rect: MKMapRect) {
    // Keep a single waypoint or a very short section at a useful zoom.
    let width = rect.size.width.max(2000.);
    let height = rect.size.height.max(2000.);
    rect.origin.x -= (width - rect.size.width) / 2.;
    rect.origin.y -= (height - rect.size.height) / 2.;
    rect.size = MKMapSize { width, height };
    unsafe {
        map.setVisibleMapRect_edgePadding_animated(
            rect,
            NSEdgeInsets {
                top: 40.,
                left: 40.,
                bottom: 40.,
                right: 40.,
            },
            false,
        );
    }
}

pub fn register_extension() {
    let _ = PreviewController::class();
    log("rust_extension_started");
}

fn complete_tile(
    data: *mut NSData,
    length: usize,
    status: isize,
    error: *mut NSError,
    callback: &DynBlock<dyn Fn(*mut NSData, *mut NSError)>,
) {
    if error.is_null() && (status != 200 || data.is_null() || length == 0) {
        let failure = unsafe {
            NSError::errorWithDomain_code_userInfo(ns_string!("TrackPeek.Map"), status, None)
        };
        callback.call((ptr::null_mut(), Retained::as_ptr(&failure).cast_mut()));
    } else {
        callback.call((data, error));
    }
}

fn union_track_bounds(a: MKMapRect, b: MKMapRect) -> MKMapRect {
    let mut best = unsafe { a.union(b) };
    let world = unsafe { MKMapSizeWorld.width };
    for offset in [-world, world] {
        let mut shifted = b;
        shifted.origin.x += offset;
        let candidate = unsafe { a.union(shifted) };
        if candidate.size.width < best.size.width {
            best = candidate;
        }
    }
    best
}

#[cfg(test)]
mod tile_tests {
    use super::*;
    use std::rc::Rc;

    #[test]
    fn tile_callback_rejects_http_failures_and_empty_bodies() {
        let data = NSData::with_bytes(b"tile");
        for (status, length, expected_error) in [
            (200, 4, false),
            (403, 4, true),
            (500, 4, true),
            (200, 0, true),
        ] {
            let calls = Rc::new(Cell::new(0));
            let callback_calls = calls.clone();
            let callback = RcBlock::new(move |result: *mut NSData, error: *mut NSError| {
                callback_calls.set(callback_calls.get() + 1);
                assert_eq!(!error.is_null(), expected_error);
                assert_eq!(result.is_null(), expected_error);
            });
            complete_tile(
                Retained::as_ptr(&data).cast_mut(),
                length,
                status,
                ptr::null_mut(),
                &callback,
            );
            assert_eq!(calls.get(), 1);
        }
    }

    #[test]
    fn tile_callback_preserves_transport_errors() {
        let failure = unsafe {
            NSError::errorWithDomain_code_userInfo(ns_string!("Test.Network"), -1009, None)
        };
        let calls = Rc::new(Cell::new(0));
        let callback_calls = calls.clone();
        let expected = Retained::as_ptr(&failure).cast_mut();
        let callback = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
            callback_calls.set(callback_calls.get() + 1);
            assert!(data.is_null());
            assert_eq!(error, expected);
        });
        complete_tile(ptr::null_mut(), 0, 0, expected, &callback);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn separated_segments_across_dateline_keep_local_bounds() {
        let world = unsafe { MKMapSizeWorld.width };
        let a = MKMapRect {
            origin: MKMapPoint {
                x: world - 1000.,
                y: 1000.,
            },
            size: MKMapSize {
                width: 500.,
                height: 100.,
            },
        };
        let b = MKMapRect {
            origin: MKMapPoint { x: 500., y: 1000. },
            size: MKMapSize {
                width: 500.,
                height: 100.,
            },
        };
        let combined = union_track_bounds(a, b);
        assert!((combined.size.width - 2000.).abs() < 1.);
        assert_eq!(combined.size.height, 100.);
    }
}
