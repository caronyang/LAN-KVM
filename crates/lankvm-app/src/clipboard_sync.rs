//! Cross-machine clipboard sync (text / image / files / rich formats).
//!
//! Transport is a small length-prefixed postcard protocol over TCP 45875.
//! Only the paired `client` side listens; the paired `master` side connects
//! and retries until the peer is reachable. Frames are bidirectional, so a
//! copy on either machine reaches the other.
//!
//! Rich formats (`HTML Format`, `Rich Text Format`, `XML Spreadsheet`) are
//! carried next to the plain text, which is what lets a copied Excel range
//! paste as a table instead of a block of text. Peers that predate the rich
//! frame simply fail to decode it and keep receiving text frames.
//!
//! Echo suppression: after a remote frame is written to the local clipboard,
//! the watcher is acknowledged and a short window suppresses the resulting
//! local change so it is not sent back.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use lankvm_clipboard::{ClipboardContent, ClipboardWatcher};
use serde::{Deserialize, Serialize};

use crate::state::{config_dir, App, PairedPeer};

pub const CLIPBOARD_PORT: u16 = 45_875;

const MAGIC: u32 = 0x4C4B_4342; // "LKCB"
const VERSION: u16 = 1;

/// Hard cap for a single frame. Files are bundled per copy operation, so this
/// also caps how much file payload one paste can carry.
const MAX_FRAME: usize = 192 * 1024 * 1024;
const MAX_FILES_TOTAL: usize = 128 * 1024 * 1024;
const MAX_FILES: usize = 200;
/// A copied folder becomes one tree frame. Entries include directories, so
/// the limit is higher than the flat file limit but still bounded.
const MAX_TREE_ENTRIES: usize = 5000;
const MAX_TREE_DEPTH: usize = 32;
/// Streamed folder transfers no longer have to fit one postcard frame. They
/// are bounded by total bytes and entry count instead; memory stays flat
/// because files travel as 1 MiB chunks.
const MAX_STREAM_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MAX_STREAM_ENTRIES: usize = 200_000;
const TREE_CHUNK: usize = 1024 * 1024;
const TREE_PROGRESS_STEP: u64 = 128 * 1024 * 1024;
/// Folder transfers at least this large get the on-screen progress window;
/// smaller ones finish before it would be useful.
const TREE_UI_THRESHOLD: u64 = 128 * 1024 * 1024;
/// Explorer can bump the clipboard sequence more than once for a single copy.
/// Ignore an identical manifest inside this window instead of sending GBs
/// twice.
const TREE_DEDUPE_WINDOW: Duration = Duration::from_secs(120);
/// Report only the first few skipped children; a huge folder can otherwise
/// write thousands of log lines and slow the scan down.
const MAX_SKIP_LOGS: usize = 10;
/// Excel's HTML can be surprisingly large because it inlines style rules.
const MAX_RICH_FORMAT: usize = 48 * 1024 * 1024;
const MAX_RICH_TOTAL: usize = 64 * 1024 * 1024;
const HEARTBEAT: Duration = Duration::from_secs(10);

/// Bumped for every accepted connection; older sessions see a mismatch and
/// exit, so a reconnect never leaves two writers fighting over the clipboard.
static CONN_GEN: AtomicU64 = AtomicU64::new(0);

/// True while a remote frame is being written to the local clipboard. The
/// writer must not consume the resulting sequence change during this window.
static APPLYING: AtomicBool = AtomicBool::new(false);
/// Sequence number produced by our own clipboard write. Exactly this one change
/// is ignored; a user copy right after it still goes through.
static SUPPRESSED_SEQ: AtomicU64 = AtomicU64::new(u64::MAX);
/// Fingerprint and time of the last frame we applied. Guards against Windows
/// or a clipboard viewer re-announcing the same content right after our write
/// (a user re-copy later is not affected because the window is short).
static LAST_APPLIED: Mutex<Option<(u64, Instant)>> = Mutex::new(None);
/// Time a folder was applied. Explorer can bump the clipboard sequence again
/// after our drop list is written; without this the local writer would send the
/// whole tree straight back. A re-copy after the short window is unaffected.
static LAST_TREE_APPLIED: Mutex<Option<Instant>> = Mutex::new(None);
/// The bundle currently referenced by the clipboard. Older bundles are removed
/// as soon as the clipboard moves on, so repeated copies do not accumulate
/// temporary files on disk.
static CURRENT_BUNDLE: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Paths queued by the explicit "Send with LAN-KVM" action. The value holds the
/// batch and the earliest time it may be sent (a short coalescing window).
static EXPLICIT_SEND: Mutex<Option<(Vec<PathBuf>, Instant)>> = Mutex::new(None);
static LINK_READY: AtomicBool = AtomicBool::new(false);
const BUNDLE_MARKER: &str = ".lankvm-partial";
const REANNOUNCE_WINDOW: Duration = Duration::from_secs(3);

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    magic: u32,
    version: u16,
    id: String,
    name: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct WireFile {
    name: String,
    data: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct WireFormat {
    name: String,
    data: Vec<u8>,
}

/// One item of a copied directory tree. `path` is relative to the bundle root
/// and uses `/` separators; `data` is `None` for a directory.
#[derive(Debug, Serialize, Deserialize)]
struct WireEntry {
    path: String,
    data: Option<Vec<u8>>,
}

/// One planned item in a streamed folder transfer. Directories carry no
/// payload; files announce their exact byte count so the receiver can write
/// chunks straight to disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TreeMeta {
    path: String,
    dir: bool,
    size: u64,
}

/// Sent once before the file chunks. The manifest is small (tens of bytes per
/// entry) and lets the receiver pre-create every directory and detect a
/// truncated transfer.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TreeManifest {
    entries: Vec<TreeMeta>,
    total_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
enum Frame {
    Ping,
    Text(String),
    Image {
        width: u32,
        height: u32,
        png: Vec<u8>,
    },
    Files(Vec<WireFile>),
    /// Plain text plus rich clipboard formats, so the peer can paste with
    /// formatting (Excel tables, Word styles). Added after `Files`, so the
    /// wire tags of the existing variants do not move.
    Rich {
        text: String,
        formats: Vec<WireFormat>,
    },
    /// Copied folder(s) with their internal layout preserved. Kept for
    /// decoding frames from 1.1.15 / 1.1.16 peers; new peers always stream.
    Tree(Vec<WireEntry>),
    /// Streamed folder transfer: manifest, then `TreeChunk` frames carrying the
    /// file bytes in manifest order, then `TreeEnd`. Appended after `Tree`, so
    /// older peers still decode tags 0-5 exactly as before.
    TreeStart(TreeManifest),
    TreeChunk(Vec<u8>),
    TreeEnd,
    TreeAbort(String),
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_zh(app: &Arc<App>) -> bool {
    app.config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lang
        .eq_ignore_ascii_case("zh")
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

fn percent(done: u64, total: u64) -> u32 {
    done.saturating_mul(100)
        .checked_div(total)
        .unwrap_or(100)
        .min(100) as u32
}

pub fn start(app: Arc<App>) {
    // Any bundle left by a previous process is stale: the clipboard data was
    // owned by that process. Reclaim the disk before starting the link.
    cleanup_clipboard_on_start(&config_dir().join("clipboard"));
    thread::spawn(move || supervisor(app));
}

/// Requests an explicit "Send with LAN-KVM" transfer. Multiple invocations
/// within a short window are coalesced, because a classic Explorer verb is
/// invoked once per selected item.
pub fn request_send(paths: Vec<PathBuf>) -> Result<()> {
    if paths.is_empty() {
        bail!("no paths selected");
    }
    if !LINK_READY.load(Ordering::SeqCst) {
        bail!("clipboard link is not connected");
    }
    let mut guard = EXPLICIT_SEND.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_mut() {
        Some((pending, _)) => pending.extend(paths),
        None => *guard = Some((paths, Instant::now() + Duration::from_millis(350))),
    }
    Ok(())
}

fn take_explicit_send() -> Option<Vec<PathBuf>> {
    let mut guard = EXPLICIT_SEND.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some((_, ready_at)) if Instant::now() >= *ready_at => guard.take().map(|(paths, _)| paths),
        _ => None,
    }
}

struct LinkReadyGuard;

impl Drop for LinkReadyGuard {
    fn drop(&mut self) {
        LINK_READY.store(false, Ordering::SeqCst);
        *EXPLICIT_SEND.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Decides which side of the link this machine is and starts the matching
/// worker. Roles come from the paired entry: `master` connects, `client`
/// listens.
fn supervisor(app: Arc<App>) {
    let mut listener_started = false;
    let mut last_error: Option<Instant> = None;

    loop {
        let (role, peer) = {
            let config = app.config.lock().unwrap_or_else(|e| e.into_inner());
            let master = config.paired.iter().find(|p| p.role == "master").cloned();
            let client = config.paired.iter().find(|p| p.role == "client").cloned();
            match (master, client) {
                (Some(peer), _) => ("master", Some(peer)),
                (None, Some(peer)) => ("client", Some(peer)),
                _ => ("none", None),
            }
        };

        match (role, peer) {
            ("master", Some(peer)) => {
                match run_connector(&app, &peer) {
                    Ok(()) => last_error = None,
                    Err(err) => {
                        let due = last_error
                            .map(|t| t.elapsed() > Duration::from_secs(60))
                            .unwrap_or(true);
                        if due {
                            app.log(format!("clipboard link failed: {err:#}"));
                            last_error = Some(Instant::now());
                        }
                    }
                }
                thread::sleep(Duration::from_secs(2));
            }
            ("client", Some(_)) => {
                if !listener_started {
                    listener_started = true;
                    let app = app.clone();
                    thread::spawn(move || match run_listener(app.clone()) {
                        Ok(()) => {}
                        Err(err) => app.log(format!("clipboard listener stopped: {err:#}")),
                    });
                }
                thread::sleep(Duration::from_secs(1));
            }
            _ => thread::sleep(Duration::from_secs(1)),
        }
    }
}

fn run_listener(app: Arc<App>) -> Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", CLIPBOARD_PORT))
        .with_context(|| format!("bind clipboard TCP {CLIPBOARD_PORT}"))?;
    app.log(format!("clipboard listening on TCP {CLIPBOARD_PORT}"));
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let app = app.clone();
                thread::spawn(move || {
                    if let Err(err) = accept_session(&app, stream) {
                        app.log(format!("clipboard accept failed: {err:#}"));
                    }
                });
            }
            Err(err) => {
                app.log(format!("clipboard accept error: {err}"));
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
    Ok(())
}

fn run_connector(app: &Arc<App>, peer: &PairedPeer) -> Result<()> {
    let addr = format!("{}:{}", peer.ip, CLIPBOARD_PORT);
    let sock_addr: SocketAddr = addr
        .parse()
        .with_context(|| format!("clipboard peer address {addr}"))?;
    let mut stream = TcpStream::connect_timeout(&sock_addr, Duration::from_millis(1500))
        .with_context(|| format!("connect clipboard peer {addr}"))?;
    stream.set_nodelay(true).ok();
    handshake(app, &mut stream)?;
    // The master seeds the link with its current clipboard; the client only
    // sends changes from now on.
    run_session(app.clone(), stream, true)
}

fn accept_session(app: &Arc<App>, mut stream: TcpStream) -> Result<()> {
    stream.set_nodelay(true).ok();
    handshake(app, &mut stream)?;
    run_session(app.clone(), stream, false)
}

fn handshake(app: &Arc<App>, stream: &mut TcpStream) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;

    let (id, name) = {
        let config = app.config.lock().unwrap_or_else(|e| e.into_inner());
        (config.id.clone(), config.name.clone())
    };
    let hello = Hello {
        magic: MAGIC,
        version: VERSION,
        id,
        name,
    };
    write_frame(stream, &postcard::to_allocvec(&hello)?)?;

    let bytes = read_frame(stream)?;
    let remote: Hello = postcard::from_bytes(&bytes).context("decode clipboard hello")?;
    if remote.magic != MAGIC {
        bail!("clipboard hello magic mismatch");
    }
    if remote.version != VERSION {
        bail!("clipboard protocol version {} != {VERSION}", remote.version);
    }
    if remote.id.is_empty() {
        bail!("clipboard hello without id");
    }
    let paired = {
        let config = app.config.lock().unwrap_or_else(|e| e.into_inner());
        config.peer(&remote.id).is_some()
    };
    if !paired {
        bail!("clipboard connection from unpaired peer {}", remote.id);
    }
    app.log(format!(
        "clipboard link up with {} ({})",
        remote.name, remote.id
    ));
    Ok(())
}

fn run_session(app: Arc<App>, mut stream: TcpStream, send_initial: bool) -> Result<()> {
    let gen = CONN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    LINK_READY.store(true, Ordering::SeqCst);
    let _link_ready = LinkReadyGuard;
    let alive = Arc::new(AtomicBool::new(true));
    let watcher = Arc::new(Mutex::new(ClipboardWatcher::new()));

    let mut reader_stream = stream.try_clone().context("clone clipboard socket")?;
    // Blocking reads: the reader is unblocked by shutting the socket down when
    // the writer ends, so partial frames can never be abandoned mid-stream.
    reader_stream.set_read_timeout(None)?;
    let shutdown_stream = stream.try_clone().context("clone clipboard socket")?;

    let reader_app = app.clone();
    let reader_alive = alive.clone();
    let reader_watcher = watcher.clone();
    let reader = thread::spawn(move || {
        let mut import: Option<TreeImport> = None;
        loop {
            if CONN_GEN.load(Ordering::SeqCst) != gen {
                break;
            }
            match read_frame(&mut reader_stream) {
                Ok(bytes) => {
                    if let Err(err) =
                        handle_frame(&reader_app, &reader_watcher, &mut import, &bytes)
                    {
                        let tree_failed = import.is_some();
                        reader_app.log(format!("clipboard apply failed: {err:#}"));
                        if tree_failed {
                            crate::tray::notify(
                                &reader_app,
                                "接收失敗，詳情請看紀錄",
                                "Receive failed; see logs",
                            );
                            crate::progress::fail(
                                if is_zh(&reader_app) {
                                    "接收失敗"
                                } else {
                                    "Receive failed"
                                },
                                if is_zh(&reader_app) {
                                    "詳情請看 app.log"
                                } else {
                                    "See app.log for details"
                                },
                            );
                        }
                        // Drop a half-written tree so the next frame is not
                        // interpreted as another chunk.
                        import = None;
                    }
                }
                Err(_) => break,
            }
        }
        drop(import);
        reader_alive.store(false, Ordering::SeqCst);
    });

    stream.set_write_timeout(Some(Duration::from_secs(30)))?;

    let mut last_sent = Instant::now();
    let mut last_sent_fp = 0u64;
    let mut last_sent_at = Instant::now();

    if send_initial {
        if let Some(content) = current_clipboard() {
            watcher
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .acknowledge();
            match send_content(&app, &mut stream, &content, 0, Instant::now(), true) {
                Ok(Some(fp)) => {
                    last_sent_fp = fp;
                    last_sent_at = Instant::now();
                }
                Ok(None) => {}
                Err(err) => app.log(format!("clipboard skipped: {err:#}")),
            }
        }
    }

    loop {
        if !alive.load(Ordering::SeqCst) || CONN_GEN.load(Ordering::SeqCst) != gen {
            break;
        }

        // Explicit "Send with LAN-KVM" requests bypass the normal clipboard
        // watcher and the 128 MB legacy limits.
        if let Some(paths) = take_explicit_send() {
            app.log(format!("LAN-KVM send: {} selected item(s)", paths.len()));
            let before = Instant::now()
                .checked_sub(TREE_DEDUPE_WINDOW)
                .unwrap_or_else(Instant::now);
            match send_tree_stream(&app, &mut stream, &paths, 0, before) {
                Ok(_) => {}
                Err(err) => {
                    app.log(format!("LAN-KVM send failed: {err:#}"));
                    crate::tray::notify(
                        &app,
                        "LAN-KVM 傳送失敗，詳情請看紀錄",
                        "LAN-KVM send failed; see logs",
                    );
                    crate::progress::fail(
                        if is_zh(&app) {
                            "傳送失敗"
                        } else {
                            "Send failed"
                        },
                        if is_zh(&app) {
                            "詳情請看 app.log"
                        } else {
                            "See app.log for details"
                        },
                    );
                }
            }
            last_sent = Instant::now();
            continue;
        }

        // Do not consume the sequence change while our own apply is in flight.
        if APPLYING.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(30));
            continue;
        }
        // Ignore exactly the change our own clipboard write produced. A user
        // copy immediately afterwards has a newer sequence and is still sent.
        let seq = lankvm_clipboard::sequence() as u64;
        if seq == SUPPRESSED_SEQ.load(Ordering::SeqCst) {
            watcher
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .acknowledge();
            thread::sleep(Duration::from_millis(120));
            continue;
        }

        let change = {
            let mut guard = watcher.lock().unwrap_or_else(|e| e.into_inner());
            guard.poll()
        };
        if let Some(content) = change {
            // The sequence changed between our flag check and the poll: treat
            // it as our own write rather than echoing it back.
            if APPLYING.load(Ordering::SeqCst) {
                watcher
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .acknowledge();
                thread::sleep(Duration::from_millis(60));
                continue;
            }
            match send_content(
                &app,
                &mut stream,
                &content,
                last_sent_fp,
                last_sent_at,
                false,
            ) {
                Ok(Some(fp)) => {
                    last_sent = Instant::now();
                    last_sent_fp = fp;
                    last_sent_at = Instant::now();
                }
                Ok(None) => {}
                Err(err) => app.log(format!("clipboard skipped: {err:#}")),
            }
        }

        // Keeps the link warm and lets a dead peer be detected without a
        // clipboard change.
        if last_sent.elapsed() > HEARTBEAT {
            last_sent = Instant::now();
            if write_frame(&mut stream, &postcard::to_allocvec(&Frame::Ping)?).is_err() {
                break;
            }
        }

        thread::sleep(Duration::from_millis(120));
    }

    alive.store(false, Ordering::SeqCst);
    let _ = shutdown_stream.shutdown(Shutdown::Both);
    let _ = reader.join();
    app.log("clipboard link down");
    Ok(())
}

fn read_frame(stream: &mut TcpStream) -> Result<Vec<u8>> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(anyhow::Error::new)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        bail!("clipboard frame too large ({len} bytes)");
    }
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).map_err(anyhow::Error::new)?;
    Ok(buf)
}

fn write_frame(stream: &mut TcpStream, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_FRAME {
        bail!("clipboard frame too large ({} bytes)", bytes.len());
    }
    stream
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .context("write clipboard frame length")?;
    stream.write_all(bytes).context("write clipboard frame")?;
    stream.flush().ok();
    Ok(())
}

fn current_clipboard() -> Option<ClipboardContent> {
    lankvm_clipboard::read_supported()
        .ok()
        .filter(|content| match content {
            ClipboardContent::Text(text) => !text.is_empty(),
            ClipboardContent::Files(files) => !files.is_empty(),
            ClipboardContent::Image { png, .. } => !png.is_empty(),
            ClipboardContent::Rich { text, formats } => !text.is_empty() || !formats.is_empty(),
        })
}

/// Sends one clipboard snapshot using the normal (v1.1.15) behaviour: text,
/// images, rich formats, flat files and the legacy `Tree` frame. The chunked
/// stream is only used by the explicit "Send with LAN-KVM" action, so copying
/// a folder locally never starts a multi-GB transfer.
fn send_content(
    app: &Arc<App>,
    stream: &mut TcpStream,
    content: &ClipboardContent,
    last_sent_fp: u64,
    last_sent_at: Instant,
    initial: bool,
) -> Result<Option<u64>> {
    // If the local clipboard no longer points at the received bundle, its
    // temporary files are no longer needed. This keeps disk usage bounded to
    // one bundle instead of growing with every copy.
    release_bundle_if_moved(content);

    if let ClipboardContent::Files(paths) = content {
        if initial {
            // Do not replay a folder that we received ourselves when the link
            // reconnects.
            let bundle = config_dir().join("clipboard");
            if !paths.is_empty() && paths.iter().all(|path| path.starts_with(&bundle)) {
                return Ok(None);
            }
        } else if recently_applied_tree() {
            // The file/folder clipboard change came from our own apply (the
            // streamed bundle); do not echo it back as a new transfer.
            return Ok(None);
        }
    }

    let frame = build_frame(app, content)?;
    let fingerprint = frame_fingerprint(&frame);
    if !initial
        && (recently_applied(fingerprint)
            || (fingerprint == last_sent_fp && last_sent_at.elapsed() < REANNOUNCE_WINDOW))
    {
        return Ok(None);
    }
    let bytes = postcard::to_allocvec(&frame)?;
    write_frame(stream, &bytes).context("send clipboard frame")?;
    app.log(format!(
        "clipboard sent{}: {}",
        if initial { " (initial)" } else { "" },
        frame_summary(&frame)
    ));
    Ok(Some(fingerprint))
}

fn send_tree_stream(
    app: &Arc<App>,
    stream: &mut TcpStream,
    paths: &[PathBuf],
    last_sent_fp: u64,
    last_sent_at: Instant,
) -> Result<Option<u64>> {
    let mut log = |message: String| app.log(message);
    let scan = scan_tree(paths, &mut log)?;
    if scan.fingerprint == last_sent_fp && last_sent_at.elapsed() < TREE_DEDUPE_WINDOW {
        app.log(format!(
            "clipboard tree: duplicate copy ignored ({})",
            scan.summary()
        ));
        return Ok(None);
    }

    let summary = scan.summary();
    let total = scan.manifest.total_bytes;
    app.log(format!(
        "clipboard tree: sending {summary} ({:.1} MB)",
        total as f64 / (1024.0 * 1024.0)
    ));
    let zh = is_zh(app);
    if total >= TREE_UI_THRESHOLD {
        crate::progress::show(
            if zh { "正在傳送" } else { "Sending" },
            &if zh {
                format!("{:.1} GB · 接收端完成後會再通知", gb(total))
            } else {
                format!("{:.1} GB · the receiver will confirm when ready", gb(total))
            },
        );
    }
    let started = Instant::now();
    write_frame(
        stream,
        &postcard::to_allocvec(&Frame::TreeStart(scan.manifest))?,
    )
    .context("send clipboard tree manifest")?;

    let mut sent = 0u64;
    let mut reported = 0u64;
    let mut buffer = vec![0u8; TREE_CHUNK];
    for (path, size) in &scan.files {
        let mut file = match fs::File::open(path) {
            Ok(file) => file,
            Err(err) => {
                abort_tree(stream, &format!("cannot read {}: {err}", path.display()));
                bail!("read clipboard file {}: {err}", path.display());
            }
        };
        let mut remaining = *size;
        while remaining > 0 {
            let want = remaining.min(TREE_CHUNK as u64) as usize;
            let read = match file.read(&mut buffer[..want]) {
                Ok(0) => {
                    abort_tree(stream, &format!("file shrank: {}", path.display()));
                    bail!("clipboard file shrank while sending: {}", path.display());
                }
                Ok(read) => read,
                Err(err) => {
                    abort_tree(stream, &format!("cannot read {}: {err}", path.display()));
                    bail!("read clipboard file {}: {err}", path.display());
                }
            };
            write_frame(
                stream,
                &postcard::to_allocvec(&Frame::TreeChunk(buffer[..read].to_vec()))?,
            )
            .context("send clipboard tree chunk")?;
            remaining -= read as u64;
            sent += read as u64;
            if sent - reported >= TREE_PROGRESS_STEP {
                reported = sent;
                app.log(format!(
                    "clipboard tree: sent {:.0}/{:.0} MB",
                    sent as f64 / (1024.0 * 1024.0),
                    total as f64 / (1024.0 * 1024.0)
                ));
                crate::progress::update(
                    &if zh {
                        format!("已傳送 {:.0} / {:.0} MB", mb(sent), mb(total))
                    } else {
                        format!("Sent {:.0} / {:.0} MB", mb(sent), mb(total))
                    },
                    percent(sent, total),
                );
            }
        }
    }
    if sent != total {
        abort_tree(stream, "size mismatch");
        bail!("clipboard tree size mismatch: manifest {total}, sent {sent}");
    }
    write_frame(stream, &postcard::to_allocvec(&Frame::TreeEnd)?)
        .context("send clipboard tree end")?;
    app.log(format!(
        "clipboard sent: tree ({summary}) in {:.1}s",
        started.elapsed().as_secs_f64()
    ));
    if total >= TREE_UI_THRESHOLD {
        crate::progress::done(
            if zh { "傳送完成" } else { "Send complete" },
            if zh {
                "等待接收端寫入完成"
            } else {
                "Waiting for the receiver to finish writing"
            },
        );
    }
    Ok(Some(scan.fingerprint))
}

fn abort_tree(stream: &mut TcpStream, reason: &str) {
    if let Ok(bytes) = postcard::to_allocvec(&Frame::TreeAbort(reason.to_string())) {
        let _ = write_frame(stream, &bytes);
    }
}

fn build_frame(app: &Arc<App>, content: &ClipboardContent) -> Result<Frame> {
    Ok(match content {
        ClipboardContent::Text(text) => Frame::Text(text.clone()),
        ClipboardContent::Image { width, height, png } => Frame::Image {
            width: *width,
            height: *height,
            png: png.clone(),
        },
        ClipboardContent::Files(paths) => {
            // A normal Explorer copy of a folder must keep working exactly as
            // in 1.1.15: send the legacy `Tree` frame (128 MB / 5,000 entries).
            // The chunked stream is only used by the explicit send action.
            let has_directory = paths.iter().any(|path| {
                fs::symlink_metadata(path)
                    .map(|meta| meta.is_dir())
                    .unwrap_or(false)
            });
            if has_directory {
                let mut log = |message: String| app.log(message);
                Frame::Tree(build_legacy_tree_entries(paths, &mut log)?)
            } else {
                build_file_frame(app, paths)?
            }
        }
        ClipboardContent::Rich { text, formats } => {
            let mut total = 0usize;
            let mut kept = Vec::new();
            for format in formats {
                if !lankvm_clipboard::is_rich_format(&format.name) {
                    continue;
                }
                if format.data.is_empty() {
                    continue;
                }
                if format.data.len() > MAX_RICH_FORMAT || total + format.data.len() > MAX_RICH_TOTAL
                {
                    app.log(format!(
                        "clipboard rich: skipping {} ({} bytes, size limit)",
                        format.name,
                        format.data.len()
                    ));
                    continue;
                }
                total += format.data.len();
                kept.push(WireFormat {
                    name: format.name.clone(),
                    data: format.data.clone(),
                });
            }
            if kept.is_empty() {
                Frame::Text(text.clone())
            } else {
                Frame::Rich {
                    text: text.clone(),
                    formats: kept,
                }
            }
        }
    })
}

/// 1.1.15-compatible whole-tree frame for normal copy/paste: file contents are
/// read into memory, capped at 128 MB / 5,000 entries. The chunked stream is
/// reserved for the explicit send action.
fn build_legacy_tree_entries(
    paths: &[PathBuf],
    log: &mut dyn FnMut(String),
) -> Result<Vec<WireEntry>> {
    let mut used_roots: HashSet<String> = HashSet::new();
    let mut entries: Vec<WireEntry> = Vec::new();
    let mut total = 0usize;
    let mut skips = SkipLogger::new(log);

    for path in paths {
        if entries.len() >= MAX_TREE_ENTRIES {
            skips.skip("clipboard tree: entry limit reached; sending a partial selection".into());
            break;
        }
        if path.file_name().is_none() {
            skips.skip(format!(
                "clipboard tree: skipping drive root {}",
                path.display()
            ));
            continue;
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) => {
                skips.skip(format!(
                    "clipboard tree: cannot stat {}: {err}",
                    path.display()
                ));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            skips.skip(format!("clipboard tree: skipping link {}", path.display()));
            continue;
        }
        let root = unique_root_name(path, &mut used_roots);
        if meta.is_dir() {
            if is_directory_link(&meta) {
                skips.skip(format!(
                    "clipboard tree: skipping directory link {}",
                    path.display()
                ));
                continue;
            }
            collect_legacy_dir(path, &root, 1, &mut entries, &mut total, &mut skips);
        } else if meta.is_file() {
            add_legacy_file(&mut entries, &mut total, &root, path, &meta, &mut skips);
        } else {
            skips.skip(format!(
                "clipboard tree: skipping special file {}",
                path.display()
            ));
        }
    }
    skips.finish();

    if entries.is_empty() {
        bail!("no readable files in the selection");
    }
    Ok(entries)
}

fn add_legacy_file(
    entries: &mut Vec<WireEntry>,
    total: &mut usize,
    rel: &str,
    path: &Path,
    meta: &fs::Metadata,
    skips: &mut SkipLogger,
) {
    let size = meta.len() as usize;
    if size > MAX_FILES_TOTAL || total.saturating_add(size) > MAX_FILES_TOTAL {
        skips.skip(format!(
            "clipboard tree: skipping {} (size limit)",
            path.display()
        ));
        return;
    }
    match fs::read(path) {
        Ok(data) => {
            if total.saturating_add(data.len()) > MAX_FILES_TOTAL {
                skips.skip(format!(
                    "clipboard tree: skipping {} (size limit)",
                    path.display()
                ));
                return;
            }
            *total += data.len();
            entries.push(WireEntry {
                path: rel.to_string(),
                data: Some(data),
            });
        }
        Err(err) => skips.skip(format!(
            "clipboard tree: cannot read {}: {err}",
            path.display()
        )),
    }
}

fn collect_legacy_dir(
    dir: &Path,
    rel: &str,
    depth: usize,
    entries: &mut Vec<WireEntry>,
    total: &mut usize,
    skips: &mut SkipLogger,
) {
    if entries.len() >= MAX_TREE_ENTRIES {
        return;
    }
    if depth > MAX_TREE_DEPTH {
        skips.skip(format!(
            "clipboard tree: depth limit reached at {}",
            dir.display()
        ));
        return;
    }
    entries.push(WireEntry {
        path: rel.to_string(),
        data: None,
    });

    let mut children: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(iter) => iter
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect(),
        Err(err) => {
            skips.skip(format!(
                "clipboard tree: cannot list {}: {err}",
                dir.display()
            ));
            return;
        }
    };
    children.sort();

    for child in children {
        if entries.len() >= MAX_TREE_ENTRIES {
            skips.skip("clipboard tree: entry limit reached; sending a partial tree".into());
            return;
        }
        let meta = match fs::symlink_metadata(&child) {
            Ok(meta) => meta,
            Err(err) => {
                skips.skip(format!(
                    "clipboard tree: cannot stat {}: {err}",
                    child.display()
                ));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            skips.skip(format!("clipboard tree: skipping link {}", child.display()));
            continue;
        }
        let Some(name) = sanitized_component(&child) else {
            skips.skip(format!(
                "clipboard tree: skipping unusable name {}",
                child.display()
            ));
            continue;
        };
        let child_rel = format!("{rel}/{name}");
        if meta.is_dir() {
            if is_directory_link(&meta) {
                skips.skip(format!(
                    "clipboard tree: skipping directory link {}",
                    child.display()
                ));
                continue;
            }
            collect_legacy_dir(&child, &child_rel, depth + 1, entries, total, skips);
        } else if meta.is_file() {
            add_legacy_file(entries, total, &child_rel, &child, &meta, skips);
        } else {
            skips.skip(format!(
                "clipboard tree: skipping special file {}",
                child.display()
            ));
        }
    }
}

fn build_file_frame(app: &Arc<App>, paths: &[PathBuf]) -> Result<Frame> {
    let mut total = 0usize;
    let mut files = Vec::new();
    for path in paths {
        if files.len() >= MAX_FILES {
            app.log("clipboard files: too many entries; sending the first 200");
            break;
        }
        let meta = fs::metadata(path)
            .with_context(|| format!("stat clipboard file {}", path.display()))?;
        if !meta.is_file() {
            app.log(format!(
                "clipboard files: skipping non-file {}",
                path.display()
            ));
            continue;
        }
        if total + meta.len() as usize > MAX_FILES_TOTAL {
            app.log(format!(
                "clipboard files: skipping {} (size limit)",
                path.display()
            ));
            continue;
        }
        let data =
            fs::read(path).with_context(|| format!("read clipboard file {}", path.display()))?;
        total += data.len();
        files.push(WireFile {
            name: sanitize_name(path),
            data,
        });
    }
    if files.is_empty() {
        bail!("no readable files");
    }
    Ok(Frame::Files(files))
}

/// Result of planning a streamed folder transfer. `files` is in the same order
/// as the manifest, so the receiver can consume chunks sequentially.
struct TreeScan {
    manifest: TreeManifest,
    files: Vec<(PathBuf, u64)>,
    fingerprint: u64,
}

impl TreeScan {
    fn summary(&self) -> String {
        let files = self
            .manifest
            .entries
            .iter()
            .filter(|entry| !entry.dir)
            .count();
        let dirs = self.manifest.entries.len() - files;
        format!(
            "{files} files, {dirs} dirs, {} bytes",
            self.manifest.total_bytes
        )
    }
}

/// Caps skip logging so a folder full of junctions or locked files cannot
/// flood the log and slow the scan to a crawl.
struct SkipLogger<'a> {
    log: &'a mut dyn FnMut(String),
    skipped: usize,
    reported: usize,
}

impl<'a> SkipLogger<'a> {
    fn new(log: &'a mut dyn FnMut(String)) -> Self {
        Self {
            log,
            skipped: 0,
            reported: 0,
        }
    }

    fn skip(&mut self, message: String) {
        self.skipped += 1;
        if self.reported < MAX_SKIP_LOGS {
            self.reported += 1;
            (self.log)(message);
        }
    }

    fn finish(&mut self) {
        if self.skipped > self.reported {
            (self.log)(format!(
                "clipboard tree: {} more entries skipped (links, special files or unreadable)",
                self.skipped - self.reported
            ));
        }
    }
}

/// Walks the selection without reading file contents. The manifest must be
/// complete before the first chunk, so an oversized folder fails before
/// anything reaches the peer.
fn scan_tree(paths: &[PathBuf], log: &mut dyn FnMut(String)) -> Result<TreeScan> {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    6u8.hash(&mut hasher);

    let mut used_roots: HashSet<String> = HashSet::new();
    let mut manifest = TreeManifest {
        entries: Vec::new(),
        total_bytes: 0,
    };
    let mut files = Vec::new();
    let mut skips = SkipLogger::new(log);

    for path in paths {
        if path.file_name().is_none() {
            skips.skip(format!(
                "clipboard tree: skipping drive root {}",
                path.display()
            ));
            continue;
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) => {
                skips.skip(format!(
                    "clipboard tree: cannot stat {}: {err}",
                    path.display()
                ));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            skips.skip(format!("clipboard tree: skipping link {}", path.display()));
            continue;
        }
        let root = unique_root_name(path, &mut used_roots);
        if meta.is_dir() {
            if is_directory_link(&meta) {
                skips.skip(format!(
                    "clipboard tree: skipping directory link {}",
                    path.display()
                ));
                continue;
            }
            push_dir(&mut manifest, &root, &mut hasher)?;
            scan_dir(
                path,
                &root,
                1,
                &mut manifest,
                &mut files,
                &mut hasher,
                &mut skips,
            )?;
        } else if meta.is_file() {
            add_file(&mut manifest, &mut files, &root, path, &meta, &mut hasher)?;
        } else {
            skips.skip(format!(
                "clipboard tree: skipping special file {}",
                path.display()
            ));
        }
    }
    skips.finish();

    if manifest.entries.is_empty() {
        bail!("no readable files in the selection");
    }
    Ok(TreeScan {
        manifest,
        files,
        fingerprint: hasher.finish(),
    })
}

fn push_dir(
    manifest: &mut TreeManifest,
    rel: &str,
    hasher: &mut std::collections::hash_map::DefaultHasher,
) -> Result<()> {
    use std::hash::Hash;

    if manifest.entries.len() >= MAX_STREAM_ENTRIES {
        bail!("clipboard tree: more than {MAX_STREAM_ENTRIES} entries; nothing sent");
    }
    rel.hash(hasher);
    false.hash(hasher);
    0u64.hash(hasher);
    manifest.entries.push(TreeMeta {
        path: rel.to_string(),
        dir: true,
        size: 0,
    });
    Ok(())
}

fn add_file(
    manifest: &mut TreeManifest,
    files: &mut Vec<(PathBuf, u64)>,
    rel: &str,
    path: &Path,
    meta: &fs::Metadata,
    hasher: &mut std::collections::hash_map::DefaultHasher,
) -> Result<()> {
    use std::hash::Hash;

    let size = meta.len();
    let next = manifest.total_bytes.saturating_add(size);
    if next > MAX_STREAM_BYTES {
        bail!(
            "clipboard tree: folder is larger than {} GB; nothing sent",
            MAX_STREAM_BYTES / (1024 * 1024 * 1024)
        );
    }
    manifest.total_bytes = next;
    rel.hash(hasher);
    true.hash(hasher);
    size.hash(hasher);
    // Include mtime so copying the same folder after an edit of equal size is
    // not mistaken for the duplicate Explorer notification.
    if let Ok(modified) = meta.modified() {
        modified
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .hash(hasher);
    }
    manifest.entries.push(TreeMeta {
        path: rel.to_string(),
        dir: false,
        size,
    });
    files.push((path.to_path_buf(), size));
    Ok(())
}

fn scan_dir(
    dir: &Path,
    rel: &str,
    depth: usize,
    manifest: &mut TreeManifest,
    files: &mut Vec<(PathBuf, u64)>,
    hasher: &mut std::collections::hash_map::DefaultHasher,
    skips: &mut SkipLogger,
) -> Result<()> {
    if depth > MAX_TREE_DEPTH {
        skips.skip(format!(
            "clipboard tree: depth limit reached at {}",
            dir.display()
        ));
        return Ok(());
    }
    let mut children: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(iter) => iter
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect(),
        Err(err) => {
            skips.skip(format!(
                "clipboard tree: cannot list {}: {err}",
                dir.display()
            ));
            return Ok(());
        }
    };
    children.sort();

    for child in children {
        let meta = match fs::symlink_metadata(&child) {
            Ok(meta) => meta,
            Err(err) => {
                skips.skip(format!(
                    "clipboard tree: cannot stat {}: {err}",
                    child.display()
                ));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            skips.skip(format!("clipboard tree: skipping link {}", child.display()));
            continue;
        }
        let Some(name) = sanitized_component(&child) else {
            skips.skip(format!(
                "clipboard tree: skipping unusable name {}",
                child.display()
            ));
            continue;
        };
        let child_rel = format!("{rel}/{name}");
        if meta.is_dir() {
            if is_directory_link(&meta) {
                skips.skip(format!(
                    "clipboard tree: skipping directory link {}",
                    child.display()
                ));
                continue;
            }
            push_dir(manifest, &child_rel, hasher)?;
            scan_dir(
                &child,
                &child_rel,
                depth + 1,
                manifest,
                files,
                hasher,
                skips,
            )?;
        } else if meta.is_file() {
            add_file(manifest, files, &child_rel, &child, &meta, hasher)?;
        } else {
            skips.skip(format!(
                "clipboard tree: skipping special file {}",
                child.display()
            ));
        }
    }
    Ok(())
}

/// Junctions / mount points are directories with a reparse attribute, but
/// Rust does not report them as symlinks. Walking into one can duplicate or
/// loop a tree, so they are skipped. Cloud placeholder *files* are reparse
/// points too and must still be read, which is why this only applies to dirs.
fn is_directory_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn sanitized_component(path: &Path) -> Option<String> {
    let name = sanitize_name(path);
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn unique_root_name(path: &Path, used: &mut HashSet<String>) -> String {
    let base = sanitize_name(path);
    let base = if base.is_empty() {
        "item".to_string()
    } else {
        base
    };
    let mut name = base.clone();
    let mut index = 2;
    while !used.insert(name.to_lowercase()) {
        name = format!("{base} ({index})");
        index += 1;
    }
    name
}

fn handle_frame(
    app: &Arc<App>,
    watcher: &Arc<Mutex<ClipboardWatcher>>,
    import: &mut Option<TreeImport>,
    bytes: &[u8],
) -> Result<()> {
    let frame: Frame = postcard::from_bytes(bytes).context("decode clipboard frame")?;
    match frame {
        Frame::TreeStart(manifest) => {
            if import.is_some() {
                bail!("clipboard tree started while another was active");
            }
            *import = Some(TreeImport::start(app, manifest)?);
            Ok(())
        }
        Frame::TreeChunk(data) => import
            .as_mut()
            .context("clipboard tree chunk without start")?
            .chunk(app, &data),
        Frame::TreeEnd => {
            let import = import.take().context("clipboard tree end without start")?;
            import.finish(app, watcher)
        }
        Frame::TreeAbort(reason) => {
            match import.take() {
                Some(import) => import.abort(app, &reason),
                None => app.log(format!("clipboard tree: abort without start: {reason}")),
            }
            Ok(())
        }
        other => {
            if import.is_some() {
                bail!("unexpected clipboard frame during a tree transfer");
            }
            apply_decoded(app, watcher, other)
        }
    }
}

fn apply_decoded(
    app: &Arc<App>,
    watcher: &Arc<Mutex<ClipboardWatcher>>,
    frame: Frame,
) -> Result<()> {
    let summary = frame_summary(&frame);
    let fingerprint = frame_fingerprint(&frame);
    // Record before writing: from this moment the writer knows any change it
    // sees for this content is our own echo.
    *LAST_APPLIED.lock().unwrap_or_else(|e| e.into_inner()) = Some((fingerprint, Instant::now()));

    let is_tree = matches!(frame, Frame::Tree(_));
    let mut file_dir: Option<PathBuf> = None;
    let content = match frame {
        Frame::Ping => return Ok(()),
        Frame::Text(text) => ClipboardContent::Text(text),
        Frame::Image { width, height, png } => ClipboardContent::Image { width, height, png },
        Frame::Files(files) => {
            let (paths, dir) = write_incoming_files(&files)?;
            file_dir = Some(dir);
            ClipboardContent::Files(paths)
        }
        Frame::Rich { text, formats } => ClipboardContent::Rich {
            text,
            formats: formats
                .into_iter()
                .map(|format| lankvm_clipboard::NamedFormat {
                    name: format.name,
                    data: format.data,
                })
                .collect(),
        },
        Frame::Tree(entries) => {
            let (paths, dir) = write_incoming_tree(&entries, &config_dir().join("clipboard"))?;
            file_dir = Some(dir);
            ClipboardContent::Files(paths)
        }
        Frame::TreeStart(_) | Frame::TreeChunk(_) | Frame::TreeEnd | Frame::TreeAbort(_) => {
            bail!("streamed clipboard tree reached the single-frame path")
        }
    };

    publish(
        app,
        watcher,
        &content,
        summary,
        None,
        file_dir.as_deref(),
        is_tree,
    )
}

fn publish(
    app: &Arc<App>,
    watcher: &Arc<Mutex<ClipboardWatcher>>,
    content: &ClipboardContent,
    summary: String,
    elapsed: Option<Duration>,
    file_dir: Option<&Path>,
    tree: bool,
) -> Result<()> {
    let mut last_err = None;
    for _ in 0..3 {
        // While this flag is set the writer will not consume the clipboard
        // sequence change caused by the write below.
        APPLYING.store(true, Ordering::SeqCst);
        let result = lankvm_clipboard::write_supported(content);
        if result.is_ok() {
            SUPPRESSED_SEQ.store(lankvm_clipboard::sequence() as u64, Ordering::SeqCst);
        }
        APPLYING.store(false, Ordering::SeqCst);

        match result {
            Ok(()) => {
                watcher
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .acknowledge();
                if tree {
                    *LAST_TREE_APPLIED.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Instant::now());
                }
                match file_dir {
                    Some(dir) => finalize_bundle(dir),
                    None => release_bundle(),
                }
                let timing = elapsed
                    .map(|elapsed| format!(" (applied in {:.1}s)", elapsed.as_secs_f64()))
                    .unwrap_or_default();
                match file_dir {
                    Some(dir) => {
                        let formats = lankvm_clipboard::format_names();
                        app.log(format!(
                            "clipboard received: {summary} -> {} [{}]{timing}",
                            dir.display(),
                            formats.join(", ")
                        ))
                    }
                    None => app.log(format!("clipboard received: {summary}{timing}")),
                }
                return Ok(());
            }
            Err(err) => {
                last_err = Some(err);
                thread::sleep(Duration::from_millis(80));
            }
        }
    }
    if let Some(dir) = file_dir {
        if bundle_marker(dir).exists() {
            let _ = fs::remove_dir_all(dir);
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("write clipboard failed")))
}

/// Receives a streamed folder transfer. Files are written straight to the
/// bundle directory; the clipboard is only updated after `TreeEnd`, so a
/// partial transfer can never be pasted. Dropping before completion deletes
/// the half-written bundle.
struct TreeImport {
    dir: PathBuf,
    pending: std::collections::VecDeque<(PathBuf, u64)>,
    file: Option<(fs::File, u64)>,
    received: u64,
    total: u64,
    reported: u64,
    roots: Vec<PathBuf>,
    files: usize,
    dirs: usize,
    started: Instant,
    done: bool,
}

impl TreeImport {
    fn start(app: &Arc<App>, manifest: TreeManifest) -> Result<Self> {
        Self::start_in(config_dir().join("clipboard"), app, manifest)
    }

    fn start_in(base: PathBuf, app: &Arc<App>, manifest: TreeManifest) -> Result<Self> {
        if manifest.entries.is_empty() {
            bail!("clipboard tree manifest is empty");
        }
        if manifest.entries.len() > MAX_STREAM_ENTRIES {
            bail!("clipboard tree manifest has too many entries");
        }
        if manifest.total_bytes > MAX_STREAM_BYTES {
            bail!("clipboard tree is larger than the receive limit");
        }

        cleanup_clipboard_dirs(&base);
        let dir = base.join(now_ms().to_string());
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        mark_bundle_partial(&dir);

        let mut pending = std::collections::VecDeque::new();
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut files = 0usize;
        let mut dirs = 0usize;
        for entry in &manifest.entries {
            let Some(relative) = safe_relative(&entry.path) else {
                let _ = fs::remove_dir_all(&dir);
                bail!("clipboard tree path rejected: {}", entry.path);
            };
            let target = dir.join(&relative);
            if !target.starts_with(&dir) {
                let _ = fs::remove_dir_all(&dir);
                bail!("clipboard tree path escaped the bundle: {}", entry.path);
            }
            if let Some(top) = relative.components().next() {
                let top_path = dir.join(top.as_os_str());
                if !roots.contains(&top_path) {
                    roots.push(top_path);
                }
            }
            if entry.dir {
                dirs += 1;
                fs::create_dir_all(&target)
                    .with_context(|| format!("create clipboard dir {}", target.display()))?;
            } else {
                files += 1;
                if entry.size == 0 {
                    if let Some(parent) = target.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::File::create(&target)
                        .with_context(|| format!("create clipboard file {}", target.display()))?;
                } else {
                    pending.push_back((target, entry.size));
                }
            }
        }
        if roots.is_empty() {
            let _ = fs::remove_dir_all(&dir);
            bail!("clipboard tree has no roots");
        }
        app.log(format!(
            "clipboard tree: receiving {files} files, {dirs} dirs, {:.1} MB -> {}",
            manifest.total_bytes as f64 / (1024.0 * 1024.0),
            dir.display()
        ));
        if manifest.total_bytes >= TREE_UI_THRESHOLD {
            let zh = is_zh(app);
            crate::progress::show(
                if zh { "正在接收" } else { "Receiving" },
                &if zh {
                    format!("{:.1} GB · 完成後可以貼上", gb(manifest.total_bytes))
                } else {
                    format!(
                        "{:.1} GB · Paste when this finishes",
                        gb(manifest.total_bytes)
                    )
                },
            );
        }
        Ok(Self {
            dir,
            pending,
            file: None,
            received: 0,
            total: manifest.total_bytes,
            reported: 0,
            roots,
            files,
            dirs,
            started: Instant::now(),
            done: false,
        })
    }

    fn chunk(&mut self, app: &Arc<App>, data: &[u8]) -> Result<()> {
        let mut rest = data;
        while !rest.is_empty() {
            if self.file.is_none() {
                let Some((path, size)) = self.pending.pop_front() else {
                    bail!("clipboard tree sent more data than the manifest announced");
                };
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("create {}", parent.display()))?;
                }
                let file = fs::File::create(&path)
                    .with_context(|| format!("create clipboard file {}", path.display()))?;
                self.file = Some((file, size));
            }
            let (file, remaining) = self.file.as_mut().expect("checked above");
            let take = rest.len().min(*remaining as usize);
            file.write_all(&rest[..take])
                .with_context(|| "write clipboard file")?;
            self.received += take as u64;
            *remaining -= take as u64;
            rest = &rest[take..];
            if *remaining == 0 {
                self.file = None;
            }
        }
        if self.received > MAX_STREAM_BYTES {
            bail!("clipboard tree exceeded the receive limit");
        }
        if self.received - self.reported >= TREE_PROGRESS_STEP {
            self.reported = self.received;
            app.log(format!(
                "clipboard tree: received {:.0}/{:.0} MB",
                self.received as f64 / (1024.0 * 1024.0),
                self.total as f64 / (1024.0 * 1024.0)
            ));
            let zh = is_zh(app);
            crate::progress::update(
                &if zh {
                    format!("已接收 {:.0} / {:.0} MB", mb(self.received), mb(self.total))
                } else {
                    format!(
                        "Received {:.0} / {:.0} MB",
                        mb(self.received),
                        mb(self.total)
                    )
                },
                percent(self.received, self.total),
            );
        }
        Ok(())
    }

    fn verify(&self) -> Result<()> {
        if self.file.is_some() {
            bail!("clipboard tree ended before the current file was complete");
        }
        if let Some((path, size)) = self.pending.front() {
            bail!(
                "clipboard tree ended {} bytes short at {}",
                size,
                path.display()
            );
        }
        if self.received != self.total {
            bail!(
                "clipboard tree size mismatch: expected {}, received {}",
                self.total,
                self.received
            );
        }
        Ok(())
    }

    fn finish(mut self, app: &Arc<App>, watcher: &Arc<Mutex<ClipboardWatcher>>) -> Result<()> {
        self.verify()?;
        let summary = format!(
            "tree ({} files, {} dirs, {} bytes)",
            self.files, self.dirs, self.total
        );
        publish(
            app,
            watcher,
            &ClipboardContent::Files(self.roots.clone()),
            summary,
            Some(self.started.elapsed()),
            Some(&self.dir),
            true,
        )?;
        self.done = true;
        if self.total >= TREE_UI_THRESHOLD {
            let zh = is_zh(app);
            crate::progress::done(
                if zh {
                    "接收完成"
                } else {
                    "Receive complete"
                },
                if zh {
                    "現在可以貼上了"
                } else {
                    "Paste is ready now"
                },
            );
        }
        if self.total >= TREE_PROGRESS_STEP {
            crate::tray::notify(
                app,
                "接收完成，可以貼上了",
                "Receive complete; Paste is ready",
            );
        }
        Ok(())
    }

    fn abort(self, app: &Arc<App>, reason: &str) {
        app.log(format!("clipboard tree: aborted: {reason}"));
        if self.total >= TREE_UI_THRESHOLD {
            let zh = is_zh(app);
            crate::progress::fail(
                if zh { "接收失敗" } else { "Receive failed" },
                if zh {
                    "詳情請看 app.log"
                } else {
                    "See app.log for details"
                },
            );
        }
    }
}

impl Drop for TreeImport {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

fn recently_applied(fingerprint: u64) -> bool {
    let guard = LAST_APPLIED.lock().unwrap_or_else(|e| e.into_inner());
    match *guard {
        Some((fp, at)) => fp == fingerprint && at.elapsed() < REANNOUNCE_WINDOW,
        None => false,
    }
}

fn recently_applied_tree() -> bool {
    LAST_TREE_APPLIED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|at| at.elapsed() < REANNOUNCE_WINDOW)
        .unwrap_or(false)
}

/// Identity of the content carried by a frame, computed from what is actually
/// sent (file bytes included), so two distinct files with the same name/size
/// are not confused.
fn frame_fingerprint(frame: &Frame) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match frame {
        Frame::Ping => 0u8.hash(&mut hasher),
        Frame::Text(text) => {
            1u8.hash(&mut hasher);
            text.hash(&mut hasher);
        }
        Frame::Image { width, height, png } => {
            2u8.hash(&mut hasher);
            width.hash(&mut hasher);
            height.hash(&mut hasher);
            png.hash(&mut hasher);
        }
        Frame::Files(files) => {
            3u8.hash(&mut hasher);
            for file in files {
                file.name.hash(&mut hasher);
                file.data.hash(&mut hasher);
            }
        }
        Frame::Rich { text, formats } => {
            4u8.hash(&mut hasher);
            text.hash(&mut hasher);
            for format in formats {
                format.name.hash(&mut hasher);
                format.data.hash(&mut hasher);
            }
        }
        Frame::Tree(entries) => {
            5u8.hash(&mut hasher);
            for entry in entries {
                entry.path.hash(&mut hasher);
                entry.data.hash(&mut hasher);
            }
        }
        Frame::TreeStart(manifest) => {
            6u8.hash(&mut hasher);
            manifest.total_bytes.hash(&mut hasher);
            for entry in &manifest.entries {
                entry.path.hash(&mut hasher);
                entry.dir.hash(&mut hasher);
                entry.size.hash(&mut hasher);
            }
        }
        Frame::TreeChunk(data) => {
            7u8.hash(&mut hasher);
            data.hash(&mut hasher);
        }
        Frame::TreeEnd => 8u8.hash(&mut hasher),
        Frame::TreeAbort(reason) => {
            9u8.hash(&mut hasher);
            reason.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn frame_summary(frame: &Frame) -> String {
    match frame {
        Frame::Ping => "ping".to_string(),
        Frame::Text(text) => format!("text ({} chars)", text.chars().count()),
        Frame::Image { width, height, png } => {
            format!("image {width}x{height} ({} bytes PNG)", png.len())
        }
        Frame::Files(files) => {
            let mut names: Vec<&str> = files.iter().take(3).map(|f| f.name.as_str()).collect();
            if files.len() > 3 {
                names.push("...");
            }
            format!("files ({}) [{}]", files.len(), names.join(", "))
        }
        Frame::Rich { text, formats } => {
            let names: Vec<&str> = formats.iter().map(|f| f.name.as_str()).collect();
            format!(
                "rich ({} chars) [{}]",
                text.chars().count(),
                names.join(", ")
            )
        }
        Frame::Tree(entries) => {
            let files = entries.iter().filter(|entry| entry.data.is_some()).count();
            let dirs = entries.len().saturating_sub(files);
            let bytes: usize = entries
                .iter()
                .filter_map(|entry| entry.data.as_ref())
                .map(|data| data.len())
                .sum();
            format!("tree ({files} files, {dirs} dirs, {bytes} bytes)")
        }
        Frame::TreeStart(manifest) => format!(
            "tree start ({} entries, {} bytes)",
            manifest.entries.len(),
            manifest.total_bytes
        ),
        Frame::TreeChunk(data) => format!("tree chunk ({} bytes)", data.len()),
        Frame::TreeEnd => "tree end".to_string(),
        Frame::TreeAbort(reason) => format!("tree abort ({reason})"),
    }
}

fn write_incoming_files(files: &[WireFile]) -> Result<(Vec<PathBuf>, PathBuf)> {
    let root = config_dir().join("clipboard");
    cleanup_clipboard_dirs(&root);
    let dir = root.join(now_ms().to_string());
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    mark_bundle_partial(&dir);

    let mut paths = Vec::new();
    for (index, file) in files.iter().enumerate() {
        if index >= MAX_FILES {
            break;
        }
        let name = sanitize_str(&file.name);
        let name = if name.is_empty() {
            format!("file-{index}")
        } else {
            name
        };
        let path = unique_path(&dir, &name);
        fs::write(&path, &file.data)
            .with_context(|| format!("write clipboard file {}", path.display()))?;
        paths.push(path);
    }
    if paths.is_empty() {
        bail!("empty clipboard file bundle");
    }
    Ok((paths, dir))
}

fn write_incoming_tree(entries: &[WireEntry], root: &Path) -> Result<(Vec<PathBuf>, PathBuf)> {
    cleanup_clipboard_dirs(root);
    let dir = root.join(now_ms().to_string());
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    mark_bundle_partial(&dir);

    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in entries.iter().take(MAX_TREE_ENTRIES) {
        let Some(relative) = safe_relative(&entry.path) else {
            continue;
        };
        let target = dir.join(&relative);
        if !target.starts_with(&dir) {
            continue;
        }
        match &entry.data {
            None => fs::create_dir_all(&target)
                .with_context(|| format!("create clipboard dir {}", target.display()))?,
            Some(data) => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("create {}", parent.display()))?;
                }
                fs::write(&target, data)
                    .with_context(|| format!("write clipboard file {}", target.display()))?;
            }
        }
        if let Some(top) = relative.components().next() {
            let top_path = dir.join(top.as_os_str());
            if !roots.contains(&top_path) {
                roots.push(top_path);
            }
        }
    }

    if roots.is_empty() {
        bail!("empty clipboard tree");
    }
    Ok((roots, dir))
}

/// Turns a wire path into a relative path that cannot escape the bundle:
/// `..`, drive prefixes and absolute roots are rejected. Components are
/// sanitised again because the peer is not trusted to have done it.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.ends_with(':') {
            return None;
        }
        let clean = sanitize_str(part);
        if clean.is_empty() {
            continue;
        }
        out.push(clean);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn bundle_marker(dir: &Path) -> PathBuf {
    dir.join(BUNDLE_MARKER)
}

fn mark_bundle_partial(dir: &Path) {
    let _ = fs::write(bundle_marker(dir), b"");
}

/// Marks a bundle as the clipboard's current source and removes the previous
/// one. Only one completed bundle is kept at a time.
fn finalize_bundle(dir: &Path) {
    let _ = fs::remove_file(bundle_marker(dir));
    let old = {
        let mut guard = CURRENT_BUNDLE.lock().unwrap_or_else(|e| e.into_inner());
        guard.replace(dir.to_path_buf())
    };
    if let Some(old) = old {
        if old != dir {
            let _ = fs::remove_dir_all(&old);
        }
    }
}

/// Drops the remembered bundle, if any. Called when the clipboard no longer
/// points at it (text/image copied, peer sent different content, etc.).
fn release_bundle() {
    let old = CURRENT_BUNDLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(old) = old {
        let _ = fs::remove_dir_all(&old);
    }
}

fn release_bundle_if_moved(content: &ClipboardContent) {
    let keep = {
        let current = CURRENT_BUNDLE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match (current, content) {
            (Some(bundle), ClipboardContent::Files(paths)) => {
                !paths.is_empty() && paths.iter().all(|path| path.starts_with(&bundle))
            }
            (Some(_), _) => false,
            (None, _) => true,
        }
    };
    if !keep {
        release_bundle();
    }
}

/// Removes every bundle that is neither the clipboard's current source nor a
/// recent in-progress transfer. Stale partials (a crashed transfer) are removed
/// after an hour.
fn cleanup_clipboard_dirs(root: &Path) {
    let current = CURRENT_BUNDLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        if current.as_ref() == Some(&path) {
            continue;
        }
        if bundle_marker(&path).exists() {
            let stale = meta
                .modified()
                .ok()
                .and_then(|time| time.elapsed().ok())
                .map(|age| age > Duration::from_secs(3600))
                .unwrap_or(true);
            if stale {
                let _ = fs::remove_dir_all(&path);
            }
        } else {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Called once before the clipboard link starts. Nothing can be in progress
/// yet, and the previous process no longer owns the clipboard.
fn cleanup_clipboard_on_start(root: &Path) {
    *CURRENT_BUNDLE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.path().is_dir() {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn sanitize_name(path: &Path) -> String {
    sanitize_str(
        &path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )
}

fn sanitize_str(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .filter(|c| !c.is_control())
        .take(180)
        .collect::<String>()
        .trim()
        .to_string()
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let ext = path
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for index in 1..1000 {
        let candidate = dir.join(format!("{stem} ({index}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("file-{}{ext}", now_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn temp_root(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lankvm-tree-{}-{}-{}",
            std::process::id(),
            tag,
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scan_keeps_nested_shape_and_empty_dirs() {
        let src = temp_root("scan");
        fs::create_dir_all(src.join("album/2026")).unwrap();
        fs::create_dir_all(src.join("album/empty")).unwrap();
        fs::write(src.join("album/cover.txt"), b"cover").unwrap();
        fs::write(src.join("album/2026/a.txt"), b"a").unwrap();

        let mut messages = Vec::new();
        let mut log = |message: String| messages.push(message);
        let scan = scan_tree(&[src.join("album")], &mut log).unwrap();
        let paths: Vec<&str> = scan
            .manifest
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();

        assert!(paths.contains(&"album"));
        assert!(paths.contains(&"album/cover.txt"));
        assert!(paths.contains(&"album/2026"));
        assert!(paths.contains(&"album/2026/a.txt"));
        assert!(paths.contains(&"album/empty"));
        assert_eq!(
            scan.manifest
                .entries
                .iter()
                .filter(|entry| !entry.dir)
                .count(),
            2
        );
        assert_eq!(scan.files.len(), 2);
        assert_eq!(scan.manifest.total_bytes, 6);
        assert!(messages.is_empty(), "{messages:?}");

        let _ = fs::remove_dir_all(&src);
    }

    #[test]
    fn same_basename_roots_are_disambiguated() {
        let src = temp_root("roots");
        fs::create_dir_all(src.join("a/album")).unwrap();
        fs::create_dir_all(src.join("b/album")).unwrap();
        fs::write(src.join("a/album/one.txt"), b"1").unwrap();
        fs::write(src.join("b/album/two.txt"), b"2").unwrap();

        let mut log = |_message: String| {};
        let scan = scan_tree(&[src.join("a/album"), src.join("b/album")], &mut log).unwrap();
        let paths: Vec<&str> = scan
            .manifest
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();

        assert!(paths.contains(&"album"));
        assert!(paths.contains(&"album (2)"));
        assert!(paths.contains(&"album/one.txt"));
        assert!(paths.contains(&"album (2)/two.txt"));
        let _ = fs::remove_dir_all(&src);
    }

    #[test]
    fn receive_writes_structure_and_rejects_traversal() {
        let base = temp_root("recv");
        let entries = vec![
            WireEntry {
                path: "album".into(),
                data: None,
            },
            WireEntry {
                path: "album/a.txt".into(),
                data: Some(b"a".to_vec()),
            },
            WireEntry {
                path: "album/sub".into(),
                data: None,
            },
            WireEntry {
                path: "album/sub/b.txt".into(),
                data: Some(b"b".to_vec()),
            },
            WireEntry {
                path: "../evil.txt".into(),
                data: Some(b"evil".to_vec()),
            },
            WireEntry {
                path: "C:/absolute.txt".into(),
                data: Some(b"absolute".to_vec()),
            },
        ];

        let (roots, dir) = write_incoming_tree(&entries, &base).unwrap();
        assert_eq!(roots.len(), 1);
        assert!(roots[0].ends_with("album"));
        assert_eq!(fs::read(dir.join("album/a.txt")).unwrap(), b"a");
        assert_eq!(fs::read(dir.join("album/sub/b.txt")).unwrap(), b"b");
        assert!(dir.join("album/sub").is_dir());
        assert!(!base.join("evil.txt").exists());
        assert!(!base.join("absolute.txt").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn safe_relative_rejects_escape_attempts() {
        assert!(safe_relative("a/b.txt").is_some());
        assert!(safe_relative("a\\b.txt").is_some());
        assert!(safe_relative("..").is_none());
        assert!(safe_relative("a/../../b.txt").is_none());
        assert!(safe_relative("C:/Windows/evil.txt").is_none());
        assert!(safe_relative("/").is_none());
    }

    #[test]
    fn tree_frame_keeps_wire_tags_and_round_trips() {
        let frame = Frame::Tree(vec![
            WireEntry {
                path: "album".into(),
                data: None,
            },
            WireEntry {
                path: "album/a.txt".into(),
                data: Some(b"a".to_vec()),
            },
        ]);
        let bytes = postcard::to_allocvec(&frame).unwrap();
        // Tree is appended after the existing variants, so its tag is 5 and
        // older peers keep interpreting tags 0-4 exactly as before.
        assert_eq!(bytes[0], 5);

        let decoded: Frame = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(frame_fingerprint(&frame), frame_fingerprint(&decoded));
        assert_eq!(frame_summary(&frame), "tree (1 files, 1 dirs, 1 bytes)");
        assert_eq!(frame_summary(&decoded), frame_summary(&frame));
    }

    #[test]
    fn normal_folder_copy_still_uses_the_legacy_tree_frame() {
        let src = temp_root("legacy-frame");
        fs::create_dir_all(src.join("album/sub")).unwrap();
        fs::write(src.join("album/a.txt"), b"a").unwrap();
        let app = Arc::new(App::new(crate::state::Config::new(), 0, 0, 0, 0, None));

        let folder = build_frame(&app, &ClipboardContent::Files(vec![src.join("album")])).unwrap();
        assert!(matches!(folder, Frame::Tree(_)), "{folder:?}");

        let file = src.join("album/a.txt");
        let flat = build_frame(&app, &ClipboardContent::Files(vec![file])).unwrap();
        assert!(matches!(flat, Frame::Files(_)), "{flat:?}");

        let _ = fs::remove_dir_all(&src);
    }

    #[test]
    fn stream_frames_append_after_tree() {
        let manifest = TreeManifest {
            entries: vec![TreeMeta {
                path: "album".into(),
                dir: true,
                size: 0,
            }],
            total_bytes: 0,
        };
        assert_eq!(
            postcard::to_allocvec(&Frame::TreeStart(manifest.clone())).unwrap()[0],
            6
        );
        assert_eq!(
            postcard::to_allocvec(&Frame::TreeChunk(vec![1, 2])).unwrap()[0],
            7
        );
        assert_eq!(postcard::to_allocvec(&Frame::TreeEnd).unwrap()[0], 8);
        assert_eq!(
            postcard::to_allocvec(&Frame::TreeAbort("x".into())).unwrap()[0],
            9
        );

        let bytes = postcard::to_allocvec(&Frame::TreeStart(manifest)).unwrap();
        let decoded: Frame = postcard::from_bytes(&bytes).unwrap();
        assert!(matches!(decoded, Frame::TreeStart(_)));
    }

    #[test]
    fn stream_receiver_writes_chunks_and_empty_entries() {
        let base = temp_root("stream");
        let app = Arc::new(App::new(crate::state::Config::new(), 0, 0, 0, 0, None));
        let manifest = TreeManifest {
            entries: vec![
                TreeMeta {
                    path: "album".into(),
                    dir: true,
                    size: 0,
                },
                TreeMeta {
                    path: "album/a.txt".into(),
                    dir: false,
                    size: 2,
                },
                TreeMeta {
                    path: "album/empty".into(),
                    dir: true,
                    size: 0,
                },
                TreeMeta {
                    path: "album/zero.txt".into(),
                    dir: false,
                    size: 0,
                },
                TreeMeta {
                    path: "album/sub".into(),
                    dir: true,
                    size: 0,
                },
                TreeMeta {
                    path: "album/sub/b.txt".into(),
                    dir: false,
                    size: 3,
                },
            ],
            total_bytes: 5,
        };

        let mut import = TreeImport::start_in(base.join("bundle"), &app, manifest).unwrap();
        import.chunk(&app, b"a").unwrap();
        // One chunk can span the boundary between two files.
        import.chunk(&app, b"bcde").unwrap();
        import.chunk(&app, b"").unwrap();
        import.verify().unwrap();

        let dir = import.dir.clone();
        assert_eq!(fs::read(dir.join("album/a.txt")).unwrap(), b"ab");
        assert_eq!(fs::read(dir.join("album/sub/b.txt")).unwrap(), b"cde");
        assert!(dir.join("album/empty").is_dir());
        assert_eq!(fs::read(dir.join("album/zero.txt")).unwrap(), b"");
        assert_eq!(import.roots.len(), 1);

        import.done = true;
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stream_end_to_end_over_tcp() {
        let src = temp_root("stream-e2e");
        fs::create_dir_all(src.join("album/empty")).unwrap();
        fs::write(src.join("album/a.txt"), b"hello").unwrap();
        fs::write(src.join("album/zero.txt"), b"").unwrap();
        let big = vec![0x5Au8; 2_500_000];
        fs::write(src.join("album/big.bin"), &big).unwrap();

        let app = Arc::new(App::new(crate::state::Config::new(), 0, 0, 0, 0, None));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let sender_app = app.clone();
        let source = src.join("album");
        let sender = thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).unwrap();
            send_tree_stream(&sender_app, &mut stream, &[source], 0, Instant::now()).unwrap()
        });

        let (mut stream, _) = listener.accept().unwrap();
        let base = src.join("received");
        fs::create_dir_all(&base).unwrap();
        let mut import: Option<TreeImport> = None;
        loop {
            let bytes = read_frame(&mut stream).unwrap();
            let frame: Frame = postcard::from_bytes(&bytes).unwrap();
            match frame {
                Frame::TreeStart(manifest) => {
                    import = Some(TreeImport::start_in(base.clone(), &app, manifest).unwrap());
                }
                Frame::TreeChunk(data) => import.as_mut().unwrap().chunk(&app, &data).unwrap(),
                Frame::TreeEnd => break,
                other => panic!("unexpected frame: {other:?}"),
            }
        }

        let mut import = import.unwrap();
        import.verify().unwrap();
        assert_eq!(fs::read(import.dir.join("album/a.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(import.dir.join("album/big.bin")).unwrap(), big);
        assert!(import.dir.join("album/empty").is_dir());
        assert_eq!(fs::read(import.dir.join("album/zero.txt")).unwrap(), b"");
        import.done = true;

        let fingerprint = sender.join().unwrap().unwrap();
        assert_ne!(fingerprint, 0);
        let _ = fs::remove_dir_all(&src);
    }

    #[test]
    fn stream_receiver_rejects_traversal() {
        let base = temp_root("stream-evil");
        let app = Arc::new(App::new(crate::state::Config::new(), 0, 0, 0, 0, None));
        let manifest = TreeManifest {
            entries: vec![
                TreeMeta {
                    path: "album".into(),
                    dir: true,
                    size: 0,
                },
                TreeMeta {
                    path: "../evil.txt".into(),
                    dir: false,
                    size: 4,
                },
            ],
            total_bytes: 4,
        };

        assert!(TreeImport::start_in(base.join("bundle"), &app, manifest).is_err());
        assert!(!base.join("evil.txt").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
