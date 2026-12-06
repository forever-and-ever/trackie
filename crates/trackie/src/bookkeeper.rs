use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};
use std::time::Instant;

use anyhow::{Context as _, Result};
use crossbeam_channel::{Receiver, Sender, bounded, select};
use eternalist_apps::{
    NativeWake,
    responsiveness::{SupersedingReceiver, SupersedingSender, superseding_channel},
};
use notify::{
    Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _, recommended_watcher,
};
use trackie_engine::{Book, Gazetteer, Parcel, Proposal, TrackingNumber, with_sources};

use crate::trace::Trace;

pub struct Tracked {
    pub parcel: Parcel,
    pub trace: Trace,
}

pub struct Projection {
    pub tracks: Vec<Tracked>,
    /// Parcels taken off the map.
    pub archive: Vec<Parcel>,
    /// Parcels awaiting a check that is due.
    pub due: u32,
    pub geocoding_fault: Option<String>,
    pub removal_fault: Option<(i64, String)>,
    /// Parcels the mail suggests, awaiting a verdict.
    pub proposals: Vec<Proposal>,
    /// Why the mailbox is not being watched, if it should be.
    pub mail_fault: Option<String>,
}

impl Projection {
    /// Every parcel in the book, on the map or off it.
    pub fn parcels(&self) -> impl Iterator<Item = &Parcel> {
        self.tracks
            .iter()
            .map(|track| &track.parcel)
            .chain(&self.archive)
    }
}

/// A change to the book that needs no source and so no waiting.
pub enum Amendment {
    Describe(i64, String),
    /// Track the proposed parcel under the given description.
    Accept(TrackingNumber, String),
    Decline(TrackingNumber),
    ArchiveDelivered,
}

pub struct Bookkeeper {
    published: SupersedingReceiver<Result<Projection>>,
    due: Sender<()>,
    hasten: Sender<()>,
    remove: Sender<i64>,
    amend: Sender<Amendment>,
    errand: Sender<Errand>,
    deadline: Deadline,
    actor: Option<JoinHandle<()>>,
    stop: Sender<()>,
    #[cfg(all(unix, not(target_os = "android")))]
    _mail: Option<trackie_engine::mail::Watch>,
}

/// Work the user waits on, answered once the book it changed is published.
struct Errand {
    task: Task,
    reply: Sender<Result<()>>,
}

enum Task {
    /// A number and what the reader calls its parcel.
    Add(String, String),
    Check(i64),
}

type Deadline = Arc<Mutex<Option<Instant>>>;

impl Bookkeeper {
    /// Keeps the book in `data`, and watches the mailbox that `mail.toml` in `config` names.
    pub fn raise(data: PathBuf, cache: PathBuf, config: &Path, wake: NativeWake) -> Result<Self> {
        #[cfg(all(unix, not(target_os = "android")))]
        let (mail, mail_fault) = {
            use trackie_engine::mail::{Mailbox, Watch};
            let watch = Mailbox::read(&config.join("mail.toml")).and_then(|mailbox| {
                mailbox
                    .map(|mailbox| Watch::raise(mailbox, data.clone()))
                    .transpose()
            });
            match watch {
                Ok(watch) => (watch, None),
                Err(fault) => (None, Some(format!("Mail: {fault:#}"))),
            }
        };
        #[cfg(not(all(unix, not(target_os = "android"))))]
        let mail_fault = {
            let _ = config;
            None
        };
        let (publish, published) = superseding_channel();
        let (due, timed) = bounded(1);
        let (hasten, hastened) = bounded(1);
        let (remove, removals) = bounded(1);
        let (amend, amendments) = bounded(8);
        let (errand, errands) = bounded::<Errand>(1);
        let (stop, stopped) = bounded(1);
        let deadline = Deadline::default();
        let alarm = Arc::clone(&deadline);
        let actor = Builder::new()
            .name("trackie-bookkeeper".into())
            .spawn(move || {
                let outcome =
                    Registry::watch(&data, cache, mail_fault).and_then(|(mut registry, changed, _watch)| {
                        with_sources(|sources| {
                        let mut completed: Option<(Sender<Result<()>>, Result<()>)> = None;
                        loop {
                            // Publish before answering an errand, so its outcome arrives with
                            // the book it changed.
                            registry.publish(&alarm, &wake, &publish)?;
                            if let Some((reply, outcome)) = completed.take() {
                                let _ = reply.try_send(outcome);
                                let _ = wake.request_repaint();
                            }
                            select! {
                                recv(errands) -> message => {
                                    let Ok(Errand { task, reply }) = message else { break };
                                    let outcome = match task {
                                        Task::Add(number, description) => TrackingNumber::parse(&number)
                                            .and_then(|number| registry.book.add(&number, Some(&description), sources)),
                                        Task::Check(id) => registry.book.check_now(id, sources),
                                    };
                                    completed = Some((reply, outcome));
                                },
                                recv(stopped) -> _ => break,
                                recv(hastened) -> message => {
                                    if message.is_err() { break }
                                    registry.book.hasten()?;
                                },
                                recv(removals) -> message => {
                                    let Ok(id) = message else { break };
                                    registry.remove(id);
                                },
                                recv(amendments) -> message => {
                                    let Ok(amendment) = message else { break };
                                    match amendment {
                                        Amendment::Describe(id, description) => registry.book.describe(id, &description),
                                        Amendment::Accept(number, description) => registry.book.accept(&number, &description),
                                        Amendment::Decline(number) => registry.book.decline(&number),
                                        Amendment::ArchiveDelivered => registry.book.archive_delivered(),
                                    }?;
                                },
                                recv(changed) -> message => {
                                    let Ok(notice) = message else { break };
                                    notice.context("watch parcel book")?;
                                },
                                recv(timed) -> message => {
                                    if message.is_err() { break }
                                    if let Err(fault) = registry.book.refresh_one(sources) {
                                        eprintln!("{fault:#}");
                                    }
                                },
                            }
                        }
                        Ok(())
                        })
                    });
                if let Err(error) = outcome {
                    let _ = publish.offer(Err(error));
                    let _ = wake.request_repaint();
                }
            })?;
        Ok(Self {
            published,
            due,
            hasten,
            remove,
            amend,
            errand,
            deadline,
            actor: Some(actor),
            stop,
            #[cfg(all(unix, not(target_os = "android")))]
            _mail: mail,
        })
    }

    pub fn next(&self) -> Option<Result<Projection>> {
        self.published.try_recv().ok()
    }

    pub fn add(&self, number: String, description: String) -> Result<Receiver<Result<()>>> {
        self.run(Task::Add(number, description))
    }

    pub fn amend(&self, amendment: Amendment) -> Result<()> {
        self.amend
            .try_send(amendment)
            .map_err(|_| anyhow::anyhow!("The parcel book is busy; try again."))
    }

    /// Checks the parcel at once instead of when it is next due.
    pub fn check(&self, id: i64) -> Result<Receiver<Result<()>>> {
        self.run(Task::Check(id))
    }

    fn run(&self, task: Task) -> Result<Receiver<Result<()>>> {
        let (reply, outcome) = bounded(1);
        self.errand
            .try_send(Errand { task, reply })
            .map_err(|_| anyhow::anyhow!("Could not start checking the parcel."))?;
        Ok(outcome)
    }

    /// Brings every undelivered parcel's check forward to now.
    pub fn check_all(&self) {
        // A full channel already holds the same request.
        let _ = self.hasten.try_send(());
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        self.remove
            .try_send(id)
            .context("cannot schedule parcel removal")
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline.try_lock().ok().and_then(|time| *time)
    }

    pub fn tend(&self, now: Instant) {
        if let Ok(mut deadline) = self.deadline.try_lock()
            && deadline.is_some_and(|time| time <= now)
        {
            *deadline = None;
            let _ = self.due.try_send(());
        }
    }
}

impl Drop for Bookkeeper {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        if let Some(actor) = self.actor.take().filter(JoinHandle::is_finished) {
            let _ = actor.join();
        }
    }
}

enum Places {
    Unneeded(PathBuf),
    Ready(Gazetteer),
    Missing(String),
}

struct Registry {
    book: Book,
    places: Places,
    removal_fault: Option<(i64, String)>,
    /// Why no mailbox could be watched at all.
    mail_fault: Option<String>,
}

impl Registry {
    fn watch(
        data: &Path,
        cache: PathBuf,
        mail_fault: Option<String>,
    ) -> Result<(Self, Receiver<notify::Result<()>>, RecommendedWatcher)> {
        let book = Book::open(data)?;
        let (notices, changed) = bounded(1);
        let mut watcher = recommended_watcher(move |outcome: notify::Result<Event>| {
            let notice = match outcome {
                Ok(event)
                    if matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                    ) && event.paths.iter().any(|path| {
                        path.file_name()
                            .is_some_and(|name| name == "parcels.sqlite3")
                    }) =>
                {
                    Ok(())
                }
                Ok(_) => return,
                Err(error) => Err(error),
            };
            let _ = notices.try_send(notice);
        })?;
        watcher.watch(data, RecursiveMode::NonRecursive)?;
        Ok((
            Self {
                book,
                places: Places::Unneeded(cache),
                removal_fault: None,
                mail_fault,
            },
            changed,
            watcher,
        ))
    }

    fn remove(&mut self, id: i64) {
        self.removal_fault = self
            .book
            .remove(id)
            .err()
            .map(|error| (id, format!("{error:#}")));
    }

    fn publish(
        &mut self,
        alarm: &Deadline,
        wake: &NativeWake,
        outbox: &SupersedingSender<Result<Projection>>,
    ) -> Result<()> {
        let current = Instant::now();
        let next = self
            .book
            .next_check()?
            .and_then(|wait| current.checked_add(wait));
        *alarm
            .lock()
            .map_err(|_| anyhow::anyhow!("parcel check alarm poisoned"))? = next;
        let _ = wake.wake();

        let (archive, parcels): (Vec<_>, Vec<_>) = self
            .book
            .parcels()?
            .into_iter()
            .partition(|parcel| parcel.archived);
        if let Places::Unneeded(cache) = &self.places
            && parcels
                .iter()
                .filter_map(|parcel| parcel.history.as_ref())
                .any(|history| history.scans.iter().any(|scan| scan.place.is_some()))
        {
            self.places = match Gazetteer::open(cache) {
                Ok(gazetteer) => Places::Ready(gazetteer),
                Err(error) => Places::Missing(format!("{error:#}")),
            };
        }
        let geocoding_fault = match &self.places {
            Places::Missing(fault) => Some(fault.clone()),
            _ => None,
        };
        let tracks = parcels
            .into_iter()
            .enumerate()
            .map(|(rank, parcel)| {
                let trace = match &self.places {
                    Places::Ready(gazetteer) => {
                        Trace::of(rank, &parcel, |place| gazetteer.locate(place))
                    }
                    _ => Trace::default(),
                };
                Tracked { parcel, trace }
            })
            .collect();
        let _ = outbox.offer(Ok(Projection {
            tracks,
            archive,
            due: self.book.due()?,
            geocoding_fault,
            removal_fault: self.removal_fault.clone(),
            proposals: self.book.proposals()?,
            mail_fault: match &self.mail_fault {
                Some(fault) => Some(fault.clone()),
                None => self.book.mail_fault()?,
            },
        }));
        let _ = wake.request_repaint();
        Ok(())
    }
}
