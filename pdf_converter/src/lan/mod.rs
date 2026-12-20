//! LAN discovery and authenticated, disk-streamed job intake.
//!
//! The transport is deliberately bounded: metadata is length-prefixed JSON,
//! file bytes are streamed to a temporary directory, and each file is checked
//! against its declared SHA-256 before it can be handed to the worker.

use anyhow::{anyhow, Context, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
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
use tempfile::TempDir;

type HmacSha256 = Hmac<Sha256>;

pub const LAN_PROTOCOL_VERSION: u16 = 1;
pub const LAN_DISCOVERY_PORT: u16 = 39_210;
pub const LAN_TCP_PORT: u16 = 39_211;
/// A folder or ZIP counts as one UI submission; it may expand into many PDFs.
pub const MAX_LAN_FILES: usize = 1_000;
pub const MAX_LAN_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_LAN_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const DISCOVERY_REQUEST: &[u8] = b"PDFCONVERTER_DISCOVER_V1";
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const TRANSFER_BUFFER_BYTES: usize = 64 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);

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

#[derive(Debug)]
pub struct ReceivedLanJob {
    pub manifest: LanJobManifest,
    pub workspace: TempDir,
    pub files: Vec<PathBuf>,
    stream: TcpStream,
}

impl ReceivedLanJob {
    /// Converts the validated transfer into the existing PDF worker's input
    /// shape. The workspace must remain alive for the duration of processing.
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
    pairing_code: String,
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
        let pairing_code = pairing_code.into();
        if pairing_code.trim().len() < 8 {
            return Err(anyhow!("LAN pairing code must contain at least 8 characters"));
        }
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

    /// Waits for one authenticated client upload. The returned temporary
    /// workspace owns the uploaded PDFs and must be retained while processing.
    /// Waits for one authenticated result-download request from a reconnecting client.
    pub fn serve_result_download(&self, timeout: Duration) -> Result<()> {
        serve_result_download(&self.listener, &self.pairing_code, timeout)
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
        if let Err(error) = authenticate_server(&mut stream, &self.pairing_code) {
            record_auth_failure(&self.auth_failures, peer, Instant::now());
            return Err(error);
        }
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
        let received = receive_job_with_manifest(&mut stream, manifest)?;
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
        if let Err(error) = authenticate_server(&mut stream, &self.pairing_code) {
            record_auth_failure(&self.auth_failures, peer, Instant::now());
            return Err(error);
        }
        clear_auth_failures(&self.auth_failures, peer);
        receive_job(&mut stream)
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
) -> Result<(LanJobManifest, TcpStream)> {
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
    authenticate_client(&mut stream, pairing_code)?;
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

fn receive_job(stream: &mut TcpStream) -> Result<ReceivedLanJob> {
    let manifest: LanJobManifest = read_json_frame(stream)?;
    receive_job_with_manifest(stream, manifest)
}

fn receive_job_with_manifest(stream: &mut TcpStream, manifest: LanJobManifest) -> Result<ReceivedLanJob> {
    validate_manifest(&manifest)?;
    let workspace = tempfile::Builder::new().prefix("pdf-lan-job-").tempdir()
        .context("Could not create a temporary LAN job workspace")?;
    let mut paths = Vec::with_capacity(manifest.files.len());
    let mut buffer = vec![0u8; TRANSFER_BUFFER_BYTES];
    for (index, metadata) in manifest.files.iter().enumerate() {
        let path = workspace.path().join(format!("input-{:02}.pdf", index + 1));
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
    write_json_frame(stream, &TransferAcknowledgement {
        accepted: true,
        message: format!("Validated {} PDF file(s)", paths.len()),
    })?;
    Ok(ReceivedLanJob { manifest, workspace, files: paths, stream: stream.try_clone()? })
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

fn authenticate_server(stream: &mut TcpStream, pairing_code: &str) -> Result<()> {
    let challenge = *uuid::Uuid::new_v4().as_bytes();
    stream.write_all(&challenge)?;
    let mut proof = [0u8; 32];
    stream.read_exact(&mut proof).context("LAN client did not provide an authentication proof")?;
    let mut mac = HmacSha256::new_from_slice(pairing_code.as_bytes())
        .map_err(|_| anyhow!("Invalid LAN pairing code"))?;
    mac.update(&challenge);
    mac.verify_slice(&proof).map_err(|_| anyhow!("LAN pairing authentication failed"))?;
    Ok(())
}

fn authenticate_client(stream: &mut TcpStream, pairing_code: &str) -> Result<()> {
    if pairing_code.trim().len() < 8 {
        return Err(anyhow!("LAN pairing code must contain at least 8 characters"));
    }
    let mut challenge = [0u8; 16];
    stream.read_exact(&mut challenge).context("LAN host did not send an authentication challenge")?;
    let mut mac = HmacSha256::new_from_slice(pairing_code.as_bytes())
        .map_err(|_| anyhow!("Invalid LAN pairing code"))?;
    mac.update(&challenge);
    stream.write_all(&mac.finalize().into_bytes())?;
    Ok(())
}

fn write_json_frame<T: Serialize>(stream: &mut TcpStream, value: &T) -> Result<()> {
    let payload = serde_json::to_vec(value)?;
    if payload.len() > MAX_MANIFEST_BYTES {
        return Err(anyhow!("LAN metadata frame is too large"));
    }
    stream.write_all(&(payload.len() as u32).to_be_bytes())?;
    stream.write_all(&payload)?;
    Ok(())
}

fn read_json_frame<T: for<'de> Deserialize<'de>>(stream: &mut TcpStream) -> Result<T> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length == 0 || length > MAX_MANIFEST_BYTES {
        return Err(anyhow!("LAN metadata frame length is invalid"));
    }
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).context("LAN metadata frame contains invalid JSON")
}

fn safe_file_name(path: &Path) -> Result<String> {
    let name = path.file_name().and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("LAN input has an invalid file name"))?;
    if name.is_empty() || name.len() > 255 || name.chars().any(|character| matches!(character, '/' | '\\' | ':')) {
        return Err(anyhow!("LAN input file name is unsafe"));
    }
    if !name.to_ascii_lowercase().ends_with(".pdf") {
        return Err(anyhow!("LAN mode accepts PDF files only"));
    }
    Ok(name.to_string())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; TRANSFER_BUFFER_BYTES];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 { break; }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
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
    for (index, source) in outputs.iter().enumerate() {
        if !source.is_file() {
            return Err(anyhow!("LAN output is missing: {}", source.display()));
        }
        let extension = source.extension().and_then(|value| value.to_str()).unwrap_or("bin");
        let safe_extension = extension.chars().take(8)
            .filter(|character| character.is_ascii_alphanumeric()).collect::<String>();
        let file_name = format!("result-{:02}.{}", index + 1, if safe_extension.is_empty() { "bin" } else { safe_extension.as_str() });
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
    authenticate_server(&mut stream, pairing_code)?;
    let request: LanResultRequest = read_json_frame(&mut stream)?;
    if request.action != "download_results" {
        return Err(anyhow!("Unsupported LAN request"));
    }
    serve_result_download_stream(&mut stream, &request.job_id)
}

fn serve_result_download_stream(stream: &mut TcpStream, job_id: &str) -> Result<()> {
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
    authenticate_client(&mut stream, pairing_code)?;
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
/// The received workspace remains alive until the worker has finished.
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
    fn host_and_client_authentication_accept_the_same_pairing_code() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            authenticate_server(&mut stream, "local-pairing-secret").unwrap();
        });
        let mut client = TcpStream::connect(address).unwrap();
        authenticate_client(&mut client, "local-pairing-secret").unwrap();
        server.join().unwrap();
    }

    #[test]
    fn client_receives_results_over_the_original_authenticated_connection() {
        let workspace = tempfile::tempdir().unwrap();
        let input = workspace.path().join("source.pdf");
        std::fs::write(&input, b"%PDF-1.7\\nsource fixture").unwrap();
        let result_bytes = b"test docx payload";
        let result_hash = hex::encode(Sha256::digest(result_bytes));
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            authenticate_server(&mut stream, "local-pairing-secret").unwrap();
            let mut received = receive_job(&mut stream).unwrap();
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
            "job-live",
            &[input],
            &["Color_Source".into()],
            &destination,
        ).unwrap();
        server.join().unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), result_bytes);
    }

    #[test]
    fn upload_job_streams_and_hash_verifies_files() {
        let input = tempfile::Builder::new().suffix(".pdf").tempfile().unwrap();
        std::fs::write(input.path(), b"%PDF-1.7\nminimal test fixture").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            authenticate_server(&mut stream, "local-pairing-secret").unwrap();
            receive_job(&mut stream).unwrap()
        });
        let manifest = upload_job(address, "local-pairing-secret", "job-2", &[input.path().to_path_buf()]).unwrap();
        let received = server.join().unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(std::fs::read(&received.files[0]).unwrap(), b"%PDF-1.7\nminimal test fixture");
    }
}
