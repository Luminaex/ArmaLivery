//! Newer versions: asks GitHub for the latest published release, and puts its files in the place of the program's own.
//!
//! The request says nothing about the user. What is downloaded is only used if it has the SHA-256 that was published with it.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use eframe::egui;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use zip::ZipArchive;

use crate::app::Panels;
use crate::job::Job;
use crate::tasks::{Dialog, Done};

const PROGRAM: &str = "armalivery.exe";
/// The program that was replaced. It ends in .exe, so that it can still be started should the PC stop at the wrong moment.
const FORMER_PROGRAM: &str = "armalivery.old.exe";
/// Ends the names of the other files that were replaced.
const FORMER: &str = ".armalivery-old";
/// Next to the program, so that files only have to be renamed. New files wait in it until all are there.
const WAITING: &str = "armalivery_update";
/// Bytes; the zip has about 20 MB.
const LARGEST_ZIP: u64 = 300 << 20;
const LARGEST_ANSWER: u64 = 1 << 20;

type Version = [u32; 3];

/// Where releases are published.
#[derive(Clone)]
pub struct Releases {
    /// Answers with a description of the latest one.
    pub latest: String,
    /// The folder with a folder of files for each tag.
    pub files: String,
    pub https_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
}

/// What GitHub says about a release, as far as it matters here.
#[derive(Deserialize)]
struct Description {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

/// What is known about newer versions.
#[derive(Default)]
pub struct Updates {
    /// Asks GitHub. The user wants to know the answer, whatever it is.
    job: Option<(Job<Option<Release>>, bool)>,
    /// A newer version.
    pub found: Option<Release>,
    /// What came of the user's own question.
    answer: Option<Result<String, String>>,
}

impl Updates {
    #[cfg(test)]
    pub fn is_checking(&self) -> bool {
        self.job.is_some()
    }
}

/// `v1.2.3`, with or without the letter.
fn parse(version: &str) -> Result<Version> {
    let numbers: Option<Vec<u32>> =
        version.strip_prefix('v').unwrap_or(version).split('.').map(|number| number.parse().ok()).collect();
    let numbers = numbers.and_then(|numbers| numbers.try_into().ok());
    numbers.with_context(|| format!("\"{version}\" is not a version"))
}

impl Release {
    fn zip(&self) -> String {
        format!("ArmaLivery-{}-windows-x64.zip", self.version)
    }

    fn checksum(&self) -> String {
        format!("{}.sha256", self.zip())
    }
}

impl Releases {
    pub fn on_github() -> Self {
        let repository = env!("CARGO_PKG_REPOSITORY");
        let api = repository.replacen("https://github.com/", "https://api.github.com/repos/", 1);
        Self {
            latest: format!("{api}/releases/latest"),
            files: format!("{repository}/releases/download"),
            https_only: true,
        }
    }

    fn agent(&self) -> Agent {
        let certificates =
            TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier);
        let config = Agent::config_builder()
            .https_only(self.https_only)
            .tls_config(certificates.build())
            .user_agent("ArmaLivery") // GitHub wants a name
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(1800)));
        config.build().into()
    }

    /// Sends a request and reads the answer. `percent`: told how much of it has come.
    fn get(&self, address: &str, largest: u64, percent: Option<&AtomicU32>) -> Result<Vec<u8>> {
        let answer = self.agent().get(address).call().with_context(|| format!("could not get {address}"))?;
        let body = answer.into_body();
        let length = body.content_length();
        let mut reader = body.into_with_config().limit(largest).reader();
        let (mut bytes, mut part) = (Vec::new(), vec![0; 64 << 10]);
        loop {
            let count = reader.read(&mut part).with_context(|| format!("{address} did not come in full"))?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&part[..count]);
            if let (Some(percent), Some(length @ 1..)) = (percent, length) {
                percent.store((bytes.len() as u64 * 100 / length) as u32, Ordering::Relaxed);
            }
        }
        ensure!(length.is_none_or(|length| length == bytes.len() as u64), "{address} did not come in full");
        Ok(bytes)
    }

    /// The latest release, if it is newer than `current`.
    fn newer_than(&self, current: &str) -> Result<Option<Release>> {
        let answer = self.get(&self.latest, LARGEST_ANSWER, None).map_err(|error| match error.downcast_ref() {
            // it says the same of a repository that is not public
            Some(ureq::Error::StatusCode(404)) => anyhow!("No version has been published yet"),
            Some(ureq::Error::StatusCode(403 | 429)) => {
                anyhow!("GitHub answers no more questions for now. Try it in an hour")
            }
            _ => error.context("GitHub could not be asked"),
        })?;
        let Description { tag_name, body, assets } =
            serde_json::from_slice(&answer).context("GitHub's answer could not be read")?;
        let version = parse(&tag_name)?;
        if version <= parse(current)? {
            return Ok(None);
        }
        let release =
            Release { version: version.map(|number| number.to_string()).join("."), notes: body.unwrap_or_default() };
        for file in [release.zip(), release.checksum()] {
            ensure!(
                assets.iter().any(|asset| asset.name == file),
                "Version {} is out, but without {file}",
                release.version
            );
        }
        Ok(Some(release))
    }

    /// Downloads a release and puts it in the place of the program, or leaves everything as it was.
    fn install(&self, release: &Release, program: &Path, percent: &AtomicU32) -> Result<()> {
        let folder = program.parent().context("the program is in no folder")?;
        let waiting = folder.join(WAITING);
        clear(&waiting)?;
        // before anything is downloaded: it may be a folder that only administrators can write to
        fs::create_dir(&waiting).with_context(|| format!("could not write to {}", folder.display()))?;
        let result = (|| {
            let address = |file: &str| format!("{}/v{}/{file}", self.files, release.version);
            let checksum = self.get(&address(&release.checksum()), 1024, None)?;
            let zip = self.get(&address(&release.zip()), LARGEST_ZIP, Some(percent))?;
            check(&zip, &String::from_utf8_lossy(&checksum))?;
            let files = unpack(zip, &waiting)?;
            replace(folder, program, &waiting, &files)
        })();
        let cleared = clear(&waiting);
        result.and(cleared)
    }
}

fn clear(folder: &Path) -> Result<()> {
    if folder.exists() {
        fs::remove_dir_all(folder).with_context(|| format!("could not delete {}", folder.display()))?;
    }
    Ok(())
}

/// `checksum`: the file that was published with the zip, whose first word is its SHA-256.
fn check(zip: &[u8], checksum: &str) -> Result<()> {
    let wanted = checksum.split_whitespace().next().unwrap_or_default();
    ensure!(wanted.len() == 64 && wanted.bytes().all(|byte| byte.is_ascii_hexdigit()), "the checksum cannot be read");
    let found: String = Sha256::digest(zip).iter().map(|byte| format!("{byte:02x}")).collect();
    ensure!(
        found.eq_ignore_ascii_case(wanted),
        "the download is damaged: it does not have the checksum of the release"
    );
    Ok(())
}

/// Writes the files in the zip's only folder to `to`. Returns their names.
fn unpack(zip: Vec<u8>, to: &Path) -> Result<Vec<String>> {
    let mut zip = ZipArchive::new(Cursor::new(zip)).context("the download is not a zip")?;
    let mut names = Vec::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index)?;
        let path = file.name()?.replace('\\', "/"); // as Windows PowerShell packs them
        if path.ends_with('/') {
            continue;
        }
        let name = match path.split('/').collect::<Vec<_>>()[..] {
            [_, name] if !name.contains(':') && name != ".." => name.to_owned(),
            _ => bail!("the zip has a file in an unexpected place: {path}"),
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).with_context(|| format!("could not unpack {path}"))?;
        fs::write(to.join(&name), bytes).with_context(|| format!("could not write {name}"))?;
        names.push(name);
    }
    ensure!(names.iter().any(|name| name == PROGRAM), "the zip has no {PROGRAM}");
    Ok(names)
}

/// Puts new files in the place of those in `folder`, or none of them. Those that were there get other names, as Windows does
/// not let a running program be deleted; [`tidy`] deletes them at the next start.
fn replace(folder: &Path, program: &Path, from: &Path, files: &[String]) -> Result<()> {
    // the program comes last: while its former self is not there, tidy knows that this did not end well
    let others = files.iter().filter(|name| *name != PROGRAM);
    let moves = others.map(|name| (from.join(name), folder.join(name), folder.join(format!("{name}{FORMER}"))));
    let moves = moves.chain([(from.join(PROGRAM), program.to_owned(), folder.join(FORMER_PROGRAM))]);
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (new, place, former) in moves {
        let result = (|| {
            if former.exists() {
                fs::remove_file(&former).context("another window of ArmaLivery is in the way")?;
            }
            if place.exists() {
                fs::rename(&place, &former)?;
            }
            done.push((place.clone(), former));
            fs::rename(new, &place).with_context(|| format!("could not write {}", place.display()))
        })();
        if let Err(error) = result {
            for (place, former) in done.iter().rev() {
                if former.exists() {
                    fs::rename(former, place).with_context(|| {
                        format!("{error:#}. {} is now called {}", place.display(), former.display())
                    })?;
                } else if place.exists() {
                    fs::remove_file(place)?;
                }
            }
            return Err(error.context(format!("could not replace {}", place.display())));
        }
    }
    Ok(())
}

/// Called at the start: deletes what an update has left, or takes back one that the PC did not get to the end of.
pub fn tidy(program: &Path) -> Result<()> {
    let folder = program.parent().context("the program is in no folder")?;
    let former_program = folder.join(FORMER_PROGRAM);
    // it was started by hand, as the new one did not get to its place
    let is_former = program == former_program;
    let is_done = former_program.exists() && !is_former;
    for entry in fs::read_dir(folder).with_context(|| format!("could not read {}", folder.display()))? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(name) = name.strip_suffix(FORMER) else { continue };
        if is_done {
            fs::remove_file(&path).with_context(|| format!("could not delete {}", path.display()))?;
        } else {
            fs::rename(&path, folder.join(name)).with_context(|| format!("could not restore {name}"))?;
        }
    }
    if is_done {
        fs::remove_file(&former_program).with_context(|| format!("could not delete {}", former_program.display()))?;
    } else if is_former && !folder.join(PROGRAM).exists() {
        fs::rename(&former_program, folder.join(PROGRAM)).context("could not give the program its name back")?;
    }
    clear(&folder.join(WAITING))
}

/// Starts the program that was put in the place of this one.
pub fn restart(program: &Path) -> Result<()> {
    let started = Command::new(program).spawn();
    started.map(drop).with_context(|| format!("the update is installed, but {} did not start", program.display()))
}

impl Panels {
    /// `asked`: the user did, and wants an answer in any case.
    pub fn check_for_updates(&mut self, ctx: &egui::Context, asked: bool) {
        let releases = self.places.releases.clone();
        let job = Job::start(ctx, move || releases.newer_than(env!("CARGO_PKG_VERSION")));
        self.updates.job = Some((job, asked));
        self.updates.answer = None;
    }

    pub fn finish_update_check(&mut self) {
        let Some((job, asked)) = &self.updates.job else { return };
        let (Some(result), asked) = (job.finished(), *asked) else { return };
        self.updates.job = None;
        match &result {
            Ok(Some(release)) => self.log.write(&format!("Version {} is out", release.version)),
            Ok(None) => {}
            Err(error) => self.log.write(&format!("No answer about updates: {error:#}")),
        }
        if asked {
            self.updates.answer = Some(match &result {
                Ok(Some(release)) => Ok(format!("Version {} is out.", release.version)),
                Ok(None) => Ok("This is the newest version.".into()),
                Err(error) => Err(format!("{error:#}")),
            });
        }
        if let Ok(found) = result {
            self.updates.found = found;
        }
    }

    /// Only there when a newer version is out. It asks before it does anything.
    pub fn update_button(&mut self, ui: &mut egui::Ui) {
        let Some(release) = &self.updates.found else { return };
        let button = egui::Button::new(format!("Update to {}...", release.version)).selected(true);
        if ui.add(button).on_hover_text("A newer version is out. Shows what is new first").clicked() {
            self.dialog = Some(Dialog::Update(release.clone()));
        }
    }

    pub fn update_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(concat!("This is version ", env!("CARGO_PKG_VERSION"), "."));
        ui.checkbox(&mut self.settings.now.updates.check, "Check for updates when ArmaLivery starts");
        ui.weak("It asks GitHub for the latest version. Nothing about you or your work is sent.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let is_checking = self.updates.job.is_some();
            if ui.add_enabled(!is_checking, egui::Button::new("Check now")).clicked() {
                self.check_for_updates(ui.ctx(), true);
            }
            if is_checking {
                ui.spinner();
            }
            self.update_button(ui);
        });
        match &self.updates.answer {
            Some(Ok(answer)) => drop(ui.label(answer)),
            Some(Err(error)) => drop(ui.colored_label(ui.visuals().warn_fg_color, error)),
            None => {}
        }
    }

    /// Everything is saved, or the user does not want it.
    pub fn install_update(&mut self, ctx: &egui::Context, release: Release) {
        let (releases, program) = (self.places.releases.clone(), self.places.program.clone());
        let percent = Arc::new(AtomicU32::new(0));
        let done = percent.clone();
        self.start(ctx, format!("Updating to version {}", release.version), None, move || {
            releases.install(&release, &program, &done)?;
            Ok(Done::Updated)
        });
        self.show_percent(percent);
    }

    /// The program closes, and the new one is started as the last thing it does.
    pub fn finish_update(&mut self, ctx: &egui::Context) {
        self.restart = true;
        self.may_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// What is new, and what will happen.
pub fn describe(ui: &mut egui::Ui, release: &Release) {
    ui.heading(format!("ArmaLivery {} is out", release.version));
    ui.label(concat!("You have version ", env!("CARGO_PKG_VERSION"), "."));
    ui.add_space(6.0);
    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        ui.set_min_width(480.0);
        ui.label(if release.notes.trim().is_empty() {
            "It came without a word about what is new."
        } else {
            &release.notes
        });
    });
    ui.add_space(6.0);
    ui.weak("It is downloaded from GitHub and checked. Then ArmaLivery starts again. Your settings and projects stay as they are.");
}

#[cfg(test)]
pub mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::process::Stdio;
    use std::sync::Mutex;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    /// A server on this PC that has a release, and the requests that it got.
    pub struct Fake {
        pub releases: Releases,
        pub asked: Arc<Mutex<Vec<String>>>,
    }

    impl Fake {
        /// `files`: addresses and what is there.
        pub fn start(files: Vec<(String, Vec<u8>)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let asked = Arc::new(Mutex::new(Vec::new()));
            let log = asked.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let lines = BufReader::new(stream.try_clone().unwrap()).lines().map(Result::unwrap);
                    let request: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
                    let address = request[0].split(' ').nth(1).unwrap().to_owned();
                    log.lock().unwrap().push(request.join("\n"));
                    let file = files.iter().find(|(name, _)| *name == address);
                    let (status, body) = file.map_or(("404 Not Found", &[][..]), |(_, body)| ("200 OK", body));
                    let head =
                        format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    stream.write_all(head.as_bytes()).unwrap();
                    stream.write_all(body).unwrap();
                }
            });
            let releases =
                Releases { latest: format!("{base}/latest"), files: format!("{base}/files"), https_only: false };
            Self { releases, asked }
        }

        /// With a program of these bytes in its zip.
        pub fn with_version(version: &str, program: &[u8]) -> Self {
            let release = Release { version: version.into(), notes: String::new() };
            let zip = packed(&[("ArmaLivery/NOTICE", b"new notice"), ("ArmaLivery/armalivery.exe", program)]);
            let sum: String = Sha256::digest(&zip).iter().map(|byte| format!("{byte:02x}")).collect();
            let assets = [release.zip(), release.checksum()].map(|name| serde_json::json!({ "name": name }));
            let about =
                serde_json::json!({ "tag_name": format!("v{version}"), "body": "Better brushes.", "assets": assets });
            let at = |file: String| format!("/files/v{version}/{file}");
            Self::start(vec![
                ("/latest".into(), about.to_string().into_bytes()),
                (at(release.checksum()), format!("{sum}  {}\n", release.zip()).into_bytes()),
                (at(release.zip()), zip),
            ])
        }
    }

    fn packed(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// A folder with an installed program.
    fn installed(name: &str) -> (PathBuf, PathBuf) {
        let folder = std::env::temp_dir().join(format!("armalivery_{name}_{}", std::process::id()));
        clear(&folder).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("NOTICE"), "old notice").unwrap();
        fs::write(folder.join("mine.txt"), "the user's own").unwrap();
        fs::write(folder.join(PROGRAM), "old program").unwrap();
        (folder.join(PROGRAM), folder)
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|file| file.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn only_newer_versions_are_offered() {
        let fake = Fake::with_version("0.10.0", b"new program");
        let found = fake.releases.newer_than("0.9.9").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.notes.as_str()), ("0.10.0", "Better brushes."));
        assert_eq!(fake.releases.newer_than("0.10.0").unwrap(), None);
        assert_eq!(fake.releases.newer_than("1.0.0").unwrap(), None);
        assert!(parse("nightly").is_err() && parse("v1.2").is_err() && parse("v1.2.3-beta").is_err());

        // no more than a browser says, and less than most
        let asked = fake.asked.lock().unwrap()[0].to_lowercase();
        let headers: Vec<_> = asked.lines().skip(1).filter_map(|line| line.split(':').next()).collect();
        assert!(
            headers.iter().all(|name| ["host", "user-agent", "accept", "accept-encoding"].contains(name)),
            "{asked}"
        );
        assert!(asked.contains("user-agent: armalivery\n") || asked.ends_with("user-agent: armalivery"), "{asked}");
    }

    #[test]
    fn problems_are_told() {
        let error = |releases: &Releases| format!("{:#}", releases.newer_than("0.1.0").unwrap_err());
        assert!(error(&Fake::start(Vec::new()).releases) == "No version has been published yet");
        let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let away = Releases { latest: format!("http://{nobody}/latest"), files: String::new(), https_only: false };
        assert!(error(&away).starts_with("GitHub could not be asked"));
        let bare = serde_json::json!({ "tag_name": "v0.2.0", "body": null, "assets": [] }).to_string();
        let bare = Fake::start(vec![("/latest".into(), bare.into_bytes())]);
        assert!(error(&bare.releases).starts_with("Version 0.2.0 is out, but without ArmaLivery-0.2.0"));
        let github = Releases::on_github();
        assert_eq!(github.latest, "https://api.github.com/repos/Luminaex/ArmaLivery/releases/latest");
        assert_eq!(github.files, "https://github.com/Luminaex/ArmaLivery/releases/download");
        assert!(github.https_only);
        let plain = Releases { https_only: true, ..away };
        assert!(plain.newer_than("0.1.0").is_err(), "never without encryption");
    }

    /// Any public repository does: this is about the encryption and the shape of the answer.
    #[test]
    #[ignore = "asks GitHub"]
    fn github_answers() {
        let latest = "https://api.github.com/repos/rust-lang/rust/releases/latest".to_owned();
        let releases = Releases { latest, ..Releases::on_github() };
        let error = releases.newer_than("0.1.0").unwrap_err();
        assert!(error.to_string().ends_with("-windows-x64.zip"), "{error:#}");
    }

    #[test]
    fn an_update_replaces_a_running_program() {
        let (program, folder) = installed("update");
        // something that waits for as long as it is let
        let windows = std::env::var("SystemRoot").unwrap();
        fs::copy(format!("{windows}/System32/cmd.exe"), &program).unwrap();
        let mut waiting = Command::new(&program);
        waiting.args(["/d", "/q", "/k"]).stdin(Stdio::piped()).stdout(Stdio::null());
        let mut running = waiting.spawn().unwrap();

        let fake = Fake::with_version("9.0.0", b"new program");
        let release = fake.releases.newer_than("0.1.0").unwrap().unwrap();
        let percent = AtomicU32::new(0);
        fake.releases.install(&release, &program, &percent).unwrap();
        assert_eq!(percent.into_inner(), 100);
        assert_eq!(fs::read(&program).unwrap(), b"new program");
        assert_eq!(fs::read(folder.join("NOTICE")).unwrap(), b"new notice");
        // it cannot be deleted before the old one has ended
        assert!(running.try_wait().unwrap().is_none() && tidy(&program).is_err());
        drop(running.stdin.take());
        running.wait().unwrap();
        tidy(&program).unwrap();
        assert_eq!(names(&folder), ["NOTICE", "armalivery.exe", "mine.txt"]);
        assert_eq!(fs::read(&program).unwrap(), b"new program");
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_bad_download_changes_nothing() {
        let (program, folder) = installed("damaged");
        let release = Release { version: "9.0.0".into(), notes: String::new() };
        let good = packed(&[("ArmaLivery/armalivery.exe", b"new program")]);
        let sum = |zip: &[u8]| Sha256::digest(zip).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let outside = packed(&[("ArmaLivery/armalivery.exe", b"new"), ("ArmaLivery/../../evil.txt", b"evil")]);
        let empty = packed(&[("ArmaLivery/NOTICE", b"new notice")]);
        for (zip, sum, says) in [
            (good.clone(), sum(b"something else"), "checksum of the release"),
            (good.clone(), "<html>".into(), "cannot be read"),
            (outside.clone(), sum(&outside), "unexpected place"),
            (empty.clone(), sum(&empty), "has no armalivery.exe"),
            (b"no zip".to_vec(), sum(b"no zip"), "not a zip"),
        ] {
            let at = |file: String| format!("/files/v9.0.0/{file}");
            let fake = Fake::start(vec![(at(release.checksum()), sum.into_bytes()), (at(release.zip()), zip)]);
            let error = fake.releases.install(&release, &program, &AtomicU32::new(0)).unwrap_err();
            assert!(format!("{error:#}").contains(says), "{error:#}");
            assert_eq!(names(&folder), ["NOTICE", "armalivery.exe", "mine.txt"]);
            assert_eq!(fs::read(&program).unwrap(), b"old program");
            assert_eq!(fs::read(folder.join("NOTICE")).unwrap(), b"old notice");
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_cannot_be_replaced_is_put_back() {
        let (program, folder) = installed("blocked");
        let waiting = folder.join(WAITING);
        fs::create_dir(&waiting).unwrap();
        fs::write(waiting.join("NOTICE"), "new notice").unwrap();
        // the new program is missing, which is only found when the notice is in its place
        let files = [PROGRAM.to_owned(), "NOTICE".into()];
        let error = replace(&folder, &program, &waiting, &files).unwrap_err();
        assert!(format!("{error:#}").contains("could not replace"), "{error:#}");
        assert_eq!(fs::read(&program).unwrap(), b"old program");
        assert_eq!(fs::read(folder.join("NOTICE")).unwrap(), b"old notice");
        tidy(&program).unwrap();
        assert_eq!(names(&folder), ["NOTICE", "armalivery.exe", "mine.txt"]);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_update_that_was_cut_off_is_taken_back() {
        let former = |folder: &Path| folder.join(format!("NOTICE{FORMER}"));
        // before it came to the program
        let (program, folder) = installed("cut_off");
        fs::rename(folder.join("NOTICE"), former(&folder)).unwrap();
        fs::write(folder.join("NOTICE"), "new notice").unwrap();
        tidy(&program).unwrap();
        assert_eq!(fs::read(folder.join("NOTICE")).unwrap(), b"old notice");
        // between taking the old program away and putting the new one there: the user starts the old one
        fs::rename(folder.join("NOTICE"), former(&folder)).unwrap();
        fs::rename(&program, folder.join(FORMER_PROGRAM)).unwrap();
        tidy(&folder.join(FORMER_PROGRAM)).unwrap();
        assert_eq!(names(&folder), ["NOTICE", "armalivery.exe", "mine.txt"]);
        assert_eq!(fs::read(&program).unwrap(), b"old program");
        fs::remove_dir_all(&folder).unwrap();
    }
}
