//! Scrcpy Desk: a small window that helps you connect an Android device over
//! USB or Wi-Fi, then mirrors its screen and audio with scrcpy.

mod adb;
mod scrcpy;

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui;

const AUTO_REFRESH: Duration = Duration::from_secs(3);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Scrcpy Desk")
            .with_app_id("scrcpy-desk")
            .with_inner_size([560.0, 640.0])
            .with_min_inner_size([420.0, 420.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
                    .expect("bundled icon is a valid PNG"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "Scrcpy Desk",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc.egui_ctx.clone())))),
    )
}

/// Results sent back from background threads, so adb never blocks the UI.
enum Msg {
    Tools {
        adb: Result<String, String>,
        scrcpy: Result<String, String>,
    },
    Devices(Result<Vec<adb::Device>, String>),
    Action(Result<String, String>),
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Usb,
    Wireless,
}

struct App {
    ctx: egui::Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,

    adb_status: Option<Result<String, String>>,
    scrcpy_status: Option<Result<String, String>>,

    tab: Tab,
    pair_addr: String,
    pair_code: String,
    connect_addr: String,

    devices: Vec<adb::Device>,
    selected: Option<String>,
    refreshing: bool,
    last_refresh: Option<Instant>,

    busy: bool,
    status: String,
    status_is_error: bool,

    options: scrcpy::Options,
    session: Option<scrcpy::Session>,
    last_log: Vec<String>,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        let app = Self {
            ctx,
            tx,
            rx,
            adb_status: None,
            scrcpy_status: None,
            tab: Tab::Usb,
            pair_addr: String::new(),
            pair_code: String::new(),
            connect_addr: String::new(),
            devices: Vec::new(),
            selected: None,
            refreshing: false,
            last_refresh: None,
            busy: false,
            status: "Connect your Android device to get started.".into(),
            status_is_error: false,
            options: scrcpy::Options::default(),
            session: None,
            last_log: Vec::new(),
        };
        app.spawn(|| Msg::Tools {
            adb: adb::version(),
            scrcpy: scrcpy::version(),
        });
        app
    }

    /// Runs `job` on a background thread and wakes the UI when it finishes.
    fn spawn(&self, job: impl FnOnce() -> Msg + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            ctx.request_repaint();
        });
    }

    fn tools_ok(&self) -> bool {
        matches!(self.adb_status, Some(Ok(_))) && matches!(self.scrcpy_status, Some(Ok(_)))
    }

    fn refresh_devices(&mut self) {
        if self.refreshing || !matches!(self.adb_status, Some(Ok(_))) {
            return;
        }
        self.refreshing = true;
        self.last_refresh = Some(Instant::now());
        self.spawn(|| Msg::Devices(adb::list_devices()));
    }

    fn run_action(
        &mut self,
        what: &str,
        job: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        self.busy = true;
        self.set_status(format!("{what}…"), false);
        self.spawn(move || Msg::Action(job()));
    }

    fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.status = text.into();
        self.status_is_error = error;
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Tools { adb, scrcpy } => {
                    self.adb_status = Some(adb);
                    if let Ok(v) = &scrcpy {
                        self.options.supports_audio =
                            scrcpy::major_version(v).is_none_or(|major| major >= 2);
                        if !self.options.supports_audio {
                            self.options.audio = false;
                        }
                    }
                    self.scrcpy_status = Some(scrcpy);
                    self.refresh_devices();
                }
                Msg::Devices(result) => {
                    self.refreshing = false;
                    match result {
                        Ok(devices) => {
                            self.devices = devices;
                            // Keep the selection if it's still there, otherwise pick the first ready device.
                            let still_there = self
                                .selected
                                .as_ref()
                                .is_some_and(|s| self.devices.iter().any(|d| &d.serial == s));
                            if !still_there {
                                self.selected = self
                                    .devices
                                    .iter()
                                    .find(|d| d.is_ready())
                                    .map(|d| d.serial.clone());
                            }
                        }
                        Err(e) => self.set_status(e, true),
                    }
                }
                Msg::Action(result) => {
                    self.busy = false;
                    match result {
                        Ok(text) => self.set_status(text, false),
                        Err(text) => self.set_status(text, true),
                    }
                    self.refresh_devices();
                }
            }
        }
    }

    fn check_session(&mut self) {
        if let Some(session) = &mut self.session {
            if let Some(msg) = session.exited() {
                self.last_log = session.log.lock().unwrap().clone();
                let failed = !msg.starts_with("scrcpy closed");
                self.session = None;
                self.set_status(msg, failed);
            }
        }
    }

    fn start_mirroring(&mut self) {
        let Some(device) = self.selected_device().cloned() else {
            return;
        };
        let title = device
            .model
            .clone()
            .map(|m| m.replace('_', " "))
            .unwrap_or_else(|| device.serial.clone());
        match scrcpy::Session::start(&device.serial, &title, &self.options) {
            Ok(session) => {
                self.session = Some(session);
                self.last_log.clear();
                self.set_status(
                    "Mirroring started. The phone screen opens in its own window.",
                    false,
                );
            }
            Err(e) => self.set_status(e, true),
        }
    }

    fn selected_device(&self) -> Option<&adb::Device> {
        let serial = self.selected.as_ref()?;
        self.devices.iter().find(|d| &d.serial == serial)
    }

    // ---------------------------------------------------------------- UI

    fn tools_ui(&mut self, ui: &mut egui::Ui) {
        let row = |ui: &mut egui::Ui, name: &str, status: &Option<Result<String, String>>| {
            ui.horizontal(|ui| match status {
                None => {
                    ui.spinner();
                    ui.label(format!("Checking {name}…"));
                }
                Some(Ok(v)) => {
                    ui.colored_label(egui::Color32::from_rgb(60, 170, 90), "OK");
                    ui.label(v);
                }
                Some(Err(_)) => {
                    ui.colored_label(ui.visuals().error_fg_color, "Missing");
                    ui.label(format!("{name} was not found on your PATH."));
                }
            });
        };
        row(ui, "adb", &self.adb_status);
        row(ui, "scrcpy", &self.scrcpy_status);
        if matches!(self.scrcpy_status, Some(Ok(_))) && !self.options.supports_audio {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "This scrcpy is older than 2.0, so the screen works but audio won't play. \
                 Install scrcpy 2.0+ for sound (see the README).",
            );
        }
        if matches!(self.adb_status, Some(Err(_))) || matches!(self.scrcpy_status, Some(Err(_))) {
            ui.label(
                "Install them first, for example:\n  \
                 Debian/Ubuntu:  sudo apt install adb scrcpy\n  \
                 Fedora:  sudo dnf install android-tools scrcpy (scrcpy from COPR)\n  \
                 Arch:  sudo pacman -S android-tools scrcpy\n\
                 scrcpy 2.0 or newer is needed for audio. Then restart Scrcpy Desk.",
            );
        }
    }

    fn connect_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Usb, "USB cable");
            ui.selectable_value(&mut self.tab, Tab::Wireless, "Wireless");
        });
        ui.add_space(4.0);
        match self.tab {
            Tab::Usb => {
                ui.label(
                    "1. On the phone, open Settings › About phone and tap \"Build number\" 7 times.\n\
                     2. Open Settings › System › Developer options and turn on \"USB debugging\".\n\
                     3. Plug the phone into this computer.\n\
                     4. Tap \"Allow\" on the \"Allow USB debugging?\" prompt on the phone.\n\
                     The phone appears in the list below within a few seconds.",
                );
            }
            Tab::Wireless => self.wireless_ui(ui),
        }
    }

    fn wireless_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            "Android 11 and newer: keep the phone on the same Wi-Fi as this computer, \
             then open Developer options › Wireless debugging and turn it on.",
        );
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Step 1 · Pair (only needed the first time)").strong());
        ui.label("Tap \"Pair device with pairing code\" and type what the phone shows:");
        egui::Grid::new("pair").num_columns(2).show(ui, |ui| {
            ui.label("IP address & port");
            ui.add(egui::TextEdit::singleline(&mut self.pair_addr).hint_text("192.168.1.20:37123"));
            ui.end_row();
            ui.label("Pairing code");
            ui.add(egui::TextEdit::singleline(&mut self.pair_code).hint_text("123456"));
            ui.end_row();
        });
        let can_pair =
            !self.busy && !self.pair_addr.trim().is_empty() && !self.pair_code.trim().is_empty();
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
            self.run_action("Pairing", move || adb::pair(&addr, &code));
        }

        ui.add_space(8.0);
        ui.label(egui::RichText::new("Step 2 · Connect").strong());
        ui.label("Type the \"IP address & port\" shown on the Wireless debugging screen:");
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.connect_addr).hint_text("192.168.1.20:41234"),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can_connect = !self.busy && !self.connect_addr.trim().is_empty();
            if (ui
                .add_enabled(can_connect, egui::Button::new("Connect"))
                .clicked()
                || enter)
                && can_connect
            {
                let addr = self.connect_addr.trim().to_string();
                self.run_action("Connecting", move || adb::connect(&addr));
            }
        });
        ui.add_space(4.0);
        ui.small(
            "Older phones: connect with USB first, then press \"Go wireless\" next to it in the list.",
        );
    }

    fn devices_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Devices");
            if self.refreshing {
                ui.spinner();
            } else if ui.small_button("Refresh").clicked() {
                self.refresh_devices();
            }
        });
        if self.devices.is_empty() {
            ui.label("No devices yet. Follow the steps above.");
            return;
        }
        let mut action: Option<(&'static str, String)> = None;
        for d in &self.devices {
            ui.horizontal(|ui| {
                ui.add_enabled_ui(d.is_ready(), |ui| {
                    ui.radio_value(&mut self.selected, Some(d.serial.clone()), d.label());
                });
                match d.state.as_str() {
                    "device" => {
                        if d.is_wireless() {
                            if ui
                                .add_enabled(!self.busy, egui::Button::new("Disconnect").small())
                                .clicked()
                            {
                                action = Some(("disconnect", d.serial.clone()));
                            }
                        } else if ui
                            .add_enabled(!self.busy, egui::Button::new("Go wireless").small())
                            .on_hover_text("Switch this phone to Wi-Fi so you can unplug the cable")
                            .clicked()
                        {
                            action = Some(("wifi", d.serial.clone()));
                        }
                    }
                    "unauthorized" => {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Tap \"Allow\" on the phone's USB debugging prompt",
                        );
                    }
                    other => {
                        ui.colored_label(ui.visuals().warn_fg_color, other);
                    }
                }
            });
        }
        match action {
            Some(("disconnect", serial)) => {
                self.run_action("Disconnecting", move || adb::disconnect(&serial))
            }
            Some((_, serial)) => {
                self.run_action("Switching to Wi-Fi", move || adb::usb_to_wifi(&serial))
            }
            None => {}
        }
    }

    fn mirror_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Mirror");
        let running = self.session.is_some();
        ui.add_enabled_ui(!running, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(self.options.supports_audio, |ui| {
                    ui.checkbox(&mut self.options.audio, "Play audio")
                        .on_hover_text("Needs Android 11 or newer and scrcpy 2.0 or newer")
                        .on_disabled_hover_text(
                            "Your scrcpy is older than 2.0 and can't play audio. See the README to upgrade.",
                        );
                });
                ui.checkbox(&mut self.options.stay_awake, "Keep phone awake");
                ui.checkbox(&mut self.options.turn_screen_off, "Turn phone screen off");
            });
            ui.horizontal(|ui| {
                ui.label("Max resolution");
                let label = |v: u32| {
                    if v == 0 {
                        "Full".to_string()
                    } else {
                        format!("{v}px")
                    }
                };
                egui::ComboBox::from_id_salt("max_size")
                    .selected_text(label(self.options.max_size))
                    .show_ui(ui, |ui| {
                        for v in [0, 1920, 1600, 1280, 1024, 800] {
                            ui.selectable_value(&mut self.options.max_size, v, label(v));
                        }
                    });
            });
        });
        ui.add_space(6.0);
        if running {
            let serial = self
                .session
                .as_ref()
                .map(|s| s.serial.clone())
                .unwrap_or_default();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Mirroring {serial}"));
                if ui.button("Stop").clicked() {
                    if let Some(mut s) = self.session.take() {
                        s.stop();
                        self.last_log = s.log.lock().unwrap().clone();
                    }
                    self.set_status("Mirroring stopped.", false);
                }
            });
        } else {
            let ready = self.tools_ok() && self.selected_device().is_some_and(|d| d.is_ready());
            let button = egui::Button::new(egui::RichText::new("Start mirroring").size(16.0));
            if ui
                .add_enabled(ready, button)
                .on_disabled_hover_text("Connect a device and select it above")
                .clicked()
            {
                self.start_mirroring();
            }
        }
    }

    fn status_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if self.busy {
                ui.spinner();
            }
            if self.status_is_error {
                ui.colored_label(ui.visuals().error_fg_color, &self.status);
            } else {
                ui.label(&self.status);
            }
        });
        let log = match &self.session {
            Some(s) => s.log.lock().unwrap().clone(),
            None => self.last_log.clone(),
        };
        if !log.is_empty() {
            egui::CollapsingHeader::new("scrcpy log")
                .default_open(self.status_is_error)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.monospace(log.join("\n"));
                        });
                });
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.handle_messages();
        self.check_session();
        if self
            .last_refresh
            .is_none_or(|t| t.elapsed() >= AUTO_REFRESH)
        {
            self.refresh_devices();
        }
        // Keep polling for newly plugged devices and for scrcpy exiting.
        ui.ctx().request_repaint_after(Duration::from_millis(500));

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Scrcpy Desk");
                self.tools_ui(ui);
                ui.separator();
                ui.heading("Connect your Android device");
                self.connect_ui(ui);
                ui.separator();
                self.devices_ui(ui);
                ui.separator();
                self.mirror_ui(ui);
                ui.separator();
                self.status_ui(ui);
            });
        });
    }
}
