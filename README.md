# Trackie

Open `trackie` and press **A** to add a parcel or **?** for shortcuts.
`trackie-add <number>` adds a parcel from the command line. Trackie identifies
the carrier locally, asks a source for the parcel's scans, and saves the parcel
and its scan history. For UPS and USPS the source is the carrier's own tracking
page, read through a private headless Chromium or Chrome found on `PATH`. For
other carriers, without a browser, or while the carrier refuses, the source is
PackageRadar. Select a marker to read the scans, open the carrier's
tracking page, or remove the parcel. Parcels without a resolved location
remain available from the map's upper-right control.

While Trackie is running, it checks undelivered parcels at intervals of at
least four hours. A source that refuses is not asked again for 24 hours; the
other sources stay in use. The carriers' terms restrict automated access to
their sites: Trackie asks about a parcel once per check and never answers a
challenge.
Closing the window keeps tracking active only if a desktop tray icon is
available; choose **Quit Trackie** there to exit.

The parcel book and low-zoom Protomaps archive live in
`$XDG_DATA_HOME/trackie`. Trackie cuts the world archive on first run (about
45 MB). It fetches more detailed tiles as needed and keeps them in
`$XDG_CACHE_HOME/trackie/tiles`, bounded to 192 MiB. The browser's profile
exists in `$XDG_CACHE_HOME/trackie/periscope` only during a lookup. Uninstalling the binaries
leaves the book intact. Both binaries are delivered together.

## Data sources

Map data comes from [OpenStreetMap contributors](https://www.openstreetmap.org/copyright)
through [Protomaps](https://protomaps.com/).
Carrier patterns, checksums, and tracking links come from
[Tracking Number Data](https://github.com/jkeen/tracking_number_data) (MIT).
Place coordinates come from [GeoNames](https://www.geonames.org/) under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The bundled country
and region tables retain the name and code columns of GeoNames' `countryInfo.txt`
and `admin1CodesASCII.txt`. Trackie downloads `cities500.zip` (about 14 MB) to
`$XDG_CACHE_HOME/trackie` when it first needs to place a scan. Place matching
then runs offline.

## Verification

Use `./check.py verify` for source checks and `scripts/prove-runtime ARTIFACT_DIR`
for native X11 acceptance. The native story uses geographic fixtures and a
separate registration process with recorded scan fixtures. It makes no live
tracking requests.
