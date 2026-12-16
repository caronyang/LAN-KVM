//! P0 UDP client for the service session agent.
//!
//! This is the same unauthenticated protocol as lankvm-devtools. It exists
//! only to prove that the SYSTEM agent can inject input on the active desktop
//! (including Winlogon). Production will use QUIC/TLS + pairing.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use lankvm_input::ReturnPush;
use lankvm_net::{Packet, PacketKind, BUTTON_MASK_ALL, FLAG_BUTTON_STATE, FLAG_RELEASE_POSITION};

use crate::desktop;
use crate::inject::{self, submit, InjectEvent};
use crate::logger::log;
use lankvm_platform::windows as win;

pub fn start_client(port: u16, stop: Arc<AtomicBool>, release_px: i32) -> Result<()> {
    let socket =
        UdpSocket::bind(("0.0.0.0", port)).with_context(|| format!("bind UDP port {port}"))?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    // A send to a dead master must not block the receive loop.
    let _ = socket.set_write_timeout(Some(Duration::from_millis(100)));
    // Large buffers absorb input bursts and Wi-Fi stalls.
    let sock = socket2::SockRef::from(&socket);
    let _ = sock.set_recv_buffer_size(1 << 20);
    let _ = sock.set_send_buffer_size(1 << 20);

    log(
        "session",
        format!("P0 UDP client listening on 0.0.0.0:{port} (unencrypted; test only)"),
    );

    thread::spawn(move || client_loop(socket, stop, release_px));
    Ok(())
}

/// True when at least one datagram is already queued on the socket. Used at
/// the click-settle deadline so a Motion that has already arrived is read
/// (and sequence-ordered) before a due Button is injected.
fn socket_has_data(socket: &UdpSocket) -> bool {
    use std::mem::zeroed;
    use std::os::windows::io::AsRawSocket;
    use std::ptr::null_mut;
    use windows_sys::Win32::Networking::WinSock::{select, FD_SET, SOCKET, TIMEVAL};
    let mut set: FD_SET = unsafe { zeroed() };
    set.fd_count = 1;
    set.fd_array[0] = socket.as_raw_socket() as SOCKET;
    let timeout = TIMEVAL {
        tv_sec: 0,
        tv_usec: 0,
    };
    let ready = unsafe { select(0, &mut set, null_mut(), null_mut(), &timeout) };
    ready > 0
}

fn client_loop(socket: UdpSocket, stop: Arc<AtomicBool>, release_px: i32) {
    // 1-2 px was far too easy to trigger by accident; require a real push.
    let release_px = release_px.max(6);
    let mut buf = [0u8; 64];
    let mut seq = 0u32;
    let mut last_hello = false;
    let mut controlled = false;
    // Buttons this client believes it has injected as down. Kept in sync with
    // the master's mask so a lost packet cannot leave a button stuck, while a
    // real drag keeps the bit set and is never cut off.
    let mut buttons = ButtonSync::new();
    let mut input_queue = InputQueue::new();
    let mut click_diag = ClickDiag::new();
    let mut read_timeout = Duration::from_millis(100);
    let mut entry_edge = 1i32;
    let mut edge_push = ReturnPush::new(release_px);
    let mut bounds = None;
    let mut last_desktop_gen = desktop::generation();
    // Only send unsolicited keepalives to an address that recently sent us
    // real input. Local health probes use a short-lived socket; replying to
    // them would earn an ICMP port-unreachable and kill this loop with
    // WSAECONNRESET (10054).
    let mut keepalive_to: Option<(SocketAddr, Instant)> = None;
    let mut master_addr: Option<SocketAddr> = None;
    let mut last_keepalive = Instant::now();
    let mut last_packet = Instant::now();
    let mut last_stats = Instant::now();
    let mut rx_packets = 0u64;
    let mut max_gap_ms = 0u64;
    let mut btn_packets = 0u64;
    let mut late_motions = 0u64;
    let mut held_motions = 0u64;

    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        // Before a due button is injected, read any datagram already waiting
        // in the socket buffer. Otherwise a Motion that arrived just before
        // the deadline could still sit unread while the button is applied.
        if input_queue.is_due(now) && !socket_has_data(&socket) {
            input_queue.drain_due(now, &mut buttons, &mut click_diag);
            continue;
        }
        // Wake up on time to inject a settled click even when no packet
        // arrives in between.
        let desired_timeout = match input_queue.next_due() {
            Some(due) => due
                .saturating_duration_since(now)
                .clamp(Duration::from_millis(1), Duration::from_millis(100)),
            None => Duration::from_millis(100),
        };
        if desired_timeout != read_timeout {
            let _ = socket.set_read_timeout(Some(desired_timeout));
            read_timeout = desired_timeout;
        }

        if last_stats.elapsed() >= Duration::from_secs(5) {
            last_stats = Instant::now();
            log(
                "session",
                format!(
                    "[net] rx={rx_packets} max_gap={max_gap_ms}ms controlled={controlled} btnpkts={btn_packets} late={late_motions} hold={held_motions}"
                ),
            );
            rx_packets = 0;
            max_gap_ms = 0;
            btn_packets = 0;
            late_motions = 0;
            held_motions = 0;
        }

        // Unsolicited keepalive: the master's timeout must not depend on its
        // own PING surviving a Wi-Fi stall. Stop after 5 s without real input
        // so we never spray a dead port.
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

        // The input desktop changed (lock/unlock/UAC). The cursor on the new
        // desktop is unrelated to the previous entry point, so drop the stale
        // accumulator instead of releasing in the middle of the screen.
        let gen = desktop::generation();
        if gen != last_desktop_gen {
            last_desktop_gen = gen;
            edge_push.reset();
            input_queue.clear();
            log("session", "desktop changed -> edge accumulator reset");
        }

        // The master disappeared (killed, network gone). Release any keys we
        // are holding so the desktop is not left with a stuck modifier, and
        // tell the master to drop control if it is still alive.
        if controlled && last_packet.elapsed() > Duration::from_secs(15) {
            controlled = false;
            edge_push.reset();
            input_queue.clear();
            submit(InjectEvent::Release);
            if let Some(addr) = master_addr {
                let mut release = Packet::new(PacketKind::Release, seq);
                seq = seq.wrapping_add(1);
                release.a = 3; // timeout
                release.b = -1; // no exit position
                let _ = socket.send_to(&release.encode(), addr);
            }
            log("session", "master silent 15 s; released keys and control");
        }

        // Do not auto-release on injection failure here: it makes the lock
        // screen impossible to test. The master can always use
        // Ctrl+Alt+Shift+Q, and the helper process below is the real fix.

        let (n, addr) = match socket.recv_from(&mut buf) {
            Ok(value) => value,
            Err(err) if is_ignorable_udp_error(&err) => continue,
            Err(err) => {
                log("session", format!("UDP receive failed: {err}"));
                break;
            }
        };

        let Some(packet) = Packet::decode(&buf[..n]) else {
            continue;
        };
        master_addr = Some(addr);
        {
            let now = Instant::now();
            let gap = now.duration_since(last_packet).as_millis() as u64;
            if gap > max_gap_ms {
                max_gap_ms = gap;
            }
            last_packet = now;
            rx_packets += 1;
        }
        // A local health probe is a bare Ping from a short-lived socket. Only
        // real input packets arm the keepalive, so we never reply to a probe
        // port that is already closed.
        if !matches!(packet.kind, PacketKind::Ping | PacketKind::Pong) {
            keepalive_to = Some((addr, Instant::now()));
        }

        match packet.kind {
            PacketKind::Hello => {
                if !last_hello {
                    log("session", format!("master connected from {addr}"));
                    last_hello = true;
                }
            }
            PacketKind::Switch => {
                entry_edge = packet.b.clamp(1, 2);
                edge_push.reset();
                // A new control session starts with no buttons held; the
                // injector also releases any leftovers.
                input_queue.clear();
                buttons.reset();
                controlled = true;
                bounds = win::virtual_bounds().ok();
                let ratio = packet.a.clamp(0, 65_535) as u16;
                log(
                    "session",
                    format!(
                        "switch: controlled=true entry_edge={entry_edge} ratio={ratio} bounds={bounds:?}"
                    ),
                );
                submit(InjectEvent::Switch { ratio, entry_edge });
            }
            PacketKind::Motion => {
                if !controlled {
                    continue;
                }
                // Hand back only when the real cursor is at the entry edge and
                // is being pushed further outward. The old code summed every
                // delta since the switch; injected motion is accelerated and
                // clamped, so that sum drifted away from the actual pointer
                // and, once it was positive enough, every retry at the edge
                // made no progress (the push only paid back the drift).
                let cursor = win::cursor_pos().ok();
                let at_edge = match (bounds.as_ref(), cursor) {
                    (Some(bounds), Some(cursor)) => {
                        if entry_edge == 1 {
                            cursor.x <= bounds.left
                        } else {
                            cursor.x >= bounds.right - 1
                        }
                    }
                    _ => false,
                };
                // Positive points across the entry edge, towards the master.
                let outward = if entry_edge == 1 { -packet.a } else { packet.a };
                if edge_push.update(at_edge, outward) {
                    let pushed = edge_push.pushed();
                    let (exit_y, ratio) = exit_position();
                    let mut release = Packet::new(PacketKind::Release, seq);
                    seq = seq.wrapping_add(1);
                    release.a = 5; // edge
                                   // Tell the master where we left so the pointer comes back
                                   // at this height instead of the old entry point.
                    release.b = ratio;
                    release.flags = FLAG_RELEASE_POSITION;
                    let _ = socket.send_to(&release.encode(), addr);
                    controlled = false;
                    edge_push.reset();
                    submit(InjectEvent::Release);
                    log(
                        "session",
                        format!(
                            "cursor at entry edge -> release (push={pushed}px cursor={cursor:?}, edge={entry_edge}, y={exit_y}, ratio={ratio})"
                        ),
                    );
                    continue;
                }
                // Count how the sequence scheduler resolves motion around a
                // pending button: pre-click motion (lower seq) arriving after
                // the button packet is applied before the click; post-click
                // motion (higher seq) is held until after the click.
                if input_queue.has_button_after(packet.seq) {
                    late_motions += 1;
                } else if input_queue.has_button_before(packet.seq) {
                    held_motions += 1;
                }
                let now = Instant::now();
                input_queue.push(
                    now,
                    packet.seq,
                    QueuedInput::Motion {
                        dx: packet.a,
                        dy: packet.b,
                    },
                );
                // Reconcile after the motion is queued: a lost button-up is
                // released only after the pointer has reached its new spot,
                // and the mask never presses buttons.
                if packet.flags & FLAG_BUTTON_STATE != 0 {
                    buttons.release_from_mask(packet.c as u32, Instant::now(), RELEASE_GRACE);
                }
            }
            PacketKind::Button => {
                if controlled {
                    btn_packets += 1;
                    let now = Instant::now();
                    input_queue.push(
                        now + CLICK_SETTLE,
                        packet.seq,
                        QueuedInput::Button {
                            button: packet.a as u8,
                            down: packet.b != 0,
                            arrived: now,
                        },
                    );
                }
            }
            PacketKind::Key => {
                if controlled {
                    input_queue.push(
                        Instant::now(),
                        packet.seq,
                        QueuedInput::Key {
                            scan: packet.a as u16,
                            down: packet.b != 0,
                            extended: packet.c != 0,
                            shift: packet.flags & 1 != 0,
                            shift_known: packet.flags & 2 != 0,
                        },
                    );
                }
            }
            PacketKind::Wheel => {
                if controlled {
                    input_queue.push(
                        Instant::now(),
                        packet.seq,
                        QueuedInput::Wheel {
                            delta: packet.a,
                            horizontal: packet.b != 0,
                        },
                    );
                }
            }
            PacketKind::Release => {
                controlled = false;
                input_queue.clear();
                buttons.reset();
                inject::clear_fail_streak();
                submit(InjectEvent::Release);
                log("session", "release received from master");
            }
            PacketKind::Ping => {
                if controlled && packet.flags & FLAG_BUTTON_STATE != 0 {
                    // Also releases a stuck button while the pointer is still.
                    buttons.release_from_mask(packet.c as u32, Instant::now(), RELEASE_GRACE);
                }
                let mut pong = Packet::new(PacketKind::Pong, seq);
                seq = seq.wrapping_add(1);
                pong.a = packet.a;
                // Marker so the app's health probe only accepts the SYSTEM
                // service, not an orphan user-level client.
                pong.d = 1;
                if let Err(err) = socket.send_to(&pong.encode(), addr) {
                    log("session", format!("UDP pong failed: {err}"));
                }
            }
            PacketKind::Pong => {}
        }
    }

    log("session", "UDP client stopped");
    // A fatal socket error leaves us alive but deaf; the service considers
    // that a healthy process and waits 30 s before restarting. Exit so it can
    // relaunch immediately instead.
    if !stop.load(Ordering::SeqCst) {
        log(
            "session",
            "UDP client ended unexpectedly; exiting session agent",
        );
        std::process::exit(1);
    }
}

/// How long the master's mask must stay "up" before a held button is
/// released. A real drag keeps the bit set, so it is never cut off by one
/// stale sample; a genuinely lost up packet is repaired after this delay.
const RELEASE_GRACE: Duration = Duration::from_millis(250);

/// Tracks which mouse buttons this client has injected as down and repairs
/// them from the master's button mask.
struct ButtonSync {
    held: u32,
    last_mask: u32,
    mask_since: Instant,
    /// Highest Button packet sequence applied. Duplicate copies of a button
    /// packet (sent for loss tolerance) and stale packets that arrive out of
    /// order are ignored.
    last_button_seq: Option<u32>,
}

impl ButtonSync {
    fn new() -> Self {
        Self {
            held: 0,
            last_mask: 0,
            mask_since: Instant::now(),
            last_button_seq: None,
        }
    }

    fn accept_button_seq(&mut self, seq: u32) -> bool {
        if let Some(last) = self.last_button_seq {
            if (seq.wrapping_sub(last) as i32) <= 0 {
                return false;
            }
        }
        self.last_button_seq = Some(seq);
        true
    }

    /// Releases buttons whose up packet was lost. The mask must stay "up" for
    /// `grace` before a held button is released, so a real drag is never cut
    /// off. This never presses a button: presses come from explicit Button
    /// packets, which the master sends only after flushing motion to the click
    /// position.
    fn release_from_mask(&mut self, mask: u32, now: Instant, grace: Duration) {
        let mask = mask & BUTTON_MASK_ALL;
        if mask != self.last_mask {
            self.last_mask = mask;
            self.mask_since = now;
        }
        if now.duration_since(self.mask_since) < grace {
            return;
        }
        for button in 1..=5u8 {
            let bit = 1 << (button - 1);
            if self.held & bit != 0 && mask & bit == 0 {
                submit(InjectEvent::Button {
                    button,
                    down: false,
                });
                self.held &= !bit;
            }
        }
    }

    /// Explicit button event from the master. Returns false when the injected
    /// state already matches, so a repeated packet is not injected twice.
    fn button(&mut self, button: u8, down: bool) -> bool {
        if !(1..=5).contains(&button) {
            return false;
        }
        let bit = 1 << (button - 1);
        let have = self.held & bit != 0;
        if down == have {
            return false;
        }
        if down {
            self.held |= bit;
            // Treat the explicit press as an observed "down" sample. A later
            // mask that says "up" must start a fresh grace window instead of
            // using a mask_since left over from long before this press.
            self.last_mask |= bit;
        } else {
            self.held &= !bit;
        }
        true
    }

    fn reset(&mut self) {
        self.held = 0;
        self.last_mask = 0;
        self.mask_since = Instant::now();
        self.last_button_seq = None;
    }
}

/// Short delay before injecting an explicit button event. Because the queue
/// is ordered by the master's packet sequence number, motions sent before the
/// click (lower seq) that arrive during this window are applied first, while
/// motions sent after the click (higher seq) stay behind it instead of
/// shifting the click position.
const CLICK_SETTLE: Duration = Duration::from_millis(8);

enum QueuedInput {
    Motion {
        dx: i32,
        dy: i32,
    },
    Button {
        button: u8,
        down: bool,
        arrived: Instant,
    },
    Key {
        scan: u16,
        down: bool,
        extended: bool,
        shift: bool,
        shift_known: bool,
    },
    Wheel {
        delta: i32,
        horizontal: bool,
    },
}

struct QueuedEvent {
    due: Instant,
    seq: u32,
    input: QueuedInput,
}

/// Client-side input scheduler ordered by the master's packet sequence number.
///
/// Master input packets are sent by one thread with a monotonically increasing
/// `seq`, so `seq` order is the true order of motion, button, key and wheel
/// events. Events are normally applied immediately; a Button is held for
/// CLICK_SETTLE and blocks later-seq events until it is due. A Motion sent
/// before the button (lower seq) that arrives after the button packet is
/// inserted ahead of it and applied first. This removes the need to blindly
/// apply every motion that happens to arrive during the settle window (which
/// could move the click past the target when the user is already moving on).
struct InputQueue {
    items: Vec<QueuedEvent>,
}

fn seq_before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

impl InputQueue {
    fn new() -> Self {
        Self { items: Vec::new() }
    }

    fn push(&mut self, due: Instant, seq: u32, input: QueuedInput) {
        // Stable insertion after equal sequence numbers: duplicate copies of
        // a button packet keep arrival order.
        let pos = self
            .items
            .iter()
            .position(|entry| seq_before(seq, entry.seq))
            .unwrap_or(self.items.len());
        self.items.insert(pos, QueuedEvent { due, seq, input });
    }

    fn next_due(&self) -> Option<Instant> {
        self.items.first().map(|entry| entry.due)
    }

    fn is_due(&self, now: Instant) -> bool {
        self.items.first().is_some_and(|entry| entry.due <= now)
    }

    fn has_button_before(&self, seq: u32) -> bool {
        self.items.iter().any(|entry| {
            matches!(entry.input, QueuedInput::Button { .. }) && seq_before(entry.seq, seq)
        })
    }

    fn has_button_after(&self, seq: u32) -> bool {
        self.items.iter().any(|entry| {
            matches!(entry.input, QueuedInput::Button { .. }) && seq_before(seq, entry.seq)
        })
    }

    fn clear(&mut self) {
        self.items.clear();
    }

    /// Applies the lowest-seq event whenever it is due. Higher-seq events
    /// never jump ahead of a pending button or motion.
    fn drain_due(&mut self, now: Instant, buttons: &mut ButtonSync, diag: &mut ClickDiag) {
        while self.items.first().is_some_and(|front| front.due <= now) {
            let event = self.items.remove(0);
            match event.input {
                QueuedInput::Motion { dx, dy } => {
                    diag.last_motion = Some(now);
                    diag.log_motion_after_button(now, event.seq, dx, dy);
                    submit(InjectEvent::Motion { dx, dy });
                }
                QueuedInput::Button {
                    button,
                    down,
                    arrived,
                } => {
                    apply_button(buttons, event.seq, button, down, now, arrived, diag);
                }
                QueuedInput::Key {
                    scan,
                    down,
                    extended,
                    shift,
                    shift_known,
                } => {
                    submit(InjectEvent::Key {
                        scan,
                        down,
                        extended,
                        shift,
                        shift_known,
                    });
                }
                QueuedInput::Wheel { delta, horizontal } => {
                    submit(InjectEvent::Wheel { delta, horizontal });
                }
            }
        }
    }
}

struct ClickDiag {
    last_motion: Option<Instant>,
    last_button: Option<(Instant, u8)>,
    motion_after_logged: bool,
}

impl ClickDiag {
    fn new() -> Self {
        Self {
            last_motion: None,
            last_button: None,
            motion_after_logged: false,
        }
    }

    /// First motion applied within 80 ms after a button: useful to see in a
    /// collected log whether cursor motion happened right around a click.
    fn log_motion_after_button(&mut self, now: Instant, seq: u32, dx: i32, dy: i32) {
        let Some((at, button)) = self.last_button else {
            return;
        };
        let after = now.saturating_duration_since(at);
        if after > Duration::from_millis(80) || self.motion_after_logged {
            return;
        }
        self.motion_after_logged = true;
        log(
            "session",
            format!(
                "[click-move] after={:.1}ms of_btn={button} seq={seq} delta=({dx}, {dy}) at={}",
                after.as_secs_f64() * 1000.0,
                cursor_text(),
            ),
        );
    }
}

fn cursor_text() -> String {
    match win::cursor_pos() {
        Ok(p) => format!("({}, {})", p.x, p.y),
        Err(_) => "?".to_string(),
    }
}

fn apply_button(
    buttons: &mut ButtonSync,
    seq: u32,
    button: u8,
    down: bool,
    now: Instant,
    arrived: Instant,
    diag: &mut ClickDiag,
) {
    if buttons.accept_button_seq(seq) && buttons.button(button, down) {
        let since_move = match diag.last_motion {
            Some(at) => format!("{}", now.saturating_duration_since(at).as_millis()),
            None => "none".to_string(),
        };
        log(
            "session",
            format!(
                "[click] seq={seq} b={button} down={} at={} waited={}ms since_move={since_move}ms fg={:#x} class={}",
                u8::from(down),
                cursor_text(),
                now.saturating_duration_since(arrived).as_millis(),
                win::foreground_window(),
                win::foreground_class(),
            ),
        );
        diag.last_button = Some((now, button));
        diag.motion_after_logged = false;
        submit(InjectEvent::Button { button, down });
    }
}

/// Windows reports ICMP port-unreachable for a previous send as
/// WSAECONNRESET on the *next* UDP receive. That is normal for UDP and must
/// not kill the listener.
/// Vertical cursor position (0..=65535) on this desktop, or -1 when unknown.
/// Sent with an edge release so the master returns the pointer at the height
/// it left at instead of the height it entered at.
/// Cursor (y, height ratio 0..=65535) on this desktop, or (-1, -1) when it
/// cannot be read. Logged and sent with an edge release so the master returns
/// the pointer at the height it left at.
fn exit_position() -> (i32, i32) {
    let Ok(bounds) = win::virtual_bounds() else {
        return (-1, -1);
    };
    let Ok(cursor) = win::cursor_pos() else {
        return (-1, -1);
    };
    if bounds.height() <= 1 {
        return (cursor.y, -1);
    }
    let ratio = (((cursor.y - bounds.top) as i64 * 65_535) / (bounds.height() as i64 - 1))
        .clamp(0, 65_535) as i32;
    (cursor.y, ratio)
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    // Tests that install the global inject sender must not overlap.
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn button_sequences_reject_duplicates_and_stale_packets() {
        let mut sync = ButtonSync::new();
        assert!(sync.accept_button_seq(10));
        assert!(!sync.accept_button_seq(10)); // duplicate copy
        assert!(sync.accept_button_seq(12));
        assert!(!sync.accept_button_seq(10)); // late copy of an older press
        assert!(sync.accept_button_seq(13));
        sync.reset();
        assert!(sync.accept_button_seq(1));
    }

    #[test]
    fn button_waits_for_the_settle_window() {
        let _guard = TEST_LOCK.lock().unwrap();
        let (tx, rx) = channel();
        inject::set_sender(tx);

        let mut sync = ButtonSync::new();
        let mut queue = InputQueue::new();
        let mut diag = ClickDiag::new();
        let start = Instant::now();
        queue.push(
            start + CLICK_SETTLE,
            1,
            QueuedInput::Button {
                button: 1,
                down: true,
                arrived: start,
            },
        );
        queue.drain_due(start + Duration::from_millis(1), &mut sync, &mut diag);
        assert_eq!(sync.held, 0);
        queue.drain_due(
            start + CLICK_SETTLE + Duration::from_millis(1),
            &mut sync,
            &mut diag,
        );
        assert_eq!(sync.held, 1);

        let events: Vec<InjectEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            InjectEvent::Button {
                button: 1,
                down: true
            }
        ));
        inject::clear_sender();
    }

    #[test]
    fn pre_click_motion_arriving_late_is_applied_before_the_click() {
        let _guard = TEST_LOCK.lock().unwrap();
        let (tx, rx) = channel();
        inject::set_sender(tx);

        let mut sync = ButtonSync::new();
        let mut queue = InputQueue::new();
        let mut diag = ClickDiag::new();
        let start = Instant::now();
        queue.push(
            start + CLICK_SETTLE,
            12,
            QueuedInput::Button {
                button: 1,
                down: true,
                arrived: start,
            },
        );
        // Motion seq 11 was sent before the button but its datagram arrived
        // after the button packet.
        queue.push(
            start + Duration::from_millis(1),
            11,
            QueuedInput::Motion { dx: 10, dy: 0 },
        );

        // The lower-seq motion is due now, so it is applied ahead of the
        // still-pending button.
        queue.drain_due(start + Duration::from_millis(2), &mut sync, &mut diag);
        assert_eq!(sync.held, 0);
        let events: Vec<InjectEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], InjectEvent::Motion { dx: 10, dy: 0 }));

        queue.drain_due(
            start + CLICK_SETTLE + Duration::from_millis(1),
            &mut sync,
            &mut diag,
        );
        let events: Vec<InjectEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            InjectEvent::Button {
                button: 1,
                down: true
            }
        ));
        inject::clear_sender();
    }

    #[test]
    fn post_click_motion_is_held_until_after_the_click() {
        let _guard = TEST_LOCK.lock().unwrap();
        let (tx, rx) = channel();
        inject::set_sender(tx);

        let mut sync = ButtonSync::new();
        let mut queue = InputQueue::new();
        let mut diag = ClickDiag::new();
        let start = Instant::now();
        queue.push(
            start + CLICK_SETTLE,
            10,
            QueuedInput::Button {
                button: 1,
                down: true,
                arrived: start,
            },
        );
        queue.push(
            start + Duration::from_millis(1),
            11,
            QueuedInput::Motion { dx: 20, dy: 0 },
        );

        // Motion seq 11 is due, but it was sent after the click and must not
        // shift the click position: it waits behind the pending button.
        queue.drain_due(start + Duration::from_millis(2), &mut sync, &mut diag);
        assert!(rx.try_iter().next().is_none());

        queue.drain_due(
            start + CLICK_SETTLE + Duration::from_millis(1),
            &mut sync,
            &mut diag,
        );
        let events: Vec<InjectEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[0],
            InjectEvent::Button {
                button: 1,
                down: true
            }
        ));
        assert!(matches!(events[1], InjectEvent::Motion { dx: 20, dy: 0 }));
        inject::clear_sender();
    }

    #[test]
    fn stale_mask_grace_does_not_release_a_fresh_click() {
        let _guard = TEST_LOCK.lock().unwrap();
        let (tx, _rx) = channel();
        inject::set_sender(tx);

        let mut sync = ButtonSync::new();
        let start = Instant::now();
        // The mask has said "up" since long before this explicit click.
        sync.last_mask = 0;
        sync.mask_since = start;
        assert!(sync.button(1, true));

        // The first up sample after the press must start a fresh grace.
        sync.release_from_mask(0, start + Duration::from_secs(5), RELEASE_GRACE);
        assert_eq!(sync.held, 0b001);
        sync.release_from_mask(
            0,
            start + Duration::from_secs(5) + RELEASE_GRACE + Duration::from_millis(1),
            RELEASE_GRACE,
        );
        assert_eq!(sync.held, 0);
        inject::clear_sender();
    }

    #[test]
    fn explicit_button_state_is_deduplicated() {
        let mut sync = ButtonSync::new();
        assert!(!sync.button(1, false));
        assert!(sync.button(1, true));
        assert!(!sync.button(1, true));
        assert!(sync.button(1, false));
        assert!(!sync.button(1, false));
        assert!(!sync.button(9, true));
    }

    #[test]
    fn mask_releases_a_stuck_button_after_grace_but_never_presses() {
        let _guard = TEST_LOCK.lock().unwrap();
        let (tx, rx) = channel();
        inject::set_sender(tx);

        let mut sync = ButtonSync::new();
        let start = Instant::now();
        // The mask alone never presses a button.
        sync.release_from_mask(0b001, start, RELEASE_GRACE);
        assert_eq!(sync.held, 0);

        // An explicit click presses immediately.
        assert!(sync.button(1, true));
        assert_eq!(sync.held, 0b001);

        // A real drag keeps the bit set: nothing is released, ever.
        sync.release_from_mask(0b001, start + Duration::from_secs(5), RELEASE_GRACE);
        assert_eq!(sync.held, 0b001);

        // The mask says up: less than the grace has passed.
        sync.release_from_mask(0, start + Duration::from_secs(6), RELEASE_GRACE);
        assert_eq!(sync.held, 0b001);

        // Still up after the grace: released once.
        sync.release_from_mask(0, start + Duration::from_secs(7), RELEASE_GRACE);
        assert_eq!(sync.held, 0);

        // A late explicit up is not duplicated.
        assert!(!sync.button(1, false));

        let events: Vec<InjectEvent> = rx.try_iter().collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            events[0],
            InjectEvent::Button {
                button: 1,
                down: false
            }
        ));
        inject::clear_sender();
    }
}
