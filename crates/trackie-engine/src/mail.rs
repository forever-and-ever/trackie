//! Watches a mailbox for letters that name tracking numbers and proposes their parcels.

mod describer;
mod imap;
mod sieve;

use std::fs::{metadata, read_to_string};
use std::io::ErrorKind;
use std::net::{Shutdown, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{Builder, Thread, park_timeout};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use jiff::{Timestamp, ToSpan as _, tz::TimeZone};
use serde::Deserialize;

pub use self::describer::Describer;
use self::imap::{Security, Session};
pub use self::sieve::{Letter, Sighting, sift};
use crate::{Book, Cursor, Proposal};

/// How far back the first watch of a mailbox looks.
const HINDSIGHT: i64 = 14;
/// From a failed watch to the next; each further failure doubles it, up to `PATIENCE`.
const RETRY: Duration = Duration::from_mins(1);
const PATIENCE: Duration = Duration::from_mins(30);
/// Between looks at a mailbox whose server cannot announce new mail.
const POLL: Duration = Duration::from_mins(5);

/// The mailbox to watch, as `mail.toml` gives it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mailbox {
    host: String,
    port: u16,
    user: String,
    password: String,
    #[serde(default)]
    security: Security,
    /// The folder watched, spelled as the server spells it.
    #[serde(default = "inbox")]
    folder: String,
    /// The GGUF language model that describes parcels; without one the sender's name does.
    model: Option<PathBuf>,
}

fn inbox() -> String {
    "INBOX".to_owned()
}

impl Mailbox {
    /// Reads the file, which holds a password and so must be its owner's alone. `None` if
    /// there is no file.
    pub fn read(path: &Path) -> Result<Option<Self>> {
        let text = match read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let others = metadata(path)?.permissions().mode() & 0o077;
        ensure!(
            others == 0,
            "{} holds a password; make it readable by you alone (chmod 600)",
            path.display()
        );
        toml::from_str(&text)
            .map(Some)
            .with_context(|| format!("read {}", path.display()))
    }

    pub fn model(&self) -> Option<&Path> {
        self.model.as_deref()
    }

    fn address(&self) -> String {
        format!("{}@{}:{}/{}", self.user, self.host, self.port, self.folder)
    }

    fn open(&self, pin: Option<&[u8]>) -> Result<(Session, Option<Vec<u8>>)> {
        Session::open(
            &self.host,
            self.port,
            self.security,
            &self.user,
            &self.password,
            pin,
        )
    }

    /// How many letters the last `days` days hold, and those of them that name tracking
    /// numbers. Trusts whatever certificate a loopback server presents and records nothing:
    /// a survey, not a watch.
    pub fn survey(&self, days: i64) -> Result<(usize, Vec<Letter>)> {
        let (mut session, _) = self.open(None)?;
        session.examine(&self.folder)?;
        let messages = session.search(&since(days)?)?;
        let mut letters = Vec::new();
        for &message in &messages {
            letters.extend(session.fetch(message)?.as_deref().and_then(sift));
        }
        Ok((messages.len(), letters))
    }
}

/// A mailbox's watch, ended when dropped.
pub struct Watch {
    stopped: Arc<AtomicBool>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    watcher: Thread,
}

impl Watch {
    /// Watches the mailbox from a thread of its own, proposing into the book in `data`.
    pub fn raise(mailbox: Mailbox, data: PathBuf) -> Result<Self> {
        let stopped = Arc::new(AtomicBool::new(false));
        let socket = Arc::new(Mutex::new(None));
        let (halt, line) = (Arc::clone(&stopped), Arc::clone(&socket));
        let watcher = Builder::new().name("trackie-mail".into()).spawn(move || {
            let address = mailbox.address();
            let mut wait = RETRY;
            while !halt.load(Ordering::Acquire) {
                let outcome = Book::open(&data).and_then(|mut book| {
                    let outcome = watch(&mailbox, &address, &mut book, &halt, &line, &mut wait);
                    let fault = outcome
                        .as_ref()
                        .err()
                        .map(|fault| format!("Mail: {fault:#}"));
                    if !halt.load(Ordering::Acquire) {
                        book.set_mail_fault(&address, fault.as_deref())?;
                    }
                    outcome
                });
                if let Err(fault) = outcome
                    && !halt.load(Ordering::Acquire)
                {
                    eprintln!("mail: {fault:#}");
                    park_timeout(wait);
                    wait = (wait * 2).min(PATIENCE);
                }
            }
        })?;
        Ok(Self {
            stopped,
            socket,
            watcher: watcher.thread().clone(),
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(socket) = self.socket.lock()
            && let Some(socket) = socket.as_ref()
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.watcher.unpark();
    }
}

/// Sifts the mailbox's unseen letters, then each new one as it arrives, until the connection
/// or the watch ends.
fn watch(
    mailbox: &Mailbox,
    address: &str,
    book: &mut Book,
    stopped: &AtomicBool,
    line: &Mutex<Option<TcpStream>>,
    wait: &mut Duration,
) -> Result<()> {
    let mut cursor = book.cursor(address)?;
    let (mut session, presented) = mailbox.open(cursor.certificate.as_deref())?;
    if let Ok(mut line) = line.lock() {
        *line = Some(session.socket()?);
    }
    let validity = session.examine(&mailbox.folder)?;
    let mut unseen = if cursor.validity == validity {
        session.search(&after(cursor.seen))?
    } else {
        session.search(&since(HINDSIGHT)?)?
    };
    cursor = Cursor {
        validity,
        seen: if cursor.validity == validity {
            cursor.seen
        } else {
            0
        },
        certificate: cursor.certificate.or(presented),
    };
    book.set_cursor(address, &cursor)?;
    loop {
        // One describer serves the batch and is gone before the wait.
        let mut describer = None;
        for message in unseen {
            // The last message answers a search from beyond it too.
            if message <= cursor.seen {
                continue;
            }
            if let Some(letter) = session.fetch(message)?.as_deref().and_then(sift) {
                propose(book, mailbox, &letter, &mut describer)?;
            }
            cursor.seen = message;
            book.set_cursor(address, &cursor)?;
        }
        drop(describer);
        book.set_mail_fault(address, None)?;
        *wait = RETRY;
        if stopped.load(Ordering::Acquire) {
            return Ok(());
        }
        if !session.idle()? {
            park_timeout(POLL);
        }
        unseen = session.search(&after(cursor.seen))?;
    }
}

fn propose(
    book: &mut Book,
    mailbox: &Mailbox,
    letter: &Letter,
    describer: &mut Option<Describer>,
) -> Result<()> {
    let sent = letter
        .sent
        .and_then(|sent| Timestamp::from_second(sent).ok())
        .unwrap_or_else(Timestamp::now);
    for Sighting { number, carrier } in &letter.sightings {
        let mut proposal = Proposal {
            number: number.clone(),
            carrier: carrier.clone(),
            description: Some(letter.sender.clone()),
            sender: letter.sender.clone(),
            sent,
        };
        // The model reads only letters whose number is news.
        if !book.proposable(number)? {
            continue;
        }
        if let Some(model) = &mailbox.model {
            let described = match describer {
                Some(describer) => describer,
                None => describer.insert(Describer::raise(model)?),
            }
            .describe(letter, number);
            match described {
                Ok(Some(description)) => proposal.description = Some(description),
                Ok(None) => {}
                Err(fault) => eprintln!("mail: could not describe a parcel: {fault:#}"),
            }
        }
        book.propose(&proposal)?;
    }
    Ok(())
}

fn after(seen: u32) -> String {
    format!("UID {}:*", seen.saturating_add(1))
}

fn since(days: i64) -> Result<String> {
    let day = Timestamp::now()
        .to_zoned(TimeZone::system())
        .checked_sub(days.days())?
        .strftime("%d-%b-%Y");
    Ok(format!("SINCE {day}"))
}
