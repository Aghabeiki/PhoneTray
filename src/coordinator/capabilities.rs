use super::{
    tool::{output, Tool},
    About, Coordinator, Programs,
};
use crate::{model::*, process_group::CleanupTracker};
use std::collections::BTreeSet;

impl Coordinator {
    pub(super) fn on_capabilities(&mut self, result: Result<BTreeSet<String>, String>) {
        self.view.ready = result.is_ok();
        match result {
            Ok(flags) => {
                self.scrcpy_flags = flags;
                self.view.status.clear();
            }
            Err(error) => {
                self.view.status.clear();
                self.view.report(About::Startup, error);
            }
        }
    }
}

pub(super) async fn capabilities(
    programs: &Programs,
    cleanup: &CleanupTracker,
    cancel: CancelRx,
) -> Result<std::collections::BTreeSet<String>, String> {
    output(
        &Tool::new(&programs.adb, cleanup),
        vec!["version".into()],
        cancel.clone(),
    )
    .await
    .map_err(|_| cannot_run("adb"))?;
    let help = output(
        &Tool::new(&programs.scrcpy, cleanup),
        vec!["--help".into()],
        cancel,
    )
    .await
    .map_err(|_| cannot_run("scrcpy"))?;
    let flags = scrcpy_help_flags(&help);
    for &flag in SCRCPY_CAPABILITY_FLAGS {
        if !flags.contains(flag) {
            return Err(format!(
                "This scrcpy is too old (it has no {flag}). Update scrcpy, then restart Phone Tray."
            ));
        }
    }
    if !programs.helper.is_file() {
        return Err(
            "A Phone Tray file is missing, so apps can't be listed. Reinstall Phone Tray.".into(),
        );
    }
    Ok(flags)
}

fn cannot_run(tool: &str) -> String {
    format!("Could not run {tool}. Check that it is installed, then restart Phone Tray.")
}

/// Every long option name in `scrcpy --help` text (`--max-fps=value` and
/// `-x, --flex-display` both yield the bare `--name`).
pub fn scrcpy_help_flags(help: &str) -> std::collections::BTreeSet<String> {
    help.split_whitespace()
        .filter_map(|word| {
            let token = word
                .trim_end_matches([',', '.', ')', '\''])
                .split('=')
                .next()?
                .trim_end_matches('[');
            (token.len() > 2
                && token.starts_with("--")
                && token[2..]
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
            .then(|| token.to_owned())
        })
        .collect()
}
