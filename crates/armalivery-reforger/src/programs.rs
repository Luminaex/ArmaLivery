//! Runs the game and Workbench, the main program of Arma Reforger Tools, for what this program cannot do itself: packing a
//! mod, trying it and publishing it.

use std::ffi::OsString;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use paint_ui::local_files;
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use crate::export::{Exported, PROJECT_FILE};
use crate::identity::Version;
use crate::steam;

const WORKBENCH: &str = "ArmaReforgerWorkbenchSteamDiag.exe";
/// The game that takes mods from a folder.
const GAME: &str = "ArmaReforgerSteamDiag.exe";
const GAMES: [&str; 3] = [GAME, "ArmaReforgerSteam.exe", "ArmaReforger_BE.exe"];
/// Between two looks at a program that is waited for.
const PAUSE: Duration = Duration::from_millis(200);
/// A game that cannot start has closed again by then.
const STARTING: Duration = Duration::from_secs(5);

/// What Workbench's log says once it is done.
const PACKED: &str = "Packaging project successful";
const PUBLISHED: &str = "Publishing successful";
const UPLOADING: &str = "Uploading status: ";
/// Where the errors about its own closing begin.
const CLOSING: &str = "==== Resource leaks";
/// What looks like an error in every run.
const HARMLESS: [&str; 2] = ["RequestCurrentStats failed", "failed to provide some output"];
/// Of the errors in a log, the last ones are told.
const ERRORS: usize = 3;

/// What long work says of itself while the window waits for it, and whether it is to stop.
#[derive(Clone, Default)]
pub struct Progress(Arc<(Mutex<String>, AtomicBool)>);

impl Progress {
    pub fn step(&self) -> String {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn stop(&self) {
        self.0.1.store(true, Ordering::Relaxed);
    }

    /// Goes on to the next step, unless the user stopped it.
    pub fn go_on(&self, step: &str) -> Result<()> {
        ensure!(!self.0.1.load(Ordering::Relaxed), "you stopped it");
        step.clone_into(&mut self.0.0.lock().unwrap_or_else(PoisonError::into_inner));
        Ok(())
    }
}

pub struct Programs {
    game: PathBuf,
    /// The folder of Workbench.
    workbench: PathBuf,
}

impl Programs {
    pub fn find() -> Result<Self> {
        let programs = Self { game: steam::find_game()?, workbench: steam::find_tools()?.join("Workbench") };
        for program in [programs.game.join(GAME), programs.workbench.join(WORKBENCH)] {
            ensure!(program.exists(), "{} is missing: let Steam verify the files", program.display());
        }
        Ok(programs)
    }

    /// Packs an exported mod into a folder that has its name, within `packed`. `logs`: a folder that is emptied.
    pub fn pack(&self, exported: &Exported, packed: &Path, logs: &Path, progress: &Progress) -> Result<()> {
        let folder = packed.join(&exported.id);
        // Workbench only creates the last folder itself
        fs::create_dir_all(&folder).with_context(|| format!("could not create {}", folder.display()))?;
        let mut arguments = self.project(&exported.folder)?;
        arguments.extend(["-packAddon".into(), "-packAddonDir".into(), folder.clone().into()]);
        let log = self.run_workbench(arguments, logs, progress)?;
        check(&log, PACKED, logs)?;
        let is_there = folder.join("data.pak").exists() && folder.join(PROJECT_FILE).exists();
        ensure!(is_there, "Workbench says that it packed the mod, but it is not in {}", folder.display());
        Ok(())
    }

    /// Puts a new version of a mod that is on the Workshop already there. `folder`: is emptied.
    pub fn publish(
        &self,
        exported: &Exported,
        version: Version,
        notes: &str,
        folder: &Path,
        progress: &Progress,
    ) -> Result<()> {
        remove(folder)?;
        let (packed, file, logs) = (folder.join(&exported.id), folder.join("changes.txt"), folder.join("log"));
        fs::create_dir_all(&packed).with_context(|| format!("could not create {}", packed.display()))?;
        local_files::write(&file, notes.as_bytes())?;
        let mut arguments = self.project(&exported.folder)?;
        arguments.extend(publishing(&packed, version, &file));
        let log = self.run_workbench(arguments, &logs, progress)?;
        check(&log, PUBLISHED, &logs)
    }

    /// Opens an exported mod in Workbench, for the user.
    pub fn open(&self, exported: &Exported) -> Result<()> {
        let mut arguments = vec!["-addonsDir".into(), self.addon_folders(&exported.folder)?];
        arguments.extend(["-gproj".into(), exported.folder.join(PROJECT_FILE).into()]);
        arguments.extend(["-wbModule=ResourceManager".into(), "-run".into()]);
        start(&self.workbench, WORKBENCH, &arguments).map(drop)
    }

    /// Starts the game with a packed mod and nothing else.
    pub fn play(&self, id: &str, packed: &Path, profile: &Path, progress: &Progress) -> Result<()> {
        let mut game = start(&self.game, GAME, &playing(id, packed, profile)?)?;
        let started = Instant::now();
        while started.elapsed() < STARTING {
            if let Some(status) = game.try_wait()? {
                bail!("the game closed at once ({status}). Its logs are in {}", profile.join("logs").display());
            }
            if progress.go_on("Starting the game").is_err() {
                break; // it is the user's now, to be closed as any game
            }
            std::thread::sleep(PAUSE);
        }
        Ok(())
    }

    /// The start of every order to Workbench that needs nobody in front of it.
    fn project(&self, folder: &Path) -> Result<Vec<OsString>> {
        let project = folder.join(PROJECT_FILE);
        let mut arguments = vec!["-addonsDir".into(), self.addon_folders(folder)?, "-gproj".into(), project.into()];
        arguments.extend(["-noThrow", "-wbModule=ResourceManager", "-exitAfterInit"].map(OsString::from));
        Ok(arguments)
    }

    /// Where Workbench looks for addons: it does not know the game's by itself.
    fn addon_folders(&self, mod_folder: &Path) -> Result<OsString> {
        let parent = mod_folder.parent().context("the mod is in no folder")?;
        folders(&[&self.game.join("addons"), parent])
    }

    /// Returns its log once it has closed.
    fn run_workbench(&self, mut arguments: Vec<OsString>, logs: &Path, progress: &Progress) -> Result<String> {
        remove(logs)?;
        arguments.extend(["-logsDir".into(), logs.into()]);
        let mut workbench = start(&self.workbench, WORKBENCH, &arguments)?;
        let log = logs.join("console.log");
        let step = progress.step();
        let status = loop {
            if let Some(status) = workbench.try_wait()? {
                break status;
            }
            // only to be shown: whether the log can be read matters once it is complete
            let text = fs::read(&log).map(|text| String::from_utf8_lossy(&text).into_owned()).unwrap_or_default();
            let step = uploaded(&text).map_or_else(|| step.clone(), |part| format!("{step}: {part} uploaded"));
            if let Err(stopped) = progress.go_on(&step) {
                workbench.kill()?;
                workbench.wait()?;
                return Err(stopped);
            }
            std::thread::sleep(PAUSE);
        };
        let text = fs::read(&log).with_context(|| format!("Workbench left no log in {} ({status})", logs.display()))?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }
}

/// Workbench has a project for itself, and two at once would write to the same files.
pub fn check_workbench_is_closed() -> Result<()> {
    ensure!(!is_running(&[WORKBENCH])?, "Workbench is open. Save what you have in it, close it and try again");
    Ok(())
}

/// A running game keeps the files of its mods open.
pub fn check_game_is_closed() -> Result<()> {
    ensure!(!is_running(&GAMES)?, "Arma Reforger is running. Close it and try again");
    Ok(())
}

/// Deletes a folder of this program's own.
pub fn remove(folder: &Path) -> Result<()> {
    if folder.exists() {
        fs::remove_dir_all(folder).with_context(|| format!("could not empty {}", folder.display()))?;
    }
    Ok(())
}

fn publishing(packed: &Path, version: Version, notes: &Path) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec!["-publishAddon".into(), "-publishAddonDir".into(), packed.into()];
    arguments.extend(["-publishAddonVersion".into(), version.to_string().into()]);
    arguments.extend(["-publishAddonChangeNoteFile".into(), notes.into()]);
    arguments
}

fn playing(id: &str, packed: &Path, profile: &Path) -> Result<Vec<OsString>> {
    let mut arguments = vec!["-profile".into(), profile.into(), "-addonsDir".into(), folders(&[packed])?];
    arguments.extend(["-addons".into(), id.into(), "-window".into()]);
    Ok(arguments)
}

/// Folders as one argument.
fn folders(folders: &[&Path]) -> Result<OsString> {
    let mut list = OsString::new();
    for folder in folders {
        let is_plain = !folder.to_string_lossy().contains(',');
        ensure!(is_plain, "Arma Reforger cannot read folders with a comma in their name: {}", folder.display());
        if !list.is_empty() {
            list.push(",");
        }
        list.push(folder);
    }
    Ok(list)
}

/// Starts a program in its own folder.
fn start(folder: &Path, program: &str, arguments: &[OsString]) -> Result<Child> {
    let mut command = Command::new(folder.join(program));
    command.args(arguments).current_dir(folder);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().with_context(|| format!("could not start {program}"))
}

/// An error with what the log says of it, unless the log has the text that means success.
fn check(log: &str, success: &str, logs: &Path) -> Result<()> {
    if log.contains(success) {
        return Ok(());
    }
    let is_error = |line: &&str| {
        let is_marked = ["(E)", "Exiting", "Publish Addon:", "ailed"].iter().any(|mark| line.contains(mark));
        is_marked && !HARMLESS.iter().any(|harmless| line.contains(harmless))
    };
    let text = |line| str::split_once(line, ": ").map_or(line, |(_, text)| text);
    let errors: Vec<_> = log.lines().take_while(|line| !line.contains(CLOSING)).filter(is_error).map(text).collect();
    let errors = errors[errors.len().saturating_sub(ERRORS)..].join(". ");
    let errors = if errors.is_empty() { "it did not say why" } else { &errors };
    bail!("Workbench did not do it: {errors}. Its log is in {}", logs.display())
}

/// How much of a mod is on the Workshop so far, as `42%`.
fn uploaded(log: &str) -> Option<&str> {
    log.rsplit_once(UPLOADING)?.1.lines().next()
}

fn is_running(programs: &[&str]) -> Result<bool> {
    let failed = || std::io::Error::last_os_error();
    // SAFETY: takes no pointers
    let list = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if list == INVALID_HANDLE_VALUE {
        return Err(failed()).context("Windows did not say what is running");
    }
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: the list is open, and the entry says how large it is
    let mut is_there = unsafe { Process32FirstW(list, &mut entry) } != 0;
    let mut found = false;
    while is_there && !found {
        let name = entry.szExeFile.split(|&letter| letter == 0).next().unwrap_or_default();
        let name = String::from_utf16_lossy(name);
        found = programs.iter().any(|program| program.eq_ignore_ascii_case(&name));
        // SAFETY: as above
        is_there = unsafe { Process32NextW(list, &mut entry) } != 0;
    }
    // SAFETY: it was opened above, and is not used any more
    unsafe { CloseHandle(list) };
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(arguments: &[OsString]) -> Vec<&str> {
        arguments.iter().map(|argument| argument.to_str().unwrap()).collect()
    }

    #[test]
    fn programs_are_told_what_their_manual_says() {
        let programs = Programs { game: r"C:\Arma Reforger".into(), workbench: r"C:\Tools".into() };
        let project = programs.project(Path::new(r"D:\My addons\Uaz")).unwrap();
        let wanted = [
            "-addonsDir",
            r"C:\Arma Reforger\addons,D:\My addons",
            "-gproj",
            r"D:\My addons\Uaz\addon.gproj",
            "-noThrow",
            "-wbModule=ResourceManager",
            "-exitAfterInit",
        ];
        assert_eq!(text(&project), wanted);
        assert!(programs.project(Path::new(r"D:\a, b\Uaz")).is_err(), "a comma parts two folders");

        let publishing = publishing(Path::new(r"D:\p\Uaz"), Version::FIRST.next(), Path::new(r"D:\p\changes.txt"));
        let wanted = [
            "-publishAddon",
            "-publishAddonDir",
            r"D:\p\Uaz",
            "-publishAddonVersion",
            "1.0.1",
            "-publishAddonChangeNoteFile",
            r"D:\p\changes.txt",
        ];
        assert_eq!(text(&publishing), wanted);

        let playing = playing("Uaz", Path::new(r"D:\packed"), Path::new(r"D:\game")).unwrap();
        let wanted = ["-profile", r"D:\game", "-addonsDir", r"D:\packed", "-addons", "Uaz", "-window"];
        assert_eq!(text(&playing), wanted);
    }

    #[test]
    fn a_log_says_whether_it_worked_and_why_not() {
        let logs = Path::new("logs");
        let end = "\n1 RESOURCES (E): ==== Resource leaks ====\n1 RESOURCES (E): UI/default.edds   1\n";
        let noise = "1  PLATFORM  (E): Steamworks: RequestCurrentStats failed\n\
                     1 RENDER : Adapter 1 (Graphics) failed to provide some output\n";
        check(&format!("{noise}2  RESOURCES    : {PACKED}{end}"), PACKED, logs).unwrap();
        let error = |log: &str| check(log, PACKED, logs).unwrap_err().to_string();
        let bad = format!("{noise}1   ENGINE    (E): Game addon '58D0' not found\n2 INIT : Workbench startup{end}");
        assert_eq!(error(&bad), "Workbench did not do it: Game addon '58D0' not found. Its log is in logs");
        assert!(error(&format!("{noise}{end}")).contains("it did not say why"));
        let offline = "1 DEFAULT      : Publish Addon: Backend authentication timeout!";
        assert!(error(offline).contains("Publish Addon: Backend authentication timeout!"));
    }

    #[test]
    fn the_last_line_on_an_upload_counts() {
        assert_eq!(uploaded("nothing yet"), None);
        let log = "1 DEFAULT : Uploading status: 4%\n2 DEFAULT : Uploading status: 42%\n3 DEFAULT : else";
        assert_eq!(uploaded(log), Some("42%"));
    }

    #[test]
    fn running_programs_are_found_by_name() {
        let own = std::env::current_exe().unwrap();
        let own = own.file_name().unwrap().to_str().unwrap().to_uppercase();
        assert!(is_running(&["no such program.exe", &own]).unwrap());
        assert!(!is_running(&["no such program.exe"]).unwrap());
    }

    #[test]
    fn stopped_work_does_not_go_on() {
        let progress = Progress::default();
        progress.go_on("one").unwrap();
        progress.clone().stop();
        assert!(progress.go_on("two").is_err());
        assert_eq!(progress.step(), "one");
    }
}
