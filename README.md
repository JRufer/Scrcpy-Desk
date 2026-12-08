# Scrcpy Desk

A small Linux desktop app, written in Rust, that connects your Android phone over a
USB cable or Wi-Fi and then shows its screen and plays its sound on your computer.

It is a thin front end: the actual mirroring is done by
[scrcpy](https://github.com/Genymobile/scrcpy), and the connection is handled by `adb`.
Scrcpy Desk just walks you through connecting, lets you pick the device, and launches
scrcpy for you.

![Scrcpy Desk](docs/screenshot.png)

## What it does

- Checks that `adb` and `scrcpy` are installed and shows their versions.
- **USB:** shows the steps to turn on USB debugging and lists the phone as soon as it is
  plugged in (the list refreshes every few seconds). It tells you when the phone is
  waiting for you to tap "Allow".
- **Wireless, QR code (Android 11+):** press **Show QR code** and scan it from the phone's
  *Developer options › Wireless debugging › Pair device with QR code*. The app finds the
  phone on the network (mDNS), pairs and connects by itself. Nothing to type.
- **Wireless, found on your network:** phones with *Wireless debugging* on are listed
  automatically with a **Connect** button. A phone showing *Pair device with pairing code*
  is listed too, so you only type the 6-digit code.
- **Wireless, from USB (any Android version):** plug in once and press **Switch to Wi-Fi**
  (or **Go wireless** in the device list). That runs `adb tcpip 5555` and connects over
  Wi-Fi so you can unplug the cable.
- **Wireless, by hand:** type the pairing address and code, then the connect address. The
  Wireless tab has step-by-step help for turning on Developer options and finding the
  IP address, port and pairing code on the phone.
- **Start mirroring** opens the phone's screen in a scrcpy window with audio. A few
  simple options: play audio, keep the phone awake, turn the phone's screen off, and
  maximum resolution. **Stop** closes it, and the scrcpy log is shown if something fails.
- **Hide to tray:** the down-arrow button at the top right tucks the window into the
  system tray. Double-click (or click) the tray icon, or pick *Show Scrcpy Desk* from
  its menu, to bring it back. While it's in the tray, plugging a phone in over USB
  brings the window back and starts mirroring that phone (after you tap "Allow" on
  the phone, if it asks).

## Requirements

| What | Why |
| --- | --- |
| `adb` (Android platform tools) | Talks to the phone |
| `scrcpy` **2.0 or newer** | Mirrors the screen. Audio needs scrcpy 2.0+ |
| Android 11 or newer on the phone | Needed for audio and for wireless pairing (screen mirroring works from Android 5) |
| X11 or Wayland desktop with OpenGL | For the app window |

### Installing adb and scrcpy

Debian / Ubuntu ship an **old scrcpy (1.25, no audio)**, so install adb from apt and
scrcpy from the official static build:

```bash
sudo apt install adb
# Get the latest scrcpy-linux-x86_64-vX.Y.tar.gz from
# https://github.com/Genymobile/scrcpy/releases/latest, then:
tar xf scrcpy-linux-x86_64-v*.tar.gz
sudo cp -r scrcpy-linux-x86_64-v*/ /opt/scrcpy
sudo ln -sf /opt/scrcpy/scrcpy /usr/local/bin/scrcpy
scrcpy --version   # should print 2.0 or newer
```

Arch Linux:

```bash
sudo pacman -S android-tools scrcpy
```

Fedora:

```bash
sudo dnf install android-tools
sudo dnf copr enable zeno/scrcpy && sudo dnf install scrcpy
```

If you still have scrcpy older than 2.0, Scrcpy Desk works but shows a warning and turns
the audio option off.

If `adb` or `scrcpy` are not on your `PATH`, point to them with the `ADB` and `SCRCPY`
environment variables, for example `SCRCPY=/opt/scrcpy/scrcpy scrcpy-desk`.

## Download

Every change merged into `main` is built and published on the
[Releases page](https://github.com/JRufer/Scrcpy-Desk/releases) as version
`MAJOR.MINOR.N`, where `N` is the number of commits on `main`. Each release has:

- `scrcpy-desk-<version>-x86_64.AppImage`: run it directly (`chmod +x` it first).
- `scrcpy-desk_<version>_amd64.deb`: `sudo apt install ./scrcpy-desk_<version>_amd64.deb`
  adds it to your app menu.
- `scrcpy-desk-<version>-linux-x86_64.tar.gz`: unpack it and run `./install.sh` to install
  into `~/.local` with a menu entry.

They run on x86_64 Linux with glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+, Fedora 36+).
You still need `adb` and `scrcpy` installed as described above.

### Updating

Press **Check for updates** at the top of the window. Scrcpy Desk asks GitHub for the
latest release and, if it's newer, shows what changed and an **Update and restart**
button. It downloads the file that matches how you installed it, checks it against the
SHA-256 checksum GitHub publishes, installs it and restarts:

- AppImage: the AppImage file is replaced in place (it keeps its name and location).
- `.deb`: the new package is installed with `apt-get`; your desktop asks for your password.
- Tarball (`install.sh`): the binary in `~/.local/bin` is replaced.

Nothing is sent anywhere until you press the button. A build from source (`cargo run`)
only links to the release page.

To build the same packages yourself: `packaging/build-release.sh <version>` (set
`SKIP_APPIMAGE=1`, or `APPIMAGETOOL` to an
[appimagetool](https://github.com/AppImage/appimagetool) binary).

## Building

1. Install Rust (1.95 or newer) with [rustup](https://rustup.rs):

   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

2. Install a C toolchain and the window system libraries the GUI loads at runtime:

   ```bash
   # Debian / Ubuntu
   sudo apt install build-essential pkg-config libxkbcommon-x11-0 libgl1 libegl1 libwayland-client0
   # Fedora
   sudo dnf install gcc pkgconf libxkbcommon-x11 mesa-libGL mesa-libEGL libwayland-client
   # Arch
   sudo pacman -S base-devel libxkbcommon-x11 libglvnd wayland
   ```

3. Build and run:

   ```bash
   git clone https://github.com/JRufer/Scrcpy-Desk.git
   cd Scrcpy-Desk
   cargo run --release
   ```

   The binary ends up at `target/release/scrcpy-desk`. To install it for your user:

   ```bash
   cargo install --path .
   ```

4. Optional: add Scrcpy Desk to your app menu with its icon:

   ```bash
   install -Dm644 assets/icon-512.png ~/.local/share/icons/hicolor/512x512/apps/scrcpy-desk.png
   install -Dm644 assets/scrcpy-desk.desktop ~/.local/share/applications/scrcpy-desk.desktop
   ```

   The launcher runs `scrcpy-desk`, so do `cargo install --path .` first (or edit `Exec=`
   in the `.desktop` file to point at the binary).

Run the tests with `cargo test`.

## Using it

1. Start Scrcpy Desk.
2. Pick **USB cable** or **Wireless** and follow the steps on screen.
3. Select your phone in the **Devices** list.
4. Press **Start mirroring**. The phone appears in its own window with sound.
   You can use your mouse and keyboard in that window to control the phone.
   See the [scrcpy shortcuts](https://github.com/Genymobile/scrcpy/blob/master/doc/shortcuts.md).

### Troubleshooting

- **Phone shows "Tap Allow…"**: unlock the phone and accept the *Allow USB debugging?*
  prompt. Tick *Always allow from this computer* to skip it next time.
- **USB phone never shows up**: try another cable (some are charge-only) and make sure
  your user can access USB devices (on most distros installing `adb`/`android-tools`
  adds the udev rules; you may need to log out and back in).
- **No sound**: audio needs Android 11+ and scrcpy 2.0+. Check the scrcpy log in the app.
- **No tray icon**: the tray uses the freedesktop StatusNotifierItem standard. KDE,
  Xfce, Cinnamon, Ubuntu's GNOME and most others show it; stock GNOME needs the
  *AppIndicator and KStatusNotifierItem Support* extension. Without a tray, the
  down-arrow button minimizes the window instead, and plugging in a phone still brings
  it back. To be able to hide the window, Scrcpy Desk runs through X11 (XWayland) on
  Wayland desktops.
- **No QR code / nothing found on the network**: QR pairing and discovery use adb's
  mDNS support (`adb mdns check`), which needs Android platform-tools 31 or newer. Some
  distro adb builds lack it; the manual steps still work. Guest and office Wi-Fi often
  block mDNS between devices.
- **Wireless connect fails**: the phone and computer must be on the same network, and
  the port in *Step 2* is the one on the main *Wireless debugging* screen, not the
  pairing port (it changes each time Wireless debugging is turned on).

## Project layout

- `src/main.rs`: the window (egui / eframe)
- `src/adb.rs`: `adb` wrappers (list devices, pair, connect, mDNS discovery, go wireless)
- `src/wireless.rs`: the Wireless tab (QR pairing, discovered phones, manual steps and help)
- `src/scrcpy.rs`: starts and stops scrcpy and collects its log
- `src/tray.rs`: the system tray icon and its menu
- `src/update.rs`: checks GitHub Releases for a newer version and installs it
- `assets/`: app icon (built into the binary as the window icon) and the `.desktop` launcher
