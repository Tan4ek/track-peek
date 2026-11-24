# AGENTS.md

> Track Peek displays FIT, GPX and TCX files in a macOS app and a Finder Quick Look extension.

## Constraints

- Preserve App Sandbox for both executables. Use documented, narrowly scoped entitlements. Verify the signed bundles after any changes to file access, networking, or packaging.
- Keep track files and activity data local. Send only the visible tile requests to OpenStreetMap. Render the route, markers and charts without a tile response.
- Prefer the Rust standard library and the existing native AppKit, Foundation and Core Graphics bindings. Add a crate only when the existing stack cannot reasonably meet a requirement. Explain why and check its transitive dependencies, license and memory cost.
- Optimize for peak physical memory on first open, especially Quick Look. Keep parser, decoded tile, in-flight request and chart drawing limits bounded. Load tiles for the visible viewport. Release the previous track when switching files.
- For changes that affect memory, compare peak and settled physical footprint on the same machine, macOS and fixtures before and after. Measure the app and the extension separately. Include a cold tile cache, a large track and repeated file switches. Explain any measured regression.
- Put shared fixes in the common viewer or parser. Preserve the standalone-only lap picker and Quick Look's whole-route preview.

## Checks

Run on Apple Silicon with the pinned Rust toolchain and Apple Command Line Tools.

```sh
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
bash tools/build.sh
```

- Use synthetic files in [demo](demo/) to check FIT, GPX and TCX directly in Finder with the app closed. Verify the route, statistics, available charts and **Open with Track Peek** opening the same file. Test a corrupt file, then switch back to a valid one.
- For map or sandbox changes, check a cold launch with an empty tile cache, then pan and zoom. Record the executable path used by Finder to catch stale installed versions.
- Keep generated output in `dist/` or `target/`. Keep private tracks and local experiments in `.local/`.

## Source map

- [src/lib.rs](src/lib.rs) owns the shared preview and file opening. [src/bin/app.rs](src/bin/app.rs) handles LaunchServices and the standalone window. [src/bin/extension.rs](src/bin/extension.rs) hosts the Quick Look extension.
- [src/track.rs](src/track.rs) and [src/track/tcx.rs](src/track/tcx.rs) parse tracks. [src/telemetry.rs](src/telemetry.rs) and [src/charts.rs](src/charts.rs) align readings with distance.
- [src/map.rs](src/map.rs) and [src/map/tiles.rs](src/map/tiles.rs) own the viewport, tile cache and OpenStreetMap requests.
- [config](config/) holds bundle metadata, entitlements and the shared privacy manifest. Keep its required-reason declarations aligned with the filesystem access in both binaries.
- [tools/build.sh](tools/build.sh) assembles and signs both bundles and checks the extracted ZIP. [tools/check-bundle.sh](tools/check-bundle.sh) verifies the result. [tools/notarize.sh](tools/notarize.sh) handles Developer ID distribution. [CI](.github/workflows/ci.yml) runs the local checks and packages the development artifact.

Update this file when commands, architecture or constraints change. Keep [README.md](README.md) focused on installation and use.
