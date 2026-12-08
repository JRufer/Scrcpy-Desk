//! System tray icon (freedesktop StatusNotifierItem over D-Bus, so no GTK).

use std::sync::mpsc::Sender;

use eframe::egui;
use ksni::blocking::TrayMethods;

/// What the user did with the tray icon.
pub enum Event {
    /// Clicked or double-clicked the icon, or picked "Show" in its menu.
    Show,
    Quit,
}

struct Tray {
    tx: Sender<Event>,
    ctx: egui::Context,
    icon: ksni::Icon,
}

impl Tray {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        // Wake the app even while its window is hidden.
        self.ctx.request_repaint();
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "scrcpy-desk".into()
    }

    fn title(&self) -> String {
        "Scrcpy Desk".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Scrcpy Desk".into(),
            description: "Double-click to open. Plug in a phone over USB to start mirroring."
                .into(),
            ..Default::default()
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.icon.clone()]
    }

    // The StatusNotifierItem spec has no double-click: tray hosts send Activate on
    // a (left) click, so a double-click also lands here.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Event::Show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Show Scrcpy Desk".into(),
                activate: Box::new(|t: &mut Self| t.send(Event::Show)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| t.send(Event::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// A live tray icon; it stays until the app exits.
pub struct Handle(#[allow(dead_code)] ksni::blocking::Handle<Tray>);

/// Puts the icon in the system tray. Fails when the desktop has no tray
/// (for example stock GNOME without the AppIndicator extension).
pub fn spawn(tx: Sender<Event>, ctx: egui::Context) -> Result<Handle, String> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .map_err(|e| e.to_string())?;
    let tray = Tray {
        tx,
        ctx,
        icon: ksni::Icon {
            width: icon.width as i32,
            height: icon.height as i32,
            data: rgba_to_argb(icon.rgba),
        },
    };
    tray.spawn().map(Handle).map_err(|e| e.to_string())
}

fn rgba_to_argb(mut data: Vec<u8>) -> Vec<u8> {
    for px in data.chunks_exact_mut(4) {
        px.rotate_right(1);
    }
    data
}

#[cfg(test)]
mod tests {
    #[test]
    fn converts_rgba_to_argb() {
        assert_eq!(super::rgba_to_argb(vec![1, 2, 3, 4]), vec![4, 1, 2, 3]);
    }
}
