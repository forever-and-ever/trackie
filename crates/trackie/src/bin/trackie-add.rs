use anyhow::{Context as _, Result, ensure};
use std::env::args;
use trackie_engine::{Book, Radar, Sources, TrackingNumber};

fn main() -> Result<()> {
    let mut args = args().skip(1);
    let raw = args.next().context("usage: trackie-add <number>")?;
    ensure!(args.next().is_none(), "usage: trackie-add <number>");
    let number = TrackingNumber::parse(&raw)?;
    let paths = trackie_engine::paths()?;
    let mut book = Book::open(paths.data_dir())?;
    let radar = Radar::new();
    book.add(&number, &Sources::new(&[&radar]))
}
