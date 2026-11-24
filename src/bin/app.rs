use objc2::{
    define_class, msg_send, rc::Retained, runtime::ProtocolObject, sel, DefinedClass,
    MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::OnceCell;
use track_peek::PreviewController;

#[derive(Default)]
struct State {
    window: OnceCell<Retained<NSWindow>>,
    controller: OnceCell<Retained<PreviewController>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind=MainThreadOnly]
    #[ivars=State]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self,_notification:&NSNotification) { self.show_window(); }
        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self,_app:&NSApplication,urls:&NSArray<NSURL>) {
            // shortcut: one window displays the first selected file; add multiple windows if needed.
            if let Some(url)=urls.firstObject() { self.open(&url); }
        }
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn close_quits(&self,_app:&NSApplication)->bool { true }
    }
    impl Delegate {
        #[unsafe(method(openDocument:))]
        fn open_document(&self,_sender:Option<&NSObject>) {
            let panel=NSOpenPanel::openPanel(self.mtm());
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&[
                NSString::from_str("fit"), NSString::from_str("gpx"), NSString::from_str("tcx"),
                NSString::from_str("hst"), NSString::from_str("crs"),
            ])));
            if panel.runModal()==NSModalResponseOK { if let Some(url)=panel.URL() { self.open(&url); } }
        }
    }
);

impl Delegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(State::default());
        unsafe { msg_send![super(this), init] }
    }
    fn show_window(&self) {
        if self.ivars().window.get().is_none() {
            let mtm = self.mtm();
            let controller = PreviewController::new(mtm);
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    NSRect::new(NSPoint::new(0., 0.), NSSize::new(900., 620.)),
                    NSWindowStyleMask::Titled
                        | NSWindowStyleMask::Closable
                        | NSWindowStyleMask::Resizable
                        | NSWindowStyleMask::Miniaturizable,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            unsafe {
                window.setReleasedWhenClosed(false);
                window.setContentMinSize(NSSize::new(620., 400.));
            }
            window.setTitle(ns_string!("Track Peek"));
            window.setContentViewController(Some(&controller));
            window.center();
            self.ivars().controller.set(controller).ok();
            self.ivars().window.set(window).ok();
        }
        self.ivars()
            .window
            .get()
            .unwrap()
            .makeKeyAndOrderFront(None);
    }
    fn open(&self, url: &NSURL) {
        self.show_window();
        if let Some(window) = self.ivars().window.get() {
            window.setTitle(
                &url.lastPathComponent()
                    .unwrap_or_else(|| NSString::from_str("Track Peek")),
            );
        }
        if let Some(controller) = self.ivars().controller.get() {
            // The view displays the failure inline.
            let _ = controller.open_url(url);
        }
    }
    fn menus(&self, app: &NSApplication) {
        let mtm = self.mtm();
        let bar = NSMenu::new(mtm);
        for (title, items) in [
            (
                "Track Peek",
                vec![("Quit Track Peek", sel!(terminate:), "q")],
            ),
            (
                "File",
                vec![
                    ("Open…", sel!(openDocument:), "o"),
                    ("Close", sel!(performClose:), "w"),
                ],
            ),
        ] {
            let parent = NSMenuItem::new(mtm);
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
            for (title, action, key) in items {
                let item = unsafe {
                    menu.addItemWithTitle_action_keyEquivalent(
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(key),
                    )
                };
                if action == sel!(openDocument:) {
                    unsafe {
                        item.setTarget(Some(self));
                    }
                }
            }
            parent.setSubmenu(Some(&menu));
            bar.addItem(&parent);
        }
        app.setMainMenu(Some(&bar));
    }
}

fn main() {
    let mtm = MainThreadMarker::new().expect("AppKit main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let delegate = Delegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    delegate.menus(&app);
    if let Some(path) = std::env::args().nth(1).filter(|s| !s.starts_with('-')) {
        delegate.open(&NSURL::fileURLWithPath(&NSString::from_str(&path)));
    }
    app.run();
}
