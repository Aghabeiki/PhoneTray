# Phone Tray: rules for people and coding agents

Phone Tray is a Linux tray app (Rust, iced) that lists a connected Android
phone's apps and opens each in its own scrcpy window. It runs the host's `adb`
and `scrcpy` and ships as a standalone binary with an install script.

## Module map

| Path | What is there |
| --- | --- |
| `src/main.rs` | Start-up: single instance, tool check, coordinator, UI, shutdown |
| `src/startup.rs` | The single-instance lock and the check for adb and scrcpy |
| `src/app/`, `src/ui.rs` | The window: views, messages, styles, drawn symbols |
| `src/missing.rs`, `src/tray.rs` | The "tools missing" window; the tray item |
| `src/coordinator/` | The one owner of runtime state and of all device work |
| `src/coordinator/screen.rs` | Waking, sleep, screen off, and giving the phone back |
| `src/phone.rs`, `src/phone/catalog.rs` | adb arguments and output parsing; the app list |
| `src/catalog_transport.rs` | Copies the helper to the phone and runs it |
| `src/stream.rs`, `src/stream/` | scrcpy arguments, processes, sessions |
| `src/pairing.rs` | Wi-Fi pairing: QR text, mDNS, address checks |
| `src/update/` | Releases: versions, GitHub's answer, SHA-256, archive checks, install hand-off |
| `src/coordinator/update_flow.rs` | When to check; download, verify and stop for an install |
| `src/process_group.rs` | The only place processes are created |
| `src/model.rs`, `src/settings.rs` | Shared types and limits; validation |
| `src/storage.rs`, `src/storage/` | Settings, history, app-list and icon cache files |
| `src/icons.rs` | Prepares app icons: PNG checks and the round mask |
| `src/picker.rs`, `src/picker/`, `src/lifecycle.rs` | Pure view and window logic |
| `android/CatalogHelper.java` | Runs on the phone and prints the app list |
| `scripts/install.sh` | Installs, removes, and moves a Flatpak install over |
| `tests/support/fake_tool.rs` | Stands in for adb and scrcpy in tests |

## Commands

Quick loop on the host (needs a Rust toolchain and the packages the `Dockerfile`
installs):

```sh
cargo test --locked --all-targets
cargo fmt
cargo run --locked --bin phone-tray   # needs adb and scrcpy installed
```

The full gate, which every change must pass:

```sh
scripts/build-image.sh      # once, needs network
scripts/verify.sh           # offline, in the image
```

The image has Rust 1.85.1; where a newer host Clippy differs, the gate decides.

`scripts/build-release.sh` builds the release folder and archive, which
`scripts/install.sh` installs. After changing dependencies or the toolchain run
`scripts/build-image.sh` (the image holds both), then `scripts/build-notices.sh`;
after `android/CatalogHelper.java`, `scripts/build-helper.sh`; after
`tools/gen_tray_icon.rs`, `scripts/build-icon.sh`.

## Hard rules

Each rule says why, and what enforces it.

1. **`Command::new` only in `src/process_group.rs`.** Every child gets its own
   process group and confirmed cleanup.
   Test: `safety_static::process_spawning_only_in_authorized_modules`.
2. **No host shell, no shell strings.** Arguments are passed one by one. `adb
   shell` joins them on the phone, so put only constants and validated values
   there (`is_valid_serial`, `is_valid_package`).
   Test: `safety_static::no_shell_invocation_in_src` rejects shell literals in
   `src/`; what reaches `adb shell` is kept in review.
3. **Never pass the scrcpy flags in `PROHIBITED_SCRCPY_FLAGS`** (`src/model.rs`):
   they leave things behind on the phone, change its power or USB behaviour,
   record, or take the microphone.
   Tests: `safety_static::prohibited_flags_only_in_model`,
   `scrcpy_argv::never_prohibited_always_required`.
4. **The phone is never unlocked and its settings are never written.** No root,
   no permission grants. Power state is all that changes (wake, sleep, screen).
   Test: `safety_static::no_security_operations`.
5. **Phone Tray puts a phone to sleep by itself only if it woke it**, and no
   on/off command is sent that is not needed.
   - An awake phone, perhaps in somebody's hand, gets no on/off command when
     apps open or close, or at Quit.
   - A wake counts (`Hold::woke`) if the launch read the phone as asleep. It
     stops counting once a sleep was sent (even a failed one), the phone was
     read as asleep, an app started while nothing darkens the phone or will
     (USB, setting off), its pending check was cancelled by a move to USB, or
     "Turn on" was pressed. While it counts, close or Quit sends one sleep.
   - The phone is darkened over Wi-Fi only, once per opened app; over USB it is
     at hand. It is put to sleep (`KEYCODE_SLEEP`: it locks, the app runs on)
     only when a fresh answer shows its screen awake and another power group
     awake, and every running app was started with `--keep-active` (sleep
     without it was not measured). Otherwise one `power-off`.
   - "Turn off" darkens any phone the same way.
   - Android 14 and older: scrcpy's `--turn-screen-off`, only while our wake
     counts.
   - Sleep leaves nothing owed; a `power-off` is given back. A failed give-back
     is retried a limited number of times; do not add a path that forgets one,
     or that sends a second automatic switch-off. A confirmed `power-reset` is
     not repeated until another `power-off` (`Phone::given_back`).

   Tests in `tests/coordinator.rs`: `an_awake_phone_gets_no_command_at_all`,
   `a_woken_phone_gets_one_sleep_and_nothing_else`,
   `an_unreadable_answer_before_the_launch_is_not_a_wake_of_ours`,
   `an_unreadable_phone_is_never_put_to_sleep_after_start`,
   `without_an_automatic_check_the_phone_follows_its_own_timeout`,
   `a_sleep_already_sent_at_close_is_not_repeated_after_a_reopen`,
   `one_app_without_keep_active_means_no_sleep`,
   `older_android_darkens_only_a_phone_the_launch_woke`,
   `nothing_is_sent_late_after_close_loss_usb_or_quit`,
   `a_phone_that_slept_since_we_woke_it_is_left_to_its_user`,
   `usb_phone_never_gets_its_screen_switched_off`,
   `moving_to_usb_gives_the_screen_back`,
   `quit_after_the_switch_off_gives_the_screen_back`,
   `a_give_back_that_failed_offline_is_retried_on_reconnect_without_sleep`,
   `a_give_back_that_keeps_failing_is_not_retried_forever`,
   `turn_on_pressed_again_while_it_runs_gives_the_screen_back_once`.
6. **One state record and one lock per phone** (`Phone` in
   `src/coordinator/screen.rs`), keyed by `Device::phone_key`, so USB and Wi-Fi
   are one phone and a later command cannot overtake an earlier one.
   Tests: `screen_state_is_per_phone_and_commands_use_the_connection`,
   `a_reopen_during_a_slow_sleep_wakes_after_it_and_sleeps_again_on_close`,
   `quit_during_a_slow_sleep_gives_the_screen_back_after_it`,
   `merging_two_records_keeps_the_newer_task_and_loses_nothing`.
   The phone's screen can sleep while apps run: every display group has its
   own wakefulness, and `--keep-active` keeps only the app's awake. In
   `dumpsys power` the first `mWakefulness=` line is "any group awake"; the
   block `groupId: 0` is the phone (`parse_asleep`).
7. **adb is quiet when the window is closed.** With nothing running, no `shell`
   or `push`, and devices are listed every 15 seconds. A newly arrived phone's
   apps are loaded once.
   Tests: `closed_and_idle_runs_nothing_on_the_phone_and_lists_devices_rarely`,
   `a_phone_arriving_while_closed_is_loaded_once_and_then_left_alone`.
8. **Settings files stay compatible**, or an update would replace a user's
   settings with the defaults. Never rename or remove a key. A new key is
   optional with a default (`ConfigFile` in `src/storage/settings_store.rs`).
   A file with an unknown key is rejected.
   Tests: `settings_store::compatibility::previous_version_file_loads_unchanged`,
   `settings_store::compatibility::same_rejection_rules`.
9. **The library has no UI code.** iced is used only by `src/app/`, `src/ui.rs`,
   `src/missing.rs` and `src/main.rs`, so behaviour is testable without a
   display. No test enforces this; keep it in review.
10. **Informative text has a contrast of at least 4.5:1.** Add each new style to
    `pairs()` in `src/ui.rs`.
    Test: `ui::tests::every_informative_text_reaches_4_5_to_1`.
11. **Symbols such as the cross and the check mark are drawn**
    (`src/app/glyph.rs`), not typed: a font may not have them. The test
    `glyphs_have_visible_strokes_on_a_clear_ground` covers the drawing only.
12. **Text from the phone is untrusted**: control or direction characters can
    disguise it, and unbounded output can exhaust memory. Sanitize it before
    showing it (`sanitize_display_text`), and keep parsers bounded.
    Tests: `sanitize_strips_control_and_truncates_unicode`,
    `lines_are_sanitized_and_bounded`, `total_bytes_limit`, `too_many_apps`.
    That each new display goes through it is kept in review.
13. **One instance.** `main` takes the lock before the coordinator starts, or two
    instances could drive one phone.
    Test: `safety_static::main_takes_singleton_lock_before_coordinator`.
14. **Dependencies and features change only on purpose**, pinned with `=`, with
    `Cargo.lock` in the same commit and `THIRD-PARTY-LICENSES` regenerated.
    `scripts/verify.sh` builds with `--locked` and rejects stale notices.
15. **Never edit `assets/catalog-helper.jar` or `assets/phone-tray.png` by
    hand.** Their scripts rebuild them; `scripts/verify.sh` compares bytes.
16. **Keep the app id `io.gitlab.amin_aghabeiki.PhoneTray`.** Installed
    settings, the KDE window rule and autostart depend on it. Kept in review.

17. **Nothing is installed or downloaded unasked.** A check only tells. An
    install starts from "Update", and only for the release installer's own copy.
    Tests: `updates::a_check_only_tells_and_tells_once`,
    `updates::an_unmanaged_install_only_opens_the_release_page`.
18. **A download is checked before anything in it runs**: HTTPS only, addresses
    under this repository on GitHub, the archive's `.sha256`, a `tar` listing of
    plain files in one folder, and `SHA256SUMS` of the unpacked files, hashed in
    Rust (`src/update/sha256.rs`). `install.sh` is run directly, with no shell of
    ours, only after a confirmed shutdown (phones given back) and after the lock
    is free. The checksums come from the same release, so they prove integrity,
    not authorship.
    Tests: `update::tests::download_addresses_elsewhere_are_not_used`,
    `update::verify::tests`, `updates::a_bad_download_is_cleared_away_and_reported`,
    `updates::one_click_gives_the_phone_back_then_installs_and_restarts`.

## Testing without a phone

`tests/support/fake_tool.rs` is built as `fake-phone-tool`; a test links it into
a scratch folder as both `adb` and `scrcpy` (`Fixture` in
`tests/coordinator.rs`). Every call is logged to `calls`. Files next to it
script the answers:

- `devices`, `user`, `catalog`: what those calls print.
- `<action>.fail`, `<action>.fail_once`, `<action>.delay` (ms): a call fails
  every time, fails once, or is slow.
- `hwid.<connection>`: the phone behind a connection, so USB and Wi-Fi can be
  one phone.
- `group0.<phone>`: `asleep` or `awake`, the phone's own screen. Wake and sleep
  write it.
- `appgroup.none`, `appgroup.delay` (ms): the app's power group never appears,
  or appears late.
- `power`, `power.<connection>`: a fixed answer to the power question, until
  a wake or sleep.
- `panel.stubborn`: `power-off` leaves the screen on.

Linked as `curl`, `xdg-open` or `notify-send` it logs to `updates`; `curl`
answers a URL with the file `web.<last part of it>` (`<name>.fail` and
`<name>.delay` work too). See `tests/coordinator/updates.rs`. No test reaches
the network: the default `Fixture` has no updater.

Tests must never touch a real phone, KWin or `~/.config`. Use scratch folders
(`tests/support/scratch.rs`) and pass paths in. For the KDE script, set a
scratch `XDG_CONFIG_HOME` and `PHONE_TRAY_NO_RECONFIGURE=1`.

## Changing things

- Fix a bug test first: write the test, see it fail, then fix.
- Make small commits that each build and pass Clippy.
- Commit messages: `type: what changes for the user or the code`, with `feat`,
  `fix`, `test`, `refactor`, `build`, `docs`, `style` or `chore`.
- Comments say why, not what.

## Needs a check on a real phone

The tests use a fake adb and scrcpy. Say in the pull request what you checked by
hand when you change: scrcpy arguments; waking, screen or sleep behaviour; Wi-Fi
pairing; the helper that runs on the phone; the tray or window behaviour on a
real desktop.
