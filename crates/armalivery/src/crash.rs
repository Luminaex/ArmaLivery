//! What is left of a crash: a file for a bug report, and a word to the user.

use std::fs;
use std::panic::{self, PanicHookInfo};
use std::path::PathBuf;
use std::thread;

use crate::log;

pub const FILE: &str = "crash.txt";

/// Writes every panic to a file in `folder`. The graphics library ends the program with one too when the graphics card is
/// lost or its memory is full.
pub fn report_to(folder: PathBuf) {
    let before = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        before(info);
        let path = folder.join(FILE);
        let written = fs::create_dir_all(&folder).and_then(|()| fs::write(&path, describe(info)));
        // other threads only do work that the window can go on without
        if thread::current().name() != Some("main") {
            return;
        }
        let _ = log::write_crash(&folder, &info.to_string()); // the file above is what matters
        let place = match written {
            Ok(()) => format!("What went wrong is in {}. The next start offers to report it.", path.display()),
            Err(_) => describe(info),
        };
        let text = format!(
            "ArmaLivery has to close. Unsaved painting was copied in the background and is offered when you start it \
             again.\n\n{place}"
        );
        // on a thread of its own: the window's must not handle anything more
        let dialog = thread::spawn(move || {
            let dialog = rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("ArmaLivery");
            dialog.set_description(text).show()
        });
        let _ = dialog.join();
    }));
}

fn describe(info: &PanicHookInfo<'_>) -> String {
    format!("ArmaLivery {}\n{info}\n", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_leaves_a_file() {
        let folder = std::env::temp_dir().join(format!("armalivery_crash_{}", std::process::id()));
        report_to(folder.clone());
        assert!(thread::spawn(|| panic!("the brush broke")).join().is_err());
        drop(panic::take_hook());
        let text = fs::read_to_string(folder.join(FILE)).unwrap();
        assert!(
            text.contains(env!("CARGO_PKG_VERSION")) && text.contains("the brush broke") && text.contains("crash.rs")
        );
        fs::remove_dir_all(&folder).unwrap();
    }
}
