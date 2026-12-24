# Phone Tray

**Open your Android phone's apps in their own windows on your Linux desktop,
straight from the system tray, without unlocking the phone.**

<img src="docs/images/app-list.png" width="400" alt="The Phone Tray window: a phone connected over Wi-Fi, a search box, the Phone, Tablet and Desktop layouts, and a list of apps with their icons.">

Click the tray icon, pick an app, and it opens in its own window. Use your
keyboard and mouse in it. Phone Tray is a launcher around
[scrcpy](https://github.com/Genymobile/scrcpy): each app runs on its own
virtual display, so the phone's own screen is not mirrored.

- App icons, search, recently opened apps first
- Several apps per phone at once, each in its own window (3 by default, up to 5)
- Phone, Tablet and Desktop layouts; Tablet and Desktop windows resize the app
- USB or Wi-Fi, with QR-code pairing (Android 11+)
- One row per phone, even when it is connected by USB and Wi-Fi
- Never unlocks the phone and never writes its settings

| Running apps | Wi-Fi pairing | Settings |
| --- | --- | --- |
| <img src="docs/images/running-apps.png" width="260" alt="Two apps listed under Now streaming, each with a Stop button."> | <img src="docs/images/wifi-pairing.png" width="260" alt="The Connect over Wi-Fi view with its three steps, a QR code and fields for a pairing code."> | <img src="docs/images/settings.png" width="260" alt="Settings: phone options, layout sizes and stream quality."> |

## Requirements

- Linux on x86_64, Wayland or X11. Made for KDE Plasma. Other desktops need
  support for StatusNotifier tray icons; without it the window stays open
  instead.
- **glibc 2.35 or newer** (Ubuntu 22.04, Debian 12, Fedora 36 or later) for the
  release binary. It links only glibc and libgcc_s, and loads the graphics
  libraries of your desktop when it starts: libxkbcommon, the Wayland or X11
  client libraries, and Vulkan or OpenGL if present.
- **adb** and **scrcpy 4.0 or newer** on the computer (Phone Tray runs them; it
  does not bundle them). Check with `scrcpy --version`.
  - Arch: `sudo pacman -S android-tools scrcpy`
  - Fedora: `sudo dnf install android-tools` for adb. Fedora does not ship
    scrcpy.
  - Debian and Ubuntu: `sudo apt install adb`. Their scrcpy may be missing or
    too old.
  - Where your distribution has no new enough scrcpy, follow
    [scrcpy's Linux install page](https://github.com/Genymobile/scrcpy/blob/master/doc/linux.md).
- An Android phone with USB debugging. Phone Tray was developed against a
  **Pixel 11 Pro on Android 16**. Other phones are untested.

## Install

You need the release archive, `PhoneTray-<version>-x86_64-linux.tar.gz`. Take it
from the repository's
[Releases page](https://github.com/Aghabeiki/PhoneTray/releases) if there is
one. Otherwise [build it](#build), which puts it in `dist/`. Then:

```sh
sha256sum -c PhoneTray-<version>-x86_64-linux.tar.gz.sha256   # if you have it
tar -xzf PhoneTray-<version>-x86_64-linux.tar.gz
cd PhoneTray-<version>-x86_64-linux
./install.sh
```

The installer needs no root. It stops, before writing anything, if adb or scrcpy
is missing, scrcpy is too old, a file does not match `SHA256SUMS`, or Phone Tray
is running (choose **Quit** in its tray menu first). It puts:

- the program in `~/.local/bin/phone-tray`;
- a menu entry, the icon, the app information and the licences under
  `~/.local/share`;
- an autostart entry, so Phone Tray starts at login (`--no-autostart` skips it);
- on KDE, a window rule that makes the window open like a tray popup
  (`--no-kwin-rule` skips it).

The `XDG_DATA_HOME` and `XDG_CONFIG_HOME` folders are used if you set them.

Start **Phone Tray** from your app menu, or with `~/.local/bin/phone-tray`. The
menu works even if `~/.local/bin` is not in your `PATH`. It sits in the tray. If
adb or scrcpy cannot run, it says so and quits: they must be in the `PATH` of
your login session, not only of your terminal.

To update, quit Phone Tray and run the new release's `install.sh`. To uninstall,
run `./install.sh --uninstall` from a release folder. A `phone-tray` in
`~/.local/bin` that the installer did not put there is kept as
`phone-tray.before-install-<date>` on install. Your settings stay in
`~/.config/phone-tray` and `~/.local/state/phone-tray`; delete those folders to
remove them.

### Coming from the Flatpak

`install.sh` does it: it copies the Flatpak's settings and recently opened apps
to the folders above, then removes the Flatpak for your user. If those folders
already hold settings, they are kept as a backup named
`*.before-flatpak-<date>`. The app-list cache is not copied; it is built again.
The Flatpak's old data stays in `~/.var/app/io.gitlab.amin_aghabeiki.PhoneTray`;
you can delete that folder.

### With cargo

You can build and install the program with cargo instead:

```sh
cargo install --locked --git https://github.com/Aghabeiki/PhoneTray --bin phone-tray
```

The build needs Rust 1.85.1 or newer and a C compiler with the C library headers
(Debian and Ubuntu: `sudo apt install build-essential`; Fedora:
`sudo dnf install gcc`; Arch: `sudo pacman -S base-devel`), nothing else. Keep
`--bin phone-tray`: without it cargo also installs two developer tools,
`gen-tray-icon` and `fake-phone-tool`.

This only puts `phone-tray` in `~/.cargo/bin`: no menu entry, no start at login,
no KDE window rule. To add those, run the install script of a source checkout on
that binary. It does not copy it, and `--uninstall` leaves it in place:

```sh
git clone https://github.com/Aghabeiki/PhoneTray.git
PhoneTray/scripts/install.sh --bin ~/.cargo/bin/phone-tray
```

To remove both, run `PhoneTray/scripts/install.sh --uninstall` and then
`cargo uninstall phone-tray`.

## First use

1. On the phone, turn on **Developer options** and **USB debugging**.
2. Plug the phone in, unlock it once and tap **Allow** on *Allow USB
   debugging?* (tick *Always allow from this computer*). Until then the window
   says "Allow USB debugging on the phone".
3. Click the tray icon and pick an app. You can lock the phone and put it away.

Running apps are listed under **Now streaming**. **Stop** closes one; **Quit**
closes all of them.

**Wi-Fi** (Android 11+, phone and computer on the same network): click **Add
phone**. On the phone open Settings > System > Developer options > **Wireless
debugging** (tap the words, not only the switch) > **Pair device with QR code**
and scan the code. A camera app cannot scan it. You can also pair with a 6-digit
code. **Remove Wi-Fi** disconnects the phone's Wi-Fi connection.

**The window** hides with Escape or the ✕ button, and when you click elsewhere
while the app list is showing. Settings and pairing stay open. Drag the header
to move it. In the app list, Up and Down pick an app and Enter opens it.

## Settings

Changes apply to the next app you open.

- **Phone**: *Keep the app running* (wakes the phone, still locked, and keeps it
  awake until the last app closes) and *Turn phone screen off* (Wi-Fi only).
  Both are on by default.
- **Layouts**: size and density of the Phone, Tablet and Desktop windows. Apps
  locked to portrait or landscape are only offered matching layouts.
- **Stream**: frame rate limit, bitrate, codec (H.264, H.265, AV1).
- **Wi-Fi**: frame rate limit, bitrate and smoothing used over Wi-Fi.
- **Audio**: forward the phone's sound (off by default; never the microphone).
- **Apps**: how many apps one phone may run at once (1–5).
- **Advanced**: window options (resizes with window, fullscreen, always on top,
  no border, picture fit, aspect ratio, system bars), clipboard sharing (off by
  default), and keyboard, mouse and game controller behaviour.

## Privacy

- **Nothing stays installed on the phone.** To list apps with their icons, Phone
  Tray copies a small helper (about 6 KB) to `/data/local/tmp`, runs it and
  deletes it. Leftovers of an interrupted run are removed on a later run. The
  source is `android/CatalogHelper.java`, and `scripts/verify.sh` checks that it
  builds into the committed `assets/catalog-helper.jar` byte for byte.
- **The phone is never unlocked and its settings are never written.** No root,
  no permissions granted. Phone Tray does change the phone's power state:
  - it wakes a sleeping phone before opening an app, like the power button,
    without unlocking it (the lock screen may show);
  - over Wi-Fi it switches the screen off while apps run (never over USB);
  - when the last app closes it gives the screen back, and puts the phone to
    sleep again if Phone Tray woke it.

  If the phone is disconnected at that moment, its screen is given back when it
  returns, as long as Phone Tray is still running; it is not put to sleep then.
  Both options are under Settings > Phone.
- **Data stays on this computer**: settings, recently opened apps (with the
  phone's serial number) and an app-list and icon cache, in
  `~/.config/phone-tray`, `~/.local/state/phone-tray` and `~/.cache/phone-tray`
  (or your XDG folders). Phone Tray has no network code of its own and no
  telemetry; adb does the talking to the phone.
- **Rights**: Phone Tray runs as your user, like other programs you install.
- **adb authorization** lets this computer control the phone. Allow it only on a
  computer you trust; you can revoke it on the phone in Developer options.

## Limitations

- The phone's power button puts the phone, and the apps, to sleep. Wake it (no
  need to unlock) to continue.
- On Android 14 and older, closing the first of several apps turns the phone's
  screen back on; press Alt+O in an app window to turn it off.
- AV1 can draw parts of some apps black on some phones; use H.265 then.
- Apps that block screen capture (banking, DRM video) show a black window.
- Apps that need the phone unlocked, or insist on the main screen, may not work.
- Some games lock themselves to portrait and stay letterboxed in Tablet or
  Desktop layouts; use Phone for them.
- On Wayland, apps cannot place their own windows. The KDE rule opens the window
  at the tray; other desktops show it as a normal window.
- Linux on x86_64 only.

On KDE, `scripts/kwin-rule.sh install|remove|status` manages the window rule by
hand. It only touches its own rule.

## Build

The build runs in a local Docker image, without network access. Creating the
image needs Docker and network access, once.

```sh
scripts/build-image.sh      # create the image phone-tray-build:1
scripts/verify.sh           # all checks
scripts/build-release.sh    # the release folder and archive in dist/
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). The rules for changes, for people and
for coding agents, are in [AGENTS.md](AGENTS.md).

## Licence

Phone Tray is free software under the
[GNU General Public License, version 3 or later](LICENSE). The notices of the
code built into it are in [THIRD-PARTY-LICENSES](THIRD-PARTY-LICENSES). adb and
scrcpy are separate programs under their own licences, not bundled.
