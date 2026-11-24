# Track Peek

[![macOS build](https://github.com/Tan4ek/track-peek/actions/workflows/ci.yml/badge.svg)](https://github.com/Tan4ek/track-peek/actions/workflows/ci.yml)

Preview FIT, GPX and TCX tracks in Finder with **Space**. Track Peek shows your route on OpenStreetMap, along with distance, elapsed time, elevation gain, date and point count when available. It uses native macOS views and includes a standalone viewer.

![GPX Quick Look preview with a description, statistics and an OpenStreetMap basemap](demo/quicklook-gpx.jpg)

Try the synthetic [GPX loop](demo/Ridge-loop.gpx), [FIT track](demo/Synthetic.fit) and [TCX ride](demo/Ridge-ride.tcx), or see the [FIT preview](demo/quicklook-fit.jpg). The header shows the track description or course name when present. Finder displays the filename.

## Use on macOS

Track Peek supports macOS 15 or newer on Apple Silicon. Build it below, or use the development artifact from a successful [GitHub Actions run](https://github.com/Tan4ek/track-peek/actions/workflows/ci.yml). The CI ZIP uses a local (ad-hoc) signature. Distributing a notarized ZIP requires Developer ID.

1. Move **TrackPeek.app** to **Applications** and open it once.
2. Enable **Track Peek OSM** in **System Settings → General → Login Items & Extensions → Quick Look**.
3. Select a FIT, GPX or TCX file in Finder and press **Space**. For the standalone viewer, choose **File → Open…** or press **⌘O**.

If Finder chooses a different preview provider, check for competing track preview extensions in the same settings panel. Quick Look can run with the main app closed.

Hold **⌘** and scroll vertically over the map to zoom around the pointer in either view.

Both views mark the start and finish, with a shared marker when they overlap at the current zoom. In the standalone viewer, use the segment menu beside the statistics to focus a GPX track segment, a FIT or TCX activity lap, or a named FIT segment. Choose **Entire track** to return to the overview. Both views show GPX waypoints, labelled GPX route and track points, and FIT or TCX course points. Quick Look shows the whole route and skips segment boundary markers.

FIT and TCX files with distance and sensor data show available heart rate, cadence, power, speed and elevation. The horizontal axis starts at zero for the whole track or the selected lap or section. Hover over any chart to see the values and the corresponding position on the map. The other charts follow the same distance and the map stays at the current view. In the standalone app, click a chart and use the left and right arrow keys to step between readings. Missing measurements appear as gaps. If the device did not record distance, Track Peek estimates it from GPS. Activities with distance readings and no GPS can show charts on their own.

### Format versions

- **FIT** protocol 1.0 and 2.0, including files with 12-byte or 14-byte headers.
- **GPX** 1.0 and 1.1, including tracks, routes and waypoints.
- **TCX** 1 and 2, including recorded activities and courses. Open older Garmin XML files with the `.hst` or `.crs` extension through **File → Open…**, or use a `.tcx` copy for Quick Look.

## Build and test

Install Apple's Command Line Tools (`xcode-select --install`) and [Rust via rustup](https://www.rust-lang.org/tools/install). Run these commands from the repository root.

```sh
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
bash tools/build.sh
```

GitHub Actions runs the same checks and uploads the development ZIP and SHA-256 checksum. Locally the app, ZIP and checksum are created in `dist/`. Keep generated files, private tracks and local tools in ignored directories such as `dist/`, `target/` and `.local/`.

- `tools/build.sh` assembles and signs the app and its extension, packages the ZIP and verifies it after extraction.
- `tools/notarize.sh` submits a Developer ID build, staples Apple's ticket and regenerates the ZIP and checksum.
- `tools/check-bundle.sh` verifies the app layout, architectures, file types and signature. Both packaging entry points use it.
- `tools/package-lock.sh` prevents the build and notarization commands from writing to `dist/` at the same time.
- `tools/license-notices.rs` collects dependency license texts for the ZIP. `tools/license-fallbacks.txt` supplies MIT notices missing from some crates' archives.

## Release

Set the version in `Cargo.toml` and update `Cargo.lock`. The build script writes the version to both bundles. Use a **Developer ID Application** certificate and a `notarytool` Keychain profile.

```sh
env SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)" bash tools/build.sh
bash tools/notarize.sh YOUR_KEYCHAIN_PROFILE
```

Test the extracted, notarized app on a clean Mac with download quarantine intact. Check FIT, GPX and TCX separately in Finder with the app closed and an empty tile cache for each format. Verify the basemap, track, statistics and switching between files. Publish the stapled ZIP and checksum after these checks. [Apple's notarization guide](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)

## Maps and privacy

The app reads track files locally. Requests to the OpenStreetMap tile server reveal the area being viewed and the requesting IP address. The file and its statistics stay on your Mac. Both views draw standard raster tiles directly, and Quick Look uses a smaller tile budget. Uncached tiles require internet access. The extension uses an HTTP cache and temporary sandbox exceptions for tile networking on macOS. Optional developer logging is disabled by default and may contain tile coordinates when enabled. [OpenStreetMap tile policy](https://operations.osmfoundation.org/policies/tiles/)

Track Peek displays one track at a time. Limits are 16 MB per file, 300,000 GPS points and 600,000 FIT messages. Elapsed time includes pauses, and calculated elevation gain uses the elevations in the file.

## License

Track Peek is distributed under the [MIT License](LICENSE). The app bundle includes dependency notices. Map data is [© OpenStreetMap contributors](https://www.openstreetmap.org/copyright).
