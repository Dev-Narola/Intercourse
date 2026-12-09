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

use std::collections::HashMap;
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

/// The platform side of the controlling PC: low-level input hooks.
pub trait InputCapture: Send + Sync {
    /// `true`: take the mouse and keyboard (local input stops moving things
    /// here; moves arrive as [`LocalInput::Move`]). `false`: give them back,
    /// with the cursor at `at` (pixels, as in [`InputCapture::screen`]).
    fn set_captured(&self, captured: bool, at: Option<(i32, i32)>);
    /// This device's whole desktop (all monitors): left, top, width, height.
    fn screen(&self) -> (i32, i32, u32, u32);
}

/// The platform side of a controlled device: puts input into the system.
pub trait InputInjector: Send + Sync {
    /// Ok, or why this device can't be controlled now ("turn on ... first").
    fn ready(&self) -> Result<()>;
    fn inject(&self, ev: &InputEvent);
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
    /// cursor was here (reported once each time that device takes control).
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
            (LocalInput::Active, _) => self.take_back_control(),
            (LocalInput::Edge { right, frac }, None) => {
                if let Some(to) = self.neighbour(&me, right) {
                    self.go_to(&to, Arrive::Edge { left: right, frac: f64::from(frac) / 1000.0 });
                }
            }
            (LocalInput::Edge { .. }, Some(_)) => {}
            (LocalInput::Hotkey(Hotkey::Home), Some(_)) => self.go_home(None),
            (LocalInput::Hotkey(Hotkey::Home), None) => {}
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
            // Captured input arriving after the mouse came home: ignore.
            (_, None) => {}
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
            if st.locked || (phone && !st.screen_on) {
                return Some(format!("Unlock {name} first."));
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
            s.remote = Some(Remote { device: to.to_string(), screen, x, y, speed, seq: 0 });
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

    /// Gives the mouse and keyboard back to this PC: at the edge facing the
    /// device it was on (`frac` of the way down), or in the middle.
    fn go_home(&self, edge: Option<f64>) {
        let (capture, left) = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(r) = s.remote.take() else { return };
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
        enum Next {
            Send(String, Bytes),
            Cross { right: bool, from: String, frac: f64 },
        }
        let next = {
            let mut s = self.inner.input.lock().unwrap();
            let Some(r) = s.remote.as_mut() else { return };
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
                        self.go_home(None);
                    }
                    let previous = {
                        let mut s = self.inner.input.lock().unwrap();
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
                }
                Err(message) => self.send_input_quiet(peer, Msg::InputRefused { message }),
            },
            Msg::InputLeave => self.release_control(peer),
            Msg::InputButton { button, down } => self.inject_from(peer, InputEvent::Button { button, down }),
            Msg::InputWheel { dx, dy } => self.inject_from(peer, InputEvent::Wheel { dx, dy }),
            Msg::InputKey { key, down, text } => self.inject_from(peer, InputEvent::Key { key, down, text }),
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
                    self.go_home(Some(frac.clamp(0.0, 1.0)));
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
        injector.ready().map_err(|e| format!("{e:#}"))?;
        Ok(injector)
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
        }
    }

    fn release_control(&self, peer: &str) {
        let injector = {
            let mut s = self.inner.input.lock().unwrap();
            if s.controlled_by.as_ref().is_none_or(|c| c.0 != peer) {
                return;
            }
            s.controlled_by = None;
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
        let here = self.inner.input.lock().unwrap().remote.as_ref().is_some_and(|r| r.device == peer);
        let phone = self.peer_platform(peer) == Some(Platform::Android);
        if here && (state.locked || (phone && !state.screen_on)) {
            self.go_home(None);
            self.notice(peer, format!("{} locked, so the mouse came back.", self.peer_name(peer)));
        }
    }

    pub(crate) fn input_peer_gone(&self, peer: &str) {
        let here = self.inner.input.lock().unwrap().remote.as_ref().is_some_and(|r| r.device == peer);
        if here {
            self.go_home(None);
        }
        self.release_control(peer);
        self.inner.input.lock().unwrap().screens.remove(peer);
    }

    pub(crate) fn input_shutdown(&self) {
        let remote = self.inner.input.lock().unwrap().remote.is_some();
        if remote {
            self.go_home(None);
        }
        let by = self.inner.input.lock().unwrap().controlled_by.as_ref().map(|c| c.0.clone());
        if let Some(by) = by {
            self.release_control(&by);
        }
    }
}
