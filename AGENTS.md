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
| `src/coordinator/screen.rs` | Waking, screen off, and giving the phone back |
| `src/phone.rs`, `src/phone/catalog.rs` | adb arguments and output parsing; the app list |
| `src/catalog_transport.rs` | Copies the helper to the phone and runs it |
| `src/stream.rs`, `src/stream/` | scrcpy arguments, processes, sessions |
| `src/pairing.rs` | Wi-Fi pairing: QR text, mDNS, address checks |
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
5. **The phone's screen is switched off over Wi-Fi only, and given back.** Over
   USB the phone is at hand. A failed give-back is retried a limited number of
   times; do not add a path that forgets one.
   Tests in `tests/coordinator.rs`: `usb_phone_never_gets_its_screen_switched_off`,
   `moving_to_usb_gives_the_screen_back`,
   `quit_between_the_two_switch_offs_gives_the_screen_back`,
   `a_give_back_that_failed_offline_is_retried_on_reconnect_without_sleep`,
   `a_give_back_that_keeps_failing_is_not_retried_forever`.
6. **One state record and one lock per phone** (`Phone` in
   `src/coordinator/screen.rs`), keyed by `Device::phone_key`, so USB and Wi-Fi
   are one phone and a later command cannot overtake an earlier one.
   Tests: `screen_state_is_per_phone_and_commands_use_the_connection`,
   `a_reopen_during_a_slow_sleep_wakes_after_it_and_sleeps_again_on_close`,
   `quit_during_a_slow_sleep_gives_the_screen_back_after_it`,
   `merging_two_records_keeps_the_newer_task_and_loses_nothing`.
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

## Testing without a phone

`tests/support/fake_tool.rs` is built as `fake-phone-tool`; a test links it into
a scratch folder as both `adb` and `scrcpy` (`Fixture` in `tests/coordinator.rs`). Files next to it script the answers: `devices`, `user`,
`catalog`, `<action>.fail`, `<action>.delay`. Every call is logged to `calls`.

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
