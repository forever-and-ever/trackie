//! A private headless browser, driven through its `--remote-debugging-pipe`.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{File, create_dir_all, remove_dir_all};
use std::io::{self, BufRead as _, BufReader, ErrorKind, Write as _};
use std::marker::PhantomData;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread::{Builder, JoinHandle, sleep};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use serde::{Deserialize, de::DeserializeOwned, de::IgnoredAny};
use serde_json::{Value, json};

/// Chromium reads protocol commands on descriptor 3 and answers on 4. The shell moves
/// the two pipes there, frees the standard streams, and becomes the browser.
const BOARD: &str = r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>/dev/null"#;

/// Exclusive use of the browser profile: one browser at a time across processes.
pub struct Berth {
    profile: PathBuf,
    _lock: File,
}

impl Berth {
    /// Waits for a lookup in another process to release the profile.
    pub fn claim(cache: &Path) -> Result<Self> {
        create_dir_all(cache).with_context(|| format!("create {}", cache.display()))?;
        let lock = File::create(cache.join("periscope.lock"))?;
        lock.lock()?;
        Ok(Self {
            profile: cache.join("periscope"),
            _lock: lock,
        })
    }

    /// Removes the profile, including one orphaned by a killed process.
    fn scour(&self) -> io::Result<()> {
        match remove_dir_all(&self.profile) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

impl Drop for Berth {
    fn drop(&mut self) {
        let _ = self.scour();
    }
}

/// The browser's process group, dead once dropped.
struct Group(Child);

impl Group {
    fn kill(&mut self) {
        let group = Pid::from_child(&self.0);
        let _ = kill_process_group(group, Signal::KILL);
        let _ = self.0.wait();
        // Init reaps the other members; they hold the profile and the pipe until then.
        for _ in 0..400 {
            if test_kill_process_group(group).is_err() {
                break;
            }
            sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Frame {
    Reply {
        id: u64,
        #[serde(default)]
        result: Value,
        error: Option<Fault>,
    },
    Event(Event),
    /// An event no lookup reads.
    Other(IgnoredAny),
}

#[derive(Deserialize)]
struct Fault {
    message: String,
}

/// The network events a lookup reads.
#[derive(Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Event {
    #[serde(rename = "Network.responseReceived", rename_all = "camelCase")]
    Response {
        request_id: String,
        r#type: String,
        response: Response,
    },
    #[serde(rename = "Network.loadingFinished", rename_all = "camelCase")]
    Finished { request_id: String },
    #[serde(rename = "Network.loadingFailed", rename_all = "camelCase")]
    Failed { request_id: String },
}

#[derive(Deserialize)]
pub struct Response {
    pub url: String,
    pub status: u16,
}

pub struct Browser<'berth> {
    commands: ChildStdin,
    frames: Receiver<Vec<u8>>,
    reader: Option<JoinHandle<()>>,
    group: Group,
    serial: u64,
    backlog: VecDeque<Event>,
    deadline: Instant,
    berth: PhantomData<&'berth Berth>,
}

impl<'berth> Browser<'berth> {
    /// Starts a browser on an empty profile. Every later wait ends at `deadline`.
    pub fn launch(
        binary: &Path,
        berth: &'berth Berth,
        agent: Option<&str>,
        deadline: Instant,
    ) -> Result<Self> {
        berth.scour()?;
        let mut profile = OsString::from("--user-data-dir=");
        profile.push(&berth.profile);
        let mut group = Group(
            Command::new("sh")
                .args(["-c", BOARD])
                .arg(binary)
                .args(["--headless=new", "--remote-debugging-pipe"])
                .arg(profile)
                .args([
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-blink-features=AutomationControlled",
                ])
                .args(agent.map(|agent| format!("--user-agent={agent}")))
                .arg("about:blank")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .with_context(|| format!("start {}", binary.display()))?,
        );
        let commands = group.0.stdin.take().context("browser command pipe")?;
        let answers = group.0.stdout.take().context("browser answer pipe")?;
        let (inbox, frames) = channel();
        let reader = Builder::new()
            .name("trackie-periscope".into())
            .spawn(move || {
                for frame in BufReader::new(answers).split(0) {
                    if !frame.is_ok_and(|frame| inbox.send(frame).is_ok()) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            commands,
            frames,
            reader: Some(reader),
            group,
            serial: 0,
            backlog: VecDeque::new(),
            deadline,
            berth: PhantomData,
        })
    }

    pub fn user_agent(&mut self) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Version {
            user_agent: String,
        }
        let Version { user_agent } = self.call(None, "Browser.getVersion", json!({}))?;
        Ok(user_agent)
    }

    pub fn open(&mut self) -> Result<Tab<'_, 'berth>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Target {
            target_id: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Attachment {
            session_id: String,
        }
        let Target { target_id } =
            self.call(None, "Target.createTarget", json!({ "url": "about:blank" }))?;
        let Attachment { session_id } = self.call(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )?;
        Ok(Tab {
            browser: self,
            session: session_id,
        })
    }

    fn call<R: DeserializeOwned>(
        &mut self,
        session: Option<&str>,
        method: &'static str,
        params: Value,
    ) -> Result<R> {
        self.serial += 1;
        let mut command = json!({ "id": self.serial, "method": method });
        command["params"] = params;
        if let Some(session) = session {
            command["sessionId"] = session.into();
        }
        let mut bytes = serde_json::to_vec(&command)?;
        bytes.push(0);
        self.commands
            .write_all(&bytes)
            .context("the browser closed its DevTools pipe")?;
        loop {
            match self.receive()? {
                Frame::Reply { id, result, error } if id == self.serial => {
                    if let Some(Fault { message }) = error {
                        bail!("{method}: {message}");
                    }
                    return serde_json::from_value(result)
                        .with_context(|| format!("unrecognized {method} reply"));
                }
                Frame::Reply { .. } | Frame::Other(_) => {}
                Frame::Event(event) => self.backlog.push_back(event),
            }
        }
    }

    fn receive(&self) -> Result<Frame> {
        let frame = self
            .frames
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => anyhow!("the browser did not finish in time"),
                RecvTimeoutError::Disconnected => anyhow!("the browser closed its DevTools pipe"),
            })?;
        serde_json::from_slice(&frame).context("unrecognized DevTools frame")
    }
}

impl Drop for Browser<'_> {
    fn drop(&mut self) {
        // The reader ends at the pipe's end, which the dead group leaves behind.
        self.group.kill();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub struct Tab<'browser, 'berth> {
    browser: &'browser mut Browser<'berth>,
    session: String,
}

impl Tab<'_, '_> {
    /// Starts reporting the tab's network traffic through [`Self::event`].
    pub fn watch(&mut self) -> Result<()> {
        self.call::<IgnoredAny>("Network.enable", json!({}))?;
        Ok(())
    }

    /// Returns once the document at `address` replaces the current one.
    pub fn navigate(&mut self, address: &str) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Navigation {
            error_text: Option<String>,
        }
        let Navigation { error_text } = self.call("Page.navigate", json!({ "url": address }))?;
        match error_text {
            Some(fault) => bail!("the browser could not open the page: {fault}"),
            None => Ok(()),
        }
    }

    pub fn evaluate<T: DeserializeOwned>(&mut self, expression: &str) -> Result<T> {
        #[derive(Deserialize)]
        struct Evaluation<T> {
            result: Remote<T>,
        }
        #[derive(Deserialize)]
        struct Remote<T> {
            value: T,
        }
        let Evaluation {
            result: Remote { value },
        } = self.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )?;
        Ok(value)
    }

    /// The next watched network event.
    pub fn event(&mut self) -> Result<Event> {
        loop {
            match self.browser.backlog.pop_front() {
                Some(event) => return Ok(event),
                None => match self.browser.receive()? {
                    Frame::Reply { .. } | Frame::Other(_) => {}
                    Frame::Event(event) => return Ok(event),
                },
            }
        }
    }

    /// The text body of a response whose loading has finished.
    pub fn body(&mut self, request: &str) -> Result<String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Body {
            body: String,
            base64_encoded: bool,
        }
        let Body {
            body,
            base64_encoded,
        } = self.call("Network.getResponseBody", json!({ "requestId": request }))?;
        ensure!(!base64_encoded, "the response body is not text");
        Ok(body)
    }

    pub fn rest(&self, pause: Duration) -> Result<()> {
        ensure!(
            Instant::now() + pause < self.browser.deadline,
            "the browser did not finish in time"
        );
        sleep(pause);
        Ok(())
    }

    fn call<R: DeserializeOwned>(&mut self, method: &'static str, params: Value) -> Result<R> {
        self.browser.call(Some(&self.session), method, params)
    }
}
