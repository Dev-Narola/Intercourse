//! One mouse and keyboard for every device (PRD F2).
//!
//! Devices sit in a row, left to right ([`Node::set_layout`]). When this
//! PC's cursor pushes against its left or right edge and a device is there,
//! the platform capture ([`InputCapture`]) takes the mouse and keyboard
//! (local input no longer moves anything here) and this module sends them to
//! that device: where the cursor is as pointer datagrams (a lost one doesn't
//! matter), buttons, wheel and keys on the control stream (never lost). It
//! keeps the cursor's position on the other screen, so it knows when it
//! crosses on to the next device or back home.
//!
//! The cursor never goes to a device that is locked, asleep (a phone with its
//! screen off) or offline; the user sees why instead. A device being
//! controlled applies the input through its [`InputInjector`], if its user
//! lets the controlling device do that.
//!
//! Two PCs must never send their mouse and keyboard to each other at once
//! (each would then type on the other). So the mouse in use wins: when a
//! controlled PC's own mouse moves ([`LocalInput::Active`]), the controlling
//! device's mouse goes back to it ([`Msg::InputTakenBack`]); and a PC whose
//! mouse is on a device that starts controlling it takes its mouse back first.
//!
//! Keyboards follow the pointer: whichever device the pointer was last used
//! on (its own mouse moved it, or another device's cursor came to it) tells
//! the PCs ([`Msg::InputFocus`]), and their keyboards type there while their
//! mice stay home ([`InputCapture::set_keys_away`]). Using a PC's own mouse
//! brings the pointer, and so the typing, back to it.
//!
//! Games hold the pointer: they hide it and keep it in place, and turn the
//! view by how far the mouse moves. When an app on a controlled device does
//! that ([`InputInjector::pointer_held`]), the controlling device sends motion
//! instead of positions ([`datagram::motion`]), and the screen's edges don't
//! lead anywhere until the app lets go ([`Msg::InputHeld`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use bytes::Bytes;
use ic_proto::ipc::{ControlInfo, NodeEvent};
use ic_proto::{datagram, InputEvent, MouseButton, Msg, Platform, ScreenInfo};
use tracing::{debug, info};

use crate::node::Node;

/// The same notice for the same device at most this often.
const NOTICE_EVERY: Duration = Duration::from_secs(4);

/// While controlled: whether an app holds the pointer is checked at most
/// this often, as moves come in.
const HELD_EVERY: Duration = Duration::from_millis(100);

/// The platform side of the controlling PC: low-level input hooks.
pub trait InputCapture: Send + Sync {
    /// `true`: take the mouse and keyboard (local input stops moving things
    /// here; moves arrive as [`LocalInput::Move`]). `false`: give them back,
    /// with the cursor at `at` (pixels, as in [`InputCapture::screen`]).
    fn set_captured(&self, captured: bool, at: Option<(i32, i32)>);
    /// This device's whole desktop (all monitors): left, top, width, height.
    fn screen(&self) -> (i32, i32, u32, u32);
    /// `true`: this PC's keyboard types on another device (where the pointer
    /// is) while its mouse stays here: keys come as [`LocalInput::Key`], and
    /// the next real use of the mouse as [`LocalInput::Active`]. `false`: it
    /// types here again.
    fn set_keys_away(&self, away: bool) {
        let _ = away;
    }
}

/// The platform side of a controlled device: puts input into the system.
pub trait InputInjector: Send + Sync {
    /// Ok, or why this device can't be controlled now ("turn on ... first").
    fn ready(&self) -> Result<()>;
    fn inject(&self, ev: &InputEvent);
    /// Whether an app here holds the pointer now: hides it and keeps it in
    /// place, like a game turning its view with the mouse. It then gets
    /// [`InputEvent::MoveBy`]. Devices that can't tell: never.
    fn pointer_held(&self) -> bool {
        false
    }
    /// Where the cursor is on this screen (pixels), if known.
    fn cursor_at(&self) -> Option<(u32, u32)> {
        None
    }
}

/// What the capture reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalInput {
    /// Not captured: the cursor pushes against the right (or left) edge of
    /// this desktop, `frac` of the way down (0–1000).
    Edge {
        right: bool,
        frac: u16,
    },
    /// Captured: the mouse moved this far (pixels, after acceleration).
    Move {
        dx: i32,
        dy: i32,
    },
    Button {
        button: MouseButton,
        down: bool,
    },
    Wheel {
        dx: i32,
        dy: i32,
    },
    Key {
        key: u16,
        down: bool,
        text: Option<String>,
    },
    Hotkey(Hotkey),
    /// Not captured: this PC's own mouse was used while another device's
    /// cursor was here, or while this keyboard typed elsewhere (reported
    /// once each time either starts).
    Active,
}

/// Ctrl+Alt+Shift+Left/Right: the next device that way. Ctrl+Alt+Shift+H
/// (or Esc): back to this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    Left,
    Right,
    Home,
}

#[derive(Default)]
pub(crate) struct InputState {
    capture: Option<Arc<dyn InputCapture>>,
    injector: Option<Arc<dyn InputInjector>>,
    /// This device's screen, as told to the others.
    local_screen: Option<ScreenInfo>,
    /// The others' screens.
    screens: HashMap<String, ScreenInfo>,
    /// Where this device's mouse is, when on another device.
    remote: Option<Remote>,
    /// Who controls this device, and the newest pointer datagram from them.
    controlled_by: Option<(String, u32)>,
    /// While controlled: whether the controlling device was told an app here
    /// holds the pointer, and when that was last checked.
    held_told: bool,
    held_checked: Option<Instant>,
    /// Where this PC's keyboard types while its mouse is home: the device the
    /// pointer was last used on, when that isn't this one.
    typing_to: Option<String>,
    /// Keys down there (let go when the typing moves).
    typed_down: HashSet<u16>,
    /// The last notice about each device, and when: not repeated too often.
    notices: HashMap<String, (String, Instant)>,
}

struct Remote {
    device: String,
    screen: ScreenInfo,
    /// Position on its screen, in its pixels.
    x: f64,
    y: f64,
    /// Its pixels per local pixel.
    speed: f64,
    seq: u32,
    /// An app there holds the pointer: send motion, and the edges are walls.
    held: bool,
}

/// What a move of the mouse does on the other screen.
enum Next {
    Send(String, Bytes),
    Cross { right: bool, from: String, frac: f64 },
}

/// Where the cursor appears on a device.
#[derive(Clone, Copy)]
enum Arrive {
    /// At its left (or right) edge, `frac` of the way down.
    Edge {
        left: bool,
        frac: f64,
    },
    Middle,
}

impl Node {
    // ----- setup ------------------------------------------------------------

    pub fn set_input_capture(&self, capture: Arc<dyn InputCapture>) {
        self.inner.input.lock().unwrap().capture = Some(capture);
    }

    pub fn set_input_injector(&self, injector: Arc<dyn InputInjector>) {
        self.inner.input.lock().unwrap().injector = Some(injector);
    }

    /// This device's screen, told to every paired device now and on connect.
    pub fn set_local_screen(&self, screen: ScreenInfo) {
        {
            let mut s = self.inner.input.lock().unwrap();
            if s.local_screen == Some(screen) {
                return;
            }
            s.local_screen = Some(screen);
        }
        for id in self.online_peers() {
            if let Some(tx) = self.session_tx(&id) {
                let _ = tx.try_send(Msg::Screen(screen));
            }
        }
    }

    /// Where the devices are, left to right (ids or names; this device is
    /// added if missing). Devices left out can't be reached with the mouse.
    pub fn set_layout(&self, row: &[String]) -> Result<()> {
        let me = self.inner.identity.id.clone();
        let mut ids = Vec::new();
        {
            let trust = self.inner.trust.lock().unwrap();
            for d in row {
                let id = if *d == me || d.eq_ignore_ascii_case(&self.me().name) {
                    me.clone()
                } else {
                    trust.resolve(d)?.id.clone()
                };
                if ids.contains(&id) {
                    bail!("{d} is in the row twice");
                }
                ids.push(id);
            }
        }
        if !ids.contains(&me) && !ids.is_empty() {
            ids.insert(0, me);
        }
        {
            let mut cfg = self.inner.config.lock().unwrap();
            cfg.layout = ids;
            cfg.save(&self.inner.data_dir)?;
        }
        self.emit(NodeEvent::Control(self.control_info()));
        Ok(())
    }

    pub fn control_info(&self) -> ControlInfo {
        let s = self.inner.input.lock().unwrap();
        ControlInfo {
            row: self.row(),
            controlling: s.remote.as_ref().map(|r| r.device.clone()),
            controlled_by: s.controlled_by.as_ref().map(|c| c.0.clone()),
            typing_to: s.typing_to.clone(),
        }
    }

    /// The row from the settings: this device and paired devices only.
    fn row(&self) -> Vec<String> {
        let layout = self.inner.config.lock().unwrap().layout.clone();
        let me = &self.inner.identity.id;
        let trust = self.inner.trust.lock().unwrap();
        layout.into_iter().filter(|id| id == me || trust.get(id).is_some()).collect()
    }

    /// The device next to `from` in the row (`right` or left).
    fn neighbour(&self, from: &str, right: bool) -> Option<String> {
        let row = self.row();
        let i = row.iter().position(|d| d == from)?;
        let j = if right { i + 1 } else { i.checked_sub(1)? };
        row.get(j).cloned()
    }

    // ----- controlling another device (this PC has the mouse) ---------------

    /// Input from this PC's own mouse and keyboard (the platform capture).
    pub fn local_input(&self, ev: LocalInput) {
        let me = self.inner.identity.id.clone();
        let current = self.inner.input.lock().unwrap().remote.as_ref().map(|r| r.device.clone());
        match (ev, current) {
            (LocalInput::Active, _) => {
                self.take_back_control();
                self.claim_pointer(None);
            }
            (LocalInput::Edge { right, frac }, None) => {
                if let Some(to) = self.neighbour(&me, right) {
                    self.go_to(&to, Arrive::Edge { left: right, frac: f64::from(frac) / 1000.0 });
                }
            }
            (LocalInput::Edge { .. }, Some(_)) => {}
            (LocalInput::Hotkey(Hotkey::Home), Some(_)) => self.go_home(None),
            (LocalInput::Hotkey(Hotkey::Home), None) => self.claim_pointer(None),
            (LocalInput::Hotkey(dir), current) => {
                let from = current.unwrap_or_else(|| me.clone());
                match self.neighbour(&from, dir == Hotkey::Right) {
                    Some(to) if to == me => self.go_home(None),
                    Some(to) => self.go_to(&to, Arrive::Middle),
                    None => {}
                }
            }
            (LocalInput::Move { dx, dy }, Some(_)) => self.remote_move(dx, dy),
            (LocalInput::Button { button, down }, Some(d)) => {
                self.send_input(&d, Msg::InputButton { button, down })
            }
            (LocalInput::Wheel { dx, dy }, Some(d)) => self.send_input(&d, Msg::InputWheel { dx, dy }),
            (LocalInput::Key { key, down, text }, Some(d)) => {
                self.send_input(&d, Msg::InputKey { key, down, text })
            }
            // The mouse is home but the pointer was last used elsewhere.
            (LocalInput::Key { key, down, text }, None) => self.type_away(key, down, text),
            // Captured input arriving after the mouse came home: ignore.
            (_, None) => {}
        }
    }

    /// The pointer is on this device now: its keyboard types here, and so do
    /// the other PCs' (each is told, if this device lets it control it).
    /// `except`: the device whose cursor just came here (its keyboard came
    /// with it).
    fn claim_pointer(&self, except: Option<&str>) {
        self.type_here();
        let me = self.inner.identity.id.clone();
        for id in self.row() {
            if id == me || except == Some(id.as_str()) {
                continue;
            }
            // Phones have no keyboard to send; devices not allowed to
            // control this one would be refused.
            let phone = self.peer_platform(&id) == Some(Platform::Android);
            if phone || !self.permissions(&id).is_some_and(|p| p.control) {
                continue;
            }
            self.send_input_quiet(&id, Msg::InputFocus);
        }
    }

    /// This keyboard types here again (the pointer is here).
    fn type_here(&self) {
        let (capture, to, keys) = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(to) = s.typing_to.take() else { return };
            (s.capture.clone(), to, std::mem::take(&mut s.typed_down))
        };
        for key in keys {
            self.send_input_quiet(&to, Msg::InputKey { key, down: false, text: None });
        }
        if let Some(c) = capture {
            c.set_keys_away(false);
        }
        info!("this keyboard types here again");
        self.emit(NodeEvent::Control(self.control_info()));
    }

    /// The pointer is on `peer` now (its own mouse moved it, or a device's
    /// cursor came to it): this PC's keyboard types there.
    fn pointer_went_to(&self, peer: &str) {
        if !self.row().iter().any(|d| d == peer) {
            return; // not reachable with the mouse from here
        }
        let (capture, old, keys) = {
            let mut s = self.inner.input.lock().unwrap();
            // Devices without a keyboard to send (phones) don't follow.
            let Some(capture) = s.capture.clone() else { return };
            if s.typing_to.as_deref() == Some(peer) {
                return;
            }
            let old = s.typing_to.replace(peer.to_string());
            (capture, old, std::mem::take(&mut s.typed_down))
        };
        if let Some(old) = old {
            for key in keys {
                self.send_input_quiet(&old, Msg::InputKey { key, down: false, text: None });
            }
        }
        capture.set_keys_away(true);
        info!("the pointer is on {}: this keyboard types there", self.peer_name(peer));
        self.emit(NodeEvent::Control(self.control_info()));
    }

    /// A key on this keyboard while the pointer is on another device.
    fn type_away(&self, key: u16, down: bool, text: Option<String>) {
        let to = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(to) = s.typing_to.clone() else { return };
            if down {
                s.typed_down.insert(key);
            } else {
                s.typed_down.remove(&key);
            }
            to
        };
        match self.session_tx(&to) {
            Some(tx) => {
                if tx.try_send(Msg::InputKey { key, down, text }).is_err() {
                    debug!("a key for {} dropped: queue full", self.peer_name(&to));
                }
            }
            None => self.type_here(),
        }
    }

    fn send_input(&self, device: &str, msg: Msg) {
        match self.session_tx(device) {
            Some(tx) => {
                if tx.try_send(msg).is_err() {
                    debug!("input to {} dropped: queue full", self.peer_name(device));
                }
            }
            None => self.go_home(None),
        }
    }

    /// Why the cursor can't go to `device` now, if it can't.
    fn cant_enter(&self, device: &str) -> Option<String> {
        let name = self.peer_name(device);
        if self.session_tx(device).is_none() {
            return Some(format!("{name} is offline."));
        }
        if let Some(st) = self.peer_state(device) {
            let phone = self.peer_platform(device) == Some(Platform::Android);
            if phone && (st.locked || !st.screen_on) {
                return Some(format!("Unlock {name} first."));
            }
            // A PC's lock screen works over a cable: the PC itself says
            // whether it can (`InputRefused`).
            if st.locked && !self.on_cable(device) {
                return Some(format!(
                    "Unlock {name} first. (Its lock screen can be used over an Ethernet cable.)"
                ));
            }
        }
        if !self.inner.input.lock().unwrap().screens.contains_key(device) {
            return Some(format!("{name} can't be controlled: update Intercourse on it."));
        }
        None
    }

    /// Moves the mouse and keyboard to `to` (from here or another device).
    fn go_to(&self, to: &str, arrive: Arrive) {
        if let Some(why) = self.cant_enter(to) {
            return self.notice(to, why);
        }
        // The whole keyboard goes with the mouse now.
        self.type_here();
        let (capture, previous, entered) = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(&screen) = s.screens.get(to) else { return };
            let local_scale = s.local_screen.map_or(100, |l| l.scale_pct);
            let (w, h) = (f64::from(screen.width.max(1)), f64::from(screen.height.max(1)));
            let (x, y) = match arrive {
                Arrive::Edge { left: true, frac } => (0.0, frac * (h - 1.0)),
                Arrive::Edge { left: false, frac } => (w - 1.0, frac * (h - 1.0)),
                Arrive::Middle => (w / 2.0, h / 2.0),
            };
            let speed = f64::from(screen.scale_pct.max(10)) / f64::from(local_scale.max(10));
            let previous = s.remote.take().map(|r| r.device);
            s.remote = Some(Remote { device: to.to_string(), screen, x, y, speed, seq: 0, held: false });
            (s.capture.clone(), previous, (x as u32, y as u32))
        };
        if let Some(p) = &previous {
            self.send_input(p, Msg::InputLeave);
        }
        self.send_input(to, Msg::InputEnter { x: entered.0, y: entered.1 });
        if previous.is_none() {
            if let Some(c) = capture {
                c.set_captured(true, None);
            }
        }
        info!("mouse and keyboard → {}", self.peer_name(to));
        self.emit(NodeEvent::Control(self.control_info()));
    }

    /// Gives the mouse and keyboard back to this PC (see [`Node::return_home`]),
    /// where the pointer now is: the other PCs' keyboards type here too.
    fn go_home(&self, edge: Option<f64>) {
        if self.return_home(edge) {
            self.claim_pointer(None);
        }
    }

    /// Gives the mouse and keyboard back to this PC: at the edge facing the
    /// device it was on (`frac` of the way down), or in the middle. False if
    /// they were home already.
    fn return_home(&self, edge: Option<f64>) -> bool {
        let (capture, left) = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(r) = s.remote.take() else { return false };
            (s.capture.clone(), r.device)
        };
        self.send_input_quiet(&left, Msg::InputLeave);
        if let Some(c) = capture {
            let (l, t, w, h) = c.screen();
            let (w, h) = (w as i32, h as i32);
            let at = match edge {
                Some(frac) => {
                    // Coming back from the right: appear at the right edge.
                    let from_right = self.is_right_of_me(&left);
                    let x = if from_right { l + w - 2 } else { l + 1 };
                    (x, t + (frac * f64::from(h - 1)) as i32)
                }
                None => (l + w / 2, t + h / 2),
            };
            c.set_captured(false, Some(at));
        }
        info!("mouse and keyboard back home");
        self.emit(NodeEvent::Control(self.control_info()));
        true
    }

    fn send_input_quiet(&self, device: &str, msg: Msg) {
        if let Some(tx) = self.session_tx(device) {
            let _ = tx.try_send(msg);
        }
    }

    fn is_right_of_me(&self, device: &str) -> bool {
        let row = self.row();
        let me = row.iter().position(|d| *d == self.inner.identity.id);
        let it = row.iter().position(|d| d == device);
        matches!((me, it), (Some(a), Some(b)) if b > a)
    }

    fn remote_move(&self, dx: i32, dy: i32) {
        let next = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(r) = s.remote.as_mut() else { return };
            if r.held {
                // A game there turns with the mouse: how far, not where.
                r.seq = r.seq.wrapping_add(1);
                let d = datagram::motion(r.seq, dx, dy);
                Next::Send(r.device.clone(), Bytes::copy_from_slice(&d))
            } else {
                Self::position(r, dx, dy)
            }
        };
        match next {
            Next::Send(device, d) => {
                if let Some(conn) = self.session_conn(&device) {
                    let _ = conn.send_datagram(d);
                }
            }
            Next::Cross { right, from, frac } => match self.neighbour(&from, right) {
                Some(to) if to == self.inner.identity.id => self.go_home(Some(frac)),
                // Can't go there: stay at the edge (and say why, now and then).
                Some(to) => match self.cant_enter(&to) {
                    Some(why) => self.notice(&to, why),
                    None => self.go_to(&to, Arrive::Edge { left: right, frac }),
                },
                None => {} // the end of the row: stay at the edge
            },
        }
    }

    /// Moves the cursor on the other screen: a pointer datagram to send, or
    /// the edge it crossed.
    fn position(r: &mut Remote, dx: i32, dy: i32) -> Next {
        let (w, h) = (f64::from(r.screen.width.max(1)), f64::from(r.screen.height.max(1)));
        r.x += f64::from(dx) * r.speed;
        r.y = (r.y + f64::from(dy) * r.speed).clamp(0.0, h - 1.0);
        let frac = r.y / (h - 1.0).max(1.0);
        if r.x < 0.0 {
            r.x = 0.0;
            Next::Cross { right: false, from: r.device.clone(), frac }
        } else if r.x > w - 1.0 {
            r.x = w - 1.0;
            Next::Cross { right: true, from: r.device.clone(), frac }
        } else {
            r.seq = r.seq.wrapping_add(1);
            let d = datagram::pointer(r.seq, r.x as u32, r.y as u32);
            Next::Send(r.device.clone(), Bytes::copy_from_slice(&d))
        }
    }

    fn notice(&self, device: &str, message: String) {
        {
            let mut s = self.inner.input.lock().unwrap();
            let now = Instant::now();
            let repeat = s.notices.get(device).is_some_and(|(m, t)| *m == message && now - *t < NOTICE_EVERY);
            if repeat {
                return;
            }
            s.notices.insert(device.to_string(), (message.clone(), now));
        }
        info!("{message}");
        self.emit(NodeEvent::ControlNotice { device: device.to_string(), message });
    }

    // ----- being controlled -------------------------------------------------

    pub(crate) fn on_input_msg(&self, peer: &str, msg: Msg) {
        match msg {
            Msg::Screen(screen) => {
                self.inner.input.lock().unwrap().screens.insert(peer.to_string(), screen);
            }
            Msg::InputEnter { x, y } => match self.may_control(peer) {
                Ok(injector) => {
                    // Our mouse is on that device and its own mouse is coming
                    // here: take ours back, or each would type on the other.
                    let ours_there =
                        self.inner.input.lock().unwrap().remote.as_ref().is_some_and(|r| r.device == peer);
                    if ours_there {
                        self.return_home(None);
                    }
                    let previous = {
                        let mut s = self.inner.input.lock().unwrap();
                        s.held_told = false;
                        s.held_checked = None;
                        s.controlled_by.replace((peer.to_string(), 0)).map(|c| c.0)
                    };
                    if previous.as_deref() != Some(peer) {
                        if previous.is_some() {
                            injector.inject(&InputEvent::Leave);
                        }
                        info!("controlled by {}", self.peer_name(peer));
                    }
                    injector.inject(&InputEvent::Enter { x, y });
                    self.emit(NodeEvent::Control(self.control_info()));
                    // The pointer is here now: keyboards type here.
                    self.claim_pointer(Some(peer));
                }
                Err(message) => self.send_input_quiet(peer, Msg::InputRefused { message }),
            },
            Msg::InputLeave => self.release_control(peer),
            Msg::InputButton { button, down } => self.inject_from(peer, InputEvent::Button { button, down }),
            Msg::InputWheel { dx, dy } => self.inject_from(peer, InputEvent::Wheel { dx, dy }),
            Msg::InputKey { key, down, text } => self.key_from(peer, InputEvent::Key { key, down, text }),
            Msg::InputFocus => self.pointer_went_to(peer),
            Msg::InputHeld { held, x, y } => {
                let changed = {
                    let mut s = self.inner.input.lock().unwrap();
                    match s.remote.as_mut().filter(|r| r.device == peer && r.held != held) {
                        Some(r) => {
                            r.held = held;
                            if !held {
                                // Carry on from where the app left the cursor.
                                r.x = f64::from(x.min(r.screen.width.saturating_sub(1)));
                                r.y = f64::from(y.min(r.screen.height.saturating_sub(1)));
                            }
                            true
                        }
                        None => false,
                    }
                };
                if changed {
                    let what = if held { "holds" } else { "let go of" };
                    info!("an app on {} {what} the pointer", self.peer_name(peer));
                }
            }
            Msg::InputRefused { message } => {
                let here = self.inner.input.lock().unwrap().remote.as_ref().is_some_and(|r| r.device == peer);
                if here {
                    self.go_home(None);
                    self.notice(peer, message);
                }
            }
            Msg::InputTakenBack => {
                // Back at the edge facing that device, at the height it was at.
                let frac = {
                    let s = self.inner.input.lock().unwrap();
                    s.remote
                        .as_ref()
                        .filter(|r| r.device == peer)
                        .map(|r| r.y / (f64::from(r.screen.height.max(2)) - 1.0))
                };
                if let Some(frac) = frac {
                    info!("{} is using its own mouse", self.peer_name(peer));
                    // The pointer stays there: it says so next (`InputFocus`).
                    self.return_home(Some(frac.clamp(0.0, 1.0)));
                }
            }
            _ => {}
        }
    }

    /// This device's own mouse was used while another device controlled it:
    /// that device gets its mouse and keyboard back.
    fn take_back_control(&self) {
        let by = self.inner.input.lock().unwrap().controlled_by.as_ref().map(|c| c.0.clone());
        let Some(by) = by else { return };
        self.send_input_quiet(&by, Msg::InputTakenBack);
        self.release_control(&by);
        info!("this device's own mouse is in use: {}'s went back", self.peer_name(&by));
    }

    /// The injector, if `peer` may control this device now; else why not.
    fn may_control(&self, peer: &str) -> std::result::Result<Arc<dyn InputInjector>, String> {
        let me = self.me().name;
        let name = self.peer_name(peer);
        if !self.permissions(peer).is_some_and(|p| p.control) {
            return Err(format!(
                "{me} doesn't let {name} control it. You can allow it in Intercourse on {me}."
            ));
        }
        let injector = self.inner.input.lock().unwrap().injector.clone();
        let injector = injector.ok_or_else(|| format!("{me} can't be controlled with a mouse."))?;
        if self.locked_here() {
            // The lock screen: only for a device on the other end of a cable,
            // and only if this device can reach it (a helper on PCs).
            if !self.on_cable(peer) {
                return Err(format!("{me} is locked. Its lock screen can be used over an Ethernet cable."));
            }
            injector.ready().map_err(|e| format!("{me} is locked. {e:#}"))?;
        } else {
            injector.ready().map_err(|e| format!("{e:#}"))?;
        }
        Ok(injector)
    }

    /// This device is locked (its lock screen is up).
    fn locked_here(&self) -> bool {
        self.inner.audio.lock().unwrap().local_state.as_ref().is_some_and(|s| s.locked)
    }

    /// This device just locked or unlocked. Locked while controlled: the
    /// controlling device keeps going only if it can use the lock screen.
    pub(crate) fn input_local_state(&self) {
        let by = self.inner.input.lock().unwrap().controlled_by.as_ref().map(|c| c.0.clone());
        let Some(by) = by else { return };
        if !self.locked_here() {
            return;
        }
        if let Err(message) = self.may_control(&by) {
            self.release_control(&by);
            self.send_input_quiet(&by, Msg::InputRefused { message });
        }
    }

    fn inject_from(&self, peer: &str, ev: InputEvent) {
        let injector = {
            let s = self.inner.input.lock().unwrap();
            if s.controlled_by.as_ref().is_none_or(|c| c.0 != peer) {
                return;
            }
            s.injector.clone()
        };
        if let Some(i) = injector {
            i.inject(&ev);
        }
    }

    /// A key from the device controlling this one, or from a PC whose
    /// keyboard follows the pointer here.
    fn key_from(&self, peer: &str, ev: InputEvent) {
        let (controller, injector) = {
            let s = self.inner.input.lock().unwrap();
            let controller = s.controlled_by.as_ref().is_some_and(|c| c.0 == peer);
            // This device's own mouse is on another device: so is the typing.
            if !controller && s.remote.is_some() {
                return;
            }
            (controller, s.injector.clone())
        };
        if controller {
            return self.inject_from(peer, ev);
        }
        let Some(injector) = injector else { return };
        if self.permissions(peer).is_some_and(|p| p.control) && injector.ready().is_ok() {
            injector.inject(&ev);
        }
    }

    /// A pointer datagram: where the controlling device's cursor is now.
    pub(crate) fn on_pointer(&self, peer: &str, seq: u32, x: u32, y: u32) {
        let injector = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(c) = s.controlled_by.as_mut().filter(|c| c.0 == peer) else { return };
            // Older than one already applied (datagrams may arrive out of order).
            if c.1 != 0 && seq.wrapping_sub(c.1) > u32::MAX / 2 {
                return;
            }
            c.1 = seq;
            s.injector.clone()
        };
        if let Some(i) = injector {
            i.inject(&InputEvent::Move { x, y });
            self.check_held(peer, &i);
        }
    }

    /// A motion datagram: how far the controlling device's mouse moved, while
    /// an app here holds the pointer. Each counts, whatever its order.
    pub(crate) fn on_motion(&self, peer: &str, dx: i32, dy: i32) {
        let injector = {
            let s = self.inner.input.lock().unwrap();
            if s.controlled_by.as_ref().is_none_or(|c| c.0 != peer) {
                return;
            }
            s.injector.clone()
        };
        if let Some(i) = injector {
            i.inject(&InputEvent::MoveBy { dx, dy });
            self.check_held(peer, &i);
        }
    }

    /// Tells the controlling device when an app here takes hold of the
    /// pointer or lets go (checked as moves come in, now and then).
    fn check_held(&self, peer: &str, injector: &Arc<dyn InputInjector>) {
        {
            let mut s = self.inner.input.lock().unwrap();
            let now = Instant::now();
            if s.held_checked.is_some_and(|t| now - t < HELD_EVERY) {
                return;
            }
            s.held_checked = Some(now);
        }
        let held = injector.pointer_held();
        let told = std::mem::replace(&mut self.inner.input.lock().unwrap().held_told, held);
        if held != told {
            let (x, y) = injector.cursor_at().unwrap_or((0, 0));
            info!("an app here {} the pointer", if held { "holds" } else { "let go of" });
            self.send_input_quiet(peer, Msg::InputHeld { held, x, y });
        }
    }

    fn release_control(&self, peer: &str) {
        let injector = {
            let mut s = self.inner.input.lock().unwrap();
            if s.controlled_by.as_ref().is_none_or(|c| c.0 != peer) {
                return;
            }
            s.controlled_by = None;
            s.held_told = false;
            s.held_checked = None;
            s.injector.clone()
        };
        if let Some(i) = injector {
            i.inject(&InputEvent::Leave);
        }
        debug!("no longer controlled by {}", self.peer_name(peer));
        self.emit(NodeEvent::Control(self.control_info()));
    }

    // ----- both sides -------------------------------------------------------

    /// A session came up: tell it our screen.
    pub(crate) fn input_peer_back(&self, peer: &str) {
        let screen = self.inner.input.lock().unwrap().local_screen;
        if let (Some(screen), Some(tx)) = (screen, self.session_tx(peer)) {
            let _ = tx.try_send(Msg::Screen(screen));
        }
    }

    /// A device locked (or a phone's screen went off): the cursor leaves it.
    pub(crate) fn input_peer_state(&self, peer: &str, state: &ic_proto::DeviceState) {
        let phone = self.peer_platform(peer) == Some(Platform::Android);
        if !(state.locked || (phone && !state.screen_on)) {
            return;
        }
        // A PC on the other end of a cable: its lock screen can be used (it
        // says so if it can't, with `InputRefused`).
        if !phone && self.on_cable(peer) {
            return;
        }
        let (here, typing) = {
            let s = self.inner.input.lock().unwrap();
            (s.remote.as_ref().is_some_and(|r| r.device == peer), s.typing_to.as_deref() == Some(peer))
        };
        if here {
            self.go_home(None);
            self.notice(peer, format!("{} locked, so the mouse came back.", self.peer_name(peer)));
        } else if typing {
            self.type_here();
        }
    }

    pub(crate) fn input_peer_gone(&self, peer: &str) {
        let (here, typing) = {
            let s = self.inner.input.lock().unwrap();
            (s.remote.as_ref().is_some_and(|r| r.device == peer), s.typing_to.as_deref() == Some(peer))
        };
        if here {
            self.go_home(None);
        } else if typing {
            self.type_here();
        }
        self.release_control(peer);
        self.inner.input.lock().unwrap().screens.remove(peer);
    }

    pub(crate) fn input_shutdown(&self) {
        let remote = self.inner.input.lock().unwrap().remote.is_some();
        if remote {
            self.return_home(None);
        }
        self.type_here();
        let by = self.inner.input.lock().unwrap().controlled_by.as_ref().map(|c| c.0.clone());
        if let Some(by) = by {
            self.release_control(&by);
        }
    }
}
