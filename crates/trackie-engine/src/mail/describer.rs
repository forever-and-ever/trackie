//! Names what a parcel holds by having a local language model read the letter. The model
//! runs as `llama-server` in a sandbox with no network and no files but itself, reached over
//! a socket, and lives only as long as its [`Describer`].

use std::env::{split_paths, var_os};
use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::{available_parallelism, sleep};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use serde_json::json;
use tempfile::TempDir;

use super::sieve::Letter;
use crate::TrackingNumber;

/// How long the model may take to load.
const RAISING: Duration = Duration::from_secs(180);
/// How long it may take over one letter.
const READING: Duration = Duration::from_secs(300);
const CHARGE: &str = "You label parcels for the person receiving them. You are given a \
    shipping e-mail. Name the merchant that sold the goods by its trading name alone, never \
    an e-mail address. Say what the parcel contains in at most 50 characters, as a shopper \
    would label the box: the product, not the order, the carrier or the delivery. Shorten a \
    long product name to the words that identify it; of several products, name the main one \
    and count the rest. If the e-mail names no product, work out the kind of goods from the \
    merchant and from whatever the e-mail does say. Leave contents empty only when nothing \
    supports even that.";

pub struct Describer {
    server: Child,
    room: TempDir,
}

impl Describer {
    /// Starts the model. Fails without `llama-server` and `bwrap` on `PATH`: the model never
    /// runs unconfined.
    pub fn raise(model: &Path) -> Result<Self> {
        let model = model
            .canonicalize()
            .with_context(|| format!("find the model {}", model.display()))?;
        let server = on_path("llama-server")?;
        let room = tempfile::Builder::new()
            .prefix("trackie-describer")
            .tempdir()?;
        // Half the processors: the physical cores of a machine with two threads to each.
        let threads = available_parallelism().map_or(1, |count| (count.get() / 2).max(1));
        let mut command = Command::new("nice");
        command
            .args([
                "-n",
                "19",
                "bwrap",
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
            ])
            .args(["--clearenv", "--ro-bind", "/usr", "/usr"])
            .args([
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib64",
                "/lib64",
            ])
            .args(["--ro-bind-try", "/etc/ld.so.cache", "/etc/ld.so.cache"])
            .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
            .arg("--ro-bind")
            .arg(&server)
            .arg("/llama-server")
            .arg("--ro-bind")
            .arg(&model)
            .arg("/model.gguf")
            .arg("--bind")
            .arg(room.path())
            .arg("/room")
            .args([
                "/llama-server",
                "--model",
                "/model.gguf",
                "--host",
                "/room/describer.sock",
            ])
            .args(["--ctx-size", "8192", "--parallel", "1", "--no-webui"])
            // A label wants no deliberation, which on a processor costs many times the answer.
            // Some models deliberate even when told not to, so the budget ends it at once.
            .args(["--reasoning", "off", "--reasoning-budget", "0"])
            .args(["--threads", &threads.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut describer = Self {
            server: command.spawn().context("start the confined llama-server")?,
            room,
        };
        let deadline = Instant::now() + RAISING;
        loop {
            if let Some(exit) = describer.server.try_wait()? {
                bail!("the confined llama-server ended at once: {exit}");
            }
            if describer
                .ask("GET", "/health", None, Duration::from_secs(5))
                .is_ok()
            {
                return Ok(describer);
            }
            ensure!(Instant::now() < deadline, "the model did not load in time");
            sleep(Duration::from_millis(250));
        }
    }

    /// What the letter says the parcel holds and who sold it, as one description; `None` if
    /// the model finds neither.
    pub fn describe(&self, letter: &Letter, number: &TrackingNumber) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Answer {
            choices: [Choice; 1],
        }
        #[derive(Deserialize)]
        struct Choice {
            message: Message,
            finish_reason: String,
        }
        #[derive(Deserialize)]
        struct Message {
            content: String,
            #[serde(default)]
            reasoning_content: String,
        }
        #[derive(Deserialize)]
        struct Label {
            merchant: String,
            contents: String,
        }
        let letter = format!(
            "Tracking number: {number}\nFrom: {}\nSubject: {}\n\n{}",
            letter.sender, letter.subject, letter.text
        );
        let request = json!({
            "messages": [
                { "role": "system", "content": CHARGE },
                { "role": "user", "content": letter },
            ],
            "temperature": 0,
            "max_tokens": 96,
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "label",
                    "strict": true,
                    "schema": {
                        "type": "object",
                        "properties": {
                            "merchant": { "type": "string", "maxLength": 40 },
                            "contents": { "type": "string", "maxLength": 80 },
                        },
                        "required": ["merchant", "contents"],
                        "additionalProperties": false,
                    },
                },
            },
        });
        let answer = self.ask(
            "POST",
            "/v1/chat/completions",
            Some(&serde_json::to_vec(&request)?),
            READING,
        )?;
        let Answer {
            choices:
                [
                    Choice {
                        message:
                            Message {
                                content,
                                reasoning_content,
                            },
                        finish_reason,
                    },
                ],
        } = serde_json::from_slice(&answer).context("unrecognized model answer")?;
        let Label { merchant, contents } = serde_json::from_str(&content).with_context(|| {
            format!(
                "the model gave no label in {} characters, stopping for {finish_reason:?} after \
                 {} of deliberation",
                content.chars().count(),
                reasoning_content.chars().count()
            )
        })?;
        let parts: Vec<_> = [contents.trim(), merchant.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        Ok((!parts.is_empty()).then(|| parts.join(" · ")))
    }

    /// One HTTP exchange over the socket; the body of a 200 answer.
    fn ask(
        &self,
        method: &str,
        target: &str,
        body: Option<&[u8]>,
        patience: Duration,
    ) -> Result<Vec<u8>> {
        let mut stream = UnixStream::connect(self.room.path().join("describer.sock"))?;
        stream.set_read_timeout(Some(patience))?;
        stream.set_write_timeout(Some(patience))?;
        let body = body.unwrap_or_default();
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: describer\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )?;
        stream.write_all(body)?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer)?;
        let split = answer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .context("the model server answered no HTTP")?;
        let head = String::from_utf8_lossy(&answer[..split]).to_ascii_lowercase();
        ensure!(
            head.starts_with("http/1.1 200"),
            "the model server answered {}",
            head.lines().next().unwrap_or_default()
        );
        ensure!(
            !head.contains("transfer-encoding: chunked"),
            "the model server answered in chunks"
        );
        Ok(answer.split_off(split + 4))
    }
}

impl Drop for Describer {
    fn drop(&mut self) {
        // The sandbox dies with its bwrap.
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn on_path(program: &str) -> Result<std::path::PathBuf> {
    split_paths(&var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
        .with_context(|| format!("no {program} on PATH"))?
        .canonicalize()
        .with_context(|| format!("resolve {program}"))
}
