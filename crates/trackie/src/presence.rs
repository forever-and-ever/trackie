use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Result;
use eternalist_apps::{
    NativeWake, ProductIdentity,
    tray::{Signal, Tray, TrayFace, TraySpec},
};

/// The parcel's lid, left face, right face and tape.
const INKS: [(char, [u8; 3]); 4] = [
    ('l', [230, 192, 132]),
    ('p', [184, 141, 85]),
    ('s', [122, 91, 53]),
    ('t', [47, 181, 166]),
];

pub struct Presence {
    tray: Tray,
    reveal: Arc<AtomicBool>,
    quit: Arc<AtomicBool>,
}

impl Presence {
    pub fn raise(product: ProductIdentity, wake: NativeWake) -> Result<Self> {
        let reveal = Arc::new(AtomicBool::new(false));
        let quit = Arc::new(AtomicBool::new(false));
        let (reveal_signal, quit_signal) = (Arc::clone(&reveal), Arc::clone(&quit));
        let tray = Tray::raise(
            TraySpec {
                product,
                resting: TrayFace::engrave(
                    [
                        include_str!("tray/resting-16.mask"),
                        include_str!("tray/resting-24.mask"),
                    ],
                    &INKS,
                )?,
                lit: Some(TrayFace::engrave(
                    [
                        include_str!("tray/lit-16.mask"),
                        include_str!("tray/lit-24.mask"),
                    ],
                    &[],
                )?),
                reveal_label: "Show Trackie",
                quit_label: "Quit Trackie",
            },
            move |signal| {
                match signal {
                    Signal::Reveal => reveal_signal.store(true, Ordering::Release),
                    Signal::Quit => quit_signal.store(true, Ordering::Release),
                }
                let _ = wake.wake();
            },
        )?;
        Ok(Self { tray, reveal, quit })
    }

    pub fn available(&self) -> bool {
        self.tray.available()
    }

    pub fn reveal(&self) -> bool {
        self.reveal.swap(false, Ordering::AcqRel)
    }

    pub fn quit(&self) -> bool {
        self.quit.load(Ordering::Acquire)
    }

    /// Lights the tray's lamp while the book holds news the window may not be showing.
    pub fn set_lamp(&self, lit: bool) {
        if let Err(fault) = self.tray.set_lamp(lit) {
            eprintln!("could not set Trackie’s tray lamp: {fault:#}");
        }
    }
}
