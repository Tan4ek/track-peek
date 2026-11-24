# Track Peek

Preview FIT, GPX and TCX tracks in Finder with **Space**, or open them in the Mac app. See the route, waypoints, distance, elapsed time and elevation gain when the file contains them.

## Get started

1. On an Apple Silicon Mac with macOS 15 or later, download Track Peek from [GitHub](https://github.com/Tan4ek/track-peek/releases/latest).
2. Move **TrackPeek.app** to **Applications** and open it once.
3. In **System Settings → General → Login Items & Extensions → Quick Look**, enable **Track Peek OSM**.
4. Select a track in Finder and press **Space**. In Track Peek, use **File → Open…** or **⌘O**.

## Quick Look

Quick Look works with the app closed. If map tiles are unavailable in Finder, the route and charts still appear. Choose **Open with Track Peek** to view the OpenStreetMap basemap in the app.

## Track Peek app

![FIT route with sensor charts and a lap selector in Track Peek](demo/standalone-fit.jpg)

- Hold **⌘** and scroll to zoom around the pointer.
- Hover over a chart to see the readings and the corresponding point on the route. Charts show available heart rate, cadence, power, speed and elevation.
- In the app, select a lap or segment to focus the map and charts. Choose **Entire track** to return to the overview.

Try a synthetic [FIT activity](demo/Circuit-20-laps.fit), [GPX loop](demo/Ridge-loop.gpx) or [TCX ride](demo/Ridge-ride.tcx).

## Supported files

- **FIT** 1.0 and 2.0
- **GPX** 1.0 and 1.1
- **TCX** 1 and 2. Open legacy `.hst` and `.crs` files from the app.

## Maps and privacy

Track files and activity readings stay on your Mac. Loading OpenStreetMap tiles sends the visible map area and your IP address to OpenStreetMap. The route and charts are available offline. [OpenStreetMap privacy policy](https://osmfoundation.org/wiki/Privacy_Policy)

Track Peek uses the [MIT License](LICENSE). Map data is [© OpenStreetMap contributors](https://www.openstreetmap.org/copyright).
