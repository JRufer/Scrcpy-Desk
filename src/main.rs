//! Scrcpy Desk: a small window that helps you connect an Android device over
//! USB or Wi-Fi, then mirrors its screen and audio with scrcpy.

mod adb;
mod scrcpy;
mod tray;
mod update;
mod wireless;

use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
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
        // Hiding a window (for the tray) and bringing it back is not possible on
        // Wayland, so use X11 (XWayland on Wayland desktops) whenever it's there.
        event_loop_builder: Some(Box::new(|builder| {
            if std::env::var_os("DISPLAY").is_some() {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            }
        })),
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
    UpdateChecked(Result<update::CheckResult, String>),
    UpdateInstalled(Result<std::path::PathBuf, String>),
}

/// Where "Check for updates" has got to.
enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available(Box<update::Update>),
    Installing(Box<update::Update>, Arc<update::Progress>),
    Failed(String),
    Restarting,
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
    wireless: wireless::Wireless,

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

    /// `None` when the desktop has no tray; then "hide" minimizes instead.
    tray: Option<tray::Handle>,
    tray_rx: Receiver<tray::Event>,
    /// The window is hidden in the tray (or minimized, without a tray).
    hidden: bool,
    /// Without a tray: the window manager has actually minimized the window.
    minimized_seen: bool,
    /// USB devices that were already plugged in, so only new ones open the window.
    known_usb: HashSet<String>,
    /// A newly plugged-in phone to mirror as soon as it's ready (e.g. after "Allow").
    auto_mirror: Option<String>,

    update: UpdateState,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        let (tray_tx, tray_rx) = channel();
        let tray = match tray::spawn(tray_tx, ctx.clone()) {
            Ok(handle) => Some(handle),
            Err(e) => {
                eprintln!(
                    "scrcpy-desk: no system tray ({e}); the hide button will minimize instead"
                );
                None
            }
        };
        let app = Self {
            ctx: ctx.clone(),
            tx,
            rx,
            adb_status: None,
            scrcpy_status: None,
            tab: Tab::Usb,
            wireless: wireless::Wireless::new(ctx.clone()),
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
            tray,
            tray_rx,
            hidden: false,
            minimized_seen: false,
            known_usb: HashSet::new(),
            auto_mirror: None,
            update: UpdateState::Idle,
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
                            self.watch_usb();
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
                Msg::UpdateChecked(result) => {
                    self.update = match result {
                        Ok(update::CheckResult::UpToDate) => UpdateState::UpToDate,
                        Ok(update::CheckResult::Available(u)) => UpdateState::Available(u),
                        Err(e) => UpdateState::Failed(e),
                    };
                }
                Msg::UpdateInstalled(result) => match result {
                    Ok(path) => match update::relaunch_after_exit(&path) {
                        Ok(()) => {
                            self.update = UpdateState::Restarting;
                            if let Some(mut s) = self.session.take() {
                                s.stop();
                            }
                            self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        Err(e) => self.update = UpdateState::Failed(e),
                    },
                    Err(e) => self.update = UpdateState::Failed(e),
                },
            }
        }
    }

    fn check_for_updates(&mut self) {
        self.update = UpdateState::Checking;
        self.spawn(|| Msg::UpdateChecked(update::check()));
    }

    fn install_update(&mut self, u: Box<update::Update>) {
        let progress = Arc::new(update::Progress::default());
        let job = (u.clone(), progress.clone());
        self.update = UpdateState::Installing(u, progress);
        // Repaint while downloading so the progress bar moves.
        let ctx = self.ctx.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let (u, progress) = job;
            let result = update::install(&u, progress);
            let _ = tx.send(Msg::UpdateInstalled(result));
            ctx.request_repaint();
        });
    }

    fn handle_tray(&mut self) {
        while let Ok(event) = self.tray_rx.try_recv() {
            match event {
                tray::Event::Show => self.show_window(),
                tray::Event::Quit => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
    }

    /// The down-arrow button: tuck the window away until it's needed.
    fn hide_window(&mut self) {
        self.known_usb = usb_serials(&self.devices);
        self.auto_mirror = None;
        self.hidden = true;
        self.minimized_seen = false;
        if self.tray.is_some() {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    fn show_window(&mut self) {
        self.hidden = false;
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// While hidden, a phone plugged in over USB brings the window back and
    /// starts mirroring it.
    fn watch_usb(&mut self) {
        if self.hidden {
            if let Some(serial) = newly_plugged(&self.known_usb, &self.devices) {
                self.show_window();
                self.auto_mirror = Some(serial);
            }
            self.known_usb = usb_serials(&self.devices);
        }
        let Some(serial) = self.auto_mirror.clone() else {
            return;
        };
        let Some(device) = self.devices.iter().find(|d| d.serial == serial) else {
            self.auto_mirror = None; // unplugged again
            return;
        };
        if self.session.is_some() {
            self.auto_mirror = None;
        } else if device.is_ready() && self.tools_ok() {
            self.auto_mirror = None;
            self.selected = Some(serial);
            self.start_mirroring();
        } else if device.state == "unauthorized" {
            self.set_status(
                "Phone plugged in. Tap \"Allow\" on its USB debugging prompt to start mirroring.",
                false,
            );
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

    fn header_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Scrcpy Desk");
            ui.weak(update::CURRENT);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hint = if self.tray.is_some() {
                    "Hide to the system tray. Double-click the tray icon to come back, \
                     or plug in a phone over USB to start mirroring it."
                } else {
                    "Minimize. Plug in a phone over USB to bring the window back and start \
                     mirroring it. (No system tray was found on this desktop.)"
                };
                if down_arrow_button(ui).on_hover_text(hint).clicked() {
                    self.hide_window();
                }
                let busy = matches!(
                    self.update,
                    UpdateState::Checking | UpdateState::Installing(..) | UpdateState::Restarting
                );
                if ui
                    .add_enabled(!busy, egui::Button::new("Check for updates"))
                    .on_hover_text("Ask GitHub whether a newer release is out")
                    .clicked()
                {
                    self.check_for_updates();
                }
                match self.update {
                    UpdateState::Checking => {
                        ui.spinner();
                    }
                    UpdateState::UpToDate => {
                        ui.colored_label(egui::Color32::from_rgb(60, 170, 90), "Up to date");
                    }
                    _ => {}
                }
            });
        });
    }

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
        if let Some(req) = self.wireless.ui(ui, self.busy, &self.devices) {
            self.run_action(req.what, req.job);
        }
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

impl App {
    fn updates_ui(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        match &self.update {
            UpdateState::Available(u) => {
                ui.group(|ui| {
                    ui.strong(format!("Version {} is available", u.version));
                    if !u.notes.is_empty() {
                        egui::CollapsingHeader::new("What's new")
                            .default_open(true)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("update_notes")
                                    .max_height(110.0)
                                    .show(ui, |ui| ui.label(&u.notes));
                            });
                    }
                    if let Some(why) = &u.unsupported {
                        ui.colored_label(ui.visuals().warn_fg_color, why);
                    }
                    ui.horizontal(|ui| {
                        if u.unsupported.is_none() {
                            let mut hint = format!(
                                "Download {} and restart Scrcpy Desk",
                                u.asset.as_ref().map(|a| a.name.as_str()).unwrap_or("it")
                            );
                            if matches!(u.kind, update::InstallKind::Deb(_)) {
                                hint.push_str(
                                    ". You'll be asked for your password to install the package.",
                                );
                            }
                            if self.session.is_some() {
                                hint.push_str(". Mirroring will stop.");
                            }
                            if ui
                                .button("Update and restart")
                                .on_hover_text(hint)
                                .clicked()
                            {
                                action = Some(UpdateAction::Install(u.clone()));
                            }
                        }
                        if ui.button("Release page").clicked() {
                            update::open_url(&u.release_url);
                        }
                    });
                });
            }
            UpdateState::Installing(u, progress) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Updating to {}…", u.version));
                });
                let bar = match progress.fraction() {
                    Some(f) if f < 1.0 => egui::ProgressBar::new(f).show_percentage(),
                    _ if matches!(u.kind, update::InstallKind::Deb(_)) => {
                        egui::ProgressBar::new(1.0).text("Installing the package…")
                    }
                    _ => egui::ProgressBar::new(1.0).text("Installing…"),
                };
                ui.add(bar);
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            UpdateState::Failed(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
                if ui.small_button("Open the release page").clicked() {
                    update::open_url(update::RELEASES_PAGE);
                }
            }
            UpdateState::Restarting => {
                ui.label("Updated. Restarting…");
            }
            _ => {}
        }
        match action {
            Some(UpdateAction::Install(u)) => self.install_update(u),
            None => {}
        }
    }
}

enum UpdateAction {
    Install(Box<update::Update>),
}

impl eframe::App for App {
    // Runs every frame, and keeps running while the window is hidden in the tray.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray();
        self.handle_messages();
        self.check_session();
        // Without a tray we only minimize, so the user can bring the window back
        // from the taskbar themselves. Wait until the minimize has really happened,
        // so the frames right after pressing the button don't count.
        if self.hidden && self.tray.is_none() {
            match ctx.input(|i| i.viewport().minimized) {
                Some(true) => self.minimized_seen = true,
                Some(false) if self.minimized_seen => self.hidden = false,
                _ => {}
            }
        }
        if self
            .last_refresh
            .is_none_or(|t| t.elapsed() >= AUTO_REFRESH)
        {
            self.refresh_devices();
        }
        // Keep polling for newly plugged devices and for scrcpy exiting.
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.header_ui(ui);
                self.updates_ui(ui);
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

fn usb_serials(devices: &[adb::Device]) -> HashSet<String> {
    devices
        .iter()
        .filter(|d| !d.is_wireless())
        .map(|d| d.serial.clone())
        .collect()
}

/// The first USB device that wasn't in `known`.
fn newly_plugged(known: &HashSet<String>, devices: &[adb::Device]) -> Option<String> {
    devices
        .iter()
        .find(|d| !d.is_wireless() && !known.contains(&d.serial))
        .map(|d| d.serial.clone())
}

/// A small button with a down arrow drawn on it (the default fonts have no
/// arrow glyph that renders everywhere).
fn down_arrow_button(ui: &mut egui::Ui) -> egui::Response {
    let size = egui::vec2(28.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        let rect = rect.expand(visuals.expansion);
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let c = rect.center();
        let stroke = egui::Stroke::new(2.0, visuals.fg_stroke.color);
        let p = |x: f32, y: f32| c + egui::vec2(x, y);
        ui.painter()
            .line_segment([p(0.0, -7.0), p(0.0, 6.0)], stroke);
        ui.painter()
            .line(vec![p(-5.0, 1.0), p(0.0, 6.0), p(5.0, 1.0)], stroke);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(serial: &str, state: &str) -> adb::Device {
        adb::Device {
            serial: serial.into(),
            state: state.into(),
            model: None,
        }
    }

    #[test]
    fn spots_newly_plugged_usb_devices() {
        let known: HashSet<String> = ["OLD".to_string()].into();
        // Already-known phones and Wi-Fi connections don't count.
        let devices = [dev("OLD", "device"), dev("192.168.1.5:5555", "device")];
        assert_eq!(newly_plugged(&known, &devices), None);
        // A new USB phone counts even before it's authorized.
        let devices = [dev("OLD", "device"), dev("NEW", "unauthorized")];
        assert_eq!(newly_plugged(&known, &devices).as_deref(), Some("NEW"));
        assert_eq!(usb_serials(&devices).len(), 2);
    }
}
