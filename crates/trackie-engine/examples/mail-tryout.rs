//! Prints what the watch would propose from the configured mailbox's last DAYS days, or from
//! one saved letter: each sighted number with its carrier and sender, then each given model's
//! description with the seconds it took. Prints nothing else of any letter, and writes
//! nothing to the book.
//!
//! `cargo run --release -p trackie-engine --example mail-tryout -- DAYS|LETTER.eml [MODEL.gguf ...]`

#![expect(
    unused_crate_dependencies,
    reason = "an example uses only the engine among the package's dependencies"
)]

use std::env::args;
use std::fs::read;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context as _, Result};
use trackie_engine::mail::{Describer, Mailbox, sift};

fn main() -> Result<()> {
    let mut args = args().skip(1);
    let span = args
        .next()
        .context("usage: mail-tryout DAYS|LETTER.eml [MODEL.gguf ...]")?;
    let models: Vec<PathBuf> = args.map(PathBuf::from).collect();
    let (surveyed, letters) = if let Ok(days) = span.parse() {
        let config = trackie_engine::paths()?.config_dir().join("mail.toml");
        Mailbox::read(&config)?
            .with_context(|| format!("no {}", config.display()))?
            .survey(days)?
    } else {
        (1, sift(&read(&span)?).into_iter().collect())
    };
    println!(
        "{} of {surveyed} letters name tracking numbers",
        letters.len()
    );
    for letter in &letters {
        for sighting in &letter.sightings {
            println!(
                "{}\t{}\t{}",
                sighting.number, sighting.carrier.name, letter.sender
            );
        }
    }
    for model in &models {
        let name = model.file_name().unwrap_or_default().to_string_lossy();
        let began = Instant::now();
        let describer = Describer::raise(model)?;
        println!("\n{name}\tloaded in {:.1} s", began.elapsed().as_secs_f32());
        for letter in &letters {
            for sighting in &letter.sightings {
                let began = Instant::now();
                let described = match describer.describe(letter, &sighting.number) {
                    Ok(described) => described.unwrap_or_default(),
                    Err(fault) => format!("FAULT {fault:#}"),
                };
                println!(
                    "{}\t{:.1} s\t{described}",
                    sighting.number,
                    began.elapsed().as_secs_f32()
                );
            }
        }
    }
    Ok(())
}
