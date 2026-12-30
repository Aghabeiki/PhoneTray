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
- Tells you about a new release and installs it with one click, never by itself

| Running apps | Wi-Fi pairing | Settings |
| --- | --- | --- |
| <img src="docs/images/running-apps.png" width="260" alt="Two apps listed under Now streaming, each with a Stop button; the phone is asleep and has a Turn on button."> | <img src="docs/images/wifi-pairing.png" width="260" alt="The Connect over Wi-Fi view with its three steps, a QR code and fields for a pairing code."> | <img src="docs/images/settings.png" width="260" alt="Settings: phone options, layout sizes and stream quality."> |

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

You need the release archive, `PhoneTray-<version>-x86_64-linux.tar.gz`, and its
`.sha256` file. Take both from the repository's
[Releases page](https://github.com/Aghabeiki/PhoneTray/releases), or
[build them](#build), which puts them in `dist/`. Then:

```sh
sha256sum -c PhoneTray-<version>-x86_64-linux.tar.gz.sha256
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
- on KDE Plasma 6.0 to 6.8, a window rule that makes the window open like a
  tray popup (`--no-kwin-rule` skips it). On another version the rule is
  skipped, and the window opens as a normal window.

The `XDG_DATA_HOME` and `XDG_CONFIG_HOME` folders are used if you set them.

Start **Phone Tray** from your app menu, or with `~/.local/bin/phone-tray`. The
menu works even if `~/.local/bin` is not in your `PATH`. It sits in the tray. If
adb or scrcpy cannot run, it says so and quits: they must be in the `PATH` of
your login session, not only of your terminal.

Phone Tray tells you when a newer release is on GitHub: with a banner in its
window, an item in the tray menu and one desktop notification. If the release
installer put the program there, **Update** downloads the release, checks it
against its checksums, quits, runs the new `install.sh` and starts Phone Tray
again. Starting at login stays on or off as you have it; the KDE window rule is
added as for a manual install. It needs `curl` and `tar`. Otherwise (for example
`cargo install`), the button is **Open release**. Nothing is downloaded or
installed until you press it.

To update by hand, quit Phone Tray and run the new release's `install.sh`. To uninstall,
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

You can build and install the program from
[crates.io](https://crates.io/crates/phone-tray) with cargo instead. Run the same
command to update it:

```sh
cargo install --locked phone-tray --bin phone-tray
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
closes all of them. Over Wi-Fi, **Turn off** and **Turn on** there control
[the phone's screen](#the-phones-screen).

**Wi-Fi** (Android 11+, phone and computer on the same network): click **Add
phone**. On the phone open Settings > System > Developer options > **Wireless
debugging** (tap the words, not only the switch) > **Pair device with QR code**
and scan the code. A camera app cannot scan it. You can also pair with a 6-digit
code. **Remove Wi-Fi** disconnects the phone's Wi-Fi connection.

**The window** hides with Escape or the ✕ button, and when you click elsewhere
while the app list is showing. Settings and pairing stay open. Drag the header
to move it. In the app list, Up and Down pick an app and Enter opens it.

## The phone's screen

When you open an app:

- **The phone was asleep:** Phone Tray wakes it, still locked, and opens the
  app. Over Wi-Fi it then puts the phone back to sleep, once for each app you
  open. The app runs on. If the screen comes on again later, it is left alone.
- **The phone was awake:** it is left alone, also when you close apps or quit.
  It follows its own screen timeout, and the app runs on.

Under **Now streaming**, the card shows *screen on*, *screen off* or *asleep*,
when it is known. *asleep* is the same as after a press of the power button;
*screen off* means only the screen is dark and the phone stays awake. Over
Wi-Fi, **Turn off** darkens the phone (usually it goes to sleep, and locks as
usual) and **Turn on** brings its screen back, waking it if needed.

Special cases:

- **USB:** Phone Tray wakes a sleeping phone but does not put it back to sleep,
  and there are no *Turn off* and *Turn on* buttons. A phone connected both ways
  opens new apps over USB.
- **Only the screen off:** where sleep might stop an app, Phone Tray switches
  just the screen off, and gives it back when the last app closes or you quit.
  A phone that it woke is put to sleep then (unless you pressed *Turn on*), so
  it stays dark.
- **Closed early:** if the last app closes, or you quit, before a woken phone
  was put back to sleep, it is put to sleep then. Not after you pressed
  *Turn on*.
- **Android 14 and older:** there are no buttons. Over Wi-Fi, scrcpy switches a
  woken phone's screen off instead, and the phone goes to sleep when the last
  app closes or you quit.
- **Disconnected** when the last app closes: a switched-off screen is given back
  when the phone returns, if Phone Tray still runs. It is not put to sleep then.
- **With *Turn phone screen off* disabled:** a woken phone is not put back to
  sleep and its screen is not switched off for you.
- **With *Keep the app running* disabled:** no phone is woken or put to sleep by
  itself, and the app window may be black while the phone sleeps.

## Settings

Changes apply to the next app you open.

- **Phone**: *Keep the app running* and *Turn phone screen off* (Wi-Fi only),
  both on by default. See [The phone's screen](#the-phones-screen).
- **Layouts**: size and density of the Phone, Tablet and Desktop windows. Apps
  locked to portrait or landscape are only offered matching layouts.
- **Stream**: frame rate limit, bitrate, codec (H.264, H.265, AV1).
- **Wi-Fi**: frame rate limit, bitrate and smoothing used over Wi-Fi.
- **Audio**: forward the phone's sound (off by default; never the microphone).
- **Apps**: how many apps one phone may run at once (1–5).
- **Advanced**: window options (resizes with window, fullscreen, always on top,
  no border, picture fit, aspect ratio, system bars), clipboard sharing (off by
  default), and keyboard, mouse and game controller behaviour.
- **Updates**: *Check for updates* (on by default), the version you run,
  **Check now**, and the button to update.

## Privacy

- **Nothing stays installed on the phone.** To list apps with their icons, Phone
  Tray copies a small helper (about 6 KB) to `/data/local/tmp`, runs it and
  deletes it. Leftovers of an interrupted run are removed on a later run. The
  source is `android/CatalogHelper.java`, and `scripts/verify.sh` checks that it
  builds into the committed `assets/catalog-helper.jar` byte for byte.
- **The phone is never unlocked and its settings are never written.** No root,
  no permissions granted. Only the phone's power state changes: see
  [The phone's screen](#the-phones-screen).
- **Data stays on this computer**: settings, recently opened apps (with the
  phone's serial number) and an app-list and icon cache, in
  `~/.config/phone-tray`, `~/.local/state/phone-tray` and `~/.cache/phone-tray`
  (or your XDG folders). adb does the talking to the phone. There is no
  telemetry.
- **Network**: while *Check for updates* is on (the default), Phone Tray asks
  `api.github.com` once a day whether there is a newer release (again after an
  hour if it could not reach it), and downloads from `github.com` only when you
  choose to update. It uses the `curl` of your computer, over HTTPS only.
  GitHub sees your IP address and Phone Tray's version. Turn it off in
  Settings; **Check now** still asks when you press it.
- **Rights**: Phone Tray runs as your user, like other programs you install.
- **adb authorization** lets this computer control the phone. Allow it only on a
  computer you trust; you can revoke it on the phone in Developer options.

## Limitations

- The phone's power button may also put the apps to sleep. Wake the phone (no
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

On KDE Plasma 6.0 to 6.8, `scripts/kwin-rule.sh install|remove|status` manages
the window rule by hand. It only touches its own rule, and keeps a copy of a file
with other rules as `kwinrulesrc.before-phone-tray` before the first change.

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
