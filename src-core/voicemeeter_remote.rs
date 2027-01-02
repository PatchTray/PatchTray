use crate::audio_config::{VmObservability, VoiceMeeterObservation};

pub trait RemoteApi: Send {
    fn login(&mut self) -> i32;
    fn logout(&mut self) -> i32;
    fn is_parameters_dirty(&mut self) -> i32;
    fn voicemeeter_type(&mut self) -> Result<u8, i32>;
    fn get_float(&mut self, name: &str) -> Result<f32, i32>;
    fn get_string(&mut self, name: &str) -> Result<String, i32>;
}

pub struct RemoteObserver<A: RemoteApi> {
    api: A,
    logged_in: bool,
    generation: u64,
    last: Option<VoiceMeeterObservation>,
}

impl<A: RemoteApi> RemoteObserver<A> {
    pub fn new(api: A) -> Self {
        Self {
            api,
            logged_in: false,
            generation: 0,
            last: None,
        }
    }

    pub fn poll(&mut self) -> Option<VoiceMeeterObservation> {
        if !self.logged_in {
            if self.api.login() < 0 {
                return self.changed(disconnected_observation());
            }
            self.logged_in = true;
        }

        let dirty = self.api.is_parameters_dirty();
        if dirty < 0 {
            self.disconnect();
            return self.changed(disconnected_observation());
        }
        if dirty == 0 && self.last.is_some() {
            return None;
        }

        let vm_type = match self.api.voicemeeter_type() {
            Ok(value @ 1..=3) => value,
            _ => {
                self.disconnect();
                return self.changed(disconnected_observation());
            }
        };
        let option_sr = match self.api.get_float("Option.sr") {
            Ok(value) if value.is_finite() && value >= 0.0 => value.round() as u32,
            _ => {
                self.disconnect();
                return self.changed(disconnected_observation());
            }
        };
        if option_sr == 0 {
            self.disconnect();
            return self.changed(disconnected_observation());
        }
        let width = match vm_type {
            2 => 22,
            3 => 34,
            _ => 0,
        };
        let a1_device_name = self
            .api
            .get_string("Bus[0].device.name")
            .ok()
            .filter(|v| !v.is_empty());
        let a1_sample_rate_hz = self
            .api
            .get_float("Bus[0].device.sr")
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.round() as u32);
        let mut patch_insert = Vec::with_capacity(width);
        for index in 0..width {
            match self.api.get_float(&format!("Patch.Insert[{index}]")) {
                Ok(value) => patch_insert.push(value >= 0.5),
                Err(_) => {
                    self.disconnect();
                    return self.changed(disconnected_observation());
                }
            }
        }
        self.changed(VoiceMeeterObservation {
            status: VmObservability::Connected,
            voicemeeter_type: Some(vm_type),
            option_sample_rate_hz: option_sr,
            a1_device_name,
            a1_sample_rate_hz,
            patch_insert,
            observation_generation: 0,
        })
    }

    fn disconnect(&mut self) {
        if self.logged_in {
            let _ = self.api.logout();
        }
        self.logged_in = false;
    }

    fn changed(&mut self, mut next: VoiceMeeterObservation) -> Option<VoiceMeeterObservation> {
        if self
            .last
            .as_ref()
            .is_some_and(|last| same_payload(last, &next))
        {
            return None;
        }
        self.generation = self.generation.wrapping_add(1).max(1);
        next.observation_generation = self.generation;
        self.last = Some(next.clone());
        Some(next)
    }
}

impl<A: RemoteApi> Drop for RemoteObserver<A> {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn disconnected_observation() -> VoiceMeeterObservation {
    VoiceMeeterObservation {
        status: VmObservability::Disconnected,
        voicemeeter_type: None,
        option_sample_rate_hz: 0,
        a1_device_name: None,
        a1_sample_rate_hz: None,
        patch_insert: Vec::new(),
        observation_generation: 0,
    }
}

fn same_payload(a: &VoiceMeeterObservation, b: &VoiceMeeterObservation) -> bool {
    a.status == b.status
        && a.voicemeeter_type == b.voicemeeter_type
        && a.option_sample_rate_hz == b.option_sample_rate_hz
        && a.a1_device_name == b.a1_device_name
        && a.a1_sample_rate_hz == b.a1_sample_rate_hz
        && a.patch_insert == b.patch_insert
}

#[cfg(windows)]
mod platform {
    use super::RemoteApi;
    use libloading::Library;
    use std::ffi::{c_char, CString};
    use std::path::{Path, PathBuf};
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    use winreg::RegKey;

    const UNINSTALL_ROOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    const UNINSTALL_KEY_PREFIX: &str = "vb:voicemeeter ";
    const DISPLAY_NAME_PREFIX: &str = "voicemeeter, the virtual mixing console";
    type NoArg = unsafe extern "C" fn() -> i32;
    type GetType = unsafe extern "C" fn(*mut i32) -> i32;
    type GetFloat = unsafe extern "C" fn(*const c_char, *mut f32) -> i32;
    type GetString = unsafe extern "C" fn(*const c_char, *mut c_char) -> i32;

    pub struct DynamicRemote {
        _library: Library,
        login: NoArg,
        logout: NoArg,
        dirty: NoArg,
        get_type: GetType,
        get_float_fn: GetFloat,
        get_string_fn: GetString,
    }

    impl DynamicRemote {
        pub fn discover() -> Option<Self> {
            for install_dir in discover_install_directories() {
                let Some(dll) = verified_remote_dll(&install_dir) else {
                    continue;
                };
                if let Some(remote) = Self::load(&dll) {
                    return Some(remote);
                }
            }
            None
        }

        fn load(dll: &Path) -> Option<Self> {
            // The path is registry-derived and the filename is fixed. We never
            // search PATH/current-directory or load the 32-bit DLL.
            unsafe {
                let library = Library::new(dll).ok()?;
                let login = *library.get::<NoArg>(b"VBVMR_Login\0").ok()?;
                let logout = *library.get::<NoArg>(b"VBVMR_Logout\0").ok()?;
                let dirty = *library.get::<NoArg>(b"VBVMR_IsParametersDirty\0").ok()?;
                let get_type = *library.get::<GetType>(b"VBVMR_GetVoicemeeterType\0").ok()?;
                let get_float_fn = *library.get::<GetFloat>(b"VBVMR_GetParameterFloat\0").ok()?;
                let get_string_fn = *library
                    .get::<GetString>(b"VBVMR_GetParameterStringA\0")
                    .ok()?;
                Some(Self {
                    _library: library,
                    login,
                    logout,
                    dirty,
                    get_type,
                    get_float_fn,
                    get_string_fn,
                })
            }
        }
    }

    fn discover_install_directories() -> Vec<PathBuf> {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let mut directories = Vec::new();

        // VoiceMeeter is currently registered by its 32-bit installer even
        // though PatchTray must load VoicemeeterRemote64.dll. Older releases
        // have also appeared in the native registry view, so inspect both.
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let Ok(uninstall) = hklm.open_subkey_with_flags(UNINSTALL_ROOT, KEY_READ | view) else {
                continue;
            };
            for key_name in uninstall.enum_keys().flatten() {
                let Ok(key) = uninstall.open_subkey_with_flags(&key_name, KEY_READ) else {
                    continue;
                };
                let Ok(display_name) = key.get_value::<String, _>("DisplayName") else {
                    continue;
                };
                if !is_voicemeeter_uninstall_entry(&key_name, &display_name) {
                    continue;
                }

                let install_dir = key
                    .get_value::<String, _>("InstallDir")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .map(PathBuf::from)
                    .or_else(|| {
                        key.get_value::<String, _>("UninstallString")
                            .ok()
                            .and_then(uninstall_parent)
                    });
                if let Some(install_dir) = install_dir {
                    if !directories.iter().any(|existing| existing == &install_dir) {
                        directories.push(install_dir);
                    }
                }
            }
        }

        directories
    }

    fn is_voicemeeter_uninstall_entry(key_name: &str, display_name: &str) -> bool {
        key_name
            .to_ascii_lowercase()
            .starts_with(UNINSTALL_KEY_PREFIX)
            && display_name
                .trim()
                .to_ascii_lowercase()
                .starts_with(DISPLAY_NAME_PREFIX)
    }

    fn verified_remote_dll(install_dir: &Path) -> Option<PathBuf> {
        let install_dir = install_dir.canonicalize().ok()?;
        let dll = install_dir
            .join("VoicemeeterRemote64.dll")
            .canonicalize()
            .ok()?;
        if dll.is_file() && dll.parent() == Some(install_dir.as_path()) {
            Some(dll)
        } else {
            None
        }
    }

    fn uninstall_parent(raw: String) -> Option<PathBuf> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let executable = if let Some(rest) = trimmed.strip_prefix('"') {
            rest.split_once('"').map(|(path, _)| path).unwrap_or(rest)
        } else {
            // The current VoiceMeeter installer stores an unquoted executable
            // path containing spaces. Splitting on whitespace would reduce it
            // to `C:\Program`; use the executable suffix as the boundary.
            let lower = trimmed.to_ascii_lowercase();
            let end = lower.find(".exe").map(|index| index + 4)?;
            &trimmed[..end]
        };
        let executable = PathBuf::from(executable.trim());
        let filename = executable.file_name()?.to_str()?.to_ascii_lowercase();
        if !filename.starts_with("voicemeeter") || !filename.ends_with("setup.exe") {
            return None;
        }
        executable.parent().map(PathBuf::from)
    }

    impl RemoteApi for DynamicRemote {
        fn login(&mut self) -> i32 {
            unsafe { (self.login)() }
        }
        fn logout(&mut self) -> i32 {
            unsafe { (self.logout)() }
        }
        fn is_parameters_dirty(&mut self) -> i32 {
            unsafe { (self.dirty)() }
        }
        fn voicemeeter_type(&mut self) -> Result<u8, i32> {
            let mut value = 0;
            let code = unsafe { (self.get_type)(&mut value) };
            if code < 0 {
                Err(code)
            } else {
                Ok(value as u8)
            }
        }
        fn get_float(&mut self, name: &str) -> Result<f32, i32> {
            let name = CString::new(name).map_err(|_| -1)?;
            let mut value = 0.0;
            let code = unsafe { (self.get_float_fn)(name.as_ptr(), &mut value) };
            if code < 0 {
                Err(code)
            } else {
                Ok(value)
            }
        }
        fn get_string(&mut self, name: &str) -> Result<String, i32> {
            let name = CString::new(name).map_err(|_| -1)?;
            let mut buffer = [0 as c_char; 512];
            let code = unsafe { (self.get_string_fn)(name.as_ptr(), buffer.as_mut_ptr()) };
            if code < 0 {
                return Err(code);
            }
            let bytes = buffer
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect::<Vec<_>>();
            Ok(String::from_utf8_lossy(&bytes).trim().to_string())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn accepts_versioned_voicemeeter_uninstall_entries_only() {
            assert!(is_voicemeeter_uninstall_entry(
                "VB:Voicemeeter {17359A74-1236-5467}",
                "Voicemeeter, The Virtual Mixing Console",
            ));
            assert!(!is_voicemeeter_uninstall_entry(
                "VB:VBCABLE {87459874-1236-4469}",
                "VBCABLE, The Virtual Audio Cable",
            ));
            assert!(!is_voicemeeter_uninstall_entry(
                "Unrelated Application",
                "Voicemeeter, The Virtual Mixing Console",
            ));
        }

        #[test]
        fn parses_quoted_and_unquoted_installer_paths_with_spaces() {
            let expected = PathBuf::from(r"C:\Program Files (x86)\VB\Voicemeeter");
            assert_eq!(
                uninstall_parent(
                    r"C:\Program Files (x86)\VB\Voicemeeter\Voicemeeter8Setup.exe".into(),
                ),
                Some(expected.clone()),
            );
            assert_eq!(
                uninstall_parent(
                    r#""C:\Program Files (x86)\VB\Voicemeeter\Voicemeeter8Setup.exe" /uninstall"#
                        .into(),
                ),
                Some(expected),
            );
            assert_eq!(
                uninstall_parent(r"C:\Program Files\Other\uninstall.exe".into()),
                None,
            );
        }

        #[test]
        #[ignore = "requires an installed 64-bit VoiceMeeter Remote DLL"]
        fn discovers_installed_voicemeeter_remote() {
            assert!(DynamicRemote::discover().is_some());
        }

        #[test]
        #[ignore = "requires VoiceMeeter Potato to be running"]
        fn reads_live_potato_observation() {
            let remote = DynamicRemote::discover().expect("VoiceMeeter Remote DLL");
            let observation = crate::voicemeeter_remote::RemoteObserver::new(remote)
                .poll()
                .expect("initial VoiceMeeter observation");
            assert_eq!(
                observation.status,
                crate::audio_config::VmObservability::Connected
            );
            assert_eq!(observation.voicemeeter_type, Some(3));
            assert_eq!(observation.patch_insert.len(), 34);
            assert!(observation.option_sample_rate_hz > 0);
        }
    }
}

#[cfg(windows)]
pub type SystemRemoteObserver = RemoteObserver<platform::DynamicRemote>;

#[cfg(windows)]
pub fn discover() -> Option<SystemRemoteObserver> {
    platform::DynamicRemote::discover().map(RemoteObserver::new)
}

#[cfg(not(windows))]
pub struct SystemRemoteObserver;
#[cfg(not(windows))]
impl SystemRemoteObserver {
    pub fn poll(&mut self) -> Option<VoiceMeeterObservation> {
        None
    }
}
#[cfg(not(windows))]
pub fn discover() -> Option<SystemRemoteObserver> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeApi {
        login_result: i32,
        login_count: usize,
        dirty: i32,
        vm_type: u8,
        values: HashMap<String, f32>,
        logout_count: usize,
    }
    impl RemoteApi for FakeApi {
        fn login(&mut self) -> i32 {
            self.login_count += 1;
            self.login_result
        }
        fn logout(&mut self) -> i32 {
            self.logout_count += 1;
            0
        }
        fn is_parameters_dirty(&mut self) -> i32 {
            self.dirty
        }
        fn voicemeeter_type(&mut self) -> Result<u8, i32> {
            Ok(self.vm_type)
        }
        fn get_float(&mut self, name: &str) -> Result<f32, i32> {
            self.values.get(name).copied().ok_or(-2)
        }
        fn get_string(&mut self, name: &str) -> Result<String, i32> {
            if name == "Bus[0].device.name" {
                Ok("A1 Device".into())
            } else {
                Err(-2)
            }
        }
    }
    fn fake(vm_type: u8, width: usize) -> FakeApi {
        let mut values = HashMap::from([
            ("Option.sr".into(), 48_000.0),
            ("Bus[0].device.sr".into(), 48_000.0),
        ]);
        for index in 0..width {
            values.insert(format!("Patch.Insert[{index}]"), (index % 2) as f32);
        }
        FakeApi {
            login_result: 0,
            login_count: 0,
            dirty: 1,
            vm_type,
            values,
            logout_count: 0,
        }
    }
    #[test]
    fn fake_table_pins_type_two_and_three_widths_and_changed_only() {
        let mut banana = RemoteObserver::new(fake(2, 22));
        let first = banana.poll().unwrap();
        assert_eq!(first.patch_insert.len(), 22);
        banana.api.dirty = 0;
        assert!(banana.poll().is_none());
        let potato = RemoteObserver::new(fake(3, 34)).poll().unwrap();
        assert_eq!(potato.patch_insert.len(), 34);
        assert!(potato
            .patch_insert
            .iter()
            .enumerate()
            .all(|(index, value)| *value == (index % 2 == 1)));
        let standard = RemoteObserver::new(fake(1, 0)).poll().unwrap();
        assert_eq!(standard.voicemeeter_type, Some(1));
        assert!(standard.patch_insert.is_empty());
    }
    #[test]
    fn negative_remote_result_logs_out_and_reports_disconnect() {
        let mut observer = RemoteObserver::new(fake(2, 22));
        assert_eq!(observer.poll().unwrap().status, VmObservability::Connected);
        observer.api.dirty = -1;
        assert_eq!(
            observer.poll().unwrap().status,
            VmObservability::Disconnected
        );
        assert_eq!(observer.api.logout_count, 1);
        observer.api.dirty = 1;
        assert_eq!(observer.poll().unwrap().status, VmObservability::Connected);
        assert_eq!(observer.api.login_count, 2);
    }
    #[test]
    fn option_sample_rate_zero_is_engine_stopped_and_reconnects() {
        let mut api = fake(2, 22);
        api.values.insert("Option.sr".into(), 0.0);
        let mut observer = RemoteObserver::new(api);
        let stopped = observer.poll().unwrap();
        assert_eq!(stopped.status, VmObservability::Disconnected);
        assert_eq!(stopped.option_sample_rate_hz, 0);
        assert_eq!(observer.api.logout_count, 1);
    }
}
