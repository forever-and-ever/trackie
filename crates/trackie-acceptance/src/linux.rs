use pmtiles::TileId;
use std::env::{args_os, current_exe};
use std::fs::write;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use egui_tester::{AppCommand, Button, Key, PixelRegion, Probe, Testbed, WindowQuery, X11Session};
use pmtiles::{Compression, PmTilesWriter, TileCoord, TileType};
use tempfile::tempdir;
use trackie_contract::{
    ADD_FAULT, ADD_NUMBER, EMPTY_HINT, GUIDE, Observation, POPUP, PRODUCT_NAME, REMOVE, pin,
};
use trackie_engine::{Book, Failure, History, Provider, Scan, Sources, TrackingNumber, register};
use zip::{ZipWriter, write::SimpleFileOptions};

const FIRST: &str = "1Z999AA10123456784";
const SECOND: &str = "1Z5R89390357567127";
const DATA: &str = "xdg/data/trackie";
const STORE: &str = "xdg/data/trackie/parcels.sqlite3";
const WAIT: Duration = Duration::from_secs(12);
const BOOT: Duration = Duration::from_secs(35);

pub fn run() -> Result<()> {
    let mut args = args_os().skip(1);
    let first = args
        .next()
        .context("usage: trackie-acceptance PATH_TO_GUI [ARTIFACT_DIRECTORY]")?;
    if first == "--register-fixture" {
        let number = args.next().context("fixture number required")?;
        return register(
            number.to_str().context("fixture number must be text")?,
            &Sources::new(&[&Fixture]),
        );
    }
    let binary = PathBuf::from(first).canonicalize()?;
    let artifacts = args.next().map(PathBuf::from);
    ensure!(args.next().is_none(), "unexpected acceptance argument");
    let mut builder = Testbed::builder();
    if let Some(artifacts) = &artifacts {
        builder = builder.failure_artifacts(artifacts);
    }
    builder.run(|testbed| {
        story(testbed, &binary, artifacts.as_deref()).map_err(|error| egui_tester::Error::Verdict {
            detail: format!("{error:#}"),
        })
    })?;
    Ok(())
}

fn story(testbed: &Testbed, binary: &Path, artifacts: Option<&Path>) -> Result<()> {
    seed_geography(testbed)?;
    let app = testbed.launch(AppCommand::new(binary).witness("probes/trackie-start.jsonl"))?;
    let session = testbed.x11_session(&app, WindowQuery::title_exact(PRODUCT_NAME), BOOT)?;
    session.focus()?;
    let mut probe: Probe<Observation> = app.witness()?.typed();
    probe.wait_surface_presented(&app, BOOT)?;
    verify_commands(testbed, &app, &session, &mut probe, artifacts)?;

    register_fixture(testbed, FIRST)?;
    probe.wait(&app, BOOT, "initial parcel on map", |frame| {
        frame.state.pins == 1
    })?;
    let first_id = assert_book(testbed, &[FIRST])?[0];
    let first_pin = probe.wait_anchor(&app, &pin(first_id), WAIT)?;
    require_pin_pixels(&session.capture()?, PixelRegion::anchor(&first_pin))?;

    register_fixture(testbed, SECOND)?;
    probe.wait(&app, WAIT, "second parcel on running map", |frame| {
        frame.state.pins == 2
    })?;
    let second_id = assert_book(testbed, &[FIRST, SECOND])?[1];
    let second_pin = probe.wait_anchor(&app, &pin(second_id), WAIT)?;
    let canvas = session.capture()?;
    require_pin_pixels(&canvas, PixelRegion::anchor(&second_pin))?;
    let (x, y) = second_pin.center();
    let _ = session.click(x, y, Button::Primary)?;
    let title = settled_anchor(&mut probe, &app, POPUP)?;
    let popup =
        session.wait_changed_region(&canvas, PixelRegion::anchor(&title), 0.25, 22, WAIT)?;
    if let Some(artifacts) = artifacts {
        canvas.save_png(artifacts.join("parcels.png"))?;
        popup.save_png(artifacts.join("parcel-details.png"))?;
    }
    let _ = session.key(Key::Escape)?;
    probe.wait(&app, WAIT, "dismissed parcel details", |frame| {
        !frame.state.popup
    })?;
    let _ = session.close()?;
    let exit = app.wait(WAIT)?;
    ensure!(exit.success(), "Trackie did not close normally: {exit:#?}");
    app.terminate()?;

    let restart =
        testbed.launch(AppCommand::new(binary).witness("probes/trackie-restart.jsonl"))?;
    let session = testbed.x11_session(&restart, WindowQuery::title_exact(PRODUCT_NAME), BOOT)?;
    session.focus()?;
    let mut probe: Probe<Observation> = restart.witness()?.typed();
    let second_target = pin(second_id);
    probe.wait_anchor(&restart, &second_target, BOOT)?;
    // The first presented witness can reach us before X11 shows its pixels.
    let second_pin = settled_anchor(&mut probe, &restart, &second_target)?;
    require_pin_pixels(&session.capture()?, PixelRegion::anchor(&second_pin))?;
    let (x, y) = second_pin.center();
    let _ = session.click(x, y, Button::Primary)?;
    let remove = settled_anchor(&mut probe, &restart, REMOVE)?;
    let (x, y) = remove.center();
    let _ = session.click(x, y, Button::Primary)?;
    probe.wait(&restart, WAIT, "removed parcel disappeared", |frame| {
        frame.state.parcels == 1 && !frame.state.popup
    })?;
    assert_book(testbed, &[FIRST])?;
    restart.terminate()?;
    Ok(())
}

fn verify_commands(
    testbed: &Testbed,
    app: &egui_tester::Application<'_>,
    session: &X11Session<'_, '_>,
    probe: &mut Probe<Observation>,
    artifacts: Option<&Path>,
) -> Result<()> {
    let hint = settled_anchor(probe, app, EMPTY_HINT)?;
    let empty = session.capture()?;
    require_label_pixels(&empty, PixelRegion::anchor(&hint))?;

    let _ = session.key(Key::Character('a'))?;
    probe.wait_focus(app, ADD_NUMBER, WAIT)?;
    let field = settled_anchor(probe, app, ADD_NUMBER)?;
    let entry = session.wait_changed_region(&empty, PixelRegion::anchor(&field), 0.25, 22, WAIT)?;
    let _ = session.type_text("AAAA")?;
    let _ = session.key(Key::Return)?;
    let fault = settled_anchor(probe, app, ADD_FAULT)?;
    let refusal = session.capture()?;
    require_label_pixels(&refusal, PixelRegion::anchor(&fault))?;
    assert_book(testbed, &[])?;

    let _ = session.key(Key::Escape)?;
    probe.wait(app, WAIT, "parcel entry closed", |frame| {
        frame.anchor(ADD_NUMBER).is_none()
    })?;
    let _ = session.key(Key::Character('?'))?;
    let card = settled_anchor(probe, app, GUIDE)?;
    let guide = session.wait_changed_region(&empty, PixelRegion::anchor(&card), 0.25, 22, WAIT)?;
    let _ = session.key(Key::Escape)?;
    probe.wait(app, WAIT, "command guide closed", |frame| {
        frame.anchor(GUIDE).is_none()
    })?;

    if let Some(artifacts) = artifacts {
        empty.save_png(artifacts.join("empty.png"))?;
        entry.save_png(artifacts.join("add-parcel.png"))?;
        refusal.save_png(artifacts.join("add-refusal.png"))?;
        guide.save_png(artifacts.join("command-guide.png"))?;
    }
    Ok(())
}

fn require_label_pixels(frame: &egui_tester::Frame, region: PixelRegion) -> Result<()> {
    let crop = frame.crop(region)?;
    let light = crop
        .rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|rgb| rgb[0] >= 128 && rgb[1] >= 106 && rgb[2] >= 90)
        .count();
    ensure!(light >= 25, "no rendered label in its target region");
    Ok(())
}

fn settled_anchor(
    probe: &mut Probe<Observation>,
    app: &egui_tester::Application<'_>,
    target: &str,
) -> Result<egui_tester::Anchor> {
    let presented = probe.wait_stable(app, WAIT, Duration::from_millis(150), target, |frame| {
        frame.anchor(target).map(|anchor| anchor.rect)
    })?;
    presented
        .anchor(target)
        .cloned()
        .context("stable target absent")
}

fn register_fixture(testbed: &Testbed, number: &str) -> Result<()> {
    let command = AppCommand::new(current_exe()?).args(["--register-fixture", number]);
    let added = testbed.launch(command)?;
    let exit = added.wait(WAIT)?;
    ensure!(exit.success(), "fixture registration failed: {exit:#?}");
    added.terminate()?;
    Ok(())
}

fn assert_book(testbed: &Testbed, expected: &[&str]) -> Result<Vec<i64>> {
    // Copy the database through the confined oracle rather than following a guest path.
    let copy = tempdir()?;
    write(
        copy.path().join("parcels.sqlite3"),
        testbed.read_private(STORE)?,
    )?;
    let parcels = Book::open(copy.path())?.parcels()?;
    let numbers: Vec<_> = parcels
        .iter()
        .map(|parcel| parcel.number.as_str())
        .collect();
    ensure!(
        numbers == expected && parcels.iter().all(|parcel| parcel.history.is_some()),
        "database did not contain the expected parcels with history: {numbers:?}"
    );
    Ok(parcels.iter().map(|parcel| parcel.id).collect())
}

fn require_pin_pixels(frame: &egui_tester::Frame, region: PixelRegion) -> Result<()> {
    let crop = frame.crop(region)?;
    let varied = crop
        .rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|rgb| {
            rgb[0]
                .max(rgb[1])
                .max(rgb[2])
                .saturating_sub(rgb[0].min(rgb[1]).min(rgb[2]))
                >= 20
        })
        .count();
    ensure!(varied >= 10, "no rendered marker in its target region");
    Ok(())
}

fn seed_geography(testbed: &Testbed) -> Result<()> {
    let mut map = Cursor::new(Vec::new());
    let mut writer = PmTilesWriter::new(TileType::Mvt)
        .tile_compression(Compression::None)
        .min_zoom(0)
        .max_zoom(10)
        .create(&mut map)?;
    // Cover the initial world view and the fixture cities at every admitted detail.
    let mut tiles = Vec::new();
    for zoom in 0..=10 {
        let side = 1_u32 << zoom;
        let (x, y) = if zoom <= 4 {
            (0..side, 0..side)
        } else {
            (
                side * 21 / 100..side * 27 / 100 + 1,
                side * 38 / 100..side * 43 / 100 + 1,
            )
        };
        for row in y {
            for column in x.clone() {
                tiles.push(TileCoord::new(zoom, column, row)?);
            }
        }
    }
    tiles.sort_unstable_by_key(|tile| TileId::from(*tile));
    for tile in tiles {
        writer.add_raw_tile(tile, include_bytes!("../fixtures/earth.mvt"))?;
    }
    writer.finalize()?;
    testbed.create_private_dir(DATA)?;
    testbed.write_private(format!("{DATA}/world-z6.pmtiles"), map.into_inner())?;

    let mut places = ZipWriter::new(Cursor::new(Vec::new()));
    places.start_file("cities500.txt", SimpleFileOptions::default())?;
    places.write_all(b"1\tLongview\tLongview\t\t32.5007\t-94.7405\tP\tPPLA2\tUS\t\tTX\n2\tHouston\tHouston\t\t29.7633\t-95.3633\tP\tPPLA2\tUS\t\tTX\n3\tShreveport\tShreveport\t\t32.5252\t-93.7502\tP\tPPLA2\tUS\t\tLA\n")?;
    testbed.create_private_dir("xdg/cache/trackie")?;
    testbed.write_private(
        "xdg/cache/trackie/cities500.zip",
        places.finish()?.into_inner(),
    )?;
    Ok(())
}

struct Fixture;

impl Provider for Fixture {
    fn lookup(&self, number: &TrackingNumber) -> Result<History, Failure> {
        let (from, to) = match number.as_str() {
            FIRST => ("Houston, TX, United States", "Longview, TX, United States"),
            SECOND => (
                "Longview, TX, United States",
                "Shreveport, LA, United States",
            ),
            _ => return Err(anyhow::anyhow!("no recorded scans for {number}").into()),
        };
        Ok(history(number, from, to)?)
    }
}

fn history(number: &TrackingNumber, from: &str, to: &str) -> Result<History> {
    let event = |when: &str, description: &str, place: &str| -> Result<Scan> {
        Ok(Scan {
            when: when.parse()?,
            description: description.to_owned(),
            place: Some(place.to_owned()),
        })
    };
    Ok(History {
        source: "PackageRadar".to_owned(),
        source_url: format!("https://packageradar.com/courier/ups/tracking/{number}"),
        status: "The package was delivered.".to_owned(),
        detail: None,
        delivered: true,
        scans: vec![
            event("2025-12-05T08:30:00", "Package in transit", from)?,
            event("2025-12-05T10:29:00", "Package delivered", to)?,
        ],
    })
}
