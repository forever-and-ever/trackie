use std::sync::OnceLock;

use brass_poolrooms::chrome;
use egui::{Align2, Area, Frame, Id, Order, Ui, vec2};
use eternalist_apps::{
    command_guide::{GuideGesture, GuideGroup},
    commands::{CommandCanon, CommandScope, CommandSpec, Shortcut, ShortcutKey, ShortcutModifiers},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edict {
    AddParcel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Context {
    Parcels,
}

impl Context {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Parcels => "PARCELS",
        }
    }
}

pub const CONTEXTS: &[Context] = &[Context::Parcels];

const ADD: [Shortcut; 1] = [Shortcut::new(
    ShortcutModifiers::NONE,
    ShortcutKey::Character('A'),
)];
const EDICTS: [CommandSpec<Edict, Context>; 1] = [CommandSpec::new(
    Edict::AddParcel,
    "parcel.add",
    "Add parcel",
    CommandScope::Context(Context::Parcels),
)
.with_detail("Track a parcel by its tracking number.")
.with_default_shortcuts(&ADD)];

const MAP: &[GuideGesture] = &[
    GuideGesture::new(
        "Read the trail",
        "Dots mark past stops. Before delivery, a dashed line leads to the destination if it can be placed.",
        &[],
    ),
    GuideGesture::new("Pan map", "Drag the map to move it.", &[]),
    GuideGesture::new("Zoom map", "Scroll over the map to zoom.", &[]),
    GuideGesture::new("Zoom map", "Pinch to zoom around your fingers.", &[]).cued("PINCH"),
    GuideGesture::new(
        "Show all parcels",
        "After moving the map, choose Show all parcels to fit their locations again.",
        &[],
    ),
    GuideGesture::new(
        "Open parcel details",
        "Select its pin, or choose Parcels without a location to find it by number.",
        &[],
    ),
    GuideGesture::new(
        "Show tracking numbers",
        "Hold Alt (Option on Mac) to show numbers on the map. Select a linked number to open the carrier’s tracking page.",
        &[],
    ),
];
const PARCEL: &[GuideGesture] = &[
    GuideGesture::new(
        "Read tracking history",
        "Scroll through the scans, or follow the tracking link.",
        &[],
    ),
    GuideGesture::new(
        "Remove parcel",
        "Choose Remove parcel to stop tracking it.",
        &[],
    ),
    GuideGesture::new(
        "Close details",
        "Click outside the details to return to the map.",
        &[],
    ),
];
const ENTRY: &[GuideGesture] = &[GuideGesture::new(
    "Submit the number",
    "Check the number you entered. You can also choose Add.",
    &[Shortcut::new(ShortcutModifiers::NONE, ShortcutKey::Enter)],
)];

pub fn map_guide(ctx: &egui::Context) -> GuideGroup {
    // A held modifier is not a Shortcut; the guide cannot filter this row itself.
    let count = MAP.len() - usize::from(!eternalist_apps::Capabilities::of(ctx).keyboard);
    GuideGroup::new("MAP", &MAP[..count])
}
pub const PARCEL_GUIDE: GuideGroup = GuideGroup::new("PARCEL DETAILS", PARCEL);
pub const ENTRY_GUIDE: GuideGroup = GuideGroup::new("ADD PARCEL", ENTRY);

pub fn canon() -> &'static CommandCanon<Edict, Context> {
    static CANON: OnceLock<CommandCanon<Edict, Context>> = OnceLock::new();
    CANON.get_or_init(|| CommandCanon::new(&EDICTS))
}

pub fn empty_hint(ui: &Ui) {
    let add = canon().shortcuts(Edict::AddParcel)[0].label(ui.ctx());
    Area::new(Id::new("empty-book-hint"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -14.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(chrome::PAGE)
                .inner_margin(egui::Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    let hint = ui.label(chrome::muted(format!(
                        "{add} to add a parcel · ? for shortcuts"
                    )));
                    #[cfg(feature = "egui-test")]
                    if ui.is_visible() {
                        eternalist_apps::witness::anchor(
                            ui,
                            trackie_contract::EMPTY_HINT,
                            hint.rect,
                        );
                    }
                    #[cfg(not(feature = "egui-test"))]
                    let _ = hint;
                });
        });
}
