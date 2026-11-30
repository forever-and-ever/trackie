#![expect(
    unused_crate_dependencies,
    reason = "this entry point uses only the package's tracking engine dependencies"
)]

use anyhow::{Context as _, Result, ensure};
use std::env::args;
use trackie_engine::{Radar, Sources, register};

fn main() -> Result<()> {
    let mut args = args().skip(1);
    let raw = args.next().context("usage: trackie-add <number>")?;
    ensure!(args.next().is_none(), "usage: trackie-add <number>");
    register(&raw, &Sources::new(&[&Radar::new()]))
}
