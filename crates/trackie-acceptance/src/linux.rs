use pmtiles::TileId;
use std::env::{args_os, current_exe};
use std::fs::write;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use egui_tester::{
    AppCommand, Application, Button, Key, PixelRegion, Probe, Testbed, WindowQuery, X11Session,
};
use jiff::Timestamp;
use pmtiles::{Compression, PmTilesWriter, TileCoord, TileType};
use tempfile::tempdir;
use trackie_contract::{
    ADD_FAULT, ADD_NUMBER, ARCHIVE, ARCHIVED, EMPTY_HINT, GUIDE, Observation, POPUP, PRODUCT_NAME,
    PROPOSALS, REMOVE, destination, expected, first_stop, plot, proposal,
};
use trackie_engine::{
    Book, Carrier, Expected, Failure, History, Proposal, Provider, Scan, Sources, TrackingNumber,
    When, paths, register,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const FIRST: &str = "1Z999AA10123456784";
const SECOND: &str = "1Z5R89390357567127";
/// A parcel of a carrier whose page Trackie reads through no browser.
const THIRD: &str = "986578788855";
const LABEL: &str = "Bamboo flute";
const DATA: &str = "xdg/data/trackie";
const STORE: &str = "xdg/data/trackie/parcels.sqlite3";
const WAIT: Duration = Duration::from_secs(12);
const BOOT: Duration = Duration::from_secs(35);
const RIVAL: &str = "Trackie focus fixture";

pub fn run() -> Result<()> {
    let mut args = args_os().skip(1);
    let first = args
        .next()
        .context("usage: trackie-acceptance PATH_TO_GUI [ARTIFACT_DIRECTORY]")?;
    if first == "--register-fixture" {
        let number = args.next().context("fixture number required")?;
        return register(
            number.to_str().context("fixture number must be text")?,
            None,
            &Sources::new(&[&Fixture]),
        );
    }
    if first == "--propose-fixture" {
        // What the mail watch writes on sighting a number, without a mailbox.
        let proposed = Book::open(paths()?.data_dir())?.propose(&Proposal {
            number: TrackingNumber::parse(THIRD)?,
            carrier: Carrier {
                name: "FedEx".to_owned(),
                tracking_url: None,
            },
            description: Some(LABEL.to_owned()),
            sender: "Hollow Reed Instruments".to_owned(),
            sent: Timestamp::UNIX_EPOCH,
        })?;
        ensure!(proposed, "the fixture proposal was not news to the book");
        return Ok(());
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
    testbed.write_private("record-link", b"printf '%s\n' \"$1\" >/test/tracking-url\n")?;
    testbed.write_private("tracking-url", b"")?;
    let app = testbed.launch(
        AppCommand::new(binary)
            .env("BROWSER", "/bin/sh /test/record-link %s")
            .witness("probes/trackie-start.jsonl"),
    )?;
    let session = testbed.x11_session(&app, WindowQuery::title_exact(PRODUCT_NAME), BOOT)?;
    session.focus()?;
    let mut probe: Probe<Observation> = app.witness()?.typed();
    probe.wait_surface_presented(&app, BOOT)?;
    verify_commands(testbed, &app, &session, &mut probe, artifacts)?;

    register_fixture(testbed, FIRST)?;
    probe.wait(&app, BOOT, "initial parcel on map", |frame| {
        frame.state.plots == 1
    })?;
    let first_id = assert_book(testbed, &[FIRST])?[0];
    let first_plot = settled_anchor(&mut probe, &app, &plot(first_id))?;
    require_plot_pixels(&session.capture()?, PixelRegion::anchor(&first_plot))?;

    register_fixture(testbed, SECOND)?;
    probe.wait(&app, WAIT, "second parcel on running map", |frame| {
        frame.state.plots == 2
    })?;
    let second_id = assert_book(testbed, &[FIRST, SECOND])?[1];
    let second_plot = settled_anchor(&mut probe, &app, &plot(second_id))?;
    let canvas = session.capture()?;
    require_plot_pixels(&canvas, PixelRegion::anchor(&second_plot))?;
    let departed = settled_anchor(&mut probe, &app, &first_stop(second_id))?;
    let arrival = settled_anchor(&mut probe, &app, &destination(second_id))?;
    let drifted = verify_trail(&session, &canvas, &second_plot, &departed, &arrival)?;
    let estimate = settled_anchor(&mut probe, &app, &expected(second_id))?;
    let plate = drifted
        .crop(PixelRegion::anchor(&estimate))?
        .rgba()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|rgb| rgb[..3].iter().all(|&channel| channel <= 24))
        .count();
    ensure!(plate >= 200, "no plate carrying the expected arrival");
    if let Some(artifacts) = artifacts {
        canvas.save_png(artifacts.join("parcels.png"))?;
        drifted.save_png(artifacts.join("parcels-drift.png"))?;
    }
    verify_tracking_label(
        testbed, &app, &session, &mut probe, &drifted, first_id, artifacts,
    )?;
    let (x, y) = second_plot.center();
    let _ = session.click(x, y, Button::Primary)?;
    let title = settled_anchor(&mut probe, &app, POPUP)?;
    let popup =
        session.wait_changed_region(&canvas, PixelRegion::anchor(&title), 0.25, 22, WAIT)?;
    if let Some(artifacts) = artifacts {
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

    let tray_manager = launch_tray(testbed)?;
    let restart =
        testbed.launch(AppCommand::new(binary).witness("probes/trackie-restart.jsonl"))?;
    let session = testbed.x11_session(&restart, WindowQuery::title_exact(PRODUCT_NAME), BOOT)?;
    session.focus()?;
    let mut probe: Probe<Observation> = restart.witness()?.typed();
    let second_target = plot(second_id);
    probe.wait_anchor(&restart, &second_target, BOOT)?;
    // The first presented witness can reach us before X11 shows its pixels.
    let second_plot = settled_anchor(&mut probe, &restart, &second_target)?;
    require_plot_pixels(&session.capture()?, PixelRegion::anchor(&second_plot))?;
    let (x, y) = second_plot.center();
    let _ = session.click(x, y, Button::Primary)?;
    let remove = settled_anchor(&mut probe, &restart, REMOVE)?;
    let (x, y) = remove.center();
    let _ = session.click(x, y, Button::Primary)?;
    probe.wait(&restart, WAIT, "removed parcel disappeared", |frame| {
        frame.state.parcels == 1 && !frame.state.popup
    })?;
    assert_book(testbed, &[FIRST])?;
    verify_activation(
        testbed, binary, &restart, &session, &mut probe, first_id, artifacts,
    )?;
    verify_proposal(testbed, &restart, &session, &mut probe, artifacts)?;
    verify_archive(&restart, &session, &mut probe, artifacts)?;
    restart.terminate()?;
    tray_manager.terminate()?;
    Ok(())
}

/// A proposal lights the tray's lamp and reaches the map's tools; tracking it enters its
/// parcel as described and rests the lamp.
fn verify_proposal(
    testbed: &Testbed,
    app: &Application<'_>,
    session: &X11Session<'_, '_>,
    probe: &mut Probe<Observation>,
    artifacts: Option<&Path>,
) -> Result<()> {
    let x11 = testbed.x11()?;
    let tray = x11.wait_window_query(app, WindowQuery::title_exact("Trackie tray"), WAIT)?;
    let resting = x11.capture(&tray)?;
    let proposed = testbed.launch(AppCommand::new(current_exe()?).arg("--propose-fixture"))?;
    let exit = proposed.wait(WAIT)?;
    ensure!(exit.success(), "fixture proposal failed: {exit:#?}");
    proposed.terminate()?;
    let (x, y) = settled_anchor(probe, app, PROPOSALS)?.center();
    let _ = session.click(x, y, Button::Primary)?;
    let track = settled_anchor(probe, app, &proposal(THIRD))?;
    let lit = x11.capture(&tray)?;
    ensure!(
        lit.difference(&resting, 8)? > 0.25,
        "the tray's lamp did not light for the proposal"
    );
    if let Some(artifacts) = artifacts {
        session
            .capture()?
            .save_png(artifacts.join("proposals.png"))?;
        resting.save_png(artifacts.join("tray-resting.png"))?;
        lit.save_png(artifacts.join("tray-lit.png"))?;
    }
    let (x, y) = track.center();
    let _ = session.click(x, y, Button::Primary)?;
    probe.wait(app, WAIT, "tracked proposal became a parcel", |frame| {
        frame.state.parcels == 2 && frame.anchor(PROPOSALS).is_none()
    })?;
    app.wait_until(WAIT, "the tray's lamp to rest", || {
        Ok(x11.capture(&tray)?.difference(&resting, 8)? == 0.0)
    })?;
    let copy = tempdir()?;
    write(
        copy.path().join("parcels.sqlite3"),
        testbed.read_private(STORE)?,
    )?;
    let book = Book::open(copy.path())?;
    let described: Vec<_> = book
        .parcels()?
        .into_iter()
        .filter(|parcel| parcel.number.as_str() == THIRD)
        .map(|parcel| parcel.description)
        .collect();
    ensure!(
        described == [Some(LABEL.to_owned())] && book.proposals()?.is_empty(),
        "the tracked proposal did not settle into one described parcel: {described:?}"
    );
    Ok(())
}

/// Archiving takes the delivered parcel off the map and leaves its details within reach.
fn verify_archive(
    app: &Application<'_>,
    session: &X11Session<'_, '_>,
    probe: &mut Probe<Observation>,
    artifacts: Option<&Path>,
) -> Result<()> {
    let (x, y) = settled_anchor(probe, app, ARCHIVE)?.center();
    let _ = session.click(x, y, Button::Primary)?;
    probe.wait(app, WAIT, "the delivered parcel left the map", |frame| {
        frame.state.parcels == 1 && frame.anchor(ARCHIVE).is_none()
    })?;
    let (x, y) = settled_anchor(probe, app, ARCHIVED)?.center();
    let _ = session.click(x, y, Button::Primary)?;
    let _ = settled_anchor(probe, app, POPUP)?;
    if let Some(artifacts) = artifacts {
        session
            .capture()?
            .save_png(artifacts.join("archived.png"))?;
    }
    let _ = session.key(Key::Escape)?;
    probe.wait(app, WAIT, "dismissed the archived parcel", |frame| {
        !frame.state.popup
    })?;
    Ok(())
}

fn verify_tracking_label(
    testbed: &Testbed,
    app: &Application<'_>,
    session: &X11Session<'_, '_>,
    probe: &mut Probe<Observation>,
    unlabelled: &egui_tester::Frame,
    parcel: i64,
    artifacts: Option<&Path>,
) -> Result<()> {
    let target = trackie_contract::tracking_label(parcel);
    let _ = session.key_down(Key::Alt)?;
    let label = settled_anchor(probe, app, &target)?;
    let region = PixelRegion::anchor(&label);
    let labelled = session.wait_changed_region(unlabelled, region, 0.08, 30, WAIT)?;
    if let Some(artifacts) = artifacts {
        labelled.save_png(artifacts.join("tracking-labels.png"))?;
    }

    let plot = plot(parcel);
    let location = settled_anchor(probe, app, &plot)?.center();
    let (x, y) = label.center();
    let click = session.click(x, y, Button::Primary)?;
    let url = format!("https://wwwapps.ups.com/WebTracking/track?track=yes&trackNums={FIRST}\n");
    app.wait_until(WAIT, "carrier URL passed to the browser opener", || {
        Ok(testbed.read_private_to_string("tracking-url")? == url)
    })?;
    let after = probe.wait(
        app,
        WAIT,
        "map presented after the tracking link click",
        |frame| frame.begun_ns >= click.completed_ns(),
    )?;
    ensure!(!after.state.popup, "tracking link opened parcel details");
    ensure!(
        after
            .anchor(&plot)
            .is_some_and(|anchor| anchor.center() == location),
        "tracking link panned the map"
    );

    let release = session.key_up(Key::Alt)?;
    probe.wait(
        app,
        WAIT,
        "tracking number hidden when Alt is released",
        |frame| frame.begun_ns >= release.triggered_ns() && frame.anchor(&target).is_none(),
    )?;
    let cleared = session.wait_changed_region(&labelled, region, 0.08, 30, WAIT)?;
    ensure!(
        cleared.difference_region(unlabelled, region, 30)? < 0.05,
        "tracking number did not clear from the map",
    );
    Ok(())
}

fn launch_tray(testbed: &Testbed) -> Result<Application<'_>> {
    testbed.write_private(
        "tray.i3",
        b"font pango:monospace 8\n\
          focus_follows_mouse no\n\
          bar {\n\
              tray_output screen\n\
          }\n",
    )?;
    let manager = testbed.launch(AppCommand::new("/usr/bin/i3").args(["-c", "/test/tray.i3"]))?;
    let x11 = testbed.x11()?;
    manager.wait_until(WAIT, "i3bar to claim the tray", || {
        Ok(x11.find_window("i3bar")?.is_some())
    })?;
    Ok(manager)
}

fn verify_activation(
    testbed: &Testbed,
    binary: &Path,
    app: &Application<'_>,
    session: &X11Session<'_, '_>,
    probe: &mut Probe<Observation>,
    parcel: i64,
    artifacts: Option<&Path>,
) -> Result<()> {
    let x11 = testbed.x11()?;
    let trackie = WindowQuery::title_exact(PRODUCT_NAME);
    let primary = session.window();
    x11.wait_window_query(app, WindowQuery::title_exact("Trackie tray"), WAIT)?;

    let rival = testbed.launch(AppCommand::new("/usr/bin/xmessage").args([
        "-title",
        RIVAL,
        "Other window",
    ]))?;
    let other = x11.wait_window_query(&rival, WindowQuery::title_exact(RIVAL), WAIT)?;
    x11.focus(&other)?;
    relaunch(testbed, binary, "visible")?;
    app.wait_until(WAIT, "Trackie to regain native focus", || {
        Ok(active_window(testbed)? == primary.id())
    })?;
    ensure!(
        x11.find_windows(&trackie)? == [primary.clone()],
        "the visible relaunch did not leave exactly the original Trackie window"
    );
    rival.terminate()?;

    let _ = session.close()?;
    app.wait_until(WAIT, "Trackie to conceal to the tray", || {
        Ok(x11.find_windows(&trackie)?.is_empty())
    })?;

    // The fixture parcel already has fresh history, so the real CLI needs no network.
    let cli = testbed.launch(AppCommand::new(binary.with_file_name("trackie-add")).arg(FIRST))?;
    let exit = cli.wait(WAIT)?;
    ensure!(
        exit.success(),
        "trackie-add failed while the GUI ran: {exit:#?}"
    );
    cli.terminate()?;
    assert_book(testbed, &[FIRST])?;
    ensure!(
        x11.find_windows(&trackie)?.is_empty(),
        "trackie-add unexpectedly revealed the window"
    );

    probe.read()?;
    relaunch(testbed, binary, "concealed")?;
    x11.wait_window_query(app, trackie.clone(), WAIT)?;
    ensure!(
        x11.find_windows(&trackie)? == [primary.clone()],
        "relaunch did not restore exactly the original window from the tray"
    );
    probe.wait_fresh(app, WAIT)?;
    let marker = settled_anchor(probe, app, &plot(parcel))?;
    let restored = session.capture()?;
    require_plot_pixels(&restored, PixelRegion::anchor(&marker))?;
    if let Some(artifacts) = artifacts {
        restored.save_png(artifacts.join("relaunch-restored.png"))?;
    }
    Ok(())
}

fn relaunch(testbed: &Testbed, binary: &Path, stage: &str) -> Result<()> {
    let secondary = testbed.launch(
        AppCommand::new(binary).witness(format!("probes/trackie-relaunch-{stage}.jsonl")),
    )?;
    let exit = secondary.wait(WAIT)?;
    ensure!(
        exit.success() && exit.stdout.is_empty() && exit.stderr.is_empty(),
        "{stage} relaunch did not exit quietly: {exit:#?}"
    );
    let witness = secondary
        .witness_path()
        .context("relaunch witness not configured")?;
    ensure!(
        !witness.try_exists()?,
        "{stage} relaunch opened a rival witness"
    );
    secondary.terminate()?;
    Ok(())
}

fn active_window(testbed: &Testbed) -> egui_tester::Result<u32> {
    let xprop =
        testbed.launch(AppCommand::new("/usr/bin/xprop").args(["-root", "_NET_ACTIVE_WINDOW"]))?;
    let exit = xprop.wait(WAIT)?;
    xprop.terminate()?;
    let id = exit
        .stdout
        .split_whitespace()
        .next_back()
        .and_then(|word| word.strip_prefix("0x"));
    if exit.success()
        && let Some(id) = id
        && let Ok(id) = u32::from_str_radix(id, 16)
    {
        return Ok(id);
    }
    Err(egui_tester::Error::Verdict {
        detail: format!("could not read the active X11 window: {exit:#?}"),
    })
}

fn verify_commands(
    testbed: &Testbed,
    app: &Application<'_>,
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
    app: &Application<'_>,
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

fn require_plot_pixels(frame: &egui_tester::Frame, region: PixelRegion) -> Result<()> {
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

fn verify_trail(
    session: &X11Session<'_, '_>,
    canvas: &egui_tester::Frame,
    plot: &egui_tester::Anchor,
    stop: &egui_tester::Anchor,
    arrival: &egui_tester::Anchor,
) -> Result<egui_tester::Frame> {
    let ink = |frame: &egui_tester::Frame, region, contrast| -> Result<usize> {
        Ok(frame
            .crop(region)?
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            // The paper is grey, so any colour is a trace's.
            .filter(|rgb| {
                let (low, high) = rgb[..3]
                    .iter()
                    .fold((u8::MAX, u8::MIN), |(low, high), &channel| {
                        (low.min(channel), high.max(channel))
                    });
                high - low >= contrast
            })
            .count())
    };
    ensure!(
        ink(canvas, PixelRegion::anchor(stop), 55)? >= 28,
        "no mark at the past stop"
    );
    ensure!(
        ink(canvas, PixelRegion::anchor(arrival), 16)? >= 9,
        "no mark at the destination"
    );

    let (x, y) = arrival.center();
    let (plot_x, plot_y) = plot.center();
    let mid_x = i32::midpoint(i32::from(x), i32::from(plot_x));
    let mid_y = i32::midpoint(i32::from(y), i32::from(plot_y));
    let route = PixelRegion::new(mid_x - 20, mid_y - 10, mid_x + 20, mid_y + 24);
    ensure!(
        ink(canvas, route, 16)? >= 10,
        "no ink between the parcel and its destination"
    );
    let drifted = session.wait_changed_region(canvas, route, 0.008, 18, WAIT)?;
    ensure!(
        ink(&drifted, route, 16)? >= 10,
        "the inbound line disappeared instead of drifting"
    );
    Ok(drifted)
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
    places.write_all(
        b"\
        1\tLongview\tLongview\t\t32.5007\t-94.7405\tP\tPPLA2\tUS\t\tTX\n\
        2\tHouston\tHouston\t\t29.7633\t-95.3633\tP\tPPLA2\tUS\t\tTX\n\
        3\tShreveport\tShreveport\t\t32.5252\t-93.7502\tP\tPPLA2\tUS\t\tLA\n\
        4\tLufkin\tLufkin\t\t31.3382\t-94.7291\tP\tPPLA2\tUS\t\tTX\n\
        5\tMonroe\tMonroe\t\t32.5093\t-92.1193\tP\tPPLA2\tUS\t\tLA\n",
    )?;
    testbed.create_private_dir("xdg/cache/trackie")?;
    testbed.write_private(
        "xdg/cache/trackie/cities500.zip",
        places.finish()?.into_inner(),
    )?;
    Ok(())
}

struct Fixture;

impl Provider for Fixture {
    fn source(&self, _: &Carrier) -> Option<&'static str> {
        Some("PackageRadar")
    }

    fn lookup(&self, number: &TrackingNumber, _: &Carrier) -> Result<History, Failure> {
        let (from, to, destination) = match number.as_str() {
            FIRST => (
                "Houston, TX, United States",
                "Longview, TX, United States",
                None,
            ),
            SECOND => (
                "Lufkin, TX, United States",
                "Shreveport, LA, United States",
                Some("Monroe, LA, United States"),
            ),
            _ => return Err(anyhow::anyhow!("no recorded scans for {number}").into()),
        };
        Ok(history(number, from, to, destination)?)
    }
}

fn history(
    number: &TrackingNumber,
    from: &str,
    to: &str,
    destination: Option<&str>,
) -> Result<History> {
    let delivered = destination.is_none();
    let latest = if delivered {
        "Package delivered"
    } else {
        "Package in transit"
    };
    let event = |when: &str, description: &str, place: &str| -> Result<Scan> {
        Ok(Scan {
            when: Some(When::Moment(when.parse()?)),
            description: description.to_owned(),
            place: Some(place.to_owned()),
        })
    };
    Ok(History {
        source: "PackageRadar".to_owned(),
        source_url: format!("https://packageradar.com/courier/ups/tracking/{number}"),
        status: latest.to_owned(),
        delivered,
        expected: destination
            .map(|_| -> Result<_> {
                Ok(Expected {
                    day: "2025-12-06".parse()?,
                    window: Some("6:00 P.M. - 8:00 P.M.".to_owned()),
                })
            })
            .transpose()?,
        destination: destination.map(str::to_owned),
        scans: vec![
            event("2025-12-05T08:30:00", "Package in transit", from)?,
            event("2025-12-05T10:29:00", latest, to)?,
        ],
    })
}
