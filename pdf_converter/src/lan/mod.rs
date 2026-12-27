//! LAN discovery and authenticated, disk-streamed job intake.
//!
//! The transport uses a pairing-code-authenticated Noise PSK handshake and
//! encrypted, replay-protected TCP records. Metadata is bounded JSON, file
//! bytes are streamed to durable staging, and each file is SHA-256 verified.

use anyhow::{anyhow, Context, Result};
use argon2::Argon2;
use serde::{Deserialize, Serialize};
use snow::{params::NoiseParams, Builder as NoiseBuilder, TransportState};
use zeroize::Zeroizing;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const NOISE_PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const NOISE_PROLOGUE: &[u8] = b"PDFConverter-LAN-v2";
const MAX_NOISE_PLAINTEXT: usize = 60 * 1024;
const MAX_NOISE_CIPHERTEXT: usize = MAX_NOISE_PLAINTEXT + 16;

pub const LAN_PROTOCOL_VERSION: u16 = 2;
pub const LAN_DISCOVERY_PORT: u16 = 39_210;
pub const LAN_TCP_PORT: u16 = 39_211;
/// A folder or ZIP counts as one UI submission; it may expand into many PDFs.
pub const MAX_LAN_FILES: usize = 1_000;
pub const MAX_LAN_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_LAN_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const DISCOVERY_REQUEST: &[u8] = b"PDFCONVERTER_DISCOVER_V2";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const TRANSFER_BUFFER_BYTES: usize = 64 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);

/// Return a single safe filename for LAN manifests and host-side storage.
fn safe_file_name(path: &Path) -> Result<String> {
    let name = path.file_name().and_then(|value| value.to_str())
        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
        .ok_or_else(|| anyhow!("LAN input has no valid UTF-8 filename"))?;
    if name.chars().any(|character| character.is_control() || matches!(character, '/' | '\\')) {
        return Err(anyhow!("LAN input filename contains an unsafe character"));
    }
    Ok(name.to_owned())
}

/// Hash a file incrementally so large LAN uploads do not require buffering it.
fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("Could not open '{}' for hashing", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 { break; }
        hasher.update(&buffer[..count]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LanHostAdvertisement {
    pub protocol_version: u16,
    pub host_name: String,
    pub address: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LanFileManifest {
    pub file_name: String,
    pub byte_length: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LanJobManifest {
    pub protocol_version: u16,
    pub job_id: String,
    pub files: Vec<LanFileManifest>,
    /// Conversion methods requested by the submitting client.
    #[serde(default)]
    pub methods: Vec<String>,
}

/// Authenticated Noise transport over TCP. Each write becomes one bounded
/// AEAD record; Noise maintains independent send/receive nonces and rejects
/// replayed, reordered or modified records.
struct SecureLanStream {
    stream: TcpStream,
    transport: TransportState,
    pending_plaintext: Vec<u8>,
    pending_offset: usize,
}

impl std::fmt::Debug for SecureLanStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SecureLanStream")
            .field("peer", &self.stream.peer_addr().ok())
            .finish_non_exhaustive()
    }
}

impl SecureLanStream {
    fn new(stream: TcpStream, transport: TransportState) -> Self {
        Self { stream, transport, pending_plaintext: Vec::new(), pending_offset: 0 }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }
}

impl Read for SecureLanStream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() { return Ok(0); }
        while self.pending_offset >= self.pending_plaintext.len() {
            let mut length_bytes = [0u8; 4];
            self.stream.read_exact(&mut length_bytes)?;
            let length = u32::from_be_bytes(length_bytes) as usize;
            if !(16..=MAX_NOISE_CIPHERTEXT).contains(&length) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid encrypted LAN record length"));
            }
            let mut ciphertext = vec![0u8; length];
            self.stream.read_exact(&mut ciphertext)?;
            let mut plaintext = vec![0u8; length];
            let written = self.transport.read_message(&ciphertext, &mut plaintext)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("LAN transport authentication failed: {error}")))?;
            plaintext.truncate(written);
            if plaintext.is_empty() { continue; }
            self.pending_plaintext = plaintext;
            self.pending_offset = 0;
        }
        let available = &self.pending_plaintext[self.pending_offset..];
        let count = available.len().min(output.len());
        output[..count].copy_from_slice(&available[..count]);
        self.pending_offset += count;
        Ok(count)
    }
}

impl Write for SecureLanStream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if input.is_empty() { return Ok(0); }
        let count = input.len().min(MAX_NOISE_PLAINTEXT);
        let mut ciphertext = vec![0u8; count + 16];
        let written = self.transport.write_message(&input[..count], &mut ciphertext)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("Could not encrypt LAN record: {error}")))?;
        ciphertext.truncate(written);
        self.stream.write_all(&(ciphertext.len() as u32).to_be_bytes())?;
        self.stream.write_all(&ciphertext)?;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> { self.stream.flush() }
}

fn derive_lan_pairing_psk(pairing_code: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>> {
    if pairing_code.trim().len() < 8 {
        return Err(anyhow!("LAN pairing code must contain at least 8 characters"));
    }
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::default().hash_password_into(pairing_code.as_bytes(), salt, &mut key[..])
        .map_err(|error| anyhow!("Could not derive the LAN session key: {error}"))?;
    Ok(key)
}

fn write_noise_handshake_frame(stream: &mut TcpStream, message: &[u8]) -> Result<()> {
    if message.is_empty() || message.len() > u16::MAX as usize {
        return Err(anyhow!("Invalid LAN handshake frame length"));
    }
    stream.write_all(&(message.len() as u16).to_be_bytes())?;
    stream.write_all(message)?;
    Ok(())
}

fn read_noise_handshake_frame(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut length = [0u8; 2];
    stream.read_exact(&mut length).context("LAN peer closed during encrypted handshake")?;
    let length = u16::from_be_bytes(length) as usize;
    if length == 0 || length > 1024 {
        return Err(anyhow!("Invalid LAN handshake message length"));
    }
    let mut message = vec![0u8; length];
    stream.read_exact(&mut message)?;
    Ok(message)
}

fn authenticate_server(mut stream: TcpStream, pairing_code: &str) -> Result<SecureLanStream> {
    let params: NoiseParams = NOISE_PATTERN.parse().context("Invalid LAN Noise protocol configuration")?;
    let salt = *uuid::Uuid::new_v4().as_bytes();
    stream.write_all(&salt).context("Could not send LAN session salt")?;
    let message = read_noise_handshake_frame(&mut stream)?;
    let psk = derive_lan_pairing_psk(pairing_code, &salt)?;
    let mut handshake = NoiseBuilder::new(params).psk(0, &psk[..]).prologue(NOISE_PROLOGUE)
        .build_responder().context("Could not initialize LAN host handshake")?;
    let mut payload = vec![0u8; 1024];
    let payload_length = handshake.read_message(&message, &mut payload)
        .map_err(|error| anyhow!("LAN pairing authentication failed: {error}"))?;
    if payload_length != 0 { return Err(anyhow!("Unexpected data in LAN handshake")); }
    let mut response = vec![0u8; 1024];
    let response_length = handshake.write_message(&[], &mut response)
        .context("Could not complete LAN host handshake")?;
    write_noise_handshake_frame(&mut stream, &response[..response_length])?;
    let transport = handshake.into_transport_mode()
        .context("Could not establish encrypted LAN transport")?;
    Ok(SecureLanStream::new(stream, transport))
}

fn authenticate_client(mut stream: TcpStream, pairing_code: &str) -> Result<SecureLanStream> {
    let params: NoiseParams = NOISE_PATTERN.parse().context("Invalid LAN Noise protocol configuration")?;
    let mut salt = [0u8; 16];
    stream.read_exact(&mut salt).context("LAN host did not provide a session salt")?;
    let psk = derive_lan_pairing_psk(pairing_code, &salt)?;
    let mut handshake = NoiseBuilder::new(params).psk(0, &psk[..]).prologue(NOISE_PROLOGUE)
        .build_initiator().context("Could not initialize LAN client handshake")?;
    let mut message = vec![0u8; 1024];
    let message_length = handshake.write_message(&[], &mut message)
        .context("Could not start LAN client handshake")?;
    write_noise_handshake_frame(&mut stream, &message[..message_length])?;
    let response = read_noise_handshake_frame(&mut stream)?;
    let mut payload = vec![0u8; 1024];
    let payload_length = handshake.read_message(&response, &mut payload)
        .map_err(|error| anyhow!("LAN pairing authentication failed: {error}"))?;
    if payload_length != 0 { return Err(anyhow!("Unexpected data in LAN handshake")); }
    let transport = handshake.into_transport_mode()
        .context("Could not establish encrypted LAN transport")?;
    Ok(SecureLanStream::new(stream, transport))
}

#[derive(Debug)]
pub struct ReceivedLanJob {
    pub manifest: LanJobManifest,
    pub files: Vec<PathBuf>,
    stream: SecureLanStream,
}

impl ReceivedLanJob {
    /// Converts the validated transfer into the existing PDF worker's input
    /// shape. The files are already stored in durable host-side job storage.
    pub fn paths(&self) -> &[PathBuf] {
        &self.files
    }
}


/// One authenticated request accepted by a LAN host.
#[derive(Debug)]
pub enum LanRequest {
    Job(ReceivedLanJob),
    ResultsDownloaded { job_id: String },
}

/// Starts a TCP listener and a UDP broadcast discovery responder for this host.
pub struct LanHost {
    listener: TcpListener,
    pairing_code: Zeroizing<String>,
    advertisement: LanHostAdvertisement,
    discovery: LanDiscoveryResponder,
    auth_failures: Mutex<HashMap<IpAddr, AuthFailureState>>,
}

#[derive(Debug, Clone)]
struct AuthFailureState {
    failures: u8,
    blocked_until: Instant,
}

const AUTH_FAILURE_THRESHOLD: u8 = 5;
const AUTH_LOCKOUT: Duration = Duration::from_secs(60);
const MAX_TRACKED_AUTH_PEERS: usize = 4_096;

fn is_auth_blocked(
    failures: &Mutex<HashMap<IpAddr, AuthFailureState>>,
    peer: IpAddr,
    now: Instant,
) -> bool {
    let Ok(mut entries) = failures.lock() else { return true; };
    let state = entries.get(&peer).map(|state| (state.failures, state.blocked_until));
    match state {
        Some((failures, blocked_until))
            if failures >= AUTH_FAILURE_THRESHOLD && blocked_until > now => true,
        Some((failures, _)) if failures >= AUTH_FAILURE_THRESHOLD => {
            entries.remove(&peer);
            false
        }
        Some(_) => false,
        // If every tracking slot is occupied by an active lockout, fail closed
        // for new peers instead of allowing untracked authentication attempts.
        None => entries.len() >= MAX_TRACKED_AUTH_PEERS,
    }
}

fn record_auth_failure(
    failures: &Mutex<HashMap<IpAddr, AuthFailureState>>,
    peer: IpAddr,
    now: Instant,
) {
    if let Ok(mut entries) = failures.lock() {
        if !entries.contains_key(&peer) && entries.len() >= MAX_TRACKED_AUTH_PEERS {
            entries.retain(|_, state| state.failures >= AUTH_FAILURE_THRESHOLD && state.blocked_until > now);
            if entries.len() >= MAX_TRACKED_AUTH_PEERS {
                return;
            }
        }
        let state = entries.entry(peer).or_insert(AuthFailureState {
            failures: 0,
            blocked_until: now,
        });
        state.failures = state.failures.saturating_add(1);
        if state.failures >= AUTH_FAILURE_THRESHOLD {
            state.blocked_until = now + AUTH_LOCKOUT;
        }
    }
}

fn clear_auth_failures(
    failures: &Mutex<HashMap<IpAddr, AuthFailureState>>,
    peer: IpAddr,
) {
    if let Ok(mut entries) = failures.lock() {
        entries.remove(&peer);
    }
}

impl LanHost {
    pub fn bind(
        bind_address: impl ToSocketAddrs,
        host_name: impl Into<String>,
        pairing_code: impl Into<String>,
    ) -> Result<Self> {
        let pairing_code: String = pairing_code.into();
        if pairing_code.trim().len() < 8 {
            return Err(anyhow!("LAN pairing code must contain at least 8 characters"));
        }
        let pairing_code = Zeroizing::new(pairing_code);
        let listener = TcpListener::bind(bind_address).context("Could not bind the LAN host listener")?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let advertisement = LanHostAdvertisement {
            protocol_version: LAN_PROTOCOL_VERSION,
            host_name: host_name.into(),
            address: local.ip().to_string(),
            port: local.port(),
        };
        let discovery = LanDiscoveryResponder::start(local.port())?;
        Ok(Self {
            listener,
            pairing_code,
            advertisement,
            discovery,
            auth_failures: Mutex::new(HashMap::new()),
        })
    }

    pub fn advertisement(&self) -> &LanHostAdvertisement {
        &self.advertisement
    }

    /// Waits for one encrypted, authenticated upload or result-download request.
    /// Uploaded PDFs are retained in durable host storage before this returns.
    pub fn serve_result_download(&self, timeout: Duration) -> Result<()> {
        serve_result_download(&self.listener, self.pairing_code.as_str(), timeout)
    }

    /// Accepts either a new PDF submission or a reconnecting result request.
    pub fn accept_request(&self, timeout: Duration) -> Result<LanRequest> {
        let deadline = Instant::now() + timeout;
        let mut stream = loop {
            match self.listener.accept() {
                Ok((stream, _peer)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(anyhow!("Timed out waiting for a LAN client"));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(error).context("Could not accept a LAN client"),
            }
        };
        stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
        let peer = stream.peer_addr()?.ip();
        if is_auth_blocked(&self.auth_failures, peer, Instant::now()) {
            return Err(anyhow!("LAN authentication temporarily rate-limited for this client"));
        }
        let mut stream = match authenticate_server(stream, self.pairing_code.as_str()) {
            Ok(stream) => stream,
            Err(error) => {
                record_auth_failure(&self.auth_failures, peer, Instant::now());
                return Err(error);
            }
        };
        clear_auth_failures(&self.auth_failures, peer);
        let value: serde_json::Value = read_json_frame(&mut stream)?;
        if value.get("action").and_then(serde_json::Value::as_str) == Some("download_results") {
            let request: LanResultRequest = serde_json::from_value(value)?;
            validate_job_id(&request.job_id)?;
            serve_result_download_stream(&mut stream, &request.job_id)?;
            return Ok(LanRequest::ResultsDownloaded { job_id: request.job_id });
        }
        let manifest: LanJobManifest = serde_json::from_value(value)
            .context("LAN request was neither a valid job nor a result-download request")?;
        let received = receive_job_with_manifest(stream, manifest)?;
        Ok(LanRequest::Job(received))
    }

    pub fn accept_job(&self, timeout: Duration) -> Result<ReceivedLanJob> {
        let deadline = Instant::now() + timeout;
        let mut stream = loop {
            match self.listener.accept() {
                Ok((stream, _peer)) => break stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(anyhow!("Timed out waiting for a LAN client"));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(error).context("Could not accept a LAN client"),
            }
        };
        stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
        let peer = stream.peer_addr()?.ip();
        if is_auth_blocked(&self.auth_failures, peer, Instant::now()) {
            return Err(anyhow!("LAN authentication temporarily rate-limited for this client"));
        }
        let stream = match authenticate_server(stream, self.pairing_code.as_str()) {
            Ok(stream) => stream,
            Err(error) => {
                record_auth_failure(&self.auth_failures, peer, Instant::now());
                return Err(error);
            }
        };
        clear_auth_failures(&self.auth_failures, peer);
        receive_job(stream)
    }
}

impl Drop for LanHost {
    fn drop(&mut self) {
        let _ = &self.discovery;
    }
}

pub struct LanDiscoveryResponder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LanDiscoveryResponder {
    pub fn start(tcp_port: u16) -> Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", LAN_DISCOVERY_PORT))
            .context("Could not bind the LAN discovery port")?;
        socket.set_read_timeout(Some(Duration::from_millis(500)))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("pdf-converter-lan-discovery".into())
            .spawn(move || {
                let mut buffer = [0u8; 128];
                while !thread_stop.load(Ordering::Acquire) {
                    match socket.recv_from(&mut buffer) {
                        Ok((length, peer)) if &buffer[..length] == DISCOVERY_REQUEST => {
                            let advertisement = LanHostAdvertisement {
                                protocol_version: LAN_PROTOCOL_VERSION,
                                host_name: host_name(),
                                address: String::new(),
                                port: tcp_port,
                            };
                            if let Ok(payload) = serde_json::to_vec(&advertisement) {
                                let _ = socket.send_to(&payload, peer);
                            }
                        }
                        Ok(_) => {}
                        Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                        Err(_) => break,
                    }
                }
            })
            .context("Could not start the LAN discovery responder")?;
        Ok(Self { stop, thread: Some(thread) })
    }
}

impl Drop for LanDiscoveryResponder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Broadcasts a discovery request and returns unique compatible LAN hosts.
pub fn discover_hosts(timeout: Duration) -> Result<Vec<LanHostAdvertisement>> {
    let socket = UdpSocket::bind(("0.0.0.0", 0)).context("Could not open a LAN discovery socket")?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(150)))?;
    socket.send_to(DISCOVERY_REQUEST, ("255.255.255.255", LAN_DISCOVERY_PORT))?;
    let deadline = Instant::now() + timeout;
    let mut hosts = Vec::new();
    let mut buffer = [0u8; 2048];
    while Instant::now() < deadline {
        match socket.recv_from(&mut buffer) {
            Ok((length, peer)) => {
                if let Ok(mut host) = serde_json::from_slice::<LanHostAdvertisement>(&buffer[..length]) {
                    if host.protocol_version == LAN_PROTOCOL_VERSION {
                        host.address = peer.ip().to_string();
                        if !hosts.iter().any(|existing: &LanHostAdvertisement| {
                            existing.address == host.address && existing.port == host.port
                        }) {
                            hosts.push(host);
                        }
                    }
                }
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(error) => return Err(error).context("LAN discovery receive failed"),
        }
    }
    Ok(hosts)
}

/// Uploads a PDF job to a discovered or manually specified host.
pub fn upload_job(
    address: impl ToSocketAddrs,
    pairing_code: &str,
    job_id: impl Into<String>,
    files: &[PathBuf],
) -> Result<LanJobManifest> {
    upload_job_with_methods(address, pairing_code, job_id, files, &["Color_Source".into()])
}

/// Uploads a job and includes the selected conversion methods in its manifest.
pub fn upload_job_with_methods(
    address: impl ToSocketAddrs,
    pairing_code: &str,
    job_id: impl Into<String>,
    files: &[PathBuf],
    methods: &[String],
) -> Result<LanJobManifest> {
    upload_job_stream(address, pairing_code, job_id, files, methods).map(|(manifest, _stream)| manifest)
}

fn upload_job_stream(
    address: impl ToSocketAddrs,
    pairing_code: &str,
    job_id: impl Into<String>,
    files: &[PathBuf],
    methods: &[String],
) -> Result<(LanJobManifest, SecureLanStream)> {
    if files.is_empty() || files.len() > MAX_LAN_FILES {
        return Err(anyhow!("A LAN job must contain between 1 and {MAX_LAN_FILES} PDF files"));
    }
    let mut metadata = Vec::with_capacity(files.len());
    let mut total_bytes = 0u64;
    for path in files {
        let file_name = safe_file_name(path)?;
        let length = path.metadata()?.len();
        if length > MAX_LAN_FILE_BYTES {
            return Err(anyhow!("File '{}' exceeds the 2 GB LAN transfer limit", file_name));
        }
        total_bytes = total_bytes.checked_add(length).ok_or_else(|| anyhow!("LAN job size overflow"))?;
        if total_bytes > MAX_LAN_TOTAL_BYTES {
            return Err(anyhow!("LAN job exceeds the 4 GB total transfer limit"));
        }
        metadata.push(LanFileManifest { file_name, byte_length: length, sha256: sha256_file(path)? });
    }
    if methods.is_empty() || methods.iter().any(|method| !matches!(method.as_str(), "Color_Table" | "Color_Source")) {
        return Err(anyhow!("LAN job contains unsupported conversion methods"));
    }
    let job_id = job_id.into();
    validate_job_id(&job_id)?;
    let manifest = LanJobManifest {
        protocol_version: LAN_PROTOCOL_VERSION,
        job_id,
        files: metadata,
        methods: methods.to_vec(),
    };
    let mut stream = TcpStream::connect_timeout(
        &address.to_socket_addrs()?.next().ok_or_else(|| anyhow!("LAN host address did not resolve"))?,
        Duration::from_secs(10),
    ).context("Could not connect to the LAN host")?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    let mut stream = authenticate_client(stream, pairing_code)?;
    write_json_frame(&mut stream, &manifest)?;
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for (path, metadata) in files.iter().zip(&manifest.files) {
        let mut file = File::open(path).with_context(|| format!("Could not open '{}'", path.display()))?;
        let mut remaining = metadata.byte_length;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..wanted])?;
            if read == 0 {
                return Err(anyhow!("File '{}' changed or ended during LAN transfer", metadata.file_name));
            }
            stream.write_all(&buffer[..read])?;
            remaining -= read as u64;
        }
        if file.metadata()?.len() != metadata.byte_length {
            return Err(anyhow!("File '{}' changed during LAN transfer", metadata.file_name));
        }
    }
    let acknowledgement: TransferAcknowledgement = read_json_frame(&mut stream)?;
    if !acknowledgement.accepted {
        return Err(anyhow!("LAN host rejected the upload: {}", acknowledgement.message));
    }
    Ok((manifest, stream))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TransferAcknowledgement {
    accepted: bool,
    message: String,
}

fn receive_job(mut stream: SecureLanStream) -> Result<ReceivedLanJob> {
    let manifest: LanJobManifest = read_json_frame(&mut stream)?;
    receive_job_with_manifest(stream, manifest)
}

fn receive_job_with_manifest(mut stream: SecureLanStream, manifest: LanJobManifest) -> Result<ReceivedLanJob> {
    validate_manifest(&manifest)?;
    // Uploaded inputs must survive a host restart so the SQLite job record can
    // safely resume from its verified per-method checkpoints. Stage them in a
    // job-specific durable folder rather than a process-scoped TempDir.
    let jobs_root = lan_data_directory()?.join("jobs");
    std::fs::create_dir_all(&jobs_root).context("Could not create durable LAN job storage")?;
    let job_root = jobs_root.join(&manifest.job_id);
    if job_root.exists() {
        return Err(anyhow!("This LAN job ID has already been received or retained on this host"));
    }
    let workspace = tempfile::Builder::new().prefix(".lan-staging-").tempdir_in(&jobs_root)
        .context("Could not create a staging folder for the LAN upload")?;
    let staging_root = workspace.path().to_path_buf();
    let input_root = staging_root.join("inputs");
    std::fs::create_dir(&input_root)?;
    let mut paths = Vec::with_capacity(manifest.files.len());
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for (index, metadata) in manifest.files.iter().enumerate() {
        let path = input_root.join(format!("input-{:04}.pdf", index + 1));
        let mut output = File::create(&path)?;
        let mut hasher = Sha256::new();
        let mut remaining = metadata.byte_length;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            stream.read_exact(&mut buffer[..wanted])
                .with_context(|| format!("LAN upload ended before '{}' was fully received", metadata.file_name))?;
            output.write_all(&buffer[..wanted])?;
            hasher.update(&buffer[..wanted]);
            remaining -= wanted as u64;
        }
        output.sync_all()?;
        let actual = hex::encode(hasher.finalize());
        if !actual.eq_ignore_ascii_case(&metadata.sha256) {
            return Err(anyhow!("SHA-256 verification failed for uploaded file '{}'", metadata.file_name));
        }
        paths.push(path);
    }
    let request_path = staging_root.join("request.json");
    let temporary_request_path = staging_root.join("request.json.tmp");
    std::fs::write(&temporary_request_path, serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&temporary_request_path, &request_path)?;
    // Publish the complete, hash-verified upload atomically. A crash during
    // transfer leaves only a disposable staging folder, never a resumable job.
    std::fs::rename(&staging_root, &job_root)
        .context("Could not commit the verified LAN input set to durable storage")?;
    for path in &mut paths {
        let file_name = path.file_name().ok_or_else(|| anyhow!("Staged LAN input has no file name"))?;
        *path = job_root.join("inputs").join(file_name);
    }
    write_json_frame(&mut stream, &TransferAcknowledgement {
        accepted: true,
        message: format!("Validated {} PDF file(s); inputs retained for recovery", paths.len()),
    })?;
    drop(workspace);
    Ok(ReceivedLanJob { manifest, files: paths, stream })
}

fn validate_manifest(manifest: &LanJobManifest) -> Result<()> {
    if manifest.protocol_version != LAN_PROTOCOL_VERSION {
        return Err(anyhow!("Unsupported LAN protocol version {}", manifest.protocol_version));
    }
    validate_job_id(&manifest.job_id)?;
    if manifest.files.is_empty() || manifest.files.len() > MAX_LAN_FILES {
        return Err(anyhow!("LAN job file count must be between 1 and {MAX_LAN_FILES}"));
    }
    if manifest.methods.is_empty() || manifest.methods.iter().any(|method| !matches!(method.as_str(), "Color_Table" | "Color_Source")) {
        return Err(anyhow!("LAN job contains unsupported conversion methods"));
    }
    let mut total = 0u64;
    for file in &manifest.files {
        if file.file_name.trim().is_empty() || file.file_name.len() > 255
            || file.file_name.chars().any(|character| matches!(character, '/' | '\\' | ':'))
            || file.file_name == "." || file.file_name == ".." {
            return Err(anyhow!("LAN job contains an unsafe file name"));
        }
        if !file.file_name.to_ascii_lowercase().ends_with(".pdf") {
            return Err(anyhow!("LAN upload accepts PDF files only"));
        }
        if file.byte_length > MAX_LAN_FILE_BYTES {
            return Err(anyhow!("A LAN file exceeds the 2 GB transfer limit"));
        }
        if file.sha256.len() != 64 || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(anyhow!("LAN file has an invalid SHA-256 value"));
        }
        total = total.checked_add(file.byte_length).ok_or_else(|| anyhow!("LAN job size overflow"))?;
    }
    if total > MAX_LAN_TOTAL_BYTES {
        return Err(anyhow!("LAN job exceeds the 4 GB total transfer limit"));
    }
    Ok(())
}

fn write_json_frame<T: Serialize>(stream: &mut impl Write, value: &T) -> Result<()> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_MANIFEST_BYTES {
        return Err(anyhow!("LAN metadata frame is too large"));
    }
    stream.write_all(&(payload.len() as u32).to_be_bytes())?;
    stream.write_all(&payload)?;
    Ok(())
}

fn read_json_frame<T: for<'de> Deserialize<'de>>(stream: &mut impl Read) -> Result<T> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length).context("LAN peer closed before metadata frame")?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_MANIFEST_BYTES {
        return Err(anyhow!("LAN metadata frame length is invalid"));
    }
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}

fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "PDF Converter Host".to_string())
}


/// Durable host-side result metadata. Result bytes are copied into a stable
/// per-job folder before a client is told that a job is ready.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanResultManifest {
    pub protocol_version: u16,
    pub job_id: String,
    pub files: Vec<LanFileManifest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LanResultRequest {
    action: String,
    job_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LanResultReply {
    ready: bool,
    message: String,
    manifest: Option<LanResultManifest>,
}

/// Reconciles fully uploaded, durable LAN input folders with SQLite history.
/// This closes the small crash window between accepting an upload and starting
/// its worker process. Existing history rows are left untouched.
pub fn recover_pending_host_jobs(settings: &crate::storage::settings::AppSettings) -> Result<usize> {
    use crate::{
        core::models::{ConversionMethod, JobItem},
        storage::history::JobHistoryStore,
    };
    let jobs_root = lan_data_directory()?.join("jobs");
    if !jobs_root.is_dir() {
        return Ok(0);
    }
    let mut history = JobHistoryStore::open_default()?;
    let mut recovered = 0usize;
    for entry in std::fs::read_dir(&jobs_root)? {
        let entry = entry?;
        let job_root = entry.path();
        if !job_root.is_dir() || entry.file_name().to_string_lossy().starts_with(".lan-staging-") {
            continue;
        }
        let request_path = job_root.join("request.json");
        if !request_path.is_file() {
            continue;
        }
        let manifest: LanJobManifest = serde_json::from_slice(&std::fs::read(&request_path)?)
            .with_context(|| format!("Saved LAN request '{}' is invalid", request_path.display()))?;
        validate_manifest(&manifest)?;
        if entry.file_name().to_string_lossy() != manifest.job_id {
            anyhow::bail!("Retained LAN folder name does not match its job manifest");
        }
        if history.contains_job(&manifest.job_id)? {
            continue;
        }
        let mut items = Vec::with_capacity(manifest.files.len());
        for (index, metadata) in manifest.files.iter().enumerate() {
            let path = job_root.join("inputs").join(format!("input-{:04}.pdf", index + 1));
            if !path.is_file()
                || path.metadata()?.len() != metadata.byte_length
                || !sha256_file(&path)?.eq_ignore_ascii_case(&metadata.sha256)
            {
                anyhow::bail!("Retained LAN input '{}' is missing or failed integrity verification", metadata.file_name);
            }
            items.push(JobItem {
                path,
                display_name: metadata.file_name.clone(),
                sha256: Some(metadata.sha256.clone()),
                source_kind: "LAN".into(),
                archive_path: None,
            });
        }
        let methods = manifest.methods.iter().map(|method| match method.as_str() {
            "Color_Table" => Ok(ConversionMethod::BilingualTable),
            "Color_Source" => Ok(ConversionMethod::WordConversion),
            _ => Err(anyhow!("Unsupported conversion method in retained LAN request")),
        }).collect::<Result<Vec<_>>>()?;
        if history.register_interrupted_lan_job(&manifest.job_id, &items, &methods, settings)? {
            recovered += 1;
        }
    }
    Ok(recovered)
}

/// Keeps the converted file's own name, which carries the original PDF name.
/// Names that would collide on Windows get a number.
fn result_file_name(source: &Path, used: &mut std::collections::HashSet<String>) -> String {
    let clean = |text: &str| text.chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect::<String>();
    let extension = clean(source.extension().and_then(|value| value.to_str()).unwrap_or("doc"));
    let full = clean(source.file_stem().and_then(|value| value.to_str()).unwrap_or("converted"));
    // The manifest limits a name to 255 bytes.
    let mut stem = String::new();
    for character in full.chars() {
        if stem.len() + character.len_utf8() > 200 {
            break;
        }
        stem.push(character);
    }
    let mut name = format!("{stem}.{extension}");
    let mut number = 2;
    while !used.insert(name.to_lowercase()) {
        name = format!("{stem} ({number}).{extension}");
        number += 1;
    }
    name
}

/// Stores converted files under the user's local application-data directory.
/// The caller should invoke this only after the worker has closed each output.
pub fn persist_results(job_id: &str, outputs: &[PathBuf]) -> Result<LanResultManifest> {
    validate_job_id(job_id)?;
    if outputs.is_empty() || outputs.len() > MAX_LAN_FILES * 2 {
        return Err(anyhow!("A LAN result must contain between 1 and 60 output files"));
    }
    let root = lan_data_directory()?.join("results").join(job_id);
    std::fs::create_dir_all(&root).context("Could not create durable LAN result folder")?;
    let mut files = Vec::with_capacity(outputs.len());
    let mut total_bytes = 0u64;
    let mut used_names = std::collections::HashSet::new();
    for source in outputs {
        if !source.is_file() {
            return Err(anyhow!("LAN output is missing: {}", source.display()));
        }
        let file_name = result_file_name(source, &mut used_names);
        let destination = root.join(&file_name);
        std::fs::copy(source, &destination)
            .with_context(|| format!("Could not retain LAN result '{}'", source.display()))?;
        let byte_length = destination.metadata()?.len();
        if byte_length > MAX_LAN_FILE_BYTES {
            let _ = std::fs::remove_file(&destination);
            return Err(anyhow!("LAN result '{}' exceeds the 2 GB transfer limit", file_name));
        }
        total_bytes = total_bytes.checked_add(byte_length).ok_or_else(|| anyhow!("LAN result size overflow"))?;
        if total_bytes > MAX_LAN_TOTAL_BYTES {
            return Err(anyhow!("LAN results exceed the 4 GB total transfer limit"));
        }
        files.push(LanFileManifest {
            file_name,
            byte_length,
            sha256: sha256_file(&destination)?,
        });
    }
    let manifest = LanResultManifest {
        protocol_version: LAN_PROTOCOL_VERSION,
        job_id: job_id.to_string(),
        files,
    };
    let manifest_path = root.join("manifest.json");
    let temporary = root.join("manifest.json.tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&temporary, &manifest_path)?;
    Ok(manifest)
}

/// Handles one authenticated reconnect request for a previously completed job.
/// The retained files stay on the host; each client retrieval is read-only.
pub fn serve_result_download(listener: &TcpListener, pairing_code: &str, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _peer)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(anyhow!("Timed out waiting for a LAN result request"));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error).context("Could not accept a LAN result request"),
        }
    };
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    let mut stream = authenticate_server(stream, pairing_code)?;
    let request: LanResultRequest = read_json_frame(&mut stream)?;
    if request.action != "download_results" {
        return Err(anyhow!("Unsupported LAN request"));
    }
    serve_result_download_stream(&mut stream, &request.job_id)
}

fn serve_result_download_stream(stream: &mut SecureLanStream, job_id: &str) -> Result<()> {
    validate_job_id(job_id)?;
    let root = lan_data_directory()?.join("results").join(job_id);
    let manifest: LanResultManifest = serde_json::from_slice(
        &std::fs::read(root.join("manifest.json"))
            .context("No completed results are retained for this job")?
    ).context("Saved LAN result manifest is invalid")?;
    if manifest.job_id != job_id {
        return Err(anyhow!("Saved LAN result manifest does not match the requested job"));
    }
    validate_result_manifest(&manifest)?;
    write_json_frame(stream, &LanResultReply {
        ready: true,
        message: "Results are ready".into(),
        manifest: Some(manifest.clone()),
    })?;
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for item in &manifest.files {
        let path = root.join(&item.file_name);
        if !path.is_file() || sha256_file(&path)? != item.sha256 {
            return Err(anyhow!("A retained result failed host-side integrity verification"));
        }
        let mut file = File::open(path)?;
        let mut remaining = item.byte_length;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..wanted])?;
            if read == 0 { return Err(anyhow!("A retained result ended unexpectedly")); }
            stream.write_all(&buffer[..read])?;
            remaining -= read as u64;
        }
    }
    Ok(())
}

/// Reconnects to a host and retrieves a completed job's retained outputs.
/// Downloaded files are staged in a job-specific folder under destination.
pub fn download_results(
    address: impl ToSocketAddrs,
    pairing_code: &str,
    job_id: &str,
    destination: &Path,
) -> Result<Vec<PathBuf>> {
    validate_job_id(job_id)?;
    let socket_address = address.to_socket_addrs()?.next()
        .ok_or_else(|| anyhow!("LAN host address did not resolve"))?;
    let mut stream = TcpStream::connect_timeout(&socket_address, Duration::from_secs(10))
        .context("Could not reconnect to the LAN host")?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    let mut stream = authenticate_client(stream, pairing_code)?;
    write_json_frame(&mut stream, &LanResultRequest {
        action: "download_results".into(),
        job_id: job_id.to_string(),
    })?;
    let reply: LanResultReply = read_json_frame(&mut stream)?;
    if !reply.ready {
        return Err(anyhow!("LAN host has not completed this job: {}", reply.message));
    }
    let manifest = reply.manifest.ok_or_else(|| anyhow!("LAN host returned no result manifest"))?;
    if manifest.job_id != job_id {
        return Err(anyhow!("LAN host returned results for a different job"));
    }
    validate_result_manifest(&manifest)?;
    std::fs::create_dir_all(destination)?;
    let job_folder = destination.join(job_id);
    std::fs::create_dir_all(&job_folder)?;
    let mut outputs = Vec::with_capacity(manifest.files.len());
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for item in &manifest.files {
        if item.file_name.is_empty() || item.file_name.len() > 255
            || item.file_name.chars().any(|character| matches!(character, '/' | '\\' | ':'))
            || item.byte_length > MAX_LAN_FILE_BYTES
            || item.sha256.len() != 64
            || !item.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(anyhow!("LAN host returned unsafe result metadata"));
        }
        let path = job_folder.join(&item.file_name);
        let mut output = File::create(&path)?;
        let mut hasher = Sha256::new();
        let mut remaining = item.byte_length;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            stream.read_exact(&mut buffer[..wanted])
                .context("LAN connection ended before all results were downloaded")?;
            output.write_all(&buffer[..wanted])?;
            hasher.update(&buffer[..wanted]);
            remaining -= wanted as u64;
        }
        output.sync_all()?;
        if !hex::encode(hasher.finalize()).eq_ignore_ascii_case(&item.sha256) {
            let _ = std::fs::remove_file(&path);
            return Err(anyhow!("Downloaded result '{}' failed SHA-256 verification", item.file_name));
        }
        outputs.push(path);
    }
    Ok(outputs)
}


/// Runs one uploaded LAN job on the host's local conversion worker and
/// retains every completed output before reporting success to the caller.
/// The verified input files remain in durable host storage while the worker runs.
pub fn process_received_job(
    mut received: ReceivedLanJob,
    settings: crate::storage::settings::AppSettings,
) -> Result<LanResultManifest> {
    use crate::{
        core::models::{ConversionMethod, JobItem},
        worker::{WorkerEvent, WorkerHandle},
    };
    let methods = received.manifest.methods.iter().map(|method| match method.as_str() {
        "Color_Table" => Ok(ConversionMethod::BilingualTable),
        "Color_Source" => Ok(ConversionMethod::WordConversion),
        _ => Err(anyhow!("Unsupported LAN conversion method")),
    }).collect::<Result<Vec<_>>>()?;
    let items = received.files.iter().zip(&received.manifest.files).map(|(path, metadata)| {
        Ok(JobItem {
            path: path.clone(),
            display_name: metadata.file_name.clone(),
            sha256: Some(metadata.sha256.clone()),
            source_kind: "LAN".into(),
            archive_path: None,
        })
    }).collect::<Result<Vec<_>>>()?;
    let job_id = received.manifest.job_id.clone();
    let worker = match WorkerHandle::spawn_lan_host_job(job_id.clone(), items, methods, settings) {
        Ok(worker) => worker,
        Err(error) => {
            let _ = write_json_frame(&mut received.stream, &LanResultReply {
                ready: false,
                message: format!("The host could not start the conversion worker: {error:#}"),
                manifest: None,
            });
            return Err(error);
        }
    };
    let mut outputs = Vec::new();
    let mut finished = false;
    while !finished {
        match worker.try_recv() {
            Ok(WorkerEvent::OutputCreated { output_path, .. }) => outputs.push(output_path),
            Ok(WorkerEvent::Finished { .. }) => finished = true,
            Ok(_) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(50)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                return Err(anyhow!("LAN conversion worker disconnected before completion"));
            }
        }
    }
    if outputs.is_empty() {
        let _ = write_json_frame(&mut received.stream, &LanResultReply {
            ready: false,
            message: "The host did not produce any converted output files.".into(),
            manifest: None,
        });
        return Err(anyhow!("The host completed the LAN job without producing any output files"));
    }
    let manifest = persist_results(&job_id, &outputs)?;
    // Results are already durable before transmission begins. If this socket
    // has dropped, the client can reconnect and request the same job_id.
    let root = lan_data_directory()?.join("results").join(&job_id);
    write_json_frame(&mut received.stream, &LanResultReply {
        ready: true,
        message: "Conversion completed; results are ready".into(),
        manifest: Some(manifest.clone()),
    })?;
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for item in &manifest.files {
        let mut file = File::open(root.join(&item.file_name))?;
        let mut remaining = item.byte_length;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..wanted])?;
            if read == 0 { return Err(anyhow!("A retained LAN result ended unexpectedly")); }
            received.stream.write_all(&buffer[..read])?;
            remaining -= read as u64;
        }
    }
    Ok(manifest)
}

/// Uploads a job and waits on the same connection for the host's converted
/// outputs. If the connection drops, the host still retains results by job ID.
pub fn submit_job_and_receive_results(
    address: impl ToSocketAddrs,
    pairing_code: &str,
    job_id: impl Into<String>,
    files: &[PathBuf],
    methods: &[String],
    destination: &Path,
) -> Result<Vec<PathBuf>> {
    let (manifest, mut stream) = upload_job_stream(address, pairing_code, job_id, files, methods)?;
    // Conversion can take substantially longer than the 30-second transfer
    // timeout. Keep the authenticated client session open while the host works.
    stream.set_read_timeout(Some(Duration::from_secs(12 * 60 * 60)))?;
    let reply: LanResultReply = read_json_frame(&mut stream)
        .context("Upload succeeded, but the client connection ended before results arrived. Reconnect with the job ID to retrieve them.")?;
    if !reply.ready {
        return Err(anyhow!("Host has not completed the conversion: {}", reply.message));
    }
    let result_manifest = reply.manifest.ok_or_else(|| anyhow!("Host returned no result manifest"))?;
    if result_manifest.job_id != manifest.job_id {
        return Err(anyhow!("Host returned a result for a different job"));
    }
    validate_result_manifest(&result_manifest)?;
    std::fs::create_dir_all(destination)?;
    let job_folder = destination.join(&manifest.job_id);
    std::fs::create_dir_all(&job_folder)?;
    let mut outputs = Vec::with_capacity(result_manifest.files.len());
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for item in &result_manifest.files {
        if item.file_name.is_empty() || item.file_name.len() > 255
            || item.file_name.chars().any(|character| matches!(character, '/' | '\\' | ':'))
            || item.byte_length > MAX_LAN_FILE_BYTES
            || item.sha256.len() != 64
            || !item.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(anyhow!("Host returned unsafe result metadata"));
        }
        let path = job_folder.join(&item.file_name);
        let mut output = File::create(&path)?;
        let mut hasher = Sha256::new();
        let mut remaining = item.byte_length;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            stream.read_exact(&mut buffer[..wanted])
                .context("Client connection dropped while receiving converted files. Reconnect using the saved job ID.")?;
            output.write_all(&buffer[..wanted])?;
            hasher.update(&buffer[..wanted]);
            remaining -= wanted as u64;
        }
        output.sync_all()?;
        if !hex::encode(hasher.finalize()).eq_ignore_ascii_case(&item.sha256) {
            let _ = std::fs::remove_file(&path);
            return Err(anyhow!("Downloaded result '{}' failed SHA-256 verification", item.file_name));
        }
        outputs.push(path);
    }
    Ok(outputs)
}

fn validate_result_manifest(manifest: &LanResultManifest) -> Result<()> {
    if manifest.protocol_version != LAN_PROTOCOL_VERSION || manifest.files.is_empty()
        || manifest.files.len() > MAX_LAN_FILES * 2 {
        return Err(anyhow!("LAN result manifest is invalid"));
    }
    let mut total = 0u64;
    for file in &manifest.files {
        if file.file_name.is_empty() || file.file_name.len() > 255
            || file.file_name.chars().any(|character| matches!(character, '/' | '\\' | ':'))
            || file.file_name == "." || file.file_name == ".."
            || file.byte_length > MAX_LAN_FILE_BYTES
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(anyhow!("LAN result manifest contains unsafe file metadata"));
        }
        total = total.checked_add(file.byte_length).ok_or_else(|| anyhow!("LAN result size overflow"))?;
    }
    if total > MAX_LAN_TOTAL_BYTES {
        return Err(anyhow!("LAN results exceed the 4 GB total transfer limit"));
    }
    Ok(())
}

fn validate_job_id(job_id: &str) -> Result<()> {
    if job_id.is_empty() || job_id.len() > 128
        || !job_id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) {
        return Err(anyhow!("LAN job identifier is invalid"));
    }
    Ok(())
}

fn lan_data_directory() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    Ok(base.join("PDF Converter").join("LAN"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn lan_results_keep_original_names_without_colliding() {
        let mut used = std::collections::HashSet::new();
        let first = result_file_name(Path::new("a/Manual_Color_Source.doc"), &mut used);
        let second = result_file_name(Path::new("b/manual_Color_Source.doc"), &mut used);
        assert_eq!(first, "Manual_Color_Source.doc");
        assert_eq!(second, "manual_Color_Source (2).doc");
    }

    use super::*;

    #[test]
    fn manifest_rejects_unsafe_names_and_non_pdf_files() {
        let mut manifest = LanJobManifest {
            protocol_version: LAN_PROTOCOL_VERSION,
            job_id: "job-1".into(),
            methods: vec!["Color_Source".into()],
            files: vec![LanFileManifest {
                file_name: "../outside.pdf".into(),
                byte_length: 10,
                sha256: "a".repeat(64),
            }],
        };
        assert!(validate_manifest(&manifest).is_err());
        manifest.files[0].file_name = "notes.txt".into();
        assert!(validate_manifest(&manifest).is_err());
    }

    #[test]
    fn legacy_plaintext_lan_protocol_version_is_rejected() {
        let manifest = LanJobManifest {
            protocol_version: 1,
            job_id: "legacy-protocol-job".into(),
            methods: vec!["Color_Source".into()],
            files: vec![LanFileManifest {
                file_name: "sample.pdf".into(),
                byte_length: 12,
                sha256: "a".repeat(64),
            }],
        };
        assert!(validate_manifest(&manifest).is_err());
        assert_eq!(LAN_PROTOCOL_VERSION, 2);
    }

    #[test]
    fn manifest_rejects_windows_path_separators_and_drive_prefixes() {
        let mut manifest = LanJobManifest {
            protocol_version: LAN_PROTOCOL_VERSION,
            job_id: "job-path".into(),
            methods: vec!["Color_Source".into()],
            files: vec![LanFileManifest {
                file_name: "safe.pdf".into(),
                byte_length: 10,
                sha256: "a".repeat(64),
            }],
        };
        for unsafe_name in ["folder\\report.pdf", "folder/report.pdf", "C:report.pdf"] {
            manifest.files[0].file_name = unsafe_name.into();
            assert!(validate_manifest(&manifest).is_err(), "accepted {unsafe_name}");
        }
    }

    #[test]
    fn repeated_failed_pairing_attempts_are_temporarily_rate_limited() {
        let failures = Mutex::new(HashMap::new());
        let peer: IpAddr = "192.0.2.10".parse().unwrap();
        let now = Instant::now();
        assert!(!is_auth_blocked(&failures, peer, now));
        for attempt in 1..=AUTH_FAILURE_THRESHOLD {
            record_auth_failure(&failures, peer, now);
            assert_eq!(
                is_auth_blocked(&failures, peer, now),
                attempt == AUTH_FAILURE_THRESHOLD,
                "unexpected lockout state after {attempt} failures"
            );
        }
        assert!(!is_auth_blocked(&failures, peer, now + AUTH_LOCKOUT + Duration::from_secs(1)));
        clear_auth_failures(&failures, peer);
        assert!(!is_auth_blocked(&failures, peer, now));
    }

    #[test]
    fn saturated_pairing_table_rejects_untracked_peers() {
        let failures = Mutex::new(HashMap::new());
        let now = Instant::now();
        {
            let mut entries = failures.lock().unwrap();
            for index in 0..MAX_TRACKED_AUTH_PEERS {
                let peer: IpAddr = format!("2001:db8::{index:x}").parse().unwrap();
                entries.insert(peer, AuthFailureState {
                    failures: AUTH_FAILURE_THRESHOLD,
                    blocked_until: now + AUTH_LOCKOUT,
                });
            }
        }

        let untracked_peer: IpAddr = "2001:db8::ffff".parse().unwrap();
        assert!(is_auth_blocked(&failures, untracked_peer, now));
        record_auth_failure(&failures, untracked_peer, now);
        assert_eq!(failures.lock().unwrap().len(), MAX_TRACKED_AUTH_PEERS);
    }

    #[test]
    fn host_rejects_short_pairing_codes_before_opening_listener() {
        let result = LanHost::bind(("127.0.0.1", 0), "test-host", "short");
        assert!(result.is_err());
    }

    #[test]
    fn job_ids_reject_path_traversal_and_invalid_characters() {
        for value in ["../job", "job\\\\name", "job/name", "", "job?query"] {
            assert!(validate_job_id(value).is_err(), "accepted {value}");
        }
        assert!(validate_job_id("job-123_safe").is_ok());
    }

    #[test]
    fn result_manifest_enforces_safe_names_and_total_size() {
        let mut manifest = LanResultManifest {
            protocol_version: LAN_PROTOCOL_VERSION,
            job_id: "job-result".into(),
            files: vec![LanFileManifest {
                file_name: "result.docx".into(),
                byte_length: 12,
                sha256: "b".repeat(64),
            }],
        };
        assert!(validate_result_manifest(&manifest).is_ok());
        manifest.files[0].file_name = "../escape.docx".into();
        assert!(validate_result_manifest(&manifest).is_err());
        manifest.files[0].file_name = "result.docx".into();
        manifest.files[0].byte_length = MAX_LAN_FILE_BYTES + 1;
        assert!(validate_result_manifest(&manifest).is_err());
    }

    #[test]
    fn manifest_rejects_oversized_jobs_and_invalid_hashes() {
        let mut manifest = LanJobManifest {
            protocol_version: LAN_PROTOCOL_VERSION,
            job_id: "job-1".into(),
            methods: vec!["Color_Source".into()],
            files: vec![LanFileManifest {
                file_name: "sample.pdf".into(),
                byte_length: MAX_LAN_FILE_BYTES + 1,
                sha256: "z".repeat(64),
            }],
        };
        assert!(validate_manifest(&manifest).is_err());
        manifest.files[0].byte_length = 10;
        assert!(validate_manifest(&manifest).is_err());
    }

    #[test]
    fn host_and_client_establish_encrypted_bidirectional_transport() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut secure = authenticate_server(stream, "local-pairing-secret").unwrap();
            let request: serde_json::Value = read_json_frame(&mut secure).unwrap();
            assert_eq!(request["action"], "encrypted-test");
            write_json_frame(&mut secure, &serde_json::json!({"accepted": true})).unwrap();
        });
        let client = TcpStream::connect(address).unwrap();
        let mut secure = authenticate_client(client, "local-pairing-secret").unwrap();
        write_json_frame(&mut secure, &serde_json::json!({"action": "encrypted-test"})).unwrap();
        let response: serde_json::Value = read_json_frame(&mut secure).unwrap();
        assert_eq!(response["accepted"], true);
        server.join().unwrap();
    }

    #[test]
    fn lan_handshake_rejects_a_different_pairing_code() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            authenticate_server(stream, "correct-pairing-secret").is_err()
        });
        let client = TcpStream::connect(address).unwrap();
        assert!(authenticate_client(client, "incorrect-pairing-secret").is_err());
        assert!(server.join().unwrap());
    }

    fn noise_transport_pair() -> (TransportState, TransportState) {
        let initiator_params: NoiseParams = NOISE_PATTERN.parse().unwrap();
        let responder_params: NoiseParams = NOISE_PATTERN.parse().unwrap();
        let psk = derive_lan_pairing_psk("local-pairing-secret", b"test-salt-123456").unwrap();
        let mut initiator = NoiseBuilder::new(initiator_params).psk(0, &psk[..]).prologue(NOISE_PROLOGUE).build_initiator().unwrap();
        let mut responder = NoiseBuilder::new(responder_params).psk(0, &psk[..]).prologue(NOISE_PROLOGUE).build_responder().unwrap();
        let mut message_one = vec![0u8; 1024];
        let length_one = initiator.write_message(&[], &mut message_one).unwrap();
        let mut payload = vec![0u8; 1024];
        responder.read_message(&message_one[..length_one], &mut payload).unwrap();
        let mut message_two = vec![0u8; 1024];
        let length_two = responder.write_message(&[], &mut message_two).unwrap();
        initiator.read_message(&message_two[..length_two], &mut payload).unwrap();
        (initiator.into_transport_mode().unwrap(), responder.into_transport_mode().unwrap())
    }

    #[test]
    fn encrypted_transport_rejects_tampered_records() {
        let (mut sender, mut receiver) = noise_transport_pair();
        let mut ciphertext = vec![0u8; 128];
        let length = sender.write_message(b"authenticated payload", &mut ciphertext).unwrap();
        ciphertext[length - 1] ^= 0x80;
        let mut plaintext = vec![0u8; 128];
        assert!(receiver.read_message(&ciphertext[..length], &mut plaintext).is_err());
    }

    #[test]
    fn encrypted_transport_rejects_replayed_records() {
        let (mut sender, mut receiver) = noise_transport_pair();
        let mut ciphertext = vec![0u8; 128];
        let length = sender.write_message(b"one-time record", &mut ciphertext).unwrap();
        let mut plaintext = vec![0u8; 128];
        receiver.read_message(&ciphertext[..length], &mut plaintext).unwrap();
        assert!(receiver.read_message(&ciphertext[..length], &mut plaintext).is_err());
    }

    #[test]
    fn client_receives_results_over_the_original_authenticated_connection() {
        let workspace = tempfile::tempdir().unwrap();
        let input = workspace.path().join("source.pdf");
        std::fs::write(&input, b"%PDF-1.7\\nsource fixture").unwrap();
        let result_bytes = b"test docx payload";
        let result_hash = hex::encode(Sha256::digest(result_bytes));
        let job_id = format!("job-live-{}", uuid::Uuid::new_v4());
        let retained_job_id = job_id.clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let secure = authenticate_server(stream, "local-pairing-secret").unwrap();
            let mut received = receive_job(secure).unwrap();
            let result_manifest = LanResultManifest {
                protocol_version: LAN_PROTOCOL_VERSION,
                job_id: received.manifest.job_id.clone(),
                files: vec![LanFileManifest {
                    file_name: "result-01.docx".into(),
                    byte_length: result_bytes.len() as u64,
                    sha256: result_hash,
                }],
            };
            write_json_frame(&mut received.stream, &LanResultReply {
                ready: true,
                message: "complete".into(),
                manifest: Some(result_manifest),
            }).unwrap();
            received.stream.write_all(result_bytes).unwrap();
        });
        let destination = workspace.path().join("downloaded");
        let paths = submit_job_and_receive_results(
            address,
            "local-pairing-secret",
            job_id,
            &[input],
            &["Color_Source".into()],
            &destination,
        ).unwrap();
        server.join().unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), result_bytes);
        std::fs::remove_dir_all(lan_data_directory().unwrap().join("jobs").join(retained_job_id)).ok();
    }

    #[test]
    fn upload_job_streams_and_hash_verifies_files() {
        let input = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(input.path(), b"%PDF-1.7\nminimal test fixture").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        let expected_job_id = job_id.clone();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let secure = authenticate_server(stream, "local-pairing-secret").unwrap();
            receive_job(secure).unwrap()
        });
        let manifest = upload_job(address, "local-pairing-secret", job_id, &[input.path().to_path_buf()]).unwrap();
        let received = server.join().unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert!(received.files[0].starts_with(lan_data_directory().unwrap().join("jobs").join(&expected_job_id)));
        assert_eq!(std::fs::read(&received.files[0]).unwrap(), b"%PDF-1.7\nminimal test fixture");
        let retained_input = received.files[0].clone();
        drop(received);
        assert!(retained_input.is_file(), "LAN inputs must survive the received-job object being dropped");
        std::fs::remove_dir_all(lan_data_directory().unwrap().join("jobs").join(expected_job_id)).ok();
    }
}
