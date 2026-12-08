//! Thin wrappers around the `adb` command line tool.

use std::process::{Command, Output};

/// Path to the adb binary. Honors the `ADB` environment variable, like scrcpy does.
pub fn adb_bin() -> String {
    std::env::var("ADB").unwrap_or_else(|_| "adb".to_string())
}

/// One line of `adb devices -l`.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub serial: String,
    /// `device`, `unauthorized`, `offline`, ...
    pub state: String,
    pub model: Option<String>,
}

impl Device {
    pub fn is_ready(&self) -> bool {
        self.state == "device"
    }

    /// Wireless devices show up as `ip:port` or as an mDNS service name.
    pub fn is_wireless(&self) -> bool {
        self.serial.contains(':') || self.serial.contains("._adb-tls-connect.")
    }

    pub fn label(&self) -> String {
        let name = self
            .model
            .as_deref()
            .map(|m| m.replace('_', " "))
            .unwrap_or_else(|| self.serial.clone());
        let link = if self.is_wireless() { "Wi-Fi" } else { "USB" };
        format!("{name}  ({link}, {})", self.serial)
    }
}

fn run(args: &[&str]) -> Result<Output, String> {
    Command::new(adb_bin())
        .args(args)
        .output()
        .map_err(|e| format!("could not run adb: {e}"))
}

/// Runs adb and returns its combined output, or an error with that output.
fn run_text(args: &[&str]) -> Result<String, String> {
    let out = run(args)?;
    let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    if out.status.success() {
        Ok(text)
    } else {
        Err(if text.is_empty() {
            format!("adb exited with {}", out.status)
        } else {
            text
        })
    }
}

/// Returns the first line of `adb version`, or an error if adb is missing.
pub fn version() -> Result<String, String> {
    run_text(&["version"]).map(|t| t.lines().next().unwrap_or_default().to_string())
}

pub fn list_devices() -> Result<Vec<Device>, String> {
    Ok(parse_devices(&run_text(&["devices", "-l"])?))
}

pub fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .filter(|l| !l.starts_with("List of devices") && !l.starts_with('*'))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next()?.to_string();
            let model = parts
                .find_map(|p| p.strip_prefix("model:"))
                .map(str::to_string);
            Some(Device {
                serial,
                state,
                model,
            })
        })
        .collect()
}

/// `adb pair host:port code` (Android 11+ wireless debugging).
pub fn pair(addr: &str, code: &str) -> Result<String, String> {
    let text = run_text(&["pair", addr, code])?;
    // adb pair can exit 0 even when pairing failed.
    if text.to_lowercase().contains("successfully paired") {
        Ok(text)
    } else {
        Err(text)
    }
}

/// `adb connect host:port`.
pub fn connect(addr: &str) -> Result<String, String> {
    let text = run_text(&["connect", addr])?;
    // adb connect exits 0 on failure too, so check what it said.
    let lower = text.to_lowercase();
    if lower.contains("connected to") && !lower.contains("cannot") && !lower.contains("failed") {
        Ok(text)
    } else {
        Err(text)
    }
}

pub fn disconnect(serial: &str) -> Result<String, String> {
    run_text(&["disconnect", serial])
}

/// Reads the device's Wi-Fi IPv4 address from `ip addr show wlan0`.
pub fn wifi_ip(serial: &str) -> Result<String, String> {
    let text = run_text(&[
        "-s", serial, "shell", "ip", "-f", "inet", "addr", "show", "wlan0",
    ])?;
    parse_inet(&text).ok_or_else(|| "The device does not seem to be on Wi-Fi.".to_string())
}

fn parse_inet(text: &str) -> Option<String> {
    text.split_whitespace()
        .skip_while(|w| *w != "inet")
        .nth(1)
        .and_then(|cidr| cidr.split('/').next())
        .map(str::to_string)
}

/// Switches a USB device to TCP/IP mode on port 5555 and connects to it over Wi-Fi.
pub fn usb_to_wifi(serial: &str) -> Result<String, String> {
    let ip = wifi_ip(serial)?;
    run_text(&["-s", serial, "tcpip", "5555"])?;
    // adbd restarts on the device; give it a moment before connecting.
    let addr = format!("{ip}:5555");
    let mut last = String::new();
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        match connect(&addr) {
            Ok(t) => return Ok(format!("{t}\nYou can unplug the USB cable now.")),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// What an adb mDNS service advertises.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ServiceKind {
    /// `_adb-tls-pairing._tcp`: the phone is showing a pairing code or scanned our QR code.
    Pairing,
    /// `_adb-tls-connect._tcp`: Wireless debugging is on and ready to connect.
    Connect,
    /// `_adb._tcp`: a phone in `adb tcpip` mode (older wireless method).
    Legacy,
}

/// One line of `adb mdns services`.
#[derive(Clone, Debug, PartialEq)]
pub struct MdnsService {
    pub name: String,
    pub kind: ServiceKind,
    /// `ip:port`
    pub addr: String,
}

impl MdnsService {
    pub fn ip(&self) -> &str {
        self.addr.rsplit_once(':').map_or(&self.addr, |(ip, _)| ip)
    }
}

/// Returns true if this adb can browse mDNS (`adb mdns check`).
pub fn mdns_available() -> bool {
    match run_text(&["mdns", "check"]) {
        Ok(t) => !t.to_lowercase().contains("unavailable"),
        Err(_) => false,
    }
}

/// Phones advertising wireless debugging on the local network.
pub fn mdns_services() -> Result<Vec<MdnsService>, String> {
    Ok(parse_mdns(&run_text(&["mdns", "services"])?))
}

pub fn parse_mdns(text: &str) -> Vec<MdnsService> {
    text.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            let kind = parts.iter().find_map(|p| {
                if p.contains("_adb-tls-pairing.") {
                    Some(ServiceKind::Pairing)
                } else if p.contains("_adb-tls-connect.") {
                    Some(ServiceKind::Connect)
                } else if p.starts_with("_adb._tcp") {
                    Some(ServiceKind::Legacy)
                } else {
                    None
                }
            })?;
            let addr = parts
                .last()
                .filter(|a| a.contains(':') && !a.starts_with('_'))?;
            Some(MdnsService {
                name: parts.first()?.to_string(),
                kind,
                addr: addr.to_string(),
            })
        })
        .collect()
}

/// Pairs, then connects to the same phone's Wireless debugging port, which it
/// finds via mDNS. `adb` often connects by itself right after pairing; this
/// makes sure of it.
pub fn pair_and_connect(addr: &str, code: &str) -> Result<String, String> {
    let paired = pair(addr, code)?;
    let ip = addr.rsplit_once(':').map_or(addr, |(ip, _)| ip).to_string();
    for _ in 0..10 {
        if let Ok(services) = mdns_services() {
            if let Some(s) = services
                .iter()
                .find(|s| s.kind == ServiceKind::Connect && s.ip() == ip)
            {
                return connect(&s.addr).map(|t| format!("Paired and connected. {t}"));
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    Ok(format!(
        "{paired}\nNow connect with the IP address & port shown on the phone's Wireless debugging screen."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devices() {
        let text = "List of devices attached\n\
            R58M123 device usb:1-1 product:beyond1 model:SM_G973F device:beyond1 transport_id:1\n\
            192.168.1.5:5555 device product:panther model:Pixel_7 device:panther transport_id:2\n\
            ZX1 unauthorized usb:1-2 transport_id:3\n";
        let d = parse_devices(text);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].model.as_deref(), Some("SM_G973F"));
        assert!(!d[0].is_wireless());
        assert!(d[1].is_wireless());
        assert!(d[1].is_ready());
        assert!(!d[2].is_ready());
    }

    #[test]
    fn parses_mdns() {
        let text = "List of discovered mdns services\n\
            adb-R58M123-AbCdEf\t_adb-tls-connect._tcp\t192.168.1.5:41234\n\
            scrcpy-desk-x1\t_adb-tls-pairing._tcp.\t192.168.1.5:37123\n\
            adb-OLD\t_adb._tcp\t192.168.1.9:5555\n";
        let s = parse_mdns(text);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].kind, ServiceKind::Connect);
        assert_eq!(s[0].addr, "192.168.1.5:41234");
        assert_eq!(s[1].name, "scrcpy-desk-x1");
        assert_eq!(s[1].kind, ServiceKind::Pairing);
        assert_eq!(s[1].ip(), "192.168.1.5");
        assert_eq!(s[2].kind, ServiceKind::Legacy);
    }

    #[test]
    fn parses_ip() {
        let text = "30: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500\n    inet 192.168.1.42/24 brd 192.168.1.255 scope global wlan0";
        assert_eq!(parse_inet(text).as_deref(), Some("192.168.1.42"));
        assert_eq!(parse_inet("nothing"), None);
    }
}
