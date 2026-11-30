trackie: parcel history and its map; carrier detection and tracking shared by both frontends

## gate
- `scripts/prove-runtime` for the hermetic native X11 story
- `./check.py check` after edits; `./check.py verify` for the non-mutating gate

## invariants
- PackageRadar refusals pause requests across processes; the Book reserves attempts before network I/O
- Leave unresolved scans in history; never substitute a guessed location
