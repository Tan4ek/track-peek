mod geometry;
mod tiles;

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{
    define_class, msg_send,
    rc::{Retained, Weak},
    runtime::AnyObject,
    sel, AnyThread, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_core_graphics::CGImage;
use objc2_foundation::*;
use objc2_quartz_core::{CALayer, CATransaction};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use crate::track::Track;
use geometry::{project, Camera, Geometry, Tile};
use tiles::TileSession;

#[derive(Clone, Copy)]
enum Marker {
    Start,
    Finish,
    Loop,
    Waypoint(usize),
}

impl Marker {
    fn text(self, track: &Track) -> (&str, Option<&str>) {
        match self {
            Self::Start => ("Track start", None),
            Self::Finish => ("Track finish", None),
            Self::Loop => ("Track start and finish", None),
            Self::Waypoint(index) => {
                let waypoint = &track.markers[index];
                (
                    &waypoint.name,
                    waypoint
                        .detail
                        .as_deref()
                        .filter(|detail| *detail != waypoint.name),
                )
            }
        }
    }

    fn badge(self, track: &Track) -> (&'static str, [f64; 3]) {
        match self {
            Self::Start => ("▶", [0.10, 0.36, 0.26]),
            Self::Finish => ("■", [0.49, 0.20, 0.23]),
            Self::Loop => ("▶ ■", [0.23, 0.25, 0.28]),
            Self::Waypoint(index) => {
                let point = &track.markers[index];
                let kind = point.detail.as_deref().unwrap_or(&point.name);
                let glyph = match kind.to_ascii_lowercase().as_str() {
                    "start" | "segment start" => "▶",
                    "end" | "segment end" | "finish" => "■",
                    "left" | "slight left" | "sharp left" => "↰",
                    "right" | "slight right" | "sharp right" => "↱",
                    "straight" => "↑",
                    _ => "◆",
                };
                (glyph, [0.08, 0.30, 0.35])
            }
        }
    }
}

struct Content {
    track: Rc<Track>,
    geometry: Geometry,
    section: Option<Range<usize>>,
    camera: Option<Camera>,
    scene: Option<Scene>,
}

struct Scene {
    camera: Camera,
    route: Retained<NSBezierPath>,
    highlight: Option<Retained<NSBezierPath>>,
    markers: Vec<(Marker, NSPoint)>,
    tiles: Vec<(Tile, NSRect)>,
}

#[derive(Default)]
struct MapData {
    content: Option<Content>,
    session: Option<TileSession>,
    pending: HashSet<Tile>,
    images: HashMap<Tile, Option<Retained<CGImage>>>,
    selection: Option<NSPoint>,
}

pub(crate) struct MapState {
    data: RefCell<MapData>,
    callout: RefCell<Option<Retained<NSTextField>>>,
    tile_status: RefCell<Option<Retained<NSTextField>>>,
    overlay: RefCell<Option<Retained<MapCanvas>>>,
    tile_root: Retained<CALayer>,
    tile_layers: RefCell<Vec<(Tile, Retained<CALayer>)>>,
    compact: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrackPeekMapCanvas"]
    struct MapCanvas;

    unsafe impl NSObjectProtocol for MapCanvas {}

    impl MapCanvas {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method_id(hitTest:))]
        fn hit(&self, _point: NSPoint) -> Option<Retained<NSView>> { None }

        #[unsafe(method(drawRect:))]
        fn draw(&self, dirty: NSRect) {
            if let Some(parent) = unsafe { self.superview() } {
                if let Some(map) = parent.downcast_ref::<MapView>() {
                    map.draw_map(dirty);
                }
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TrackPeekRasterMap"]
    #[ivars = MapState]
    pub(crate) struct MapView;

    unsafe impl NSObjectProtocol for MapView {}

    impl MapView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_focus(&self) -> bool { true }

        #[unsafe(method(setFrameSize:))]
        fn resize(&self, size: NSSize) {
            let changed = size != self.frame().size;
            unsafe { let _: () = msg_send![super(self), setFrameSize: size]; }
            if changed {
                self.hide_callout();
                self.redraw();
            }
        }

        #[unsafe(method(zoomIn:))]
        fn zoom_in(&self, _sender: &NSObject) { self.zoom_by(2., self.center()); }

        #[unsafe(method(zoomOut:))]
        fn zoom_out(&self, _sender: &NSObject) { self.zoom_by(0.5, self.center()); }

        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, event: &NSEvent) {
            let dy = event.scrollingDeltaY();
            let precise = event.hasPreciseScrollingDeltas();
            let command = event.modifierFlags().contains(NSEventModifierFlags::Command);
            if precise && !command {
                self.pan(event.scrollingDeltaX(), dy);
            } else if dy != 0. {
                let sensitivity = if precise { 0.01 } else { 0.15 };
                self.zoom_by((dy * sensitivity).clamp(-1., 1.).exp2(), self.event_point(event));
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, event: &NSEvent) {
            self.zoom_by((1. + event.magnification()).clamp(0.5, 2.), self.event_point(event));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if let Some(window) = self.window() {
                window.makeFirstResponder(Some(self));
            }
            let point = self.event_point(event);
            if event.clickCount() == 2 {
                self.zoom_by(2., point);
            } else {
                self.show_callout(point);
            }
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) { self.pan(event.deltaX(), event.deltaY()); }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            match event.keyCode() {
                123 => self.pan(80., 0.),
                124 => self.pan(-80., 0.),
                125 => self.pan(0., -80.),
                126 => self.pan(0., 80.),
                24 | 69 => self.zoom_by(2., self.center()),
                27 | 78 => self.zoom_by(0.5, self.center()),
                53 => self.hide_callout(),
                _ => unsafe { let _: () = msg_send![super(self), keyDown: event]; },
            }
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Retained<NSArray<AnyObject>> {
            let native: Option<Retained<NSArray<AnyObject>>> =
                unsafe { msg_send![super(self), accessibilityChildren] };
            let mut children = native.map_or_else(Vec::new, |array| array.to_vec());
            if let (Ok(data), Some(window)) = (self.ivars().data.try_borrow(), self.window()) {
                if let Some((content, scene)) = data.content.as_ref().and_then(|c| c.scene.as_ref().map(|s| (c, s))) {
                    let parent: &AnyObject = self.as_ref();
                    for &(marker, position) in &scene.markers {
                        let (name, detail) = marker.text(&content.track);
                        let label = NSString::from_str(&detail.map_or_else(|| name.to_owned(), |detail| format!("{name}. {detail}")));
                        let local = badge_frame(position, marker);
                        let frame = window.convertRectToScreen(self.convertRect_toView(local, None));
                        let element = unsafe {
                            NSAccessibilityElement::accessibilityElementWithRole_frame_label_parent(
                                NSAccessibilityImageRole, frame, Some(&label), Some(parent)
                            )
                        };
                        if let Some(marker) = element.downcast_ref::<NSAccessibilityElement>() {
                            marker.setAccessibilityElement(true);
                            marker.setAccessibilityFrameInParentSpace(local);
                        }
                        children.push(element);
                    }
                }
            }
            NSArray::from_retained_slice(&children)
        }
    }
);

impl MapView {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, compact: bool) -> Retained<Self> {
        let tile_root = CALayer::new();
        tile_root.setGeometryFlipped(true);
        tile_root.setMasksToBounds(true);
        tile_root.setBackgroundColor(Some(
            &NSColor::colorWithSRGBRed_green_blue_alpha(0.87, 0.89, 0.85, 1.).CGColor(),
        ));
        let this = Self::alloc(mtm).set_ivars(MapState {
            data: RefCell::default(),
            callout: RefCell::default(),
            tile_status: RefCell::default(),
            overlay: RefCell::default(),
            tile_root,
            tile_layers: RefCell::default(),
            compact,
        });
        let map: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let canvas = || {
            let view: Retained<MapCanvas> =
                unsafe { msg_send![MapCanvas::alloc(mtm), initWithFrame: map.bounds()] };
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            view
        };
        let backing = canvas();
        backing.setLayer(Some(&map.ivars().tile_root));
        backing.setWantsLayer(true);
        map.addSubview(&backing);
        let overlay = canvas();
        overlay.setWantsLayer(true);
        map.addSubview(&overlay);
        map.ivars().overlay.replace(Some(overlay));
        map.setClipsToBounds(true);
        map.setHidden(true);
        map.setAccessibilityElement(true);
        map.setAccessibilityRole(Some(unsafe { NSAccessibilityGroupRole }));
        map.setAccessibilityLabel(Some(ns_string!("Track map")));
        let zoom_size = NSSize::new(48., 24.);
        let zoom = NSBox::initWithFrame(
            NSBox::alloc(mtm),
            NSRect::new(
                NSPoint::new(
                    frame.size.width - zoom_size.width - 9.,
                    frame.size.height - zoom_size.height - 9.,
                ),
                zoom_size,
            ),
        );
        zoom.setBoxType(NSBoxType::Custom);
        zoom.setTitlePosition(NSTitlePosition::NoTitle);
        zoom.setBorderWidth(0.);
        zoom.setCornerRadius(10.);
        zoom.setFillColor(&NSColor::blackColor().colorWithAlphaComponent(0.72));
        zoom.setContentViewMargins(NSSize::ZERO);
        zoom.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        let zoom_buttons =
            NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, zoom_size));
        let attributes = NSDictionary::from_retained_objects(
            &[unsafe { NSFontAttributeName }, unsafe {
                NSForegroundColorAttributeName
            }],
            &[
                NSFont::systemFontOfSize(18.).into_super().into_super(),
                NSColor::whiteColor().into_super().into_super(),
            ],
        );
        for (title, label, action, x) in [
            (ns_string!("−"), ns_string!("Zoom Out"), sel!(zoomOut:), 0.),
            (ns_string!("+"), ns_string!("Zoom In"), sel!(zoomIn:), 24.),
        ] {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(title, Some(&map), Some(action), mtm)
            };
            button.setAccessibilityLabel(Some(label));
            button.setBordered(false);
            let title = unsafe {
                NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    title,
                    Some(&attributes),
                )
            };
            button.setAttributedTitle(&title);
            button.setFrame(NSRect::new(NSPoint::new(x, 0.), NSSize::new(24., 24.)));
            zoom_buttons.addSubview(&button);
        }
        zoom.setContentView(Some(&zoom_buttons));
        map.addSubview(&zoom);
        map
    }

    pub fn set_track(&self, track: Option<Rc<Track>>) {
        let content = track.and_then(|track| {
            let geometry = Geometry::new(&track)?;
            Some(Content {
                track,
                geometry,
                camera: None,
                section: None,
                scene: None,
            })
        });
        let hidden = content.is_none();
        let mut data = self.ivars().data.borrow_mut();
        data.content = content;
        data.selection = None;
        data.images.clear();
        drop(data);
        self.ivars().tile_layers.borrow_mut().clear();
        unsafe { self.ivars().tile_root.setSublayers(None) };
        self.hide_callout();
        self.show_tile_status(false);
        self.setHidden(hidden);
        self.redraw();
    }

    pub fn set_section(&self, range: Option<Range<usize>>) {
        if let Some(content) = self.ivars().data.borrow_mut().content.as_mut() {
            content.section = range.filter(|range| !range.is_empty());
            content.camera = None;
            content.scene = None;
        }
        self.hide_callout();
        self.redraw();
    }

    pub fn set_selection(&self, coordinate: Option<(f64, f64)>) {
        let mut data = self.ivars().data.borrow_mut();
        let previous = data.selection;
        data.selection = coordinate.map(|(lat, lon)| project(lat, lon));
        let camera = data
            .content
            .as_ref()
            .and_then(|content| content.scene.as_ref().map(|scene| scene.camera));
        let next = data.selection;
        drop(data);
        if let Some(camera) = camera {
            if let Some(overlay) = self.ivars().overlay.borrow().as_ref() {
                for point in previous.into_iter().chain(next) {
                    overlay.setNeedsDisplayInRect(centered(camera.point(point), 20., 20.));
                }
            }
        }
    }

    fn redraw(&self) {
        if let Some(overlay) = self.ivars().overlay.borrow().as_ref() {
            overlay.setNeedsDisplay(true);
        }
    }

    fn event_point(&self, event: &NSEvent) -> NSPoint {
        self.convertPoint_fromView(event.locationInWindow(), None)
    }

    fn center(&self) -> NSPoint {
        let size = self.bounds().size;
        NSPoint::new(size.width / 2., size.height / 2.)
    }

    fn change_camera(&self, change: impl FnOnce(&mut Camera)) {
        if let Some(content) = self.ivars().data.borrow_mut().content.as_mut() {
            if let Some(scene) = &content.scene {
                let mut camera = content.camera.unwrap_or(scene.camera);
                change(&mut camera);
                content.camera = Some(camera);
            }
        }
        self.hide_callout();
        self.redraw();
    }

    fn zoom_by(&self, factor: f64, anchor: NSPoint) {
        self.change_camera(|camera| camera.zoom(factor, anchor));
    }

    fn pan(&self, dx: f64, dy: f64) {
        self.change_camera(|camera| camera.pan(dx, dy));
    }

    fn hide_callout(&self) {
        if let Some(callout) = self.ivars().callout.borrow().as_ref() {
            callout.setHidden(true);
        }
    }

    fn show_callout(&self, point: NSPoint) {
        let hit = {
            let data = self.ivars().data.borrow();
            data.content.as_ref().and_then(|content| {
                content
                    .scene
                    .as_ref()?
                    .markers
                    .iter()
                    .find_map(|&(marker, center)| {
                        let frame = badge_frame(center, marker);
                        if !NSPointInRect(point, frame) {
                            return None;
                        }
                        let (title, detail) = marker.text(&content.track);
                        let text = detail.map_or_else(
                            || title.to_owned(),
                            |detail| format!("{title}\n{detail}"),
                        );
                        Some((text, center))
                    })
            })
        };
        let Some((text, center)) = hit else {
            self.hide_callout();
            return;
        };
        let mut slot = self.ivars().callout.borrow_mut();
        let callout = slot.get_or_insert_with(|| {
            let field = NSTextField::wrappingLabelWithString(ns_string!(""), self.mtm());
            field.setDrawsBackground(true);
            field.setBackgroundColor(Some(&NSColor::controlBackgroundColor()));
            field.setFont(Some(&NSFont::systemFontOfSize(12.)));
            field.setMaximumNumberOfLines(4);
            self.addSubview(&field);
            field
        });
        let text = NSString::from_str(&text);
        callout.setStringValue(&text);
        callout.setToolTip(Some(&text));
        let bounds = self.bounds().size;
        let width = callout
            .fittingSize()
            .width
            .min(250.)
            .min(bounds.width)
            .max(1.);
        let measure = NSRect::new(NSPoint::ZERO, NSSize::new(width, 80.));
        let height = callout
            .cell()
            .map_or(18., |cell| cell.cellSizeForBounds(measure).height)
            .min(80.);
        let x = (center.x - width / 2.).clamp(0., (bounds.width - width).max(0.));
        let y = if center.y >= height + 12. {
            center.y - height - 12.
        } else {
            center.y + 12.
        };
        callout.setFrame(NSRect::new(NSPoint::new(x, y), NSSize::new(width, height)));
        callout.setHidden(false);
    }

    fn draw_map(&self, dirty: NSRect) {
        let size = self.bounds().size;
        if size.width < 1. || size.height < 1. {
            return;
        }
        let mut data = self.ivars().data.borrow_mut();
        let compact = self.ivars().compact;
        let MapData {
            content,
            images,
            selection,
            ..
        } = &mut *data;
        let Some(content) = content else { return };
        let mut camera = content.camera.unwrap_or_else(|| {
            let bounds = content
                .section
                .as_ref()
                .and_then(|range| content.geometry.section_bounds(range))
                .unwrap_or(content.geometry.overview);
            Camera::fit(bounds, size)
        });
        camera.resize(size);
        if content
            .scene
            .as_ref()
            .is_none_or(|scene| scene.camera != camera)
        {
            let scene = Scene::new(content, camera, compact);
            images.retain(|tile, _| scene.tiles.iter().any(|(visible, _)| visible == tile));
            self.place_tiles(&scene, images);
            content.scene = Some(scene);
        }
        let scene = content.scene.as_ref().unwrap();
        scene.draw(&content.track, *selection, dirty);
        drop(data);
        self.request_visible_tiles();
    }

    fn place_tiles(&self, scene: &Scene, images: &HashMap<Tile, Option<Retained<CGImage>>>) {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let layers: Vec<_> = scene
            .tiles
            .iter()
            .map(|&(tile, rect)| {
                let layer = CALayer::new();
                layer.setFrame(rect);
                if let Some(Some(image)) = images.get(&tile) {
                    set_tile_image(&layer, image);
                }
                (tile, layer)
            })
            .collect();
        let children: Vec<_> = layers.iter().map(|(_, layer)| layer.clone()).collect();
        unsafe {
            self.ivars()
                .tile_root
                .setSublayers(Some(&NSArray::from_retained_slice(&children)))
        };
        self.ivars().tile_layers.replace(layers);
        CATransaction::commit();
    }

    fn request_visible_tiles(&self) {
        let mut data = self.ivars().data.borrow_mut();
        let MapData {
            content,
            images,
            pending,
            session,
            ..
        } = &mut *data;
        let Some(scene) = content.as_ref().and_then(|content| content.scene.as_ref()) else {
            return;
        };
        let compact = self.ivars().compact;
        // Fetch only visible tiles. Completion always retires a slot, including stale or failed requests.
        for &(tile, _) in &scene.tiles {
            if pending.len() >= if compact { 2 } else { 4 } {
                break;
            }
            if images.contains_key(&tile) || !pending.insert(tile) {
                continue;
            }
            let session = session.get_or_insert_with(|| TileSession::new(compact));
            let view = Arc::new(MainThreadBound::new(Weak::new(self), self.mtm()));
            session.request(tile, move |bytes| {
                let view = Arc::clone(&view);
                DispatchQueue::main().exec_async(move || {
                    let mtm = MainThreadMarker::new().expect("main queue");
                    if let Some(view) = view.get(mtm).load() {
                        view.tile_received(tile, bytes.as_deref());
                    }
                });
            });
        }
    }

    fn tile_received(&self, tile: Tile, bytes: Option<&[u8]>) {
        let mut data = self.ivars().data.borrow_mut();
        data.pending.remove(&tile);
        let visible = data
            .content
            .as_ref()
            .and_then(|content| content.scene.as_ref())
            .is_some_and(|scene| scene.tiles.iter().any(|(visible, _)| *visible == tile));
        if visible {
            let image = bytes.and_then(tiles::decode);
            if let Some(image) = image.as_deref() {
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                for (key, layer) in self.ivars().tile_layers.borrow().iter() {
                    if *key == tile {
                        set_tile_image(layer, image);
                    }
                }
                CATransaction::commit();
            }
            data.images.insert(tile, image);
        }
        let unavailable = data
            .content
            .as_ref()
            .and_then(|content| content.scene.as_ref())
            .is_some_and(|scene| {
                !scene.tiles.is_empty()
                    && scene
                        .tiles
                        .iter()
                        .all(|(tile, _)| matches!(data.images.get(tile), Some(None)))
            });
        drop(data);
        self.show_tile_status(unavailable);
        self.request_visible_tiles();
    }

    fn show_tile_status(&self, unavailable: bool) {
        let mut status = self.ivars().tile_status.borrow_mut();
        if unavailable && status.is_none() {
            let label =
                NSTextField::labelWithString(ns_string!("Map tiles unavailable"), self.mtm());
            label.setFont(Some(&NSFont::systemFontOfSize(11.)));
            label.setDrawsBackground(true);
            label.setBackgroundColor(Some(&NSColor::controlBackgroundColor()));
            let size = label.fittingSize();
            label.setFrame(NSRect::new(
                NSPoint::new(8., (self.bounds().size.height - size.height - 8.).max(0.)),
                size,
            ));
            label.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
            self.addSubview(&label);
            status.replace(label);
        }
        if let Some(label) = status.as_ref() {
            label.setHidden(!unavailable);
        }
    }
}

fn set_tile_image(layer: &CALayer, image: &CGImage) {
    // A CGImageRef is one of the values CALayer.contents explicitly accepts.
    let image: &AnyObject = unsafe { &*(std::ptr::from_ref(image).cast()) };
    unsafe { layer.setContents(Some(image)) };
}

impl Scene {
    fn new(content: &Content, camera: Camera, compact: bool) -> Self {
        let geometry = &content.geometry;
        let route = route_path(geometry.pieces(None), camera, 3.5);
        let highlight = content
            .section
            .as_ref()
            .map(|range| route_path(geometry.pieces(Some(range)), camera, 4.5));
        let mut markers = Vec::new();
        let mut cells = HashSet::new();
        let mut add = |marker, projected| {
            let p = camera.point(projected);
            if NSPointInRect(p, NSRect::new(NSPoint::ZERO, camera.size)) {
                let cell = ((p.x / 18.) as i32, (p.y / 18.) as i32);
                if !matches!(marker, Marker::Waypoint(_)) || cells.insert(cell) {
                    cells.insert(cell);
                    markers.push((marker, p));
                }
            }
        };
        let mut endpoints = geometry.pieces(content.section.as_ref()).flatten().copied();
        if let Some(start) = endpoints.next() {
            let finish = endpoints.last().unwrap_or(start);
            let a = camera.point(start);
            let b = camera.point(finish);
            if (a.x - b.x).hypot(a.y - b.y) < 16. {
                add(
                    Marker::Loop,
                    NSPoint::new((start.x + finish.x) / 2., (start.y + finish.y) / 2.),
                );
            } else {
                add(Marker::Start, start);
                add(Marker::Finish, finish);
            }
        }
        for (index, &waypoint) in geometry.waypoints.iter().enumerate() {
            add(Marker::Waypoint(index), waypoint);
        }
        Self {
            camera,
            route,
            highlight,
            markers,
            tiles: camera.tiles(compact),
        }
    }

    fn draw(&self, track: &Track, selection: Option<NSPoint>, dirty: NSRect) {
        NSColor::systemBlueColor()
            .colorWithAlphaComponent(if self.highlight.is_some() { 0.30 } else { 1. })
            .setStroke();
        self.route.stroke();
        if let Some(path) = &self.highlight {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.02, 0.44, 0.51, 1.).setStroke();
            path.stroke();
        }
        let attrs = NSDictionary::from_retained_objects(
            &[unsafe { NSFontAttributeName }, unsafe {
                NSForegroundColorAttributeName
            }],
            &[
                NSFont::boldSystemFontOfSize(9.).into_super().into_super(),
                NSColor::whiteColor().into_super().into_super(),
            ],
        );
        for &(marker, point) in self.markers.iter().rev() {
            let frame = badge_frame(point, marker);
            if !NSIntersectsRect(frame, dirty) {
                continue;
            }
            let (glyph, color) = marker.badge(track);
            badge(frame, color);
            let text = unsafe {
                NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    &NSString::from_str(glyph),
                    Some(&attrs),
                )
            };
            let size = text.size();
            text.drawAtPoint(NSPoint::new(
                point.x - size.width / 2.,
                point.y - size.height / 2.,
            ));
        }
        if let Some(selection) = selection {
            badge(
                centered(self.camera.point(selection), 16., 16.),
                [0.25, 0.28, 0.83],
            );
        }
    }
}

fn route_path<'a>(
    pieces: impl Iterator<Item = &'a [NSPoint]>,
    camera: Camera,
    width: f64,
) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    path.setLineWidth(width);
    path.setLineCapStyle(NSLineCapStyle::Round);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    for piece in pieces {
        let anchor = piece[piece.len() / 2].x;
        let shift = (camera.center.x - anchor).round();
        let screen =
            |point: NSPoint| camera.unwrapped_point(NSPoint::new(point.x + shift, point.y));
        let mut previous = screen(piece[0]);
        path.moveToPoint(previous);
        for (index, &point) in piece.iter().enumerate().skip(1) {
            let point = screen(point);
            if index + 1 == piece.len()
                || (point.x - previous.x)
                    .abs()
                    .max((point.y - previous.y).abs())
                    >= 0.75
            {
                path.lineToPoint(point);
                previous = point;
            }
        }
    }
    path
}

fn centered(point: NSPoint, width: f64, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(point.x - width / 2., point.y - height / 2.),
        NSSize::new(width, height),
    )
}

fn badge_frame(point: NSPoint, marker: Marker) -> NSRect {
    centered(
        point,
        if matches!(marker, Marker::Loop) {
            27.
        } else {
            16.
        },
        16.,
    )
}

fn badge(frame: NSRect, [red, green, blue]: [f64; 3]) {
    NSColor::whiteColor().setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(frame, 8., 8.).fill();
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.).setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(NSInsetRect(frame, 1., 1.), 7., 7.)
        .fill();
}
