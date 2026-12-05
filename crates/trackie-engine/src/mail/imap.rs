//! The few IMAP commands a watcher needs, over TLS, and none that change the mailbox.

use std::io::{self, BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::net::{IpAddr, TcpStream, ToSocketAddrs as _};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, ring, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme,
    StreamOwned,
};
use serde::Deserialize;

const CONNECT: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(60);
/// Servers may drop a connection idle for half an hour; the watcher asks anew before that.
const IDLE: Duration = Duration::from_mins(25);
/// How much of one message is read. A shipping notice is far smaller; what is cut off a
/// larger message is attachments.
const BODY: usize = 1 << 20;

/// When the connection turns to TLS.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// After the greeting, by `STARTTLS`.
    #[default]
    StartTls,
    /// Before anything is said.
    Tls,
}

/// One untagged response: its text, and the literals the text announced.
struct Line {
    text: String,
    literals: Vec<Vec<u8>>,
}

pub struct Session {
    stream: BufReader<StreamOwned<ClientConnection, TcpStream>>,
    serial: u32,
}

impl Session {
    /// Connects and logs in. A loopback server, which no authority can vouch for, is trusted
    /// by the certificate it first presented: `pin` if one is known, else the one returned.
    pub fn open(
        host: &str,
        port: u16,
        security: Security,
        user: &str,
        password: &str,
        pin: Option<&[u8]>,
    ) -> Result<(Self, Option<Vec<u8>>)> {
        let address = (host, port)
            .to_socket_addrs()
            .with_context(|| format!("resolve {host}"))?
            .next()
            .with_context(|| format!("{host} has no address"))?;
        let mut socket = TcpStream::connect_timeout(&address, CONNECT)
            .with_context(|| format!("connect to {host}:{port}"))?;
        socket.set_read_timeout(Some(ANSWER))?;
        socket.set_write_timeout(Some(ANSWER))?;
        if matches!(security, Security::StartTls) {
            ensure!(
                plain_line(&mut socket)?.starts_with("* OK"),
                "{host}:{port} did not greet as an IMAP server"
            );
            socket.write_all(b"s STARTTLS\r\n")?;
            loop {
                let line = plain_line(&mut socket)?;
                if let Some(status) = line.strip_prefix("s ") {
                    ensure!(status.starts_with("OK"), "{host}:{port} offers no STARTTLS");
                    break;
                }
            }
        }
        let loopback = host == "localhost" || host.parse().is_ok_and(|ip: IpAddr| ip.is_loopback());
        let provider = Arc::new(ring::default_provider());
        let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()?;
        let config = if loopback {
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(Pinned {
                    known: pin.map(<[u8]>::to_vec),
                    provider,
                }))
                .with_no_client_auth()
        } else {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            builder.with_root_certificates(roots).with_no_client_auth()
        };
        let name = ServerName::try_from(host.to_owned())
            .with_context(|| format!("{host} is no server name"))?;
        let mut connection = ClientConnection::new(Arc::new(config), name)?;
        while connection.is_handshaking() {
            connection
                .complete_io(&mut socket)
                .with_context(|| format!("secure the connection to {host}:{port}"))?;
        }
        let presented = connection
            .peer_certificates()
            .and_then(<[_]>::first)
            .filter(|_| loopback)
            .map(|certificate| certificate.to_vec());
        let mut session = Self {
            stream: BufReader::new(StreamOwned::new(connection, socket)),
            serial: 0,
        };
        if matches!(security, Security::Tls) {
            ensure!(
                session.line()?.text.starts_with("* OK"),
                "{host}:{port} did not greet as an IMAP server"
            );
        }
        session.command(
            "log in",
            &format!("LOGIN {} {}", quoted(user)?, quoted(password)?),
        )?;
        Ok((session, presented))
    }

    /// The socket, for ending a wait from another thread.
    pub fn socket(&self) -> io::Result<TcpStream> {
        self.stream.get_ref().sock.try_clone()
    }

    /// Opens `folder` read-only and returns its `UIDVALIDITY`.
    pub fn examine(&mut self, folder: &str) -> Result<u32> {
        self.command(
            "open the mail folder",
            &format!("EXAMINE {}", quoted(folder)?),
        )?
        .iter()
        .find_map(|line| {
            let (_, rest) = line.text.split_once("[UIDVALIDITY ")?;
            rest.split_once(']')?.0.parse().ok()
        })
        .context("the mail server gave the folder no UIDVALIDITY")
    }

    /// The message numbers matching `criteria`, ascending.
    pub fn search(&mut self, criteria: &str) -> Result<Vec<u32>> {
        let mut found: Vec<u32> = self
            .command("search the mail folder", &format!("UID SEARCH {criteria}"))?
            .iter()
            .filter_map(|line| line.text.strip_prefix("* SEARCH"))
            .flat_map(str::split_ascii_whitespace)
            .filter_map(|number| number.parse().ok())
            .collect();
        found.sort_unstable();
        Ok(found)
    }

    /// The message's first [`BODY`] bytes, without marking it read; `None` once it is gone.
    pub fn fetch(&mut self, message: u32) -> Result<Option<Vec<u8>>> {
        Ok(self
            .command(
                "read a message",
                &format!("UID FETCH {message} (BODY.PEEK[]<0.{BODY}>)"),
            )?
            .into_iter()
            .filter(|line| line.text.contains(" FETCH "))
            .find_map(|line| line.literals.into_iter().next()))
    }

    /// Waits until the server announces a new message or [`IDLE`] has passed. `false` if the
    /// server cannot wait so.
    pub fn idle(&mut self) -> Result<bool> {
        self.serial += 1;
        let tag = format!("t{} ", self.serial);
        self.send(&format!("{tag}IDLE"))?;
        loop {
            let line = self.line()?;
            if line.text.starts_with('+') {
                break;
            }
            if line.text.starts_with(&tag) {
                return Ok(false);
            }
        }
        self.stream.get_ref().sock.set_read_timeout(Some(IDLE))?;
        loop {
            match self.read() {
                Ok(line) if line.text.ends_with(" EXISTS") => break,
                Ok(_) => {}
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    break;
                }
                Err(error) => return Err(error).context("wait for mail"),
            }
        }
        self.stream.get_ref().sock.set_read_timeout(Some(ANSWER))?;
        self.send("DONE")?;
        while !self.line()?.text.starts_with(&tag) {}
        Ok(true)
    }

    /// Sends the command and returns its untagged responses once the server has accepted it.
    fn command(&mut self, purpose: &str, command: &str) -> Result<Vec<Line>> {
        self.serial += 1;
        let tag = format!("t{} ", self.serial);
        self.send(&format!("{tag}{command}"))?;
        let mut lines = Vec::new();
        loop {
            let line = self.line()?;
            let Some(status) = line.text.strip_prefix(&tag) else {
                lines.push(line);
                continue;
            };
            ensure!(
                status.starts_with("OK"),
                "the mail server would not {purpose}: {status}"
            );
            return Ok(lines);
        }
    }

    fn send(&mut self, line: &str) -> Result<()> {
        let stream = self.stream.get_mut();
        stream
            .write_all(format!("{line}\r\n").as_bytes())
            .and_then(|()| stream.flush())
            .context("the mail server closed the connection")
    }

    fn line(&mut self) -> Result<Line> {
        self.read().context("the mail server stopped answering")
    }

    fn read(&mut self) -> io::Result<Line> {
        let mut line = Line {
            text: String::new(),
            literals: Vec::new(),
        };
        loop {
            let mut bytes = Vec::new();
            if self.stream.read_until(b'\n', &mut bytes)? == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            line.text
                .push_str(String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']));
            // A line ending in `{n}` continues with n raw bytes and then more of the line.
            let Some(size) = line
                .text
                .strip_suffix('}')
                .and_then(|text| text.rsplit_once('{'))
                .and_then(|(_, size)| size.parse::<usize>().ok())
            else {
                return Ok(line);
            };
            if size > BODY {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "oversized IMAP literal",
                ));
            }
            let mut literal = vec![0; size];
            self.stream.read_exact(&mut literal)?;
            line.literals.push(literal);
        }
    }
}

/// One line of the conversation before TLS, read without buffering past it.
fn plain_line(socket: &mut TcpStream) -> Result<String> {
    let mut line = Vec::new();
    let mut byte = [0];
    while byte[0] != b'\n' {
        socket
            .read_exact(&mut byte)
            .context("the mail server stopped answering")?;
        line.push(byte[0]);
        ensure!(line.len() <= 4096, "the mail server's greeting is overlong");
    }
    Ok(String::from_utf8_lossy(&line).trim_end().to_owned())
}

fn quoted(text: &str) -> Result<String> {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii() && !byte.is_ascii_control())
    {
        bail!("the mail login and folder must be plain ASCII");
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', r"\\").replace('"', "\\\"")
    ))
}

/// Trusts the one certificate known, or the first presented where none is.
#[derive(Debug)]
struct Pinned {
    known: Option<Vec<u8>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match &self.known {
            Some(known) if known.as_slice() != end_entity.as_ref() => Err(rustls::Error::General(
                "the mail server presents another certificate than the one first trusted".into(),
            )),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
