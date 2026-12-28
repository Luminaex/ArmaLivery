//! Problem reports: one zip with what helps to find a bug and nothing that says who sent it. The user attaches it to an
//! issue on GitHub; the program does not send it.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use eframe::egui::{self, CollapsingHeader, Id, Modal, RichText, ScrollArea};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::gpu::Gpu;
use crate::local_data::Places;
use crate::local_files;
use crate::{crash, log};

const FILE: &str = "ArmaLivery_report.zip";
/// GitHub's page for a new issue, with the form for bugs.
const PAGE: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues/new?template=bug_report.yml");

const USER: &str = "<user>";
const COMPUTER: &str = "<computer>";
const PROFILE: &str = "<profile>";
/// Whatever is in a folder of this name is called after a person.
const FOLDERS_OF_NAMES: [(&str, &str); 2] = [("users", USER), ("arma 3 - other profiles", PROFILE)];
/// Shorter names are only taken out where they are a word of their own, as they are a part of many words.
const LONG_ENOUGH: usize = 4;

/// Takes names of people and computers out of texts.
struct Scrubber {
    /// In small letters, the longest first, with what is put in their place.
    names: Vec<(Vec<char>, &'static str)>,
}

impl Scrubber {
    fn new(names: impl IntoIterator<Item = (String, &'static str)>) -> Self {
        let names = names.into_iter().map(|(name, instead)| (name.trim().chars().map(small).collect(), instead));
        // a single letter would be found in every path, as its drive
        let mut names: Vec<(Vec<char>, _)> = names.filter(|(name, _): &(Vec<char>, _)| name.len() > 1).collect();
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        Self { names }
    }

    /// For the names of this user, this computer and the Arma 3 profiles.
    fn of_user(places: &Places) -> Self {
        let variable = |name| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned());
        let home = variable("USERPROFILE").map(PathBuf::from);
        let home = home.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
        let user = [variable("USERNAME"), home].into_iter().flatten().map(|name| (name, USER));
        let computer = [variable("COMPUTERNAME"), variable("USERDOMAIN")].into_iter().flatten();
        // without any profile there is no name to take out
        let profiles = places.profiles().unwrap_or_default().into_iter().filter(|profile| !profile.is_default());
        let profiles = profiles.flat_map(|profile| [decoded(&profile.name), profile.name]);
        Self::new(user.chain(computer.map(|name| (name, COMPUTER))).chain(profiles.map(|name| (name, PROFILE))))
    }

    fn scrub(&self, text: &str) -> String {
        let text: Vec<char> = text.chars().collect();
        let (mut out, mut at) = (String::new(), 0);
        while let Some(&next) = text.get(at) {
            if let Some((end, instead)) = named_by_folder(&text, at).or_else(|| self.name_at(&text, at)) {
                out.push_str(instead);
                at = end;
            } else {
                out.push(next);
                at += 1;
            }
        }
        out
    }

    /// The end of the name that begins here, and what to put in its place.
    fn name_at(&self, text: &[char], at: usize) -> Option<(usize, &'static str)> {
        let found = self.names.iter().find(|(name, _)| {
            let end = at + name.len();
            let is_same = text.get(at..end).is_some_and(|part| part.iter().zip(name).all(|(a, b)| small(*a) == *b));
            let is_letter = |at: usize| text.get(at).is_some_and(|c| c.is_alphanumeric());
            is_same && (name.len() >= LONG_ENOUGH || !(is_letter(end) || at > 0 && is_letter(at - 1)))
        });
        found.map(|(name, instead)| (at + name.len(), *instead))
    }
}

/// As [`Scrubber::name_at`], for what is a name because of where it is in a path, whoever it belongs to.
fn named_by_folder(text: &[char], at: usize) -> Option<(usize, &'static str)> {
    let is_slash = |c: &char| matches!(c, '\\' | '/');
    let length = text[at..].iter().take_while(|c| !is_slash(c) && !"\"'<>|:*?\r\n".contains(**c)).count();
    // more than one where the path is written within quotes
    let slashes = text[..at].iter().rev().take_while(|c| is_slash(c)).count();
    if length == 0 || slashes == 0 {
        return None;
    }
    let before = &text[..at - slashes];
    let instead = FOLDERS_OF_NAMES.into_iter().find(|(folder, _)| {
        let start = before.len().checked_sub(folder.chars().count());
        start.is_some_and(|start| {
            before[start..].iter().map(|c| small(*c)).eq(folder.chars()) && start > 0 && is_slash(&before[start - 1])
        })
    });
    // \\computer\folder
    let is_computer = slashes > 1 && before.last().is_none_or(|c| c.is_whitespace() || "\"'(".contains(*c));
    let instead = instead.map(|(_, instead)| instead).or(is_computer.then_some(COMPUTER))?;
    Some((at + length, instead))
}

fn small(letter: char) -> char {
    letter.to_lowercase().next().unwrap_or(letter)
}

/// The game writes signs in the names of profile folders as `%20`.
fn decoded(name: &str) -> String {
    let (mut bytes, mut rest) = (Vec::new(), name.as_bytes());
    while let [first, others @ ..] = rest {
        let code = others.get(..2).filter(|_| *first == b'%').and_then(|digits| std::str::from_utf8(digits).ok());
        match code.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            Some(byte) => (bytes.push(byte), rest = &others[2..]),
            None => (bytes.push(*first), rest = others),
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A report that is shown before it is written.
pub struct Report {
    items: Vec<Item>,
    /// The folder it goes to.
    folder: PathBuf,
    written: Option<PathBuf>,
    problem: Option<String>,
}

/// A file in it, without names.
struct Item {
    name: &'static str,
    what: &'static str,
    text: String,
}

impl Report {
    /// `class`: what is open.
    pub fn gather(places: &Places, gpu: &Gpu, class: Option<&str>) -> Result<Self> {
        let about = format!(
            "ArmaLivery {}{}\n{}\n{}\nOpen: {}\n",
            env!("CARGO_PKG_VERSION"),
            if cfg!(debug_assertions) { " (debug)" } else { "" },
            windows()?,
            gpu.describe(),
            class.unwrap_or("nothing")
        );
        Self::of(places, about, &Scrubber::of_user(places))
    }

    fn of(places: &Places, about: String, scrubber: &Scrubber) -> Result<Self> {
        let what = "The versions of ArmaLivery and Windows, the graphics card and its driver, and what is open";
        let mut items = vec![Item { name: "about.txt", what, text: scrubber.scrub(&about) }];
        for (name, what) in [
            (log::FILE, "What you did since ArmaLivery was started, and every error message"),
            (log::BEFORE, "The same for the time before"),
            (crash::FILE, "Where the program broke off when it last closed by itself"),
            ("settings.json", "Your settings: keys, mouse, look and folders"),
        ] {
            let path = places.data.join(name);
            if path.exists() {
                let text = fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
                items.push(Item { name, what, text: scrubber.scrub(&String::from_utf8_lossy(&text)) });
            }
        }
        Ok(Self { items, folder: places.reports(), written: None, problem: None })
    }

    /// Takes the place of the last one.
    fn write(&self) -> Result<PathBuf> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for Item { name, text, .. } in &self.items {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(text.as_bytes())?;
        }
        let path = self.folder.join(FILE);
        local_files::write(&path, zip.finish()?.get_ref())?;
        Ok(path)
    }

    /// The window for it. Returns whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let mut close = false;
        let shown = Modal::new(Id::unique("report")).show(ctx, |ui| {
            ui.set_width(600.0);
            ui.heading("Report a problem");
            match self.written.clone() {
                None => close = self.preview(ui),
                Some(path) => close = self.next_steps(ui, &path),
            }
            if let Some(problem) = &self.problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
        });
        !(close || shown.should_close())
    }

    /// Returns whether the user changed their mind.
    fn preview(&mut self, ui: &mut egui::Ui) -> bool {
        ui.label(
            "This puts the following into one zip file, which you can then attach to a report on GitHub. Nothing is sent \
             by itself.",
        );
        ui.label(
            "Your user name, the name of your computer and those of your Arma 3 profiles are taken out. Paintings, \
             textures and files of the game are not in it. Names of folders and projects of yours can be: click a file \
             to read what it says.",
        );
        ui.add_space(6.0);
        ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for Item { name, what, text } in &self.items {
                ui.label(*what);
                CollapsingHeader::new(*name).show(ui, |ui| {
                    let text = ui.label(RichText::new(text).monospace().small());
                    text.on_hover_cursor(egui::CursorIcon::Text);
                });
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Make the zip").clicked() {
                match self.write() {
                    Ok(path) => (self.written, self.problem) = (Some(path), None),
                    Err(error) => self.problem = Some(format!("{error:#}")),
                }
            }
            ui.button("Cancel").clicked()
        })
        .inner
    }

    /// Returns whether the user is done.
    fn next_steps(&mut self, ui: &mut egui::Ui, path: &Path) -> bool {
        ui.label("The zip is ready. Now tell what happened:");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("1.");
            if ui.button("Open GitHub").on_hover_text(PAGE).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(PAGE));
            }
            ui.label("and fill in the form. You need an account there.");
        });
        ui.horizontal(|ui| {
            ui.label("2.");
            if ui.button("Open folder").on_hover_text(path.display().to_string()).clicked() {
                self.problem = local_files::show_folder(&self.folder).err().map(|error| format!("{error:#}"));
            }
            ui.label(format!("and drag {FILE} from it into the form's field for it."));
        });
        ui.add_space(8.0);
        ui.button("Close").clicked()
    }
}

/// Name, version and build.
fn windows() -> Result<String> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .context("Windows did not say which version it is")?;
    let build: String = key.get_value("CurrentBuildNumber").context("Windows did not say which version it is")?;
    // 11 still calls itself 10 there
    let name = if build.parse::<u32>().is_ok_and(|build| build >= 22_000) { "11" } else { "10 or older" };
    let version: String = key.get_value("DisplayVersion").unwrap_or_default(); // not before 2020
    let update: u32 = key.get_value("UBR").unwrap_or_default();
    Ok(format!("Windows {name} {version}, build {build}.{update}"))
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn scrubber() -> Scrubber {
        let names = [("Johnny Doe", USER), ("JohnnyDoe", PROFILE), ("DESK-77", COMPUTER), ("Al", USER), ("x", USER)];
        Scrubber::new(names.map(|(name, instead)| (name.to_owned(), instead)))
    }

    #[test]
    fn names_are_taken_out_wherever_they_are() {
        let scrubber = scrubber();
        for (text, expected) in [
            (r"C:\Users\Johnny Doe\a.png: access denied", r"C:\Users\<user>\a.png: access denied"),
            (r#"{"folder":"c:\\users\\JOHNNY DOE\\Arma"}"#, r#"{"folder":"c:\\users\\<user>\\Arma"}"#),
            (r"D:\OneDrive - johnny doe\x.png", r"D:\OneDrive - <user>\x.png"),
            ("D:/work/JohnnyDoe_van.armalivery", "D:/work/<profile>_van.armalivery"),
            ("the computer desk-77 and Desk-778", "the computer <computer> and <computer>8"),
            ("Allow Al, all of al.", "Allow <user>, all of <user>."),
            ("Größe: JOHNNY DOE", "Größe: <user>"),
            (r"x:\x.txt", r"x:\x.txt"),
        ] {
            assert_eq!(scrubber.scrub(text), expected);
        }
    }

    #[test]
    fn names_of_others_are_known_by_their_folders() {
        let scrubber = Scrubber::new([]);
        for (text, expected) in [
            (r"C:\Users\Someone Else\AppData", r"C:\Users\<user>\AppData"),
            (r"C:\Users\SOMEON~1", r"C:\Users\<user>"),
            ("at C:/users/builder/.cargo/registry/src", "at C:/users/<user>/.cargo/registry/src"),
            (
                r"E:\Documents\Arma 3 - Other Profiles\Sgt%20Doe\missions",
                r"E:\Documents\Arma 3 - Other Profiles\<profile>\missions",
            ),
            (r#"could not read "\\\\OFFICE\\share\\a.png""#, r#"could not read "\\\\<computer>\\share\\a.png""#),
            (r"\\OFFICE\share", r"\\<computer>\share"),
            (r"\\?\C:\Users\Someone\a", r"\\?\C:\Users\<user>\a"),
            ("https://github.com/Luminaex", "https://github.com/Luminaex"),
            (r"D:\Games\Arma 3\Addons", r"D:\Games\Arma 3\Addons"),
        ] {
            assert_eq!(scrubber.scrub(text), expected);
        }
    }

    #[test]
    fn profile_folders_are_decoded() {
        assert_eq!(decoded("Sgt%2e%20Doe"), "Sgt. Doe");
        assert_eq!(decoded("100%"), "100%");
        assert_eq!(decoded("J%c3%b6rg %zz"), "Jörg %zz");
    }

    /// As it is made for the user, with names in every file and the profile's in the documents folder.
    #[test]
    fn a_report_names_nobody() {
        let root = std::env::temp_dir().join(format!("armalivery_report_{}", std::process::id()));
        let documents = root.join("documents");
        fs::create_dir_all(documents.join("Arma 3 - Other Profiles/Sgt%20Pepper")).unwrap();
        fs::create_dir_all(documents.join("Arma 3")).unwrap();
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        let places = Places {
            index: data.join("index.json"),
            data: data.clone(),
            program: data.join("armalivery.exe"),
            releases: crate::update::Releases::on_github(), // nobody asks it here
            documents: Some(documents),
        };
        let [user, computer] = ["USERNAME", "COMPUTERNAME"].map(|name| std::env::var(name).unwrap());
        let text =
            format!("{user} on {computer} as Sgt Pepper, Sgt%20Pepper in C:\\Users\\{user}\\x and C:\\Users\\Eve");
        for file in [log::FILE, log::BEFORE, crash::FILE, "settings.json", "remembered.json", "secret.armalivery"] {
            fs::write(data.join(file), &text).unwrap();
        }
        let report = Report::of(&places, format!("about\n{text}"), &Scrubber::of_user(&places)).unwrap();
        let path = report.write().unwrap();
        assert_eq!(path, data.join("reports").join(FILE));
        report.write().unwrap(); // over the last one

        let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        let mut names: Vec<_> = zip.file_names().map(|name| name.unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["about.txt", "crash.txt", "log.txt", "log_before.txt", "settings.json"]);
        for name in names {
            let mut text = String::new();
            zip.by_name(&name).unwrap().read_to_string(&mut text).unwrap();
            let expected = "<user> on <computer> as <profile>, <profile> in C:\\Users\\<user>\\x and C:\\Users\\<user>";
            assert_eq!(text.trim_start_matches("about\n"), expected, "{name}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn windows_says_which_it_is() {
        let windows = windows().unwrap();
        assert!(windows.starts_with("Windows 1") && windows.contains("build "), "{windows}");
    }
}
