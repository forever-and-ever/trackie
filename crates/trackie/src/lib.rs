mod bookkeeper;
mod canvas;
mod commands;
mod detail;
mod entry;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod presence;
mod symbol;
mod trace;

use std::time::Instant;

use anyhow::Result;
use brass_poolrooms::{
    chrome,
    water::{Frame, Surface, Wetness},
};
use crossbeam_channel::{Receiver, TryRecvError};
use egui::{Context, Rect, Ui};
use eternalist_apps::{
    Capabilities, CloseDisposition, Ingress, LivingWait, NativeApp, NativeWake, ProductIdentity,
    TraceGuard, WindowSpec,
    command_guide::{CommandGuide, GuideSurfaces},
    commands::{CommandDispatch, CommandStatus},
    egui_wgpu::{Renderer, wgpu},
};
use eternalist_cartography::{Archive, Basemap, Cut, Intaglio, Origin, Supply};
use trackie_contract::{PRODUCT_IDENTIFIER, PRODUCT_NAME};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use crate::presence::Presence;
use crate::{
    bookkeeper::{Bookkeeper, Projection},
    canvas::Canvas,
    commands::Edict,
    detail::Selection,
    entry::Entry,
};

const PRODUCT: ProductIdentity = ProductIdentity::declare(PRODUCT_IDENTIFIER, PRODUCT_NAME);

pub fn run() -> Result<()> {
    let trace = TraceGuard::arm()?;
    let ctx = Context::default();
    chrome::install(&ctx);
    let result = eternalist_apps::run_with(Ingress::Desktop, ctx, Tracker::raise);
    trace.flush();
    result
}

struct Tracker {
    canvas: Canvas,
    book: Bookkeeper,
    projection: Option<Projection>,
    worker_fault: Option<String>,
    selected: Option<Selection>,
    entry: Option<Entry>,
    guide: CommandGuide,
    removing: Option<i64>,
    checking: Option<(i64, Receiver<Result<()>>)>,
    /// What the open parcel's last check or removal could not do.
    parcel_fault: Option<String>,
    water: Surface,
    wait: LivingWait,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    presence: Option<Presence>,
    #[cfg(feature = "egui-test")]
    plots: usize,
}

impl Tracker {
    fn raise(ctx: &Context, _: &Ingress) -> Result<Self> {
        let paths = trackie_engine::paths()?;
        let wake = NativeWake::from_context(ctx);
        let book = Bookkeeper::raise(
            paths.data_dir().to_owned(),
            paths.cache_dir().to_owned(),
            wake.clone(),
        )?;
        let archive = Archive::cut(paths.data_dir().join("world-z6.pmtiles"), Cut::world(6)?);
        let origin = Origin::protomaps(paths.cache_dir().join("tiles"), 192 * 1024 * 1024, 10)?;
        let canvas = Canvas::new(Basemap::raise(
            ctx,
            Supply::layered(archive, origin),
            Intaglio,
            canvas::ENVELOPE,
        )?);
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        let presence = match Presence::raise(PRODUCT, wake) {
            Ok(presence) => Some(presence),
            Err(fault) => {
                eprintln!("could not start Trackie’s tray icon: {fault:#}");
                None
            }
        };
        Ok(Self {
            canvas,
            book,
            projection: None,
            worker_fault: None,
            selected: None,
            entry: None,
            guide: CommandGuide::default().with_surfaces(GuideSurfaces::KeyboardOnly),
            removing: None,
            checking: None,
            parcel_fault: None,
            water: Surface::new(Wetness::Wet),
            wait: LivingWait::default(),
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            presence,
            #[cfg(feature = "egui-test")]
            plots: 0,
        })
    }

    fn publish(&mut self) {
        if let Some((id, reply)) = self.checking.take() {
            match reply.try_recv() {
                Err(TryRecvError::Empty) => self.checking = Some((id, reply)),
                Ok(Err(fault)) if matches!(self.selected, Some(Selection::Parcel(open)) if open == id) =>
                {
                    self.parcel_fault = Some(format!("{fault:#}"));
                }
                _ => {}
            }
        }
        match self.book.next() {
            Some(Ok(projection)) => {
                if let Some(id) = self.removing {
                    if let Some((failed, fault)) = &projection.removal_fault
                        && *failed == id
                    {
                        self.removing = None;
                        self.parcel_fault = Some(fault.clone());
                    } else if !projection.tracks.iter().any(|track| track.parcel.id == id) {
                        self.removing = None;
                        self.selected = None;
                    }
                }
                self.worker_fault = None;
                self.projection = Some(projection);
                self.canvas.update_fit();
            }
            Some(Err(fault)) => {
                self.worker_fault = Some(format!("{fault:#}"));
                self.removing = None;
            }
            None => {}
        }
    }

    fn check(&mut self, id: i64) {
        self.parcel_fault = None;
        match self.book.check(id) {
            Ok(reply) => self.checking = Some((id, reply)),
            Err(error) => self.parcel_fault = Some(format!("{error:#}")),
        }
    }

    fn removal(&mut self, id: i64) {
        match self.book.remove(id) {
            Ok(()) => {
                self.parcel_fault = None;
                self.removing = Some(id);
            }
            Err(error) => self.parcel_fault = Some(format!("{error:#}")),
        }
    }
}

impl NativeApp for Tracker {
    const SINGLE_INSTANCE: bool = true;
    const PRODUCT: ProductIdentity = PRODUCT;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const WINDOW: WindowSpec = WindowSpec::new(PRODUCT_NAME, [1_200.0, 800.0]);

    fn draw(&mut self, ui: &mut Ui) {
        if self.entry.as_mut().is_some_and(Entry::settle) {
            self.entry = None;
        }
        self.publish();
        let guide_invoked = self.guide.take_shortcuts(ui.ctx());
        if !guide_invoked
            && !self.guide.is_open()
            && self.selected.is_none()
            && self.entry.is_none()
            && let Some(CommandDispatch::Invoke(edict)) =
                commands::canon().route(ui.ctx(), commands::CONTEXTS, |_| CommandStatus::Enabled)
        {
            match edict {
                Edict::AddParcel => self.entry = Some(Entry::open()),
                Edict::CheckAll => self.book.check_all(),
            }
        }

        let tracks = self
            .projection
            .as_ref()
            .map_or(&[][..], |set| set.tracks.as_slice());
        let notice = self.worker_fault.as_deref().or_else(|| {
            self.projection
                .as_ref()
                .and_then(|set| set.geocoding_fault.as_deref())
        });
        let canvas::Presentation { selected, plots } =
            self.canvas.draw(ui, tracks, &mut self.wait, notice);
        #[cfg(feature = "egui-test")]
        {
            self.plots = plots;
        }
        #[cfg(not(feature = "egui-test"))]
        let _ = plots;
        match &self.projection {
            Some(set) if set.tracks.is_empty() => commands::empty_hint(ui),
            Some(set) if set.due > 0 => commands::checking(ui, set.due),
            _ => {}
        }
        if self.entry.is_none()
            && !self.guide.is_open()
            && let Some(open) = selected
        {
            self.selected = Some(open);
            self.parcel_fault = None;
        }
        if let Some(selection) = &mut self.selected {
            match detail::draw(
                ui,
                tracks,
                selection,
                self.removing.is_some(),
                self.checking.as_ref().map(|(id, _)| *id),
                self.parcel_fault.as_deref(),
            ) {
                detail::Decision::Stay => {}
                detail::Decision::Close => self.selected = None,
                detail::Decision::Check(id) => self.check(id),
                detail::Decision::Remove(id) => self.removal(id),
            }
        }
        if let Some(entry) = &mut self.entry
            && entry.draw(ui, &self.book, &mut self.wait, !self.guide.is_open())
        {
            self.entry = None;
        }
        let map = commands::map_guide(ui.ctx());
        let (groups, status) = if self.entry.is_some() {
            (
                &[map, commands::ENTRY_GUIDE][..],
                CommandStatus::Disabled("The parcel entry is already open."),
            )
        } else if self.selected.is_some() {
            (
                &[map, commands::PARCEL_GUIDE][..],
                CommandStatus::Disabled("Close the parcel details first."),
            )
        } else {
            (&[map][..], CommandStatus::Enabled)
        };
        self.guide.show(
            ui.ctx(),
            commands::canon(),
            commands::CONTEXTS,
            commands::Context::label,
            |_| status,
            groups,
        );
        #[cfg(feature = "egui-test")]
        if let Some(rect) = self.guide.rect() {
            eternalist_apps::witness::anchor(ui, trackie_contract::GUIDE, rect);
        }
    }

    fn close_requested(&mut self) -> CloseDisposition {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        if self.presence.as_ref().is_some_and(Presence::available) {
            return CloseDisposition::HideOrExit;
        }
        CloseDisposition::Exit
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn take_reveal_request(&mut self) -> bool {
        self.presence.as_ref().is_some_and(Presence::reveal)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn exit_requested(&self) -> bool {
        self.presence.as_ref().is_some_and(Presence::quit)
    }

    fn service_deadline(&self, _: Instant) -> Option<Instant> {
        self.book
            .deadline()
            .into_iter()
            .chain(self.canvas.service_deadline())
            .min()
    }

    fn service_deadline_reached(&mut self, now: Instant) -> bool {
        self.book.tend(now);
        self.canvas.tend(now)
    }

    fn water(&mut self, ctx: &Context, pixels_per_point: f32, tooltip_rects: &[Rect]) -> Frame {
        self.wait.compose(ctx, &mut self.water);
        self.water.frame(ctx, pixels_per_point, tooltip_rects, None)
    }

    fn register_gpu(
        renderer: &mut Renderer,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        capabilities: Capabilities,
    ) {
        Basemap::install_gpu(
            &mut renderer.callback_resources,
            device,
            format,
            capabilities,
        );
    }

    #[cfg(feature = "egui-test")]
    type Observation = trackie_contract::Observation;

    #[cfg(feature = "egui-test")]
    fn observe(&self, _: bool) -> Self::Observation {
        trackie_contract::Observation {
            parcels: self.projection.as_ref().map_or(0, |set| set.tracks.len()),
            plots: self.plots,
            popup: self.selected.is_some(),
        }
    }
}
