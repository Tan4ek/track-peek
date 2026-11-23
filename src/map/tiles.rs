use block2::RcBlock;
use objc2::{rc::Retained, AnyThread};
use objc2_app_kit::NSBitmapImageRep;
use objc2_core_graphics::CGImage;
use objc2_foundation::*;

use super::geometry::Tile;
use crate::log;

const MAX_TILE_BYTES: usize = 512 * 1024;

pub(super) struct TileSession {
    session: Retained<NSURLSession>,
    cache: Retained<NSURLCache>,
}

impl TileSession {
    pub fn new(compact: bool) -> Self {
        let directory = std::path::PathBuf::from(NSHomeDirectory().to_string())
            .join("Library/Caches/TrackPeek/tiles");
        let _ = std::fs::create_dir_all(&directory);
        let url = NSURL::fileURLWithPath(&NSString::from_str(&directory.to_string_lossy()));
        let cache = NSURLCache::initWithMemoryCapacity_diskCapacity_directoryURL(
            NSURLCache::alloc(),
            if compact {
                1024 * 1024
            } else {
                2 * 1024 * 1024
            },
            128 * 1024 * 1024,
            Some(&url),
        );
        let configuration = NSURLSessionConfiguration::defaultSessionConfiguration();
        configuration.setURLCache(Some(&cache));
        configuration.setTimeoutIntervalForRequest(15.);
        configuration.setHTTPMaximumConnectionsPerHost(if compact { 2 } else { 4 });
        let session = NSURLSession::sessionWithConfiguration(&configuration);
        Self { session, cache }
    }

    pub fn request(&self, tile: Tile, receive: impl Fn(Option<Vec<u8>>) + Send + Sync + 'static) {
        let Tile { z, x, y } = tile;
        let Some(url) = NSURL::URLWithString(&NSString::from_str(&format!(
            "https://tile.openstreetmap.org/{z}/{x}/{y}.png"
        ))) else {
            receive(None);
            return;
        };
        let request = NSMutableURLRequest::requestWithURL(&url);
        let agent = NSString::from_str(concat!(
            "TrackPeek/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/Tan4ek/track-peek)"
        ));
        request.setValue_forHTTPHeaderField(Some(&agent), ns_string!("User-Agent"));
        if std::env::var_os("TRACK_PEEK_DIAGNOSTICS").is_some() {
            let hit = self.cache.cachedResponseForRequest(&request).is_some();
            log(&format!("tile_request z={z} x={x} y={y} cache_hit={hit}"));
        }
        let complete = RcBlock::new(
            move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                let status = unsafe { response.as_ref() }
                    .and_then(|response| response.downcast_ref::<NSHTTPURLResponse>())
                    .map_or(0, |response| response.statusCode());
                let data = unsafe { data.as_ref() };
                let length = data.map_or(0, |data| data.length());
                log(&format!(
                    "tile_response z={z} x={x} y={y} http={status} bytes={length}"
                ));
                let bytes =
                    if error.is_null() && status == 200 && (1..=MAX_TILE_BYTES).contains(&length) {
                        data.map(|data| data.to_vec())
                    } else {
                        None
                    };
                receive(bytes);
            },
        );
        let task = unsafe {
            self.session
                .dataTaskWithRequest_completionHandler(&request, &complete)
        };
        task.resume();
    }
}

impl Drop for TileSession {
    fn drop(&mut self) {
        self.session.invalidateAndCancel();
    }
}

pub(super) fn decode(data: &[u8]) -> Option<Retained<CGImage>> {
    // The standard OSM endpoint serves 256px PNGs. Check the header before decoding.
    const PNG_HEADER: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\0\0\0\x01\0";
    if !data.starts_with(PNG_HEADER) || !matches!(data.get(24).copied(), Some(1 | 2 | 4 | 8)) {
        return None;
    }
    NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(data))?.CGImage()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_tile_responses() {
        assert!(decode(b"<html>request blocked</html>").is_none());
        assert!(decode(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x80\0\0\0\x80\0").is_none());
    }
}
