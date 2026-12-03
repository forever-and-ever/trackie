trackie: parcel history and its map; carrier detection and tracking shared by both frontends

## gate
- `scripts/prove-runtime` for the hermetic native X11 story
- `./check.py check` after edits; `./check.py verify` for the non-mutating gate

## invariants
- A source's refusal pauses requests to that source alone, across processes; the Book reserves attempts before network I/O
- Periscope stays the gentlest client: no retries beyond three USPS navigations, no challenge solving, no added disguise; tests never contact a carrier
- Leave unresolved scans in history; never substitute a guessed location

## terms
- source: party asked for a parcel's scans: PackageRadar, UPS, USPS
- Periscope: provider reading the UPS and USPS tracking pages through a private browser; ≠ Radar, the PackageRadar client
