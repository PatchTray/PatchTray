//! VST3 discovery.
//!
//! Finds plug-ins by looking at file and folder names only. Nothing here opens
//! or loads a module; compatibility is decided later by the isolated probe.

use crate::settings;
use std::collections::{HashSet, VecDeque};
use std::env;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub mod voice;

/// Folder levels searched below each plug-in directory.
const MAX_DEPTH: usize = 8;

/// Files and folders examined in one scan. Real plug-in directories stay far
/// below this; reaching it means something like a whole drive was selected.
const MAX_ENTRIES: usize = 250_000;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// The error [`scan`] returns when the caller cancels it.
pub const CANCELLED: &str = "Plug-in scan cancelled.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    /// The `.vst3` file or bundle folder, spelled the way it was reached so it
    /// matches the paths stored in existing presets.
    pub path: String,
    /// The folder the plug-in is filed under, which is the vendor by VST3
    /// convention. `None` when it sits directly in a plug-in directory.
    pub vendor: Option<String>,
}

/// Finds the plug-ins in `directories`, sorted by name.
///
/// An empty list searches the standard directories. A list that contains the
/// machine-wide directory also searches the per-user one, which settings saved
/// by earlier versions do not mention. Any other list is searched as given.
/// Relative, missing and unreadable directories are skipped.
///
/// `progress` receives the number of plug-ins found so far after each folder.
/// Fails with [`CANCELLED`] once `cancel` is set, or with a message for the
/// user when the directories hold too many files to search.
pub fn scan(
    directories: &[String],
    cancel: &AtomicBool,
    progress: impl FnMut(usize),
) -> Result<Vec<Plugin>, String> {
    let user: Vec<String> = user_directory().into_iter().collect();
    let roots = scan_roots(directories, &machine_directories(), &user);
    scan_folders(roots, MAX_ENTRIES, cancel, progress)
}

/// The VST3 directories shared by all users, whether or not they exist.
fn machine_directories() -> Vec<String> {
    let mut directories = settings::default_plugin_directories();
    // CommonProgramW6432 names the 64-bit folder even for a 32-bit parent.
    let common = env::var_os("CommonProgramW6432").or_else(|| env::var_os("CommonProgramFiles"));
    if let Some(actual) = common.and_then(|common| utf8(Path::new(&common).join("VST3"))) {
        if !directories
            .iter()
            .any(|known| known.eq_ignore_ascii_case(&actual))
        {
            directories.push(actual);
        }
    }
    directories
}

fn user_directory() -> Option<String> {
    utf8(Path::new(&env::var_os("LOCALAPPDATA")?).join(r"Programs\Common\VST3"))
}

fn utf8(path: PathBuf) -> Option<String> {
    path.into_os_string().into_string().ok()
}

fn scan_roots(configured: &[String], machine: &[String], user: &[String]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    add_roots(&mut roots, configured);
    let mut standard = Vec::new();
    add_roots(&mut standard, machine);
    if roots.is_empty() || standard.iter().any(|path| contains_path(&roots, path)) {
        add_roots(&mut roots, machine);
        add_roots(&mut roots, user);
    }
    roots
}

fn add_roots(roots: &mut Vec<PathBuf>, directories: &[String]) {
    for directory in directories {
        // Rebuilding from components settles separators and trailing slashes.
        let path: PathBuf = Path::new(directory.trim()).components().collect();
        if path.is_absolute() && !contains_path(roots, &path) {
            roots.push(path);
        }
    }
}

fn contains_path(paths: &[PathBuf], wanted: &Path) -> bool {
    paths
        .iter()
        .any(|path| path.as_os_str().eq_ignore_ascii_case(wanted.as_os_str()))
}

/// Something found on disk that may be a plug-in or a folder to search.
struct Location {
    path: PathBuf,
    /// `path` with every link resolved, so one place reached by two routes, or
    /// by a link back to its own parent, is recognized as already seen.
    canonical: PathBuf,
    depth: usize,
    vendor: Option<String>,
}

#[derive(Default)]
struct Search {
    pending: VecDeque<Location>,
    seen: HashSet<PathBuf>,
    plugins: Vec<Plugin>,
}

impl Search {
    fn add(&mut self, mut location: Location, is_dir: bool) {
        match classify(&location.path, is_dir) {
            Kind::Plugin => {
                let name = location.path.file_stem().and_then(|name| name.to_str());
                // Paths travel to the engine as UTF-8, so others cannot load.
                let (Some(name), Some(path)) = (name, location.path.to_str()) else {
                    return;
                };
                if self.seen.insert(location.canonical) {
                    self.plugins.push(Plugin {
                        name: name.to_string(),
                        path: path.to_string(),
                        vendor: location.vendor,
                    });
                }
            }
            Kind::Folder => {
                if location.depth > MAX_DEPTH || !self.seen.insert(location.canonical.clone()) {
                    return;
                }
                if location.depth > 0 && location.vendor.is_none() {
                    location.vendor = location
                        .path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.eq_ignore_ascii_case("vst3"))
                        .map(str::to_string);
                }
                self.pending.push_back(location);
            }
            Kind::Other => {}
        }
    }
}

enum Kind {
    Plugin,
    Folder,
    Other,
}

fn classify(path: &Path, is_dir: bool) -> Kind {
    match (is_vst3(path), is_dir) {
        (true, false) => Kind::Plugin,
        (false, false) => Kind::Other,
        (false, true) => Kind::Folder,
        (true, true) => {
            let contents = path.join("Contents");
            if !contents.is_dir() {
                // An ordinary folder that happens to be named like a bundle.
                Kind::Folder
            } else if contents.join("x86_64-win").is_dir() {
                Kind::Plugin
            } else {
                // Built only for platforms the x64 Windows host cannot load.
                Kind::Other
            }
        }
    }
}

fn is_vst3(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vst3"))
}

fn scan_folders(
    roots: Vec<PathBuf>,
    max_entries: usize,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize),
) -> Result<Vec<Plugin>, String> {
    let mut search = Search::default();
    for path in roots {
        check_cancelled(cancel)?;
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        // Some RAM-disk drivers cannot resolve paths; the plain path will do.
        let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let location = Location {
            path,
            canonical,
            depth: 0,
            vendor: None,
        };
        search.add(location, metadata.is_dir());
    }

    let mut examined = 0;
    while let Some(folder) = search.pending.pop_front() {
        check_cancelled(cancel)?;
        for (name, metadata) in read_folder(&folder.path, &mut examined, max_entries, cancel)? {
            check_cancelled(cancel)?;
            let path = folder.path.join(&name);
            let (canonical, is_dir) = if is_reparse_point(&metadata) {
                // Links are followed because large libraries are often moved to
                // another drive this way. One that cannot be resolved is
                // skipped, since it could lead back here unnoticed.
                let (Ok(target), Ok(canonical)) = (fs::metadata(&path), fs::canonicalize(&path))
                else {
                    continue;
                };
                (canonical, target.is_dir())
            } else {
                (folder.canonical.join(&name), metadata.is_dir())
            };
            let location = Location {
                path,
                canonical,
                depth: folder.depth + 1,
                vendor: folder.vendor.clone(),
            };
            search.add(location, is_dir);
        }
        progress(search.plugins.len());
    }

    let mut plugins = search.plugins;
    plugins.sort_by_cached_key(|plugin| (plugin.name.to_lowercase(), plugin.path.clone()));
    Ok(plugins)
}

/// The entries of `folder` worth a closer look, in a stable order. An
/// unreadable folder has none.
fn read_folder(
    folder: &Path,
    examined: &mut usize,
    max_entries: usize,
    cancel: &AtomicBool,
) -> Result<Vec<(OsString, Metadata)>, String> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return Ok(found);
    };
    for entry in entries {
        check_cancelled(cancel)?;
        // A failing drive can report the same error forever, so stop at one.
        let Ok(entry) = entry else {
            break;
        };
        *examined += 1;
        if *examined > max_entries {
            return Err(format!(
                "The plug-in folders contain more than {max_entries} files. Choose a more specific folder."
            ));
        }
        let name = entry.file_name();
        // On Windows this comes from the listing itself and costs no I/O.
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() || is_vst3(Path::new(&name)) {
            found.push((name, metadata));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

fn is_reparse_point(metadata: &Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn file(path: PathBuf) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"not a real module").unwrap();
    }

    fn bundle(path: PathBuf, architecture: &str) {
        let name = path.file_name().unwrap().to_owned();
        file(path.join("Contents").join(architecture).join(name));
    }

    /// Junctions, unlike symbolic links, need no special privilege.
    fn junction(link: &Path, target: &Path) {
        let output = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(output.status.success(), "mklink failed: {output:?}");
    }

    fn text(path: &Path) -> String {
        path.to_str().unwrap().to_string()
    }

    fn scan_paths(roots: &[&Path]) -> Vec<Plugin> {
        let directories: Vec<String> = roots.iter().map(|root| text(root)).collect();
        scan(&directories, &AtomicBool::new(false), |_| {}).unwrap()
    }

    fn names(plugins: &[Plugin]) -> Vec<&str> {
        plugins.iter().map(|plugin| plugin.name.as_str()).collect()
    }

    #[test]
    fn finds_files_and_bundles_sorted_by_name() {
        let root = tempfile::tempdir().unwrap();
        file(root.path().join("zeta.vst3"));
        file(root.path().join("Vendor").join("Suite").join("Beta.VST3"));
        bundle(root.path().join("Alpha.vst3"), "x86_64-win");
        file(root.path().join("readme.txt"));
        file(root.path().join("helper.dll"));

        let plugins = scan_paths(&[root.path()]);
        assert_eq!(names(&plugins), ["Alpha", "Beta", "zeta"]);
        assert_eq!(plugins[0].path, text(&root.path().join("Alpha.vst3")));
        assert_eq!(plugins[0].vendor, None);
        assert_eq!(plugins[1].vendor.as_deref(), Some("Vendor"));
    }

    #[test]
    fn a_folder_named_vst3_is_not_a_vendor() {
        let root = tempfile::tempdir().unwrap();
        file(root.path().join("VST3").join("Loose.vst3"));
        file(root.path().join("VST3").join("Maker").join("Filed.vst3"));

        let plugins = scan_paths(&[root.path()]);
        assert_eq!(names(&plugins), ["Filed", "Loose"]);
        assert_eq!(plugins[0].vendor.as_deref(), Some("Maker"));
        assert_eq!(plugins[1].vendor, None);
    }

    #[test]
    fn skips_bundles_for_other_platforms_but_searches_plain_folders() {
        let root = tempfile::tempdir().unwrap();
        bundle(root.path().join("Mac.vst3"), "MacOS");
        bundle(root.path().join("Old.vst3"), "x86-win");
        file(root.path().join("Collection.vst3").join("Inside.vst3"));

        assert_eq!(names(&scan_paths(&[root.path()])), ["Inside"]);
    }

    #[test]
    fn a_bundle_can_be_selected_directly() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Direct.vst3");
        bundle(path.clone(), "x86_64-win");

        let plugins = scan_paths(&[&path]);
        assert_eq!(names(&plugins), ["Direct"]);
        assert_eq!(plugins[0].path, text(&path));
    }

    #[test]
    fn overlapping_directories_report_each_plugin_once() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("Nested");
        file(nested.join("One.vst3"));

        let plugins = scan_paths(&[root.path(), &nested, root.path()]);
        assert_eq!(names(&plugins), ["One"]);
    }

    #[test]
    fn follows_links_without_looping_or_repeating() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        file(root.path().join("Folder").join("Local.vst3"));
        file(elsewhere.path().join("Moved.vst3"));
        junction(&root.path().join("Folder").join("Loop"), root.path());
        junction(&root.path().join("Library"), elsewhere.path());
        junction(&root.path().join("Same library"), elsewhere.path());

        let plugins = scan_paths(&[root.path()]);
        assert_eq!(names(&plugins), ["Local", "Moved"]);
        let moved = root.path().join("Library").join("Moved.vst3");
        assert_eq!(plugins[1].path, text(&moved));
    }

    #[test]
    fn missing_directories_do_not_hide_the_others() {
        let root = tempfile::tempdir().unwrap();
        file(root.path().join("Here.vst3"));

        let missing = root.path().join("missing");
        assert_eq!(names(&scan_paths(&[&missing, root.path()])), ["Here"]);
    }

    #[test]
    fn search_depth_is_bounded() {
        let root = tempfile::tempdir().unwrap();
        let mut folder = root.path().to_path_buf();
        for _ in 0..MAX_DEPTH {
            folder.push("d");
        }
        file(folder.join("Reachable.vst3"));
        file(folder.join("d").join("TooDeep.vst3"));

        assert_eq!(names(&scan_paths(&[root.path()])), ["Reachable"]);
    }

    #[test]
    fn too_many_files_is_an_error_rather_than_a_partial_list() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..4 {
            file(root.path().join(format!("{index}.txt")));
        }
        let scan = |limit| {
            let roots = vec![root.path().to_path_buf()];
            scan_folders(roots, limit, &AtomicBool::new(false), |_| {})
        };
        assert!(scan(4).unwrap().is_empty());
        assert!(scan(3).unwrap_err().contains("more specific folder"));
    }

    #[test]
    fn reports_progress_and_stops_when_cancelled() {
        let root = tempfile::tempdir().unwrap();
        file(root.path().join("A.vst3"));
        file(root.path().join("Sub").join("B.vst3"));
        let directories = [text(root.path())];

        let cancel = AtomicBool::new(false);
        let mut reports = Vec::new();
        scan(&directories, &cancel, |found| reports.push(found)).unwrap();
        assert_eq!(reports, [1, 2]);

        let mut calls = 0;
        let result = scan(&directories, &cancel, |_| {
            calls += 1;
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert_eq!(calls, 1);
    }

    #[test]
    fn standard_directories_are_added_only_when_wanted() {
        let machine = [r"C:\Common\VST3".to_string()];
        let user = [r"C:\Me\VST3".to_string()];
        let roots = |configured: &[&str]| {
            let configured: Vec<String> = configured.iter().map(|path| path.to_string()).collect();
            scan_roots(&configured, &machine, &user)
                .iter()
                .map(|path| text(path))
                .collect::<Vec<_>>()
        };
        assert_eq!(roots(&[]), [r"C:\Common\VST3", r"C:\Me\VST3"]);
        assert_eq!(
            roots(&["D:/Mine/", "c:/common/vst3/"]),
            [r"D:\Mine", r"c:\common\vst3", r"C:\Me\VST3"]
        );
        assert_eq!(roots(&["D:/Mine", "relative", " "]), [r"D:\Mine"]);
        assert_eq!(roots(&[r"C:\Me\VST3"]), [r"C:\Me\VST3"]);
    }
}
