//! The "Wireless" tab: pair by scanning a QR code, connect to phones found on the
//! network (mDNS), switch a USB phone to Wi-Fi, or type the address by hand, with
//! step-by-step help for finding the IP address, port and pairing code.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::adb::{self, Device, MdnsService, ServiceKind};

const SCAN_EVERY: Duration = Duration::from_secs(3);
const QR_TIMEOUT: Duration = Duration::from_secs(180);

pub type Job = Box<dyn FnOnce() -> Result<String, String> + Send>;

/// Work the panel wants the app to run in the background (and show in the status line).
pub struct Request {
    pub what: &'static str,
    pub job: Job,
}

struct QrSession {
    code: qrcode::QrCode,
    cancel: Arc<AtomicBool>,
    stage: Arc<Mutex<String>>,
    done: Arc<AtomicBool>,
    name: String,
}

enum Scan {
    Available(bool),
    Services(Result<Vec<MdnsService>, String>),
}

pub struct Wireless {
    ctx: egui::Context,
    tx: Sender<Scan>,
    rx: Receiver<Scan>,

    /// Whether this adb can browse mDNS. `None` while checking.
    mdns: Option<bool>,
    checking: bool,
    scanning: bool,
    last_scan: Option<Instant>,
    found: Vec<MdnsService>,
    /// Pairing code typed for each phone that is waiting to pair, by address.
    codes: HashMap<String, String>,
    qr: Option<QrSession>,

    pair_addr: String,
    pair_code: String,
    connect_addr: String,
}

impl Wireless {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            ctx,
            tx,
            rx,
            mdns: None,
            checking: false,
            scanning: false,
            last_scan: None,
            found: Vec::new(),
            codes: HashMap::new(),
            qr: None,
            pair_addr: String::new(),
            pair_code: String::new(),
            connect_addr: String::new(),
        }
    }

    fn spawn(&self, job: impl FnOnce() -> Scan + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }

    /// Checks for mDNS support once, then rescans the network every few seconds
    /// while the Wireless tab is open.
    fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Scan::Available(ok) => {
                    self.checking = false;
                    self.mdns = Some(ok);
                }
                Scan::Services(result) => {
                    self.scanning = false;
                    self.found = result.unwrap_or_default();
                    let found = &self.found;
                    self.codes
                        .retain(|addr, _| found.iter().any(|s| &s.addr == addr));
                }
            }
        }
        if self
            .qr
            .as_ref()
            .is_some_and(|q| q.done.load(Ordering::Relaxed))
        {
            self.qr = None;
        }
        match self.mdns {
            None if !self.checking => {
                self.checking = true;
                self.spawn(|| Scan::Available(adb::mdns_available()));
            }
            Some(true)
                if !self.scanning && self.last_scan.is_none_or(|t| t.elapsed() >= SCAN_EVERY) =>
            {
                self.scanning = true;
                self.last_scan = Some(Instant::now());
                self.spawn(|| Scan::Services(adb::mdns_services()));
            }
            _ => {}
        }
    }

    fn start_qr(&mut self) -> Option<Request> {
        let name = format!("scrcpy-desk-{}", random_string(6));
        let password = random_string(10);
        let payload = format!("WIFI:T:ADB;S:{name};P:{password};;");
        let code = qrcode::QrCode::new(payload.as_bytes()).ok()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let stage = Arc::new(Mutex::new(
            "Waiting for the phone to scan the code…".to_string(),
        ));
        let done = Arc::new(AtomicBool::new(false));
        self.qr = Some(QrSession {
            code,
            cancel: cancel.clone(),
            stage: stage.clone(),
            done: done.clone(),
            name: name.clone(),
        });
        let job = move || {
            let result = qr_pair(&name, &password, &cancel, &stage);
            done.store(true, Ordering::Relaxed);
            result
        };
        Some(Request {
            what: "Waiting for the phone to scan the QR code",
            job: Box::new(job),
        })
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, busy: bool, devices: &[Device]) -> Option<Request> {
        self.poll();
        let mut request = None;

        ui.label(
            "Wireless needs the phone and this computer on the same Wi-Fi network. \
             Pairing needs Android 11 or newer.",
        );
        egui::CollapsingHeader::new("First time? Turn on Wireless debugging on the phone")
            .id_salt("wireless_setup")
            .show(ui, |ui| {
                ui.label(SETUP_HELP);
            });

        if self.mdns == Some(false) {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Your adb can't search the network (mDNS), so QR pairing and automatic \
                 discovery are off. Install a recent Android platform-tools (adb 31 or newer) \
                 to use them, or use \"Type the address yourself\" below.",
            );
        }

        // ---------------------------------------------------------- QR code
        ui.add_space(6.0);
        ui.label(egui::RichText::new("Easiest · Pair by scanning a QR code").strong());
        if let Some(qr) = &self.qr {
            ui.label(
                "On the phone open Settings › Developer options › Wireless debugging, tap \
                 \"Pair device with QR code\" and point the camera at this code:",
            );
            ui.add_space(4.0);
            draw_qr(ui, &qr.code);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(qr.stage.lock().unwrap().clone());
                if ui.button("Cancel").clicked() {
                    qr.cancel.store(true, Ordering::Relaxed);
                }
            });
        } else {
            ui.label("Shows a code that the phone scans. No typing, and it connects by itself.");
            let enabled = !busy && self.mdns == Some(true);
            if ui
                .add_enabled(enabled, egui::Button::new("Show QR code"))
                .on_disabled_hover_text(if self.mdns == Some(true) {
                    "Wait for the current action to finish"
                } else {
                    "Needs adb with mDNS support (platform-tools 31 or newer)"
                })
                .clicked()
            {
                request = self.start_qr();
            }
        }

        // ---------------------------------------------- Found on the network
        if self.mdns == Some(true) {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Phones found on your network").strong());
                if self.scanning {
                    ui.spinner();
                }
            });
            let qr_name = self.qr.as_ref().map(|q| q.name.clone());
            let mut shown = 0;
            for s in &self.found {
                match s.kind {
                    ServiceKind::Pairing => {
                        if qr_name.as_deref() == Some(s.name.as_str()) {
                            continue;
                        }
                        shown += 1;
                        let code = self.codes.entry(s.addr.clone()).or_default();
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{} is ready to pair. Code on the phone:", s.ip()));
                            ui.add(
                                egui::TextEdit::singleline(code)
                                    .hint_text("123456")
                                    .desired_width(70.0),
                            );
                            let ok = !busy && !code.trim().is_empty();
                            if ui.add_enabled(ok, egui::Button::new("Pair")).clicked() {
                                let addr = s.addr.clone();
                                let code = code.trim().to_string();
                                request = Some(Request {
                                    what: "Pairing",
                                    job: Box::new(move || adb::pair_and_connect(&addr, &code)),
                                });
                            }
                        });
                    }
                    ServiceKind::Connect | ServiceKind::Legacy => {
                        if already_connected(s, devices) {
                            continue;
                        }
                        shown += 1;
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("{}  ({})", s.addr, short_name(&s.name)));
                            if ui
                                .add_enabled(!busy, egui::Button::new("Connect").small())
                                .on_hover_text(
                                    "If this fails, the phone hasn't been paired with this \
                                     computer yet: pair it with the QR code first.",
                                )
                                .clicked()
                            {
                                let addr = s.addr.clone();
                                request = Some(Request {
                                    what: "Connecting",
                                    job: Box::new(move || adb::connect(&addr)),
                                });
                            }
                        });
                    }
                }
            }
            if shown == 0 {
                ui.label(
                    "Nothing new found yet. Phones with Wireless debugging turned on appear \
                     here within a few seconds. Prefer a code to the QR? Tap \"Pair device \
                     with pairing code\" on the phone: it shows up here and you only type \
                     the 6-digit code.",
                );
            }
        }

        // ---------------------------------------------------- USB to Wi-Fi
        let usb: Vec<&Device> = devices
            .iter()
            .filter(|d| d.is_ready() && !d.is_wireless())
            .collect();
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Plugged in by USB? Switch it to Wi-Fi").strong());
        if usb.is_empty() {
            ui.label(
                "Works on any Android version, including phones older than Android 11. \
                 Connect the phone with a cable once (see the USB cable tab) and it \
                 shows up here.",
            );
        }
        for d in usb {
            ui.horizontal_wrapped(|ui| {
                ui.label(d.label());
                if ui
                    .add_enabled(!busy, egui::Button::new("Switch to Wi-Fi"))
                    .on_hover_text(
                        "Runs adb tcpip 5555 and connects over Wi-Fi, so you can unplug the \
                         cable. Lasts until the phone restarts.",
                    )
                    .clicked()
                {
                    let serial = d.serial.clone();
                    request = Some(Request {
                        what: "Switching to Wi-Fi",
                        job: Box::new(move || adb::usb_to_wifi(&serial)),
                    });
                }
            });
        }

        // --------------------------------------------------------- Manual
        ui.add_space(8.0);
        egui::CollapsingHeader::new(egui::RichText::new("Type the address yourself").strong())
            .id_salt("wireless_manual")
            .default_open(self.mdns == Some(false))
            .show(ui, |ui| {
                if let Some(r) = self.manual_ui(ui, busy) {
                    request = Some(r);
                }
            });
        egui::CollapsingHeader::new("Help: where do I find the IP address, port and pairing code?")
            .id_salt("wireless_help")
            .show(ui, |ui| {
                ui.label(ADDRESS_HELP);
            });

        request
    }

    fn manual_ui(&mut self, ui: &mut egui::Ui, busy: bool) -> Option<Request> {
        let mut request = None;
        ui.label(egui::RichText::new("Step 1 · Pair (only needed the first time)").strong());
        ui.label(
            "On the phone open Wireless debugging and tap \"Pair device with pairing code\". \
             Keep that popup open and type what it shows:",
        );
        egui::Grid::new("pair").num_columns(2).show(ui, |ui| {
            ui.label("IP address & port");
            ui.add(egui::TextEdit::singleline(&mut self.pair_addr).hint_text("192.168.1.20:37123"));
            ui.end_row();
            ui.label("Wi-Fi pairing code");
            ui.add(egui::TextEdit::singleline(&mut self.pair_code).hint_text("123456"));
            ui.end_row();
        });
        let can_pair =
            !busy && !self.pair_addr.trim().is_empty() && !self.pair_code.trim().is_empty();
        if ui
            .add_enabled(can_pair, egui::Button::new("Pair"))
            .clicked()
        {
            let addr = self.pair_addr.trim().to_string();
            let code = self.pair_code.trim().to_string();
            // The connect port is the one on the main Wireless debugging screen, not the
            // pairing port, so prefill only the IP.
            if self.connect_addr.trim().is_empty() {
                if let Some((ip, _)) = addr.rsplit_once(':') {
                    self.connect_addr = format!("{ip}:");
                }
            }
            request = Some(Request {
                what: "Pairing",
                job: Box::new(move || adb::pair_and_connect(&addr, &code)),
            });
        }

        ui.add_space(6.0);
        ui.label(egui::RichText::new("Step 2 · Connect").strong());
        ui.label(
            "Close the popup. Type the \"IP address & Port\" shown on the Wireless debugging \
             screen itself (its port is different from the pairing port):",
        );
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.connect_addr).hint_text("192.168.1.20:41234"),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can_connect = !busy && !self.connect_addr.trim().is_empty();
            if (ui
                .add_enabled(can_connect, egui::Button::new("Connect"))
                .clicked()
                || enter)
                && can_connect
            {
                let addr = self.connect_addr.trim().to_string();
                request = Some(Request {
                    what: "Connecting",
                    job: Box::new(move || adb::connect(&addr)),
                });
            }
        });
        request
    }
}

/// Waits for the phone that scanned our QR code to advertise itself, then pairs
/// and connects.
fn qr_pair(
    name: &str,
    password: &str,
    cancel: &AtomicBool,
    stage: &Mutex<String>,
) -> Result<String, String> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok("QR pairing cancelled.".into());
        }
        if start.elapsed() > QR_TIMEOUT {
            return Err(
                "No phone scanned the QR code in time. Check that the phone and this \
                        computer are on the same Wi-Fi network, then try again or pair with a \
                        code."
                    .into(),
            );
        }
        if let Ok(services) = adb::mdns_services() {
            if let Some(s) = services
                .iter()
                .find(|s| s.kind == ServiceKind::Pairing && s.name == name)
            {
                *stage.lock().unwrap() = format!("Pairing with {}…", s.ip());
                return adb::pair_and_connect(&s.addr, password);
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// A wireless device in the list for the same phone: either connected through
/// mDNS (serial starts with the service name) or by IP.
fn already_connected(s: &MdnsService, devices: &[Device]) -> bool {
    devices.iter().any(|d| {
        d.is_wireless()
            && (d.serial.starts_with(&s.name)
                || d.serial
                    .rsplit_once(':')
                    .is_some_and(|(ip, _)| ip == s.ip()))
    })
}

/// `adb-R58M123-AbCdEf` -> `R58M123`, the phone's serial number.
fn short_name(name: &str) -> &str {
    name.strip_prefix("adb-")
        .and_then(|rest| rest.split('-').next())
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
}

fn random_string(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    (0..len)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(nanos);
            h.write_usize(i);
            ALPHABET[(h.finish() % ALPHABET.len() as u64) as usize] as char
        })
        .collect()
}

/// Paints the QR code with a white quiet zone so phone cameras can read it in dark mode.
fn draw_qr(ui: &mut egui::Ui, code: &qrcode::QrCode) {
    const QUIET: usize = 4;
    let width = code.width();
    let colors = code.to_colors();
    let cells = width + 2 * QUIET;
    let px = (240.0 / cells as f32).floor().max(2.0);
    let size = px * cells as f32;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let origin = rect.min.round();
    let painter = ui.painter();
    painter.rect_filled(
        egui::Rect::from_min_size(origin, egui::vec2(size, size)),
        0.0,
        egui::Color32::WHITE,
    );
    for (i, c) in colors.iter().enumerate() {
        if *c == qrcode::Color::Dark {
            let (x, y) = ((i % width + QUIET) as f32, (i / width + QUIET) as f32);
            painter.rect_filled(
                egui::Rect::from_min_size(origin + egui::vec2(x * px, y * px), egui::vec2(px, px)),
                0.0,
                egui::Color32::BLACK,
            );
        }
    }
}

const SETUP_HELP: &str = "\
1. Turn on Developer options: open Settings › About phone and tap \"Build number\" 7 times \
(enter your PIN if asked) until it says \"You are now a developer\".
    Samsung: Settings › About phone › Software information › Build number.
    Xiaomi: Settings › About phone › MIUI/HyperOS version.
2. Open Settings › System › Developer options (on Samsung it is at the bottom of Settings).
3. Scroll to \"Wireless debugging\" and turn it on. Tap \"Allow\" when asked to allow wireless \
debugging on this network.
4. Tap the words \"Wireless debugging\" (not the switch) to open its screen. That is where the \
QR code button, the pairing code and the IP address & port live.";

const ADDRESS_HELP: &str = "\
All of these are on the phone's Wireless debugging screen \
(Settings › System › Developer options › Wireless debugging). Turn it on first.

Pairing code and pairing address: tap \"Pair device with pairing code\". A popup shows a \
6-digit \"Wi-Fi pairing code\" and an \"IP address & Port\" such as 192.168.1.20:37123. Use \
both for Step 1 of \"Type the address yourself\", and keep the popup open until pairing \
finishes. The code and port change every time you open the popup.

Connect address: close the popup. Under \"Device name\" on the Wireless debugging screen is \
\"IP address & Port\", such as 192.168.1.20:41234. Use that for Step 2. Its port is different \
from the pairing port, and it changes each time Wireless debugging is turned off and on.

Just the IP address: Settings › About phone › Status (or IP address), or tap your Wi-Fi \
network in Settings › Network & internet › Wi-Fi and look under Details.

You only need to pair once per computer. Next time, turn on Wireless debugging and connect.

Still stuck? Phone and computer must be on the same Wi-Fi network. Guest networks and some \
office networks block devices from seeing each other; use the USB cable tab instead.";
