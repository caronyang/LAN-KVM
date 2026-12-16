//! Two-machine LAN PoC: master captures input, client injects it.
//!
//! This is deliberately unauthenticated and unencrypted. It exists to measure
//! edge switching and input latency before the QUIC/pairing layer is built.

use std::collections::HashSet;
use std::ffi::c_void;
use std::io;
use std::mem::{size_of, zeroed};
use std::net::{SocketAddr, UdpSocket};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use lankvm_core::{Edge, Point, Rect};
use lankvm_input::{at_edge, EdgeDetector};
use lankvm_net::{
    Packet, PacketKind, BUTTON_MASK_INLINE_SHIFT, FLAG_BUTTON_POS, FLAG_BUTTON_STATE,
    FLAG_MASK_INLINE, FLAG_RELEASE_POSITION,
};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_MENU, VK_Q, VK_R, VK_RBUTTON,
    VK_SHIFT, VK_XBUTTON1, VK_XBUTTON2,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    PostMessageW, PostThreadMessageW, RegisterClassW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HC_ACTION, HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_EXTENDED,
    LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP,
    WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW,
};

use crate::windows as win;

pub const DEFAULT_PORT: u16 = 45_871;
const WM_LANKVM_RELEASE: u32 = WM_APP + 1;
const WM_LANKVM_STOP: u32 = WM_APP + 2;
/// Posted to the raw-input window by the low-level mouse hook. The raw input
/// handler runs on the same thread's FIFO message queue, so all WM_INPUT
/// messages queued before a physical click are converted to Motion events
/// before this Button event is queued.
const WM_LANKVM_BUTTON: u32 = WM_APP + 3;
const WM_LANKVM_WHEEL: u32 = WM_APP + 4;

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

macro_rules! plog {
    ($($arg:tt)*) => {
        println!("[{}] {}", epoch_secs(), format_args!($($arg)*))
    };
}

static EVENT_TX: OnceLock<Sender<Event>> = OnceLock::new();
static REMOTE: AtomicBool = AtomicBool::new(false);
static MAIN_THREAD_ID: AtomicU32 = AtomicU32::new(0);
/// Last time we heard anything from the peer (PONG, keepalive or release).
static LAST_SEEN_MS: AtomicU64 = AtomicU64::new(0);
static REMOTE_MOTION: AtomicU64 = AtomicU64::new(0);
/// Every relative mouse event seen, whether remote or local. Makes it possible
/// to tell "raw input stopped" apart from "the edge test failed" in logs.
static RAW_EVENTS: AtomicU64 = AtomicU64::new(0);
static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);
static CURSOR_HIDER: AtomicIsize = AtomicIsize::new(0);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static RELEASE_REASON: AtomicU32 = AtomicU32::new(0);
/// Exit height reported by the client with a Release packet (ratio + 1, 0 = none).
static RELEASE_RATIO: AtomicU32 = AtomicU32::new(0);
static START: OnceLock<Instant> = OnceLock::new();
static EDGE_KIND: OnceLock<Edge> = OnceLock::new();
static EDGE: OnceLock<Mutex<EdgeDetector>> = OnceLock::new();
/// Last virtual-desktop bounds seen by the heartbeat thread, so a display mode
/// change (fullscreen app, resolution switch, monitor added/removed) is logged
/// and resets the edge accumulator.
static BOUNDS_SNAPSHOT: Mutex<Option<Rect>> = Mutex::new(None);
/// Diagnostics: how far the user has pushed against the edge without a switch.
static BLOCKED_PUSH_PX: AtomicI64 = AtomicI64::new(0);
static BLOCKED_PUSH_MS: AtomicU64 = AtomicU64::new(0);
static BLOCKED_WARN_MS: AtomicU64 = AtomicU64::new(0);

/// The raw-input message-only window, used as the FIFO ordering point between
/// raw motion messages and click events posted by the low-level hook.
static RAW_WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Client virtual-desktop bounds reported by the Screen packet. When present,
/// the master tracks an absolute pointer position and sends MotionAbs/Button
/// coordinates so pointer acceleration and packet loss cannot move a click.
static CLIENT_BOUNDS: Mutex<Option<Rect>> = Mutex::new(None);

/// Diagnostics for the 5-second `[net]` line.
static TX_PACKETS: AtomicU64 = AtomicU64::new(0);
static RX_PACKETS: AtomicU64 = AtomicU64::new(0);
/// Button diagnostics: packets sent.
static BUTTONS_SENT: AtomicU64 = AtomicU64::new(0);
static RTT_MAX_WINDOW: AtomicU64 = AtomicU64::new(0);
static LAST_RTT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_RTT_LOG_MS: AtomicU64 = AtomicU64::new(0);
static LAST_LOCAL_WARN_MS: AtomicU64 = AtomicU64::new(0);
/// Physical modifier state as seen by the hook. `GetAsyncKeyState` is useless
/// while we swallow keys (returning 1 prevents the async state update), so the
/// emergency hotkey must use this instead.
static MODS_DOWN: AtomicU32 = AtomicU32::new(0);
const MOD_CTRL: u32 = 0x1;
const MOD_ALT: u32 = 0x2;
const MOD_SHIFT: u32 = 0x4;

/// Physical mouse buttons currently held, as seen by the hook. Sent with
/// motion and ping packets so the client can repair a lost up/down packet.
static BUTTON_MASK: AtomicU32 = AtomicU32::new(0);
const BTN_LEFT: u32 = 1;
const BTN_RIGHT: u32 = 1 << 1;
const BTN_MIDDLE: u32 = 1 << 2;
const BTN_X1: u32 = 1 << 3;
const BTN_X2: u32 = 1 << 4;

fn note_button(button: u8, down: bool) {
    let bit = match button {
        1 => BTN_LEFT,
        2 => BTN_RIGHT,
        3 => BTN_MIDDLE,
        4 => BTN_X1,
        5 => BTN_X2,
        _ => return,
    };
    if down {
        BUTTON_MASK.fetch_or(bit, Ordering::Relaxed);
    } else {
        BUTTON_MASK.fetch_and(!bit, Ordering::Relaxed);
    }
}

/// Physical button state at the moment control starts. The hook did not see
/// a button that was already held before the edge was crossed.
fn seed_buttons() -> u32 {
    let mut mask = 0u32;
    for (vk, bit) in [
        (VK_LBUTTON, BTN_LEFT),
        (VK_RBUTTON, BTN_RIGHT),
        (VK_MBUTTON, BTN_MIDDLE),
        (VK_XBUTTON1, BTN_X1),
        (VK_XBUTTON2, BTN_X2),
    ] {
        if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
            mask |= bit;
        }
    }
    BUTTON_MASK.store(mask, Ordering::Relaxed);
    mask
}

/// Bit 0: Shift is down. Bit 1: the master actually reported the state.
/// Old peers send flags == 0, which must not be read as "Shift up".
const FLAG_SHIFT_DOWN: u16 = 0x1;
const FLAG_SHIFT_VALID: u16 = 0x2;

/// Silence longer than this releases control. Wi-Fi scans/roams can easily
/// stall 1-4 s, so the old 3 s threshold caused spurious releases.
const PEER_TIMEOUT_MS: u64 = 10_000;
/// Ask the running session in this process to stop gracefully.
///
/// Safe to call from another thread. The master unclips/shows the cursor on
/// exit; the client releases injected keys. Do not kill the process instead.
pub fn request_stop() {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    let tid = MAIN_THREAD_ID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            PostThreadMessageW(tid, WM_LANKVM_STOP, 0, 0);
        }
    }
}

#[derive(Debug, Clone)]
enum Event {
    Hello,
    Switch {
        ratio: u16,
        entry_edge: i32,
    },
    Motion {
        dx: i32,
        dy: i32,
    },
    Button {
        button: u8,
        down: bool,
    },
    Key {
        scan: u16,
        down: bool,
        extended: bool,
        shift: bool,
    },
    Wheel {
        delta: i32,
        horizontal: bool,
    },
    Release {
        reason: &'static str,
    },
}

pub fn run_master(
    peer: &str,
    port: u16,
    edge: Edge,
    seconds: u64,
    trigger_px: f32,
    trigger_ms: u64,
) -> Result<()> {
    win::enable_dpi_awareness();
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    LAST_SEEN_MS.store(0, Ordering::SeqCst);
    if let Ok(mut bounds) = CLIENT_BOUNDS.lock() {
        *bounds = None;
    }

    let socket =
        UdpSocket::bind(("0.0.0.0", 0)).with_context(|| "failed to bind master UDP socket")?;
    socket
        .connect((peer, port))
        .with_context(|| format!("failed to resolve/connect to {peer}:{port}"))?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    // Sends must never block: when the peer disappears the Wi-Fi/ARP path can
    // stall for seconds and a blocking send would freeze the heartbeat thread
    // (and with it the release timeout).
    let _ = socket.set_write_timeout(Some(Duration::from_millis(100)));
    // Bursts of input plus PONGs are tiny; a larger buffer rides out Wi-Fi
    // stalls without dropping packets.
    let sock = socket2::SockRef::from(&socket);
    let _ = sock.set_recv_buffer_size(1 << 20);
    let _ = sock.set_send_buffer_size(1 << 20);

    let start = Instant::now();
    let _ = START.set(start);
    let _ = EDGE_KIND.set(edge);
    let _ = EDGE.set(Mutex::new(EdgeDetector::new(edge, trigger_px, trigger_ms)));

    let (tx, rx) = unbounded();
    EVENT_TX
        .set(tx)
        .map_err(|_| anyhow!("internal error: event channel already initialized"))?;

    let main_thread = unsafe { GetCurrentThreadId() };
    MAIN_THREAD_ID.store(main_thread, Ordering::SeqCst);

    let stop = Arc::new(AtomicBool::new(false));
    let sender_socket = socket.try_clone()?;
    let sender_stop = stop.clone();
    let sender_thread = thread::spawn(move || sender_loop(sender_socket, rx, sender_stop));

    let receiver_socket = socket.try_clone()?;
    let receiver_stop = stop.clone();
    let receiver_thread = thread::spawn(move || receiver_loop(receiver_socket, receiver_stop));

    let heartbeat_socket = socket.try_clone()?;
    let heartbeat_stop = stop.clone();
    let heartbeat_thread = thread::spawn(move || heartbeat_loop(heartbeat_socket, heartbeat_stop));

    // Independent watchdog: only reads atomics and posts a message, so a stuck
    // network send can never keep the cursor clipped/hidden forever.
    let watchdog_stop = stop.clone();
    let watchdog_thread = thread::spawn(move || watchdog_loop(watchdog_stop));

    let hwnd = create_raw_window()?;
    register_raw_mouse(hwnd)?;
    let hooks = install_hooks()?;

    println!("[master] peer {peer}:{port}, edge {:?}", edge);
    println!("[master] push through the {:?} edge to take control", edge);
    println!("[master] release hotkey: Ctrl+Alt+Shift+Q");
    println!("[master] this PoC is unencrypted; use only on a trusted LAN");

    send_event(Event::Hello);
    // Immediate liveness probe so the first edge push has a fresh response.
    send_ping(&socket);

    let timer = if seconds > 0 {
        println!("[master] stopping in {seconds}s");
        Some(thread::spawn(move || {
            thread::sleep(Duration::from_secs(seconds));
            post_main(WM_LANKVM_STOP);
        }))
    } else {
        None
    };

    let guard = CursorGuard;

    let mut msg: MSG = unsafe { zeroed() };
    loop {
        let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
        match msg.message {
            WM_LANKVM_RELEASE => {
                let reason = reason_name(RELEASE_REASON.load(Ordering::SeqCst));
                do_release(reason);
            }
            WM_LANKVM_STOP => break,
            _ => unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }

    if let Some(timer) = timer {
        let _ = timer.join();
    }

    do_release("stop");
    stop.store(true, Ordering::SeqCst);
    unsafe {
        UnhookWindowsHookEx(hooks.0);
        UnhookWindowsHookEx(hooks.1);
        DestroyWindow(hwnd);
    }
    drop(guard);

    let _ = sender_thread.join();
    let _ = receiver_thread.join();
    let _ = heartbeat_thread.join();
    let _ = watchdog_thread.join();

    println!("[master] stopped");
    Ok(())
}

pub fn run_client(port: u16, seconds: u64, release_px: i32) -> Result<()> {
    win::enable_dpi_awareness();
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    // A 1-2 px overshoot releases on the slightest edge contact; require a
    // deliberate push.
    let release_px = release_px.max(6);

    let socket = UdpSocket::bind(("0.0.0.0", port))
        .with_context(|| format!("failed to bind UDP port {port}"))?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let _ = socket.set_write_timeout(Some(Duration::from_millis(100)));
    let sock = socket2::SockRef::from(&socket);
    let _ = sock.set_recv_buffer_size(1 << 20);
    let _ = sock.set_send_buffer_size(1 << 20);

    let stop = Arc::new(AtomicBool::new(false));
    let timer = if seconds > 0 {
        let stop = stop.clone();
        Some(thread::spawn(move || {
            thread::sleep(Duration::from_secs(seconds));
            stop.store(true, Ordering::SeqCst);
        }))
    } else {
        None
    };

    println!("[client] listening on 0.0.0.0:{port}");
    println!("[client] this PoC is unencrypted; use only on a trusted LAN");

    let mut controlled = false;
    let mut virtual_x = 0i32;
    let mut entry_edge = 1i32;
    let mut edge_hits = 0u32;
    let mut pressed: HashSet<(u16, bool)> = HashSet::new();
    let mut shift_down = false;
    let mut seq = 0u32;
    let mut master_addr: Option<SocketAddr> = None;
    let mut keepalive_to: Option<(SocketAddr, Instant)> = None;
    let mut last_keepalive = Instant::now();
    let mut last_packet = Instant::now();
    let mut buf = [0u8; 64];

    while !stop.load(Ordering::SeqCst) && !STOP_REQUESTED.load(Ordering::SeqCst) {
        if controlled && last_packet.elapsed() > Duration::from_secs(15) {
            controlled = false;
            release_keys(&mut pressed);
            shift_down = false;
            if let Some(addr) = master_addr {
                send_release(&socket, addr, &mut seq, 3, -1);
            }
            plog!("[client] master silent 15 s; released keys and control");
        }
        // Unsolicited keepalive so the master's liveness does not depend on its
        // PING surviving the network. Only armed by real input, and dropped
        // after 5 s, so we never spray a closed port (ICMP -> WSAECONNRESET).
        if let Some((addr, since)) = keepalive_to {
            if since.elapsed() > Duration::from_secs(5) {
                keepalive_to = None;
            } else if last_keepalive.elapsed() >= Duration::from_millis(500) {
                last_keepalive = Instant::now();
                let mut pong = Packet::new(PacketKind::Pong, seq);
                seq = seq.wrapping_add(1);
                pong.a = 0;
                let _ = socket.send_to(&pong.encode(), addr);
            }
        }

        let (n, addr) = match socket.recv_from(&mut buf) {
            Ok(value) => value,
            Err(err) if is_ignorable_udp_error(&err) => continue,
            Err(err) => return Err(err).context("client UDP receive failed"),
        };

        let Some(packet) = Packet::decode(&buf[..n]) else {
            continue;
        };
        last_packet = Instant::now();
        master_addr = Some(addr);
        if !matches!(packet.kind, PacketKind::Ping | PacketKind::Pong) {
            keepalive_to = Some((addr, Instant::now()));
        }

        match packet.kind {
            PacketKind::Hello => {
                println!("[client] master connected from {addr}");
            }
            PacketKind::Switch => {
                let bounds = win::virtual_bounds()?;
                entry_edge = packet.b.clamp(1, 2);
                let ratio = packet.a.clamp(0, 65_535) as f32 / 65_535.0;
                let y = bounds.top + (ratio * (bounds.height().max(2) - 1) as f32).round() as i32;
                let x = if entry_edge == 2 {
                    bounds.right - 1
                } else {
                    bounds.left
                };
                win::warp_cursor(x, y);
                controlled = true;
                virtual_x = 0;
                edge_hits = 0;
                release_keys(&mut pressed);
                shift_down = false;
                plog!(
                    "[client] controlled; entry at ({x}, {y}) from {}",
                    if entry_edge == 2 { "right" } else { "left" }
                );
            }
            PacketKind::Motion => {
                if !controlled {
                    continue;
                }
                win::move_relative(packet.a, packet.b);
                virtual_x = virtual_x.saturating_add(packet.a);
                let outward = if entry_edge == 1 {
                    packet.a < 0
                } else {
                    packet.a > 0
                };
                let past = if entry_edge == 1 {
                    virtual_x < -release_px
                } else {
                    virtual_x > release_px
                };
                if outward && past {
                    edge_hits += 1;
                } else {
                    edge_hits = 0;
                }
                // Two consecutive outward packets: a single flick near the
                // edge should not hand control back.
                if edge_hits >= 2 {
                    send_release(&socket, addr, &mut seq, 5, exit_ratio());
                    controlled = false;
                    edge_hits = 0;
                    release_keys(&mut pressed);
                    shift_down = false;
                    plog!("[client] released at edge");
                }
            }
            PacketKind::Button => {
                if controlled {
                    win::mouse_button(packet.a as u8, packet.b != 0);
                }
            }
            PacketKind::Key => {
                if controlled {
                    let scan = packet.a as u16;
                    let down = packet.b != 0;
                    let is_shift = matches!(scan, 0x2A | 0x36);
                    let shift = packet.flags & 1 != 0;
                    let shift_known = packet.flags & 2 != 0;
                    if is_shift {
                        if down != shift_down {
                            win::key_scancode(0x2A, down, false);
                            shift_down = down;
                            if down {
                                pressed.insert((0x2A, false));
                            } else {
                                pressed.remove(&(0x2A, false));
                            }
                        }
                    } else {
                        if shift_known && shift != shift_down {
                            win::key_scancode(0x2A, shift, false);
                            shift_down = shift;
                            if shift {
                                pressed.insert((0x2A, false));
                            } else {
                                pressed.remove(&(0x2A, false));
                            }
                        }
                        let extended = packet.c != 0;
                        win::key_scancode(scan, down, extended);
                        if down {
                            pressed.insert((scan, extended));
                        } else {
                            pressed.remove(&(scan, extended));
                        }
                    }
                }
            }
            PacketKind::Wheel => {
                if controlled {
                    win::wheel(packet.a, packet.b != 0);
                }
            }
            PacketKind::Release => {
                if controlled {
                    controlled = false;
                    release_keys(&mut pressed);
                    shift_down = false;
                    plog!("[client] released by master");
                }
            }
            PacketKind::Ping => {
                let mut pong = Packet::new(PacketKind::Pong, seq);
                seq = seq.wrapping_add(1);
                pong.a = packet.a;
                let _ = socket.send_to(&pong.encode(), addr);
            }
            PacketKind::Pong | PacketKind::Screen | PacketKind::MotionAbs => {}
        }
    }

    if controlled {
        if let Some(addr) = master_addr {
            send_release(&socket, addr, &mut seq, 4, -1);
        }
        release_keys(&mut pressed);
    }
    if let Some(timer) = timer {
        let _ = timer.join();
    }
    println!("[client] stopped");
    Ok(())
}

struct SenderState {
    seq: u32,
    abs_mode: bool,
    bounds: Rect,
    vx: i32,
    vy: i32,
}

impl SenderState {
    fn new() -> Self {
        Self {
            seq: 0,
            abs_mode: false,
            bounds: Rect::default(),
            vx: 0,
            vy: 0,
        }
    }

    fn sync_bounds(&mut self) {
        if let Ok(guard) = CLIENT_BOUNDS.lock() {
            if let Some(bounds) = *guard {
                if bounds != self.bounds {
                    self.bounds = bounds;
                    self.vx = self.vx.clamp(bounds.left, bounds.right.saturating_sub(1));
                    self.vy = self.vy.clamp(bounds.top, bounds.bottom.saturating_sub(1));
                }
            }
        }
    }
}

fn send_packet(socket: &UdpSocket, packet: &Packet, copies: usize) {
    let encoded = packet.encode();
    for _ in 0..copies {
        if let Err(err) = socket.send(&encoded) {
            eprintln!("[net] send failed: {err}");
        } else {
            TX_PACKETS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn sender_loop(socket: UdpSocket, rx: Receiver<Event>, stop: Arc<AtomicBool>) {
    let mut state = SenderState::new();
    let mut pending: Option<Event> = None;
    while !stop.load(Ordering::SeqCst) {
        let event = match pending.take() {
            Some(event) => event,
            None => match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(event) => event,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            },
        };
        match event {
            Event::Hello => {
                let p = Packet::new(PacketKind::Hello, state.seq);
                state.seq = state.seq.wrapping_add(1);
                send_packet(&socket, &p, 1);
            }
            Event::Switch { ratio, entry_edge } => {
                let mut p = Packet::new(PacketKind::Switch, state.seq);
                p.a = ratio as i32;
                p.b = entry_edge;
                let bounds = CLIENT_BOUNDS.lock().ok().and_then(|guard| *guard);
                if let Some(bounds) = bounds {
                    state.abs_mode = true;
                    state.bounds = bounds;
                    let ratio_f = ratio as f32 / 65_535.0;
                    state.vy =
                        bounds.top + (ratio_f * (bounds.height().max(2) - 1) as f32).round() as i32;
                    state.vx = if entry_edge == 2 {
                        bounds.right - 1
                    } else {
                        bounds.left
                    };
                    plog!(
                        "[master] pointer mode=absolute bounds={bounds:?} entry=({}, {})",
                        state.vx,
                        state.vy
                    );
                } else {
                    state.abs_mode = false;
                    plog!("[master] pointer mode=relative (no client Screen bounds)");
                }
                state.seq = state.seq.wrapping_add(1);
                send_packet(&socket, &p, 1);
            }
            Event::Motion { mut dx, mut dy } => {
                // Coalesce only Motion events that are already queued behind
                // this one. The channel is FIFO, so the merged motion is still
                // strictly before any Button/Key/Wheel that follows it.
                loop {
                    match rx.try_recv() {
                        Ok(Event::Motion {
                            dx: next_dx,
                            dy: next_dy,
                        }) => {
                            dx = dx.saturating_add(next_dx);
                            dy = dy.saturating_add(next_dy);
                        }
                        Ok(other) => {
                            pending = Some(other);
                            break;
                        }
                        Err(crossbeam_channel::TryRecvError::Empty) => break,
                        Err(crossbeam_channel::TryRecvError::Disconnected) => break,
                    }
                }
                let dx = dx.clamp(-2000, 2000);
                let dy = dy.clamp(-2000, 2000);
                let mut p = Packet::new(PacketKind::Motion, state.seq);
                if state.abs_mode {
                    state.sync_bounds();
                    state.vx = state
                        .vx
                        .saturating_add(dx)
                        .clamp(state.bounds.left, state.bounds.right.saturating_sub(1));
                    state.vy = state
                        .vy
                        .saturating_add(dy)
                        .clamp(state.bounds.top, state.bounds.bottom.saturating_sub(1));
                    p.kind = PacketKind::MotionAbs;
                    p.a = state.vx;
                    p.b = state.vy;
                    p.c = dx;
                    p.d = dy;
                    let mask = BUTTON_MASK.load(Ordering::Relaxed) & 0x1f;
                    p.flags = FLAG_MASK_INLINE | ((mask as u16) << BUTTON_MASK_INLINE_SHIFT);
                } else {
                    p.a = dx;
                    p.b = dy;
                    p.flags = FLAG_BUTTON_STATE;
                    p.c = BUTTON_MASK.load(Ordering::Relaxed) as i32;
                }
                state.seq = state.seq.wrapping_add(1);
                send_packet(&socket, &p, 1);
            }
            Event::Button { button, down } => {
                BUTTONS_SENT.fetch_add(1, Ordering::Relaxed);
                let mut p = Packet::new(PacketKind::Button, state.seq);
                p.a = button as i32;
                p.b = down as i32;
                if state.abs_mode {
                    p.c = state.vx;
                    p.d = state.vy;
                    p.flags = FLAG_BUTTON_POS;
                }
                plog!(
                    "[click] seq={} b={button} down={} mode={} pos=({}, {})",
                    state.seq,
                    u8::from(down),
                    if state.abs_mode { "abs" } else { "rel" },
                    if state.abs_mode { state.vx } else { -1 },
                    if state.abs_mode { state.vy } else { -1 }
                );
                state.seq = state.seq.wrapping_add(1);
                // Tiny and idempotent (same sequence number): send a few
                // copies so one lost datagram cannot lose a click.
                send_packet(&socket, &p, 3);
            }
            Event::Key {
                scan,
                down,
                extended,
                shift,
            } => {
                let mut p = Packet::new(PacketKind::Key, state.seq);
                p.a = scan as i32;
                p.b = down as i32;
                p.c = extended as i32;
                p.flags = FLAG_SHIFT_VALID | if shift { FLAG_SHIFT_DOWN } else { 0 };
                state.seq = state.seq.wrapping_add(1);
                send_packet(&socket, &p, 1);
            }
            Event::Wheel { delta, horizontal } => {
                let mut p = Packet::new(PacketKind::Wheel, state.seq);
                p.a = delta;
                p.b = horizontal as i32;
                state.seq = state.seq.wrapping_add(1);
                send_packet(&socket, &p, 1);
            }
            Event::Release { reason } => {
                let mut p = Packet::new(PacketKind::Release, state.seq);
                p.a = reason_code(reason);
                state.abs_mode = false;
                state.seq = state.seq.wrapping_add(1);
                send_packet(&socket, &p, 1);
            }
        }
    }
}

fn send_ping(socket: &UdpSocket) {
    let mut packet = Packet::new(PacketKind::Ping, 0);
    // Timestamp taken right before the send, so RTT is not inflated by any
    // queueing on our side.
    packet.a = now_ms() as i32;
    // Repair a stuck button even while the pointer is not moving.
    packet.flags = FLAG_BUTTON_STATE;
    packet.c = BUTTON_MASK.load(Ordering::Relaxed) as i32;
    if socket.send(&packet.encode()).is_ok() {
        TX_PACKETS.fetch_add(1, Ordering::Relaxed);
    }
}

fn receiver_loop(socket: UdpSocket, stop: Arc<AtomicBool>) {
    let mut buf = [0u8; 64];
    while !stop.load(Ordering::SeqCst) {
        match socket.recv_from(&mut buf) {
            Ok((n, _addr)) => {
                let Some(packet) = Packet::decode(&buf[..n]) else {
                    continue;
                };
                match packet.kind {
                    PacketKind::Pong => {
                        let now = now_ms();
                        if LAST_SEEN_MS.swap(now, Ordering::SeqCst) == 0 {
                            plog!("[master] client online");
                        }
                        RX_PACKETS.fetch_add(1, Ordering::Relaxed);
                        let sent = packet.a.max(0) as u64;
                        // a == 0 is the client's unsolicited keepalive.
                        if sent != 0 {
                            let rtt = now.saturating_sub(sent);
                            LAST_RTT_MS.store(rtt, Ordering::SeqCst);
                            RTT_MAX_WINDOW.fetch_max(rtt, Ordering::SeqCst);
                            let last_log = LAST_RTT_LOG_MS.load(Ordering::SeqCst);
                            if now.saturating_sub(last_log) >= 1_000 {
                                LAST_RTT_LOG_MS.store(now, Ordering::SeqCst);
                                plog!("[latency] rtt={rtt} ms");
                            }
                        }
                    }
                    PacketKind::Release => {
                        LAST_SEEN_MS.store(now_ms(), Ordering::SeqCst);
                        RX_PACKETS.fetch_add(1, Ordering::Relaxed);
                        // b carries the client's exit height (0..=65535) so the
                        // local cursor comes back where the user left it. Older
                        // clients do not set the flag and keep the parked y.
                        RELEASE_RATIO.store(
                            if packet.flags & FLAG_RELEASE_POSITION != 0 && packet.b >= 0 {
                                packet.b as u32 + 1
                            } else {
                                0
                            },
                            Ordering::SeqCst,
                        );
                        plog!(
                            "[net] release reason={} b={} flags={:#x}",
                            packet.a,
                            packet.b,
                            packet.flags
                        );
                        post_release(reason_name(packet.a.max(0) as u32));
                    }
                    PacketKind::Hello => {
                        println!("[net] client hello");
                    }
                    PacketKind::Screen => {
                        let left = packet.a;
                        let top = packet.b;
                        let width = packet.c;
                        let height = packet.d;
                        if width > 1 && height > 1 {
                            let rect = Rect {
                                left,
                                top,
                                right: left.saturating_add(width),
                                bottom: top.saturating_add(height),
                            };
                            if let Ok(mut slot) = CLIENT_BOUNDS.lock() {
                                if *slot != Some(rect) {
                                    *slot = Some(rect);
                                    plog!("[master] client screen bounds {rect:?}");
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionRefused
                ) =>
            {
                continue
            }
            Err(err) => {
                eprintln!("[net] receive failed: {err}");
                break;
            }
        }
    }
}

/// Independent liveness check. Runs in its own thread and never performs I/O,
/// so the master always hands control back even if the network stack hangs.
fn watchdog_loop(stop: Arc<AtomicBool>) {
    let mut soft_since: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(250));
        if !REMOTE.load(Ordering::SeqCst) {
            soft_since = None;
            continue;
        }
        let last = LAST_SEEN_MS.load(Ordering::SeqCst);
        let age = now_ms().saturating_sub(last);
        if last == 0 || age <= PEER_TIMEOUT_MS {
            soft_since = None;
            continue;
        }
        match soft_since {
            None => {
                soft_since = Some(Instant::now());
                plog!("[master] watchdog: peer silent for {age} ms; releasing control");
                post_release("timeout");
            }
            Some(since) if since.elapsed() > Duration::from_secs(5) => {
                // The soft release did not reach the message loop. Killing the
                // process is the only guaranteed way to drop ClipCursor, the
                // cursor-hider window and the hidden-cursor count.
                plog!("[master] watchdog: release did not take effect; terminating the engine");
                std::process::exit(4);
            }
            _ => {}
        }
    }
}

fn heartbeat_loop(socket: UdpSocket, stop: Arc<AtomicBool>) {
    let mut last_stats = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        // 4 Hz while controlling (fast failure detection), 1 Hz when idle.
        let interval_ms = if REMOTE.load(Ordering::SeqCst) {
            250
        } else {
            1_000
        };
        let mut slept = 0u64;
        while slept < interval_ms {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
            slept += 50;
        }

        send_ping(&socket);

        // A fullscreen app, resolution switch or monitor change moves the
        // virtual bounds. The edge check now reads them live, but log the
        // change and start a fresh accumulation so the next push is clean.
        if let Ok(bounds) = win::virtual_bounds() {
            let mut seen = BOUNDS_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
            if *seen != Some(bounds) {
                if seen.is_some() {
                    plog!("[master] display bounds changed -> {bounds:?}");
                    if let Some(detector) = EDGE.get() {
                        detector.lock().unwrap_or_else(|e| e.into_inner()).reset();
                    }
                }
                *seen = Some(bounds);
            }
        }

        if last_stats.elapsed() >= Duration::from_secs(5) {
            last_stats = Instant::now();
            let motion = REMOTE_MOTION.swap(0, Ordering::Relaxed);
            let raw = RAW_EVENTS.swap(0, Ordering::Relaxed) / 5;
            let tx = TX_PACKETS.swap(0, Ordering::Relaxed);
            let rx = RX_PACKETS.swap(0, Ordering::Relaxed);
            let buttons = BUTTONS_SENT.swap(0, Ordering::Relaxed);
            let max_rtt = RTT_MAX_WINDOW.swap(0, Ordering::Relaxed);
            let last_rtt = LAST_RTT_MS.load(Ordering::Relaxed);
            let last = LAST_SEEN_MS.load(Ordering::Relaxed);
            let age = if last == 0 {
                0
            } else {
                now_ms().saturating_sub(last)
            };
            if REMOTE.load(Ordering::SeqCst) {
                plog!("[master] remote motion {motion}/s");
            }
            plog!(
                "[net] tx={tx} rx={rx} rtt={last_rtt}ms rtt_max={max_rtt}ms motion={motion}/s raw={raw}/s silent={age}ms remote={} btn={buttons}",
                REMOTE.load(Ordering::SeqCst)
            );
        }
    }
}

fn install_hooks() -> Result<(HHOOK, HHOOK)> {
    let module = unsafe { GetModuleHandleW(null()) };
    let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0) };
    if keyboard.is_null() {
        return Err(anyhow!(
            "SetWindowsHookExW(WH_KEYBOARD_LL) failed: {}",
            io::Error::last_os_error()
        ));
    }
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0) };
    if mouse.is_null() {
        unsafe {
            UnhookWindowsHookEx(keyboard);
        }
        return Err(anyhow!(
            "SetWindowsHookExW(WH_MOUSE_LL) failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok((keyboard, mouse))
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && REMOTE.load(Ordering::SeqCst) {
        let event = &*(lparam as *const KBDLLHOOKSTRUCT);
        let injected = event.flags & LLKHF_INJECTED != 0;
        if !injected {
            let message = wparam as u32;
            let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
            let up = matches!(message, WM_KEYUP | WM_SYSKEYUP);
            let scan = event.scanCode as u16;
            // Track modifiers ourselves: returning 1 from this hook swallows the
            // key, so the system's async key state is never updated.
            let mod_bit = match scan {
                0x1D => Some(MOD_CTRL),
                0x38 => Some(MOD_ALT),
                0x2A | 0x36 => Some(MOD_SHIFT),
                _ => None,
            };
            if let Some(bit) = mod_bit {
                if down {
                    MODS_DOWN.fetch_or(bit, Ordering::SeqCst);
                } else if up {
                    MODS_DOWN.fetch_and(!bit, Ordering::SeqCst);
                }
            }
            if down
                && (event.vkCode == VK_Q as u32 || event.vkCode == VK_R as u32)
                && hotkey_modifiers_down()
            {
                post_release("hotkey");
                return 1;
            }
            if down || up {
                send_event(Event::Key {
                    scan,
                    down,
                    extended: event.flags & LLKHF_EXTENDED != 0,
                    shift: MODS_DOWN.load(Ordering::SeqCst) & MOD_SHIFT != 0,
                });
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && REMOTE.load(Ordering::SeqCst) {
        let event = &*(lparam as *const MSLLHOOKSTRUCT);
        let injected = event.flags & LLMHF_INJECTED != 0;
        if !injected {
            let message = wparam as u32;
            match message {
                WM_LBUTTONDOWN | WM_LBUTTONUP => {
                    let down = message == WM_LBUTTONDOWN;
                    note_button(1, down);
                    post_button(1, down);
                    return 1;
                }
                WM_RBUTTONDOWN | WM_RBUTTONUP => {
                    let down = message == WM_RBUTTONDOWN;
                    note_button(2, down);
                    post_button(2, down);
                    return 1;
                }
                WM_MBUTTONDOWN | WM_MBUTTONUP => {
                    let down = message == WM_MBUTTONDOWN;
                    note_button(3, down);
                    post_button(3, down);
                    return 1;
                }
                WM_XBUTTONDOWN | WM_XBUTTONUP => {
                    let xbutton = ((event.mouseData >> 16) & 0xFFFF) as u8;
                    let button = if xbutton == 2 { 5 } else { 4 };
                    let down = message == WM_XBUTTONDOWN;
                    note_button(button, down);
                    post_button(button, down);
                    return 1;
                }
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    let delta = ((event.mouseData >> 16) as u16) as i16 as i32;
                    post_wheel(delta, message == WM_MOUSEHWHEEL);
                    return 1;
                }
                WM_MOUSEMOVE => {}
                _ => {}
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

unsafe fn hotkey_modifiers_down() -> bool {
    MODS_DOWN.load(Ordering::SeqCst) & (MOD_CTRL | MOD_ALT | MOD_SHIFT)
        == (MOD_CTRL | MOD_ALT | MOD_SHIFT)
}

fn post_button(button: u8, down: bool) {
    let hwnd = RAW_WINDOW.load(Ordering::SeqCst);
    if hwnd == 0
        || unsafe {
            PostMessageW(
                hwnd as HWND,
                WM_LANKVM_BUTTON,
                button as usize,
                down as isize,
            )
        } == 0
    {
        // Fallback if the raw window is gone: never drop a physical click.
        send_event(Event::Button { button, down });
    }
}

fn post_wheel(delta: i32, horizontal: bool) {
    let hwnd = RAW_WINDOW.load(Ordering::SeqCst);
    if hwnd == 0
        || unsafe {
            PostMessageW(
                hwnd as HWND,
                WM_LANKVM_WHEEL,
                delta as isize as usize,
                horizontal as isize,
            )
        } == 0
    {
        send_event(Event::Wheel { delta, horizontal });
    }
}

fn create_raw_window() -> Result<HWND> {
    let module = unsafe { GetModuleHandleW(null()) };
    let class_name: Vec<u16> = "LankvmRawInputPoc\0".encode_utf16().collect();
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(raw_window_proc),
        hInstance: module,
        lpszClassName: class_name.as_ptr(),
        ..unsafe { zeroed() }
    };

    let atom = unsafe { RegisterClassW(&window_class) };
    if atom == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(1410) {
            return Err(anyhow!("RegisterClassW failed: {err}"));
        }
    }

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            module,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(anyhow!(
            "CreateWindowExW failed: {}",
            io::Error::last_os_error()
        ));
    }
    RAW_WINDOW.store(hwnd as isize, Ordering::SeqCst);
    Ok(hwnd)
}

fn register_raw_mouse(hwnd: HWND) -> Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x02,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    let ok = unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) };
    if ok == 0 {
        return Err(anyhow!(
            "RegisterRawInputDevices failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

unsafe extern "system" fn raw_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_INPUT {
        handle_raw_input(lparam);
        return 0;
    }
    if message == WM_LANKVM_BUTTON {
        send_event(Event::Button {
            button: wparam as u8,
            down: lparam != 0,
        });
        return 0;
    }
    if message == WM_LANKVM_WHEEL {
        send_event(Event::Wheel {
            delta: wparam as i32,
            horizontal: lparam != 0,
        });
        return 0;
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

fn handle_raw_input(lparam: LPARAM) {
    let mut raw: RAWINPUT = unsafe { zeroed() };
    let mut size = size_of::<RAWINPUT>() as u32;
    let got = unsafe {
        GetRawInputData(
            lparam as *mut c_void,
            RID_INPUT,
            &mut raw as *mut _ as *mut c_void,
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if got == 0 || got == u32::MAX {
        return;
    }
    if raw.header.dwType != RIM_TYPEMOUSE {
        return;
    }

    let mouse = unsafe { raw.data.mouse };
    if mouse.usFlags & MOUSE_MOVE_ABSOLUTE != 0 {
        // Absolute raw input (tablet/touchpad); the P0 path only handles
        // relative mouse motion.
        return;
    }
    let dx = mouse.lLastX;
    let dy = mouse.lLastY;
    if dx == 0 && dy == 0 {
        return;
    }
    RAW_EVENTS.fetch_add(1, Ordering::Relaxed);

    if REMOTE.load(Ordering::SeqCst) {
        REMOTE_MOTION.fetch_add(1, Ordering::Relaxed);
        // Queue the raw delta in strict message-queue order. The sender
        // coalesces consecutive queued Motion events without delaying the
        // ordering relative to Buttons/Keys/Wheels.
        send_event(Event::Motion {
            dx: dx.clamp(-500, 500),
            dy: dy.clamp(-500, 500),
        });
        return;
    }

    let Ok(bounds) = win::virtual_bounds() else {
        return;
    };
    let Ok(cursor) = win::cursor_pos() else {
        return;
    };
    if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0 {
        // Dragging must never switch. Still note it when the pointer sits on
        // the edge, so a stuck/held button shows up in the diagnostics.
        note_blocked_push(cursor, bounds, dx, dy);
        return;
    }
    let trigger = {
        let Some(detector) = EDGE.get() else {
            return;
        };
        let mut detector = detector.lock().unwrap_or_else(|e| e.into_inner());
        detector.update(cursor, bounds, dx as f32, dy as f32, now_ms())
    };
    if trigger {
        do_switch(cursor, bounds);
    } else {
        note_blocked_push(cursor, bounds, dx, dy);
    }
}

/// Rate-limited diagnostic for "I pushed at the edge and nothing happened".
///
/// The snapshot is deliberately complete: cursor position, live virtual
/// bounds, active cursor clip, foreground window class and physical button
/// state. Between them they distinguish a clipped/granted pointer from a
/// stale display mode or a swallowed raw-input event.
fn note_blocked_push(cursor: Point, bounds: Rect, dx: i32, dy: i32) {
    let Some(edge) = EDGE_KIND.get().copied() else {
        return;
    };
    // Only meaningful when the pointer is actually sitting on the edge; a
    // normal movement across the middle of the screen must not produce logs.
    if !at_edge(cursor, bounds, edge) {
        BLOCKED_PUSH_PX.store(0, Ordering::Relaxed);
        return;
    }
    let now = now_ms();
    if now.saturating_sub(BLOCKED_PUSH_MS.load(Ordering::Relaxed)) > 400 {
        BLOCKED_PUSH_PX.store(0, Ordering::Relaxed);
    }
    BLOCKED_PUSH_MS.store(now, Ordering::Relaxed);

    let outward = match edge {
        Edge::Left => (-dx).max(0),
        Edge::Right => dx.max(0),
        Edge::Top => (-dy).max(0),
        Edge::Bottom => dy.max(0),
    };
    if outward <= 0 {
        return;
    }
    let pushed = BLOCKED_PUSH_PX.fetch_add(outward as i64, Ordering::Relaxed) + outward as i64;
    if pushed < 80 {
        return;
    }
    if now.saturating_sub(BLOCKED_WARN_MS.load(Ordering::Relaxed)) < 3_000 {
        return;
    }
    BLOCKED_WARN_MS.store(now, Ordering::Relaxed);
    BLOCKED_PUSH_PX.store(0, Ordering::Relaxed);

    let accumulated = EDGE
        .get()
        .map(|detector| {
            detector
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .accumulated()
        })
        .unwrap_or(0.0);
    let lmb = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0;
    plog!(
        "[master] edge push blocked edge={edge:?} cursor=({}, {}) pushed={pushed}px acc={accumulated:.0}px bounds={bounds:?} clip={:?} fg={} lmb={lmb}",
        cursor.x,
        cursor.y,
        win::clip_cursor_rect(),
        win::foreground_class()
    );
}

fn do_switch(cursor: Point, bounds: Rect) {
    if REMOTE.load(Ordering::SeqCst) {
        return;
    }

    // Do not hide/pin the local cursor unless the peer has answered recently.
    // This avoids a black-hole state when the IP, firewall, or client is wrong.
    let last_seen = LAST_SEEN_MS.load(Ordering::SeqCst);
    let age = now_ms().saturating_sub(last_seen);
    if last_seen == 0 || age > PEER_TIMEOUT_MS {
        let now = now_ms();
        if now.saturating_sub(LAST_LOCAL_WARN_MS.load(Ordering::SeqCst)) > 2_000 {
            LAST_LOCAL_WARN_MS.store(now, Ordering::SeqCst);
            plog!("[master] peer unreachable (silent {age} ms); staying local");
        }
        if let Some(detector) = EDGE.get() {
            detector.lock().unwrap_or_else(|e| e.into_inner()).reset();
        }
        return;
    }

    if REMOTE.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(edge) = EDGE_KIND.get().copied() else {
        REMOTE.store(false, Ordering::SeqCst);
        return;
    };
    let ratio = if bounds.height() <= 1 {
        0
    } else {
        (((cursor.y - bounds.top) as i64 * 65_535) / (bounds.height() as i64 - 1)).clamp(0, 65_535)
            as u16
    };
    let entry_edge = if edge == Edge::Right { 1 } else { 2 };
    // Keep the real cursor pinned to a single pixel at the edge; without this
    // it slides up/down along the full-height clip while operating the peer.
    let clip = Rect::from_xywh(
        if edge == Edge::Right {
            bounds.right - 1
        } else {
            bounds.left
        },
        cursor.y.clamp(bounds.top, bounds.bottom.saturating_sub(1)),
        1,
        1,
    );

    win::clip_to(clip);
    win::set_cursor_visible(false);
    let hider = win::create_cursor_hider(bounds);
    if let Some(hwnd) = hider {
        CURSOR_HIDER.store(hwnd as isize, Ordering::SeqCst);
    }
    CURSOR_HIDDEN.store(true, Ordering::SeqCst);
    // A modifier may already be held when the user crosses the edge; the hook
    // never saw that keydown, so seed the state from the async key state.
    let mut mods = 0u32;
    if unsafe { GetAsyncKeyState(VK_CONTROL as i32) < 0 } {
        mods |= MOD_CTRL;
    }
    if unsafe { GetAsyncKeyState(VK_MENU as i32) < 0 } {
        mods |= MOD_ALT;
    }
    if unsafe { GetAsyncKeyState(VK_SHIFT as i32) < 0 } {
        mods |= MOD_SHIFT;
    }
    MODS_DOWN.store(mods, Ordering::SeqCst);
    let seeded_buttons = seed_buttons();
    LAST_SEEN_MS.store(now_ms(), Ordering::SeqCst);
    send_event(Event::Switch { ratio, entry_edge });
    // The client no longer infers presses from the mask, so replay any button
    // that was already held when the edge was crossed as explicit events.
    for button in 1..=5u8 {
        if seeded_buttons & (1 << (button - 1)) != 0 {
            send_event(Event::Button { button, down: true });
        }
    }

    plog!(
        "[master] remote control ON ({:?} edge, entry ratio {}, cursor hider {})",
        edge,
        ratio,
        if hider.is_some() { "on" } else { "failed" }
    );
}

fn restore_cursor() {
    let hwnd = CURSOR_HIDER.swap(0, Ordering::SeqCst);
    if hwnd != 0 {
        unsafe { win::destroy_cursor_hider(hwnd as HWND) };
    }
    if CURSOR_HIDDEN.swap(false, Ordering::SeqCst) {
        win::set_cursor_visible(true);
    }
}

fn do_release(reason: &'static str) {
    if !REMOTE.swap(false, Ordering::SeqCst) {
        return;
    }
    send_event(Event::Release { reason });
    win::release_clip();
    MODS_DOWN.store(0, Ordering::SeqCst);
    BUTTON_MASK.store(0, Ordering::SeqCst);

    // A detector that has fired stays fired until reset; without this the
    // second edge crossing (and every one after it) would be ignored.
    if let Some(detector) = EDGE.get() {
        detector.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }

    let reported = RELEASE_RATIO.swap(0, Ordering::SeqCst);
    if let (Some(bounds), Some(edge), Ok(cursor)) = (
        win::virtual_bounds().ok(),
        EDGE_KIND.get(),
        win::cursor_pos(),
    ) {
        let x = if *edge == Edge::Right {
            (bounds.right - 40).max(bounds.left)
        } else {
            (bounds.left + 40).min(bounds.right - 1)
        };
        // The client reports the height it was left at, so the pointer comes
        // back there instead of at the height it originally crossed at.
        let y = if reported != 0 {
            let ratio = (reported - 1) as f32 / 65_535.0;
            bounds.top + (ratio * (bounds.height().max(2) - 1) as f32).round() as i32
        } else {
            cursor.y
        };
        win::warp_cursor(x, y);
        if reported != 0 {
            let percent = (reported - 1) as f32 * 100.0 / 65_535.0;
            let after = win::cursor_pos().ok();
            plog!(
                "[master] cursor returned at y={y} (client exit height {percent:.1}%) at={after:?}"
            );
        }
    }
    // Show the pointer only after it has been moved, so it never appears at the
    // parked edge position and then jumps.
    restore_cursor();
    let last = LAST_SEEN_MS.load(Ordering::SeqCst);
    let silent = if last == 0 {
        0
    } else {
        now_ms().saturating_sub(last)
    };
    plog!("[master] remote control OFF ({reason}, peer silent {silent} ms)");
}

fn send_event(event: Event) {
    if let Some(tx) = EVENT_TX.get() {
        let _ = tx.send(event);
    }
}

fn send_release(socket: &UdpSocket, addr: SocketAddr, seq: &mut u32, reason: i32, ratio: i32) {
    let mut packet = Packet::new(PacketKind::Release, *seq);
    *seq = seq.wrapping_add(1);
    packet.a = reason;
    packet.b = ratio;
    if ratio >= 0 {
        packet.flags = FLAG_RELEASE_POSITION;
    }
    let _ = socket.send_to(&packet.encode(), addr);
}

/// Cursor height as a 0..=65535 ratio, or -1 when it cannot be read.
fn exit_ratio() -> i32 {
    let Ok(bounds) = win::virtual_bounds() else {
        return -1;
    };
    let Ok(cursor) = win::cursor_pos() else {
        return -1;
    };
    if bounds.height() <= 1 {
        return -1;
    }
    (((cursor.y - bounds.top) as i64 * 65_535) / (bounds.height() as i64 - 1)).clamp(0, 65_535)
        as i32
}

fn release_keys(pressed: &mut HashSet<(u16, bool)>) {
    for (scan, extended) in pressed.drain() {
        win::key_scancode(scan, false, extended);
    }
}

fn post_main(message: u32) {
    let tid = MAIN_THREAD_ID.load(Ordering::SeqCst);
    if tid != 0 {
        unsafe {
            PostThreadMessageW(tid, message, 0, 0);
        }
    }
}

fn post_release(reason: &'static str) {
    RELEASE_REASON.store(reason_code(reason) as u32, Ordering::SeqCst);
    post_main(WM_LANKVM_RELEASE);
}

fn now_ms() -> u64 {
    START
        .get()
        .map(|start| start.elapsed().as_millis() as u64)
        .unwrap_or(0)
}

/// Windows surfaces ICMP port-unreachable as WSAECONNRESET (or a one-off
/// WSAETIMEDOUT) on the next UDP receive. Treat those, and the read timeout,
/// as a lost datagram, not a fatal error.
fn is_ignorable_udp_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionRefused
    )
}

fn reason_code(reason: &str) -> i32 {
    match reason {
        "hotkey" => 1,
        "peer" => 2,
        "timeout" => 3,
        "stop" => 4,
        "edge" => 5,
        "local" => 6,
        "inject_fail" => 7,
        _ => 0,
    }
}

fn reason_name(code: u32) -> &'static str {
    match code {
        1 => "hotkey",
        2 => "peer",
        3 => "timeout",
        4 => "stop",
        5 => "edge",
        6 => "local",
        7 => "inject_fail",
        _ => "peer",
    }
}

struct CursorGuard;

impl Drop for CursorGuard {
    fn drop(&mut self) {
        win::release_clip();
        restore_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_requires_all_three_modifiers() {
        MODS_DOWN.store(MOD_CTRL | MOD_ALT, Ordering::SeqCst);
        assert!(!unsafe { hotkey_modifiers_down() });
        MODS_DOWN.store(MOD_CTRL | MOD_SHIFT, Ordering::SeqCst);
        assert!(!unsafe { hotkey_modifiers_down() });
        MODS_DOWN.store(MOD_CTRL | MOD_ALT | MOD_SHIFT, Ordering::SeqCst);
        assert!(unsafe { hotkey_modifiers_down() });
        MODS_DOWN.store(0, Ordering::SeqCst);
    }
}
