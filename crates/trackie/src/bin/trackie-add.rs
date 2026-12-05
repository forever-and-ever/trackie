#![expect(
    unused_crate_dependencies,
    reason = "this entry point uses only the package's tracking engine dependencies"
)]

use anyhow::{Context as _, Result, ensure};
use std::env::args;
use trackie_engine::{register, with_sources};

fn main() -> Result<()> {
    const USAGE: &str = "usage: trackie-add <number> [description]";
    let mut args = args().skip(1);
    let raw = args.next().context(USAGE)?;
    let description = args.next();
    ensure!(args.next().is_none(), USAGE);
    with_sources(|sources| register(&raw, description.as_deref(), sources))
}
