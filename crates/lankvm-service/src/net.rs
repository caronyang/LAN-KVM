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
use lankvm_net::{
    Packet, PacketKind, BUTTON_MASK_ALL, BUTTON_MASK_INLINE_SHIFT, FLAG_BUTTON_POS,
    FLAG_BUTTON_STATE, FLAG_MASK_INLINE, FLAG_RELEASE_POSITION,
};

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

fn send_screen(socket: &UdpSocket, seq: &mut u32, addr: SocketAddr) {
    let Ok(bounds) = win::virtual_bounds() else {
        return;
    };
    let mut packet = Packet::new(PacketKind::Screen, *seq);
    *seq = seq.wrapping_add(1);
    packet.a = bounds.left;
    packet.b = bounds.top;
    packet.c = bounds.width();
    packet.d = bounds.height();
    let _ = socket.send_to(&packet.encode(), addr);
}

fn inline_button_mask(flags: u16) -> Option<u32> {
    if flags & FLAG_MASK_INLINE == 0 {
        return None;
    }
    Some(((flags >> BUTTON_MASK_INLINE_SHIFT) & 0x1f) as u32)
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
    let mut entry_edge = 1i32;
    let mut edge_push = ReturnPush::new(release_px);
    let mut bounds = None;
    let mut last_abs_x = 0i32;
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
    let mut abs_moves = 0u64;

    while !stop.load(Ordering::SeqCst) {
        if last_stats.elapsed() >= Duration::from_secs(5) {
            last_stats = Instant::now();
            log(
                "session",
                format!(
                    "[net] rx={rx_packets} max_gap={max_gap_ms}ms controlled={controlled} btnpkts={btn_packets} abs={abs_moves}"
                ),
            );
            rx_packets = 0;
            max_gap_ms = 0;
            btn_packets = 0;
            abs_moves = 0;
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
            log("session", "desktop changed -> edge accumulator reset");
        }

        // The master disappeared (killed, network gone). Release any keys we
        // are holding so the desktop is not left with a stuck modifier, and
        // tell the master to drop control if it is still alive.
        if controlled && last_packet.elapsed() > Duration::from_secs(15) {
            controlled = false;
            edge_push.reset();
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
                send_screen(&socket, &mut seq, addr);
            }
            PacketKind::Switch => {
                entry_edge = packet.b.clamp(1, 2);
                edge_push.reset();
                // A new control session starts with no buttons held; the
                // injector also releases any leftovers.
                buttons.reset();
                controlled = true;
                bounds = win::virtual_bounds().ok();
                let ratio = packet.a.clamp(0, 65_535) as u16;
                let mut entry_y = None;
                if let Some(bounds) = bounds {
                    let ratio_f = ratio as f32 / 65_535.0;
                    let y =
                        bounds.top + (ratio_f * (bounds.height().max(2) - 1) as f32).round() as i32;
                    let x = if entry_edge == 2 {
                        bounds.right - 1
                    } else {
                        bounds.left
                    };
                    let _ = win::warp_cursor(x, y);
                    last_abs_x = x;
                    entry_y = Some(y);
                }
                log(
                    "session",
                    format!(
                        "switch: controlled=true entry_edge={entry_edge} ratio={ratio} bounds={bounds:?} entry=({}, {:?})",
                        last_abs_x, entry_y
                    ),
                );
                submit(InjectEvent::Switch { ratio, entry_edge });
                send_screen(&socket, &mut seq, addr);
            }
            PacketKind::Motion => {
                if !controlled {
                    continue;
                }
                // Legacy relative motion (old master): hand back only when the
                // real cursor is at the entry edge and pushed further outward.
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
                let outward = if entry_edge == 1 { -packet.a } else { packet.a };
                if edge_push.update(at_edge, outward) {
                    release_at_edge(&socket, &mut seq, addr, &mut controlled, &mut edge_push);
                    submit(InjectEvent::Release);
                    log("session", "cursor at entry edge -> release");
                    continue;
                }
                submit(InjectEvent::Motion {
                    dx: packet.a,
                    dy: packet.b,
                });
                if packet.flags & FLAG_BUTTON_STATE != 0 {
                    buttons.release_from_mask(packet.c as u32, Instant::now(), RELEASE_GRACE);
                }
            }
            PacketKind::MotionAbs => {
                if !controlled {
                    continue;
                }
                let dx = packet.c;
                let at_edge = match bounds.as_ref() {
                    Some(bounds) => {
                        if entry_edge == 1 {
                            last_abs_x <= bounds.left
                        } else {
                            last_abs_x >= bounds.right - 1
                        }
                    }
                    None => false,
                };
                let outward = if entry_edge == 1 { -dx } else { dx };
                if edge_push.update(at_edge, outward) {
                    release_at_edge(&socket, &mut seq, addr, &mut controlled, &mut edge_push);
                    submit(InjectEvent::Release);
                    log("session", "cursor at entry edge -> release");
                    continue;
                }
                last_abs_x = packet.a;
                submit(InjectEvent::MoveAbsolute {
                    x: packet.a,
                    y: packet.b,
                });
                abs_moves += 1;
                if let Some(mask) = inline_button_mask(packet.flags) {
                    buttons.release_from_mask(mask, Instant::now(), RELEASE_GRACE);
                } else if packet.flags & FLAG_BUTTON_STATE != 0 {
                    buttons.release_from_mask(packet.c as u32, Instant::now(), RELEASE_GRACE);
                }
            }
            PacketKind::Button => {
                if controlled {
                    btn_packets += 1;
                    let pos = if packet.flags & FLAG_BUTTON_POS != 0 {
                        Some((packet.c, packet.d))
                    } else {
                        None
                    };
                    apply_button(&mut buttons, packet.seq, packet.a as u8, packet.b != 0, pos);
                }
            }
            PacketKind::Key => {
                if controlled {
                    submit(InjectEvent::Key {
                        scan: packet.a as u16,
                        down: packet.b != 0,
                        extended: packet.c != 0,
                        shift: packet.flags & 1 != 0,
                        shift_known: packet.flags & 2 != 0,
                    });
                }
            }
            PacketKind::Wheel => {
                if controlled {
                    submit(InjectEvent::Wheel {
                        delta: packet.a,
                        horizontal: packet.b != 0,
                    });
                }
            }
            PacketKind::Release => {
                controlled = false;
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
                send_screen(&socket, &mut seq, addr);
            }
            PacketKind::Pong | PacketKind::Screen => {}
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

fn release_at_edge(
    socket: &UdpSocket,
    seq: &mut u32,
    addr: SocketAddr,
    controlled: &mut bool,
    edge_push: &mut ReturnPush,
) {
    let pushed = edge_push.pushed();
    let (exit_y, ratio) = exit_position();
    let mut release = Packet::new(PacketKind::Release, *seq);
    *seq = seq.wrapping_add(1);
    release.a = 5; // edge
    release.b = ratio;
    release.flags = FLAG_RELEASE_POSITION;
    let _ = socket.send_to(&release.encode(), addr);
    *controlled = false;
    edge_push.reset();
    log(
        "session",
        format!(
            "cursor at entry edge -> release (push={pushed}px cursor_y={exit_y} ratio={ratio})"
        ),
    );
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
    /// packets carrying the exact pointer position.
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
                    pos: None,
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

fn apply_button(
    buttons: &mut ButtonSync,
    seq: u32,
    button: u8,
    down: bool,
    pos: Option<(i32, i32)>,
) {
    if buttons.accept_button_seq(seq) && buttons.button(button, down) {
        let target = match pos {
            Some((x, y)) => format!("({x}, {y})"),
            None => "rel".to_string(),
        };
        log(
            "session",
            format!(
                "[click] seq={seq} b={button} down={} target={target} {}",
                u8::from(down),
                win::click_context(),
            ),
        );
        submit(InjectEvent::Button { button, down, pos });
    }
}

/// Windows reports ICMP port-unreachable for a previous send as
/// WSAECONNRESET on the *next* UDP receive. That is normal for UDP and must
/// not kill the listener.
/// Vertical cursor position (0..=65535) on this desktop, or -1 when unknown.
/// Sent with an edge release so the master returns the pointer at the height
/// it left at instead of the height it entered at.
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
    fn inline_mask_is_decoded_only_when_flagged() {
        assert_eq!(inline_button_mask(0), None);
        assert_eq!(inline_button_mask(1), None);
        let flags = FLAG_MASK_INLINE | (0b10101 << BUTTON_MASK_INLINE_SHIFT);
        assert_eq!(inline_button_mask(flags), Some(0b10101));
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
                down: false,
                pos: None
            }
        ));
        inject::clear_sender();
    }
}
