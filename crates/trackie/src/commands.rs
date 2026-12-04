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
    CheckAll,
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
const CHECK_ALL: [Shortcut; 1] = [Shortcut::new(
    ShortcutModifiers::PRIMARY,
    ShortcutKey::Character('R'),
)];
const EDICTS: [CommandSpec<Edict, Context>; 2] = [
    CommandSpec::new(
        Edict::AddParcel,
        "parcel.add",
        "Add parcel",
        CommandScope::Context(Context::Parcels),
    )
    .with_detail("Track a parcel by its tracking number.")
    .with_default_shortcuts(&ADD),
    CommandSpec::new(
        Edict::CheckAll,
        "parcel.check_all",
        "Check all parcels",
        CommandScope::Context(Context::Parcels),
    )
    .with_detail("Ask about every undelivered parcel now, not when each is next due.")
    .with_default_shortcuts(&CHECK_ALL),
];

const MAP: &[GuideGesture] = &[
    GuideGesture::new(
        "Read the trail",
        "Triangles mark past stops. Before delivery, a dashed line leads to the destination if it can be placed.",
        &[],
    ),
    GuideGesture::new(
        "Read the symbols",
        "Bar on top: at a facility. Wheels: in transit. Crossed, on wheels: out for delivery. Arched: in flight. Dashed: awaiting the item. CUS: in customs. On a staff: delivered. Diamond: needs your attention.",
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
        "Select its symbol, or choose Parcels without a location to find it by number.",
        &[],
    ),
    GuideGesture::new(
        "Show symbol fields",
        "Hold Alt (Option on Mac) to set each symbol’s tracking number, carrier and expected day beside it. Select a number to open the carrier’s tracking page.",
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
        "Check parcel",
        "Choose Check now to ask about it at once.",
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
    let hint = chip(ui, format!("{add} to add a parcel · ? for shortcuts"));
    #[cfg(feature = "egui-test")]
    eternalist_apps::witness::rect(ui.ctx(), trackie_contract::EMPTY_HINT, hint);
    #[cfg(not(feature = "egui-test"))]
    let _ = hint;
}

pub fn checking(ui: &Ui, due: u32) {
    let _ = chip(
        ui,
        match due {
            1 => "Checking 1 parcel…".to_owned(),
            _ => format!("Checking {due} parcels…"),
        },
    );
}

/// Sets one quiet line on a plate at the foot of the map and returns the line's bounds.
fn chip(ui: &Ui, line: String) -> egui::Rect {
    Area::new(Id::new("map-chip"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -14.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(chrome::PAGE)
                .inner_margin(egui::Margin::symmetric(10, 5))
                .show(ui, |ui| ui.label(chrome::muted(line)).rect)
                .inner
        })
        .inner
}
