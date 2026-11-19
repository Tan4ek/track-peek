use objc2_foundation::{ns_string, NSString};
use std::ffi::{c_char, CString};
#[link(name = "Foundation", kind = "framework")]
extern "C" {
    fn NSExtensionMain(argc: i32, argv: *mut *mut c_char) -> i32;
    fn NSLog(format: &NSString, ...);
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let message = NSString::from_str(&format!("TrackPeek panic: {info}"));
        unsafe {
            NSLog(ns_string!("%@"), &*message);
        }
    }));
    track_peek::register_extension();
    let arguments: Vec<_> = std::env::args().map(|s| CString::new(s).unwrap()).collect();
    let mut pointers: Vec<_> = arguments
        .iter()
        .map(|s| s.as_ptr() as *mut c_char)
        .collect();
    pointers.push(std::ptr::null_mut());
    unsafe {
        NSExtensionMain(arguments.len() as i32, pointers.as_mut_ptr());
    }
}
