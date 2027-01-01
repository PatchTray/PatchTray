//! Start-with-Windows registration.
//!
//! Older, Tauri-based versions use the same value name, so an entry counts as ours only when it
//! starts this very executable. Nothing here runs on its own: call [`set_enabled`] and
//! [`take_over`] only when the user asks for it. At launch, read [`login`] and let it correct the
//! saved preference, so a choice made in Task Manager wins. All of them touch the registry and the
//! disk; keep them off the UI thread.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use winreg::enums::{RegType, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};
use winreg::{RegKey, RegValue};

use super::{APP_NAME, AUTOSTART_ARG};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager and Settings record the user's choice about each `Run` entry.
const APPROVAL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const APPROVED: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// What Windows starts at logon under PatchTray's name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Login {
    /// Nothing: there is no entry, its program is gone, or it is turned off in Windows.
    #[default]
    Nothing,
    ThisCopy,
    /// An older version, or this one from another folder.
    OtherCopy,
}

/// Only reads.
pub fn login() -> io::Result<Login> {
    login_in(&Registry, &std::env::current_exe()?)
}

/// Registers or removes this executable. Enabling replaces an entry for another version, since
/// only one can run, and lifts a block set in Task Manager, because the user just asked for it.
/// Disabling leaves an entry for another version alone. Returns what Windows starts from now on.
pub fn set_enabled(enabled: bool) -> io::Result<Login> {
    let exe = std::env::current_exe()?;
    if enabled {
        enable_in(&Registry, &exe)?;
    } else {
        disable_in(&Registry, &exe)?;
    }
    login_in(&Registry, &exe)
}

/// Points the entry of another copy at this one. It has to start that copy at this moment: one
/// that was removed or turned off since it was offered stays that way. Returns what Windows
/// starts from now on.
pub fn take_over() -> io::Result<Login> {
    take_over_in(&Registry, &std::env::current_exe()?)
}

trait Store {
    fn command(&self) -> io::Result<Option<OsString>>;
    fn write_command(&self, command: &OsStr) -> io::Result<()>;
    fn remove_command(&self) -> io::Result<()>;
    fn approval(&self) -> io::Result<Option<Vec<u8>>>;
    fn approve(&self) -> io::Result<()>;
}

fn login_in(store: &impl Store, exe: &Path) -> io::Result<Login> {
    let Some(program) = store.command()?.and_then(|command| program(&command)) else {
        return Ok(Login::Nothing);
    };
    Ok(if blocked(store.approval()?.as_deref()) {
        Login::Nothing
    } else if same_file(&program, exe) {
        Login::ThisCopy
    } else {
        Login::OtherCopy
    })
}

fn take_over_in(store: &impl Store, exe: &Path) -> io::Result<Login> {
    if login_in(store, exe)? == Login::OtherCopy {
        store.write_command(&command_for(exe))?;
    }
    login_in(store, exe)
}

fn enable_in(store: &impl Store, exe: &Path) -> io::Result<()> {
    // Lift the block first: if that fails, no entry is left behind that Windows would ignore.
    if blocked(store.approval()?.as_deref()) {
        store.approve()?;
    }
    store.write_command(&command_for(exe))
}

fn disable_in(store: &impl Store, exe: &Path) -> io::Result<()> {
    if registered_in(store, exe)? {
        store.remove_command()?;
    }
    Ok(())
}

fn registered_in(store: &impl Store, exe: &Path) -> io::Result<bool> {
    Ok(store
        .command()?
        .and_then(|command| program(&command))
        .is_some_and(|program| same_file(&program, exe)))
}

/// Windows marks a blocked entry with an odd first byte; the rest is when that happened.
fn blocked(approval: Option<&[u8]>) -> bool {
    approval
        .and_then(<[u8]>::first)
        .is_some_and(|state| state & 1 == 1)
}

/// The path is quoted because `Program Files` has a space; a Windows path cannot hold a quote.
fn command_for(exe: &Path) -> OsString {
    let mut command = OsString::from("\"");
    command.push(exe);
    command.push("\" ");
    command.push(AUTOSTART_ARG);
    command
}

/// The program Windows starts for `command`, if that is an existing file.
///
/// Older versions wrote the path without quotes. Windows then tries every prefix that ends at a
/// space, shortest first, so `C:\Program.exe` would win over `C:\Program Files\...`. Doing the
/// same here never mistakes such a command for the program it was meant to start.
fn program(command: &OsStr) -> Option<PathBuf> {
    const QUOTE: u16 = b'"' as u16;
    let is_space = |unit: &u16| *unit == u16::from(b' ') || *unit == u16::from(b'\t');
    let command: Vec<u16> = command.encode_wide().skip_while(is_space).collect();
    if let Some(quoted) = command.strip_prefix(&[QUOTE]) {
        return existing_program(quoted.split(|unit| *unit == QUOTE).next()?);
    }
    (0..=command.len())
        .filter(|&end| command.get(end).is_none_or(is_space))
        .find_map(|end| existing_program(&command[..end]))
}

/// Only absolute paths: Windows looks others up in places that differ from ours.
fn existing_program(path: &[u16]) -> Option<PathBuf> {
    let mut path = PathBuf::from(OsString::from_wide(path));
    if !path.is_absolute() {
        return None;
    }
    if path.extension().is_none() {
        path.set_extension("exe");
    }
    path.is_file().then_some(path)
}

/// Also sees through letter case, short (8.3) names and links.
fn same_file(one: &Path, other: &Path) -> bool {
    one.as_os_str().eq_ignore_ascii_case(other)
        || matches!((one.canonicalize(), other.canonicalize()), (Ok(one), Ok(other)) if one == other)
}

struct Registry;

impl Registry {
    fn open(path: &str, access: u32) -> io::Result<Option<RegKey>> {
        found(RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, access))
    }
}

fn found<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Store for Registry {
    fn command(&self) -> io::Result<Option<OsString>> {
        match Self::open(RUN_KEY, KEY_QUERY_VALUE)? {
            Some(key) => found(key.get_value(APP_NAME)),
            None => Ok(None),
        }
    }

    fn write_command(&self, command: &OsStr) -> io::Result<()> {
        let (key, _) =
            RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)?;
        key.set_value(APP_NAME, &command)
    }

    fn remove_command(&self) -> io::Result<()> {
        if let Some(key) = Self::open(RUN_KEY, KEY_SET_VALUE)? {
            found(key.delete_value(APP_NAME))?;
        }
        Ok(())
    }

    fn approval(&self) -> io::Result<Option<Vec<u8>>> {
        let Some(key) = Self::open(APPROVAL_KEY, KEY_QUERY_VALUE)? else {
            return Ok(None);
        };
        Ok(found(key.get_raw_value(APP_NAME))?.map(|value| value.bytes.to_vec()))
    }

    fn approve(&self) -> io::Result<()> {
        if let Some(key) = Self::open(APPROVAL_KEY, KEY_SET_VALUE)? {
            key.set_raw_value(
                APP_NAME,
                &RegValue {
                    vtype: RegType::REG_BINARY,
                    bytes: APPROVED.to_vec(),
                },
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use tempfile::TempDir;

    #[derive(Default)]
    struct Fake {
        command: RefCell<Option<OsString>>,
        approval: RefCell<Option<Vec<u8>>>,
        approval_locked: bool,
    }

    impl Store for Fake {
        fn command(&self) -> io::Result<Option<OsString>> {
            Ok(self.command.borrow().clone())
        }
        fn write_command(&self, command: &OsStr) -> io::Result<()> {
            *self.command.borrow_mut() = Some(command.into());
            Ok(())
        }
        fn remove_command(&self) -> io::Result<()> {
            *self.command.borrow_mut() = None;
            Ok(())
        }
        fn approval(&self) -> io::Result<Option<Vec<u8>>> {
            Ok(self.approval.borrow().clone())
        }
        fn approve(&self) -> io::Result<()> {
            if self.approval_locked {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            *self.approval.borrow_mut() = Some(APPROVED.to_vec());
            Ok(())
        }
    }

    const BLOCKED: [u8; 12] = [3, 0, 0, 0, 0x5a, 0x1c, 0x44, 0x10, 0xd2, 0x60, 0xdb, 1];

    /// This copy in `New App\PatchTray.exe` and an older one in `Old App\patchtray.exe`.
    struct Installed {
        dir: TempDir,
        exe: PathBuf,
        legacy: PathBuf,
    }

    fn installed() -> Installed {
        let dir = tempfile::tempdir().unwrap();
        let place = |path: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let (exe, legacy) = (
            place(r"New App\PatchTray.exe"),
            place(r"Old App\patchtray.exe"),
        );
        Installed { dir, exe, legacy }
    }

    /// The way older versions registered themselves.
    fn unquoted(exe: &Path) -> OsString {
        let mut command = exe.as_os_str().to_owned();
        command.push(" --autostart");
        command
    }

    fn holding(command: impl Into<OsString>) -> Fake {
        Fake {
            command: RefCell::new(Some(command.into())),
            ..Fake::default()
        }
    }

    fn enabled_in(store: &impl Store, exe: &Path) -> io::Result<bool> {
        Ok(login_in(store, exe)? == Login::ThisCopy)
    }

    #[test]
    fn an_older_versions_entry_is_reported_but_only_moved_on_request() {
        let at = installed();
        for entry in [unquoted(&at.legacy), command_for(&at.legacy)] {
            let store = holding(entry.clone());
            // Both versions stay installed. Every login finds the same entry.
            for _ in 0..2 {
                assert_eq!(login_in(&store, &at.exe).unwrap(), Login::OtherCopy);
                assert_eq!(login_in(&store, &at.legacy).unwrap(), Login::ThisCopy);
                assert_eq!(store.command.borrow().as_ref(), Some(&entry));
                assert!(store.approval.borrow().is_none());
            }

            assert_eq!(take_over_in(&store, &at.exe).unwrap(), Login::ThisCopy);
            assert_eq!(store.command.borrow().as_ref(), Some(&command_for(&at.exe)));
            assert!(store.approval.borrow().is_none(), "nothing to lift");
            for _ in 0..2 {
                assert_eq!(login_in(&store, &at.exe).unwrap(), Login::ThisCopy);
            }

            // The user turns startup on in the older version again.
            store.write_command(&entry).unwrap();
            assert_eq!(login_in(&store, &at.exe).unwrap(), Login::OtherCopy);
        }
    }

    #[test]
    fn taking_over_never_turns_on_what_windows_does_not_start() {
        let at = installed();
        let gone = at.dir.path().join(r"Gone App\patchtray.exe");
        let entry = |exe: &Path, approval: Option<&[u8]>| Fake {
            command: RefCell::new(Some(unquoted(exe))),
            approval: RefCell::new(approval.map(<[u8]>::to_vec)),
            // Lifting a block would fail, so this also proves nothing tries.
            approval_locked: true,
        };
        for store in [
            Fake::default(),
            entry(&gone, None),
            entry(&at.legacy, Some(&BLOCKED)),
            entry(&at.exe, Some(&BLOCKED)),
        ] {
            let state = || {
                (
                    store.command.borrow().clone(),
                    store.approval.borrow().clone(),
                )
            };
            let before = state();
            assert_eq!(login_in(&store, &at.exe).unwrap(), Login::Nothing);
            assert_eq!(take_over_in(&store, &at.exe).unwrap(), Login::Nothing);
            assert_eq!(state(), before);
        }
        // An entry the user approved in Windows is not blocked.
        let store = entry(&at.legacy, Some(&APPROVED));
        assert_eq!(login_in(&store, &at.exe).unwrap(), Login::OtherCopy);
        assert_eq!(take_over_in(&store, &at.exe).unwrap(), Login::ThisCopy);
        assert_eq!(store.approval.borrow().as_deref(), Some(&APPROVED[..]));
    }

    #[test]
    fn command_quotes_the_path_and_starts_hidden() {
        assert_eq!(
            command_for(Path::new(r"C:\Program Files\PatchTray\PatchTray.exe")),
            OsStr::new(r#""C:\Program Files\PatchTray\PatchTray.exe" --autostart"#)
        );
    }

    #[test]
    fn enabling_and_disabling_round_trips() {
        let (at, store) = (installed(), Fake::default());
        assert!(!enabled_in(&store, &at.exe).unwrap());
        enable_in(&store, &at.exe).unwrap();
        assert!(enabled_in(&store, &at.exe).unwrap());
        assert!(store.approval.borrow().is_none(), "nothing to lift");
        disable_in(&store, &at.exe).unwrap();
        disable_in(&store, &at.exe).unwrap();
        assert!(store.command.borrow().is_none());
    }

    #[test]
    fn an_older_versions_entry_is_not_ours() {
        let at = installed();
        for entry in [unquoted(&at.legacy), command_for(&at.legacy)] {
            let store = holding(entry.clone());
            assert!(!enabled_in(&store, &at.exe).unwrap(), "{entry:?}");
            disable_in(&store, &at.exe).unwrap();
            assert_eq!(store.command.borrow().as_ref(), Some(&entry), "kept");
            enable_in(&store, &at.exe).unwrap();
            assert!(enabled_in(&store, &at.exe).unwrap(), "taken over");
            assert!(!enabled_in(&store, &at.legacy).unwrap());
        }
    }

    #[test]
    fn our_path_is_recognized_however_it_is_written() {
        let at = installed();
        let shouted = PathBuf::from(at.exe.to_str().unwrap().to_ascii_uppercase());
        let roundabout = at.dir.path().join(r"Old App\..\New App\PatchTray.exe");
        let bare = at.exe.with_extension("");
        for path in [&at.exe, &shouted, &roundabout, &bare] {
            let mut padded = OsString::from(" \t");
            padded.push(unquoted(path));
            for entry in [
                unquoted(path),
                command_for(path),
                path.as_os_str().to_owned(),
                padded,
            ] {
                let store = holding(entry.clone());
                assert!(enabled_in(&store, &at.exe).unwrap(), "{entry:?}");
                disable_in(&store, &at.exe).unwrap();
                assert!(store.command.borrow().is_none(), "{entry:?}");
            }
        }
    }

    #[test]
    fn an_unquoted_path_means_what_windows_starts() {
        let at = installed();
        assert_eq!(program(&unquoted(&at.exe)), Some(at.exe.clone()));
        // `New.exe` next to `New App\` is what Windows would run instead.
        let decoy = at.dir.path().join("New.exe");
        std::fs::write(&decoy, "").unwrap();
        assert_eq!(program(&unquoted(&at.exe)), Some(decoy));
        assert!(!enabled_in(&holding(unquoted(&at.exe)), &at.exe).unwrap());
        assert!(enabled_in(&holding(command_for(&at.exe)), &at.exe).unwrap());
    }

    #[test]
    fn our_path_as_a_mere_part_of_the_command_does_not_count() {
        let at = installed();
        let exe = at.exe.to_str().unwrap();
        let legacy = at.legacy.to_str().unwrap();
        for entry in [
            String::new(),
            "\"".into(),
            "\"\" --autostart".into(),
            "   ".into(),
            "PatchTray.exe --autostart".into(),
            format!("{exe}.bak --autostart"),
            format!("\"{exe}.bak\" --autostart"),
            format!("\"{exe} --autostart\""),
            format!("{legacy} \"{exe}\""),
            format!("\"{legacy}\" {exe}"),
            at.exe.parent().unwrap().to_str().unwrap().into(),
        ] {
            assert!(!enabled_in(&holding(&entry), &at.exe).unwrap(), "{entry}");
        }
    }

    #[test]
    fn a_missing_program_is_not_enabled() {
        let at = installed();
        let gone = at.dir.path().join(r"Gone App\PatchTray.exe");
        for entry in [unquoted(&gone), command_for(&gone)] {
            assert!(!enabled_in(&holding(entry), &at.exe).unwrap());
        }
    }

    #[test]
    fn a_task_manager_block_reads_as_disabled_until_the_user_enables_again() {
        let (at, store) = (installed(), Fake::default());
        enable_in(&store, &at.exe).unwrap();
        *store.approval.borrow_mut() = Some(BLOCKED.to_vec());
        assert!(!enabled_in(&store, &at.exe).unwrap());
        enable_in(&store, &at.exe).unwrap();
        assert!(enabled_in(&store, &at.exe).unwrap());
    }

    #[test]
    fn failing_to_lift_a_block_leaves_no_entry() {
        let store = Fake {
            approval: RefCell::new(Some(BLOCKED.to_vec())),
            approval_locked: true,
            ..Fake::default()
        };
        assert!(enable_in(&store, &installed().exe).is_err());
        assert!(store.command.borrow().is_none());
    }

    #[test]
    fn approval_states() {
        assert!(!blocked(None));
        assert!(!blocked(Some(&[])));
        assert!(!blocked(Some(&APPROVED)));
        assert!(!blocked(Some(&[6, 0, 0, 0])));
        assert!(blocked(Some(&BLOCKED)));
        assert!(blocked(Some(&[7, 0, 0, 0])));
    }
}
