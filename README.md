# Trackie

Open `trackie` and press **A** to add a parcel or **?** for shortcuts.
`trackie-add <number> [description]` adds a parcel from the command line. A parcel's
description is yours to give when adding it and to rewrite in its details. Trackie identifies
the carrier locally, asks a source for the parcel's scans, and saves the parcel
and its scan history. For UPS and USPS the source is the carrier's own tracking
page, read through a private headless Chromium or Chrome found on `PATH`. For
other carriers, without a browser, or while the carrier refuses, the source is
PackageRadar. Each parcel's latest position carries a military-style map symbol for what
the carrier last said of it: at a facility, in transit, in flight, in customs,
out for delivery, delivered, awaited, or in trouble; the legend in the map's
upper-left corner names them. Select a symbol to read the scans, open the carrier's
tracking page, check the parcel at once, or remove it. Parcels without a resolved location
remain available from the map's upper-right control. **Archive delivered parcels** there
takes every delivered parcel off the map; **Archived parcels** lists them, and entering
an archived parcel's number again returns it to the map.

While Trackie is running, it checks each undelivered parcel four hours after
its last answered check. A failed check is tried again after 15 minutes, each
further failure doubling the wait up to those four hours. A source that refuses
is not asked again for 24 hours, even by a check you ask for; the other sources
stay in use. **Ctrl+R** (**Cmd+R** on a Mac) checks every undelivered parcel now.
Closing the window keeps tracking active only if a desktop tray icon is
available; choose **Quit Trackie** there to exit.

The parcel book and low-zoom Protomaps archive live in
`$XDG_DATA_HOME/trackie`. Trackie cuts the world archive on first run (about
45 MB). It fetches more detailed tiles as needed and keeps them in
`$XDG_CACHE_HOME/trackie/tiles`, bounded to 192 MiB. The browser's profile
exists in `$XDG_CACHE_HOME/trackie/periscope` only during a lookup. Uninstalling the binaries
leaves the book intact. Both binaries are delivered together.

## Mail

Trackie can watch a mailbox for letters that name tracking numbers and propose their
parcels. Put the mailbox's IMAP login in `$XDG_CONFIG_HOME/trackie/mail.toml`, readable
by you alone:

```toml
host = "127.0.0.1"
port = 1143
user = "you@example.org"
password = "…"
```

The connection turns to TLS by STARTTLS, or from its start with `security = "tls"`. A
loopback server, such as Proton Mail Bridge, is trusted by the certificate it first
presents. Trackie opens the inbox read-only and marks nothing read; its first watch
looks back 14 days. If letters leave your inbox before Trackie can see them, name a
folder that keeps them, as the server spells it: `folder = "All Mail"`.

A number counts where a carrier's own link names it, or where it has a carrier's
format and checksum and stands beside a word of shipping; one made of digits alone
counts only if the letter also names its carrier. Each becomes a proposal under
**proposed parcels** at the map's upper right: **Track** enters the parcel under the
description shown, **Dismiss** drops it, and neither number is proposed again. No
carrier is asked about a proposal before you track it. While a proposal waits, the
tray icon is lit: the parcel shows as a hole in an amber plate.

A proposal is described by its sender's name. Given `model = "/path/to/model.gguf"`,
with `llama-server` and `bwrap` on `PATH`, a local language model reads each such
letter and names the contents and the merchant instead. The model runs on the
processor, without network or files beyond itself, and only while it reads.
`cargo run --release -p trackie-engine --example mail-tryout -- 30 MODEL.gguf` prints
what a model makes of the last 30 days and leaves the book alone.

## Android

On a phone, **+** at the lower right adds a parcel, **?** opens the guide, and
**Check all parcels** checks every undelivered parcel now; Back closes the open
layer. Trackie reads UPS and USPS pages through the system WebView, offscreen,
and streams map tiles instead of cutting the world archive. It checks parcels
only while it is open. Build and install the development package with:

```sh
cargo apk build -p trackie --lib --release
adb install -r "$CARGO_TARGET_DIR/release/apk/Trackie.apk"
```

`cargo-apk` needs `ANDROID_HOME` and `ANDROID_NDK_ROOT`; the build also needs
`javac` for the WebView lens. Android packages are development artifacts; no
release channel carries them.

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

Use `./check.py verify` for source checks, `scripts/prove-runtime ARTIFACT_DIR`
for native X11 acceptance, and `scripts/prove-android` for the Android build. The native story uses geographic fixtures and a
separate registration process with recorded scan fixtures. It makes no live
tracking requests.
