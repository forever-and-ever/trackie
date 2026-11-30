# Trackie

Track parcels with trackie-add <number>. Trackie identifies the carrier locally
and sends the number to PackageRadar to obtain scans. It checks undelivered
parcels no more than once per four hours while the window runs.

The parcel book lives in $XDG_DATA_HOME/trackie/parcels.sqlite3. It is not
removed when uninstalling. The GeoNames place archive is disposable and lives
in $XDG_CACHE_HOME/trackie.

Carrier patterns, checksums, and links come from
[Tracking Number Data](https://github.com/jkeen/tracking_number_data) (MIT).
Place coordinates come from [GeoNames](https://www.geonames.org/) under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
The bundled country and region tables retain the name and code columns of
GeoNames' countryInfo.txt and admin1CodesASCII.txt. Trackie downloads
cities500.zip, about 14 MB, when it first needs to place a scan.
