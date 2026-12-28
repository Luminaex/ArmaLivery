//! The program was called ArmaPaint before its first release. What people made with it then must not be lost.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::local_data::FOLDER;
use crate::tasks::PROJECT_ENDING;

const FORMER_FOLDER: &str = "ArmaPaint";
/// The ending of project files.
pub const FORMER_ENDING: &str = "armapaint";

/// Makes the data folder of ArmaPaint in `root` that of ArmaLivery, unless there is one already.
///
/// It has a third name while its autosaves are renamed, so that a crash in between only means that the next start goes on.
pub fn move_data(root: &Path) -> Result<()> {
    let (former, new) = (root.join(FORMER_FOLDER), root.join(FOLDER));
    let half_way = root.join(format!("{FOLDER}.moving"));
    if former.exists() && !half_way.exists() && !new.exists() {
        fs::rename(&former, &half_way).with_context(|| {
            format!(
                "could not move {}. If ArmaPaint, as this program was called before, is open, close it",
                former.display()
            )
        })?;
    }
    if half_way.exists() {
        rename_autosaves(&half_way).with_context(|| format!("could not take over {}", half_way.display()))?;
        fs::rename(&half_way, &new)
            .with_context(|| format!("could not move {} to {}", half_way.display(), new.display()))?;
    }
    Ok(())
}

fn rename_autosaves(data: &Path) -> Result<()> {
    let autosaves = data.join("autosave");
    if !autosaves.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(&autosaves)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ending| ending == FORMER_ENDING) {
            fs::rename(&path, path.with_extension(PROJECT_ENDING))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::PathBuf;

    use super::*;
    use crate::autosave::Orphan;
    use crate::kept::Kept;
    use crate::settings::Settings;
    use crate::tasks::PROJECT;

    /// A stand-in for `%LOCALAPPDATA%` with what ArmaPaint left in it.
    fn root(test: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("armalivery_former_{test}_{}", std::process::id()));
        let former = root.join("ArmaPaint");
        fs::create_dir_all(former.join("autosave")).unwrap();
        fs::create_dir_all(former.join("brushes/tips")).unwrap();
        fs::write(former.join("settings.json"), r#"{"arma_folder":"C:/Games/Arma 3","profile":null}"#).unwrap();
        fs::write(former.join("brushes/tips/star.png"), "a tip").unwrap();
        fs::write(former.join("autosave/C_Test_F_1_2.json"), r#"{"class":"C_Test_F","name":"Test","project":null}"#)
            .unwrap();
        fs::write(former.join("autosave/C_Test_F_1_2.armapaint"), "painting").unwrap();
        root
    }

    fn has_moved(root: &Path) {
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        let new = root.join("ArmaLivery");
        assert_eq!(Kept::<Settings>::load(new.join("settings.json")).now.arma_folder, Some("C:/Games/Arma 3".into()));
        assert_eq!(fs::read(new.join("brushes/tips/star.png")).unwrap(), b"a tip");
        let (orphans, problems) = Orphan::find(PROJECT, &new.join("autosave")).unwrap();
        assert!(problems.is_empty());
        let [orphan] = &orphans[..] else { panic!("not one autosave") };
        assert_eq!(fs::read(orphan.project()).unwrap(), b"painting");
    }

    #[test]
    fn what_armapaint_kept_is_taken_over_once() {
        let root = root("once");
        move_data(&root).unwrap();
        has_moved(&root);
        move_data(&root).unwrap();
        has_moved(&root);
        // a folder that the old program makes later does not replace the new one
        fs::create_dir(root.join("ArmaPaint")).unwrap();
        move_data(&root).unwrap();
        assert!(root.join("ArmaPaint").exists() && root.join("ArmaLivery/settings.json").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_move_that_was_cut_short_goes_on() {
        let root = root("half");
        fs::rename(root.join("ArmaPaint"), root.join("ArmaLivery.moving")).unwrap();
        move_data(&root).unwrap();
        has_moved(&root);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_moves_while_the_old_program_is_open() {
        let root = root("open");
        let held = File::open(root.join("ArmaPaint/autosave/C_Test_F_1_2.json")).unwrap();
        assert!(format!("{:#}", move_data(&root).unwrap_err()).contains("close it"));
        assert!(root.join("ArmaPaint/autosave/C_Test_F_1_2.armapaint").exists());
        drop(held);
        move_data(&root).unwrap();
        has_moved(&root);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nothing_happens_where_there_was_no_armapaint() {
        let root = std::env::temp_dir().join(format!("armalivery_former_none_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        move_data(&root).unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(&root).unwrap();
    }
}
