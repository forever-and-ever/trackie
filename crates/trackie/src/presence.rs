use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Result;
use eternalist_apps::{
    NativeWake, ProductIdentity,
    tray::{Signal, Tray, TrayImage, TraySpec},
};

const EDGE: u32 = 22;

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
                image: TrayImage::from_rgba(icon(), EDGE, EDGE)?,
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
}

fn icon() -> Vec<u8> {
    let mut pixels = Vec::new();
    for y in 0..EDGE {
        for x in 0..EDGE {
            let rgba = match (x, y) {
                (2..=19, 4..=18) if x == 2 || x == 19 || y == 4 || y == 18 => [74, 43, 24, 255],
                (3..=18, 5..=17) if (10..=11).contains(&x) => [117, 72, 35, 255],
                (3..=18, 5..=17) if y > 12 => [188, 125, 66, 255],
                (3..=18, 5..=17) => [231, 179, 109, 255],
                _ => [0, 0, 0, 0],
            };
            pixels.extend(rgba);
        }
    }
    pixels
}
