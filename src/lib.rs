mod charts;
mod map;
mod telemetry;
pub mod track;

use charts::ChartView;
use map::MapView;

use block2::DynBlock;
use objc2::{
    define_class, msg_send, rc::Retained, sel, AnyThread, ClassType, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quick_look_ui::QLPreviewingController;
use std::{
    cell::{Cell, RefCell},
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    ptr,
    rc::Rc,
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

#[derive(Default)]
pub struct PreviewState {
    map: RefCell<Option<Retained<MapView>>>,
    detail: RefCell<Option<Retained<NSTextField>>>,
    stats: RefCell<Option<Retained<NSTextField>>>,
    charts: RefCell<Option<Retained<ChartView>>>,
    charts_only: Cell<bool>,
    show_sections: Cell<bool>,
    section_picker: RefCell<Option<Retained<NSPopUpButton>>>,
    track: RefCell<Option<Rc<track::Track>>>,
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
            let map = MapView::new(mtm, root.bounds(), !self.ivars().show_sections.get());
            root.addSubview(&map);
            let detail = NSTextField::wrappingLabelWithString(ns_string!("Open a FIT, GPX or TCX file with File → Open… (⌘O)"), mtm);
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

        #[unsafe(method(viewDidLayout))]
        fn laid_out(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidLayout]; }
            self.layout_content();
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
            let error = self.open_url(url).err().map(|message| {
                let description = NSString::from_str(&message).into_super().into_super();
                let info = NSDictionary::from_retained_objects(
                    &[unsafe { NSLocalizedDescriptionKey }],
                    &[description],
                );
                unsafe { NSError::errorWithDomain_code_userInfo(
                    ns_string!("io.github.tan4ek.trackpeek.preview"), 1, Some(&info),
                ) }
            });
            let error_ptr = error.as_ref()
                .map_or(ptr::null_mut(), |error| Retained::as_ptr(error).cast_mut());
            handler.call((error_ptr,));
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

    pub fn open_url(&self, url: &NSURL) -> Result<(), String> {
        // shortcut: bounded files decode on the main thread; move decoding off-thread for larger recordings.
        let _ = self.view();
        self.ivars().charts_only.set(false);
        let charts = self.ivars().charts.borrow().clone();
        if let Some(charts) = &charts {
            charts.set_telemetry(None);
        }
        self.ivars().track.replace(None);
        if let Some(sections) = self.ivars().section_picker.borrow().as_ref() {
            sections.removeAllItems();
            sections.setHidden(true);
        }
        if let Some(map) = self.ivars().map.borrow().as_ref() {
            map.set_track(None);
        }
        if let Some(stats) = self.ivars().stats.borrow().as_ref() {
            stats.setStringValue(ns_string!(""));
        }
        let loaded = if let Some(path) = url.path().filter(|_| url.isFileURL()) {
            let scoped = unsafe { url.startAccessingSecurityScopedResource() };
            let result = track::Track::read(&PathBuf::from(path.to_string()));
            if scoped {
                unsafe { url.stopAccessingSecurityScopedResource() };
            }
            result
        } else {
            Err("Choose a local track file.".into())
        };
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
                    let mut label = if !track.summary.has_statistics() && track.telemetry.is_none()
                    {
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
                let track = Rc::new(track);
                self.ivars().track.replace(Some(track.clone()));
                self.layout_content();
                if let Some(map) = self.ivars().map.borrow().as_ref() {
                    map.set_track(Some(track));
                }
                Ok(())
            }
            Err(error) => {
                log(&format!("file_error={}", error));
                if let Some(detail) = self.ivars().detail.borrow().as_ref() {
                    detail.setStringValue(&NSString::from_str(&error));
                    detail.setToolTip(None);
                }
                self.layout_content();
                Err(error)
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

    pub(crate) fn show_chart_position(&self, coordinate: Option<(f64, f64)>) {
        if let Some(map) = self.ivars().map.borrow().as_ref() {
            map.set_selection(coordinate);
        }
    }

    fn show_section(&self, index: isize) {
        let track = self.ivars().track.borrow();
        let Some(track) = track.as_ref() else { return };
        let section = usize::try_from(index - 1)
            .ok()
            .and_then(|index| track.sections.get(index));
        if let Some(charts) = self.ivars().charts.borrow().as_ref() {
            charts.set_section(section);
        }
        if let Some(map) = self.ivars().map.borrow().as_ref() {
            map.set_section(section.map(|section| section.points.clone()));
        }
    }
}

pub fn register_extension() {
    let _ = PreviewController::class();
    log("rust_extension_started");
}
