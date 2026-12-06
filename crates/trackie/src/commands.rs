use std::sync::OnceLock;

use brass_poolrooms::{
    chrome::{self, MechanismSize, Monoglyph, Symbol},
    water::Surface,
};
use egui::{Align2, Area, Frame, Id, Order, Ui, vec2};
use eternalist_apps::{
    Capabilities,
    command_guide::{CommandGuide, GuideGesture, GuideGroup},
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

const TRAIL: GuideGesture = GuideGesture::new(
    "Read the trail",
    "Triangles mark past stops. Before delivery, a dashed line leads to the destination if it can be placed.",
    &[],
);
const PAN: GuideGesture = GuideGesture::new("Pan map", "Drag the map to move it.", &[]);
const SCROLL: GuideGesture = GuideGesture::new("Zoom map", "Scroll over the map to zoom.", &[]);
const PINCH: GuideGesture =
    GuideGesture::new("Zoom map", "Pinch to zoom around your fingers.", &[]).cued("PINCH");
const FIT: GuideGesture = GuideGesture::new(
    "Show all parcels",
    "After moving the map, choose Show all parcels to fit their locations again.",
    &[],
);
const OPEN: GuideGesture = GuideGesture::new(
    "Open parcel details",
    "Select its symbol, or choose Parcels without a location to find it by number.",
    &[],
);
const ARCHIVE: GuideGesture = GuideGesture::new(
    "Archive delivered parcels",
    "Choose Archive delivered parcels to take them off the map. Archived parcels lists them.",
    &[],
);
/// A held modifier is not a Shortcut; the guide cannot filter this row itself, so it comes last.
const FIELDS: GuideGesture = GuideGesture::new(
    "Show symbol fields",
    "Hold Alt (Option on Mac) to set each symbol’s tracking number, carrier and expected day beside it. Select a number to open the carrier’s tracking page.",
    &[],
);
const MAP_POINTER: [GuideGesture; 8] = [TRAIL, PAN, SCROLL, PINCH, FIT, OPEN, ARCHIVE, FIELDS];
const MAP_TOUCH: [GuideGesture; 7] = [TRAIL, PAN, PINCH, FIT, OPEN, ARCHIVE, FIELDS];

const HISTORY: GuideGesture = GuideGesture::new(
    "Read tracking history",
    "Scroll through the scans, or follow the tracking link.",
    &[],
);
const CHECK: GuideGesture = GuideGesture::new(
    "Check parcel",
    "Choose Check now to ask about it at once.",
    &[],
);
const REMOVE: GuideGesture = GuideGesture::new(
    "Remove parcel",
    "Choose Remove parcel to stop tracking it.",
    &[],
);
const PARCEL_POINTER: [GuideGesture; 4] = [
    HISTORY,
    CHECK,
    REMOVE,
    GuideGesture::new(
        "Close details",
        "Click outside the details to return to the map.",
        &[],
    ),
];
const PARCEL_TOUCH: [GuideGesture; 4] = [
    HISTORY,
    CHECK,
    REMOVE,
    GuideGesture::new(
        "Close details",
        "Tap outside the details, or press Back, to return to the map.",
        &[],
    ),
];
const ENTRY: &[GuideGesture] = &[GuideGesture::new(
    "Submit the number",
    "Check the number you entered. You can also choose Add.",
    &[Shortcut::new(ShortcutModifiers::NONE, ShortcutKey::Enter)],
)];

pub fn map_guide(ctx: &egui::Context) -> GuideGroup {
    let capabilities = Capabilities::of(ctx);
    let rows: &'static [GuideGesture] = if capabilities.pointer {
        &MAP_POINTER
    } else {
        &MAP_TOUCH
    };
    GuideGroup::new(
        "MAP",
        &rows[..rows.len() - usize::from(!capabilities.keyboard)],
    )
}

pub fn parcel_guide(ctx: &egui::Context) -> GuideGroup {
    GuideGroup::new(
        "PARCEL DETAILS",
        if Capabilities::of(ctx).pointer {
            &PARCEL_POINTER
        } else {
            &PARCEL_TOUCH
        },
    )
}
pub const ENTRY_GUIDE: GuideGroup = GuideGroup::new("ADD PARCEL", ENTRY);
const REVIEW: &[GuideGesture] = &[
    GuideGesture::new(
        "Track a proposed parcel",
        "Choose Track to follow the parcel under the description shown, which you can rewrite first.",
        &[],
    ),
    GuideGesture::new(
        "Dismiss a proposal",
        "Choose Dismiss if the number is no parcel of yours. Trackie will not propose it again.",
        &[],
    ),
];
pub const REVIEW_GUIDE: GuideGroup = GuideGroup::new("PROPOSED PARCELS", REVIEW);

pub fn canon() -> &'static CommandCanon<Edict, Context> {
    static CANON: OnceLock<CommandCanon<Edict, Context>> = OnceLock::new();
    CANON.get_or_init(|| CommandCanon::new(&EDICTS))
}

pub fn empty_hint(ui: &Ui) {
    let hint = chip(
        ui,
        if Capabilities::of(ui.ctx()).keyboard {
            let add = canon().shortcuts(Edict::AddParcel)[0].label(ui.ctx());
            format!("{add} to add a parcel · ? for shortcuts")
        } else {
            "Choose + to add a parcel".to_owned()
        },
    );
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

/// The actuators a keyboardless hand reaches for at the map's lower right: Add parcel, Help,
/// and, while any parcel is still travelling, Check all parcels.
pub fn dock(
    ui: &Ui,
    guide: &mut CommandGuide,
    water: &mut Surface,
    travelling: bool,
) -> Option<Edict> {
    Area::new(Id::new("trackie-dock"))
        .order(Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, vec2(-12.0, -48.0))
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                let check = travelling.then(|| ui.button(canon().spec(Edict::CheckAll).label()));
                let help = guide.activator(ui);
                water.monoglyph(&help);
                let add = Monoglyph::symbol(Symbol::Add)
                    .size(MechanismSize::Large)
                    .show(ui)
                    .on_hover_text(canon().spec(Edict::AddParcel).label());
                water.monoglyph(&add);
                if add.clicked() {
                    Some(Edict::AddParcel)
                } else if check.is_some_and(|check| check.clicked()) {
                    Some(Edict::CheckAll)
                } else {
                    None
                }
            })
            .inner
        })
        .inner
}
