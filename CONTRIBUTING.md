# Contributing

Thank you for helping. Read [AGENTS.md](AGENTS.md) first: it has the module map
and the rules every change follows, for people and coding agents alike.

## Set up

You need Git and Docker. A Rust toolchain on the host is optional and gives a
faster loop.

```sh
git clone https://github.com/Aghabeiki/PhoneTray.git
cd PhoneTray
scripts/build-image.sh
```

You do not need a phone to build or test.

## Check

```sh
scripts/verify.sh
```

It runs the helper tests, formatting, compile, Clippy, all tests and a release
build, and checks that the committed helper, icon and third-party notices match
their sources. It runs without network access.

## Pull requests

- One change per pull request, with tests for changed behaviour.
- `scripts/verify.sh` passes.
- Say what you checked on a real phone, and which phone and Android version.

## Licence of contributions

Phone Tray is licensed under
[GPL-3.0-or-later](LICENSE). By contributing you agree that your contribution is
licensed under the same terms.
