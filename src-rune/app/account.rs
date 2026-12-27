//! Account actions. `controls` and `license_manager` own every entitlement
//! rule: this only runs them off the frame thread and reads the outcome back.
use super::*;
use crate::{
    license_manager::{self, LicenseServiceError, LocalLicenseState},
    state::AppLicenseState,
};
use rune::{LiveRegion, TextEdit, Tx};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Mutex,
};

pub const PRICING_URL: &str = "https://patchtray.io/pricing";
const CODE_LENGTH: usize = 10;

// One license writer at a time. The launch check holds this only to store its
// answer, never while it waits for the network, so it can't delay a user action.
static WRITER: Mutex<()> = Mutex::new(());

#[derive(Default)]
pub struct AccountExtras {
    /// The key of the button whose request is running, so it can say so.
    pub work: Option<&'static str>,
    /// Asking before this device gives up its activation.
    pub confirming: bool,
    /// The service's reply once a recovery code was requested.
    pub sent: Option<String>,
    pub note: String,
    pub error: bool,
    pub checking: bool,
}

impl AccountExtras {
    /// Forget prompts and messages as the dialog closes. A requested recovery
    /// code stays requested: people leave the dialog to read their email.
    pub fn close(&mut self) {
        self.confirming = false;
        if self.work.is_none() {
            self.note.clear();
            self.error = false;
        }
    }
}

impl State {
    /// Once at launch: renew a stored lease that has reached its refresh date.
    /// Offline is normal here, so a failed check stays silent.
    pub fn refresh_if_due(&mut self) {
        if self.account.checking {
            return;
        }
        let (Some(license), Some(handle)) =
            (self.host.as_ref().map(|h| h.license.clone()), self.reply())
        else {
            return;
        };
        let Some(local) = license
            .state
            .read()
            .ok()
            .and_then(|held| held.clone())
            .filter(license_manager::should_refresh)
        else {
            return;
        };
        self.account.checking = true;
        runtime::pool().spawn_blocking(move||{
            let answer=catch_unwind(AssertUnwindSafe(||license_manager::validate_license(&local)));
            let changed=answer.is_ok_and(|answer|store(&license,&local,Verdict::of(&local,answer)));
            handle.update_if(move|s,_|{
                s.account.checking=false;
                if !changed || s.closing {return false;}
                let was_pro=s.license.is_pro;
                s.sync_license();
                if was_pro && !s.license.is_pro {
                    s.notice("Your Pro license is no longer active on this device. Open the License & Pro tiers tab of the settings for options.");
                }
                true
            });
        });
    }

    pub fn activate_license(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        let key = self.key.text.trim().to_owned();
        let ring = tx.by_keys();
        if key.is_empty() {
            self.tell(
                "Paste the license key from your purchase email first.",
                true,
                tx,
            );
            tx.focus("license-key", ring);
            return;
        }
        self.license_work(
            "license-activate",
            tx,
            move |license| controls::activate_license(key, license),
            move |s, result, tx| match result {
                Ok(_) => s.license_ready(ring, tx),
                Err(e) => {
                    s.tell(e, true, tx);
                    s.license_focus("license-key", ring, tx);
                }
            },
        );
    }

    pub fn refresh_license(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        let ring = tx.by_keys();
        self.license_work(
            "license-refresh",
            tx,
            controls::refresh_license,
            move |s, result, tx| {
                match result {
                    Ok(_) => s.license_ready(ring, tx),
                    // The lease may also have lapsed since the view last read it.
                    Err(e) => {
                        s.sync_license();
                        s.tell(e, true, tx);
                    }
                }
            },
        );
    }

    pub fn ask_deactivate(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        self.account.confirming = true;
        self.account.note.clear();
        tx.focus_when_shown("license-keep", tx.by_keys());
    }
    pub fn keep_license(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        self.account.confirming = false;
        self.account.note.clear();
        tx.focus_when_shown("license-deactivate", tx.by_keys());
    }
    pub fn deactivate_license(&mut self, tx: &mut Tx) {
        // Only the confirmation offers this, and it must still be showing.
        if self.licensing || !self.account.confirming {
            return;
        }
        let ring = tx.by_keys();
        self.license_work(
            "license-deactivate-now",
            tx,
            controls::deactivate_license,
            move |s, result, tx| match result {
                Ok(()) => {
                    s.account.confirming = false;
                    s.sync_license();
                    s.tell(
                        "This device now uses PatchTray Free. Your presets are still on disk.",
                        false,
                        tx,
                    );
                    s.license_focus("license-key", ring, tx);
                }
                Err(e) => s.tell(e, true, tx),
            },
        );
    }

    pub fn start_recovery(&mut self, tx: &mut Tx) {
        // An administrator renews and replaces the keys they manage.
        if self.licensing || self.license_managed() {
            return;
        }
        self.recovering = true;
        self.account.confirming = false;
        self.account.note.clear();
        tx.focus_when_shown("license-email", tx.by_keys());
    }
    pub fn cancel_recovery(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        self.end_recovery();
        self.account.note.clear();
        tx.focus_when_shown("license-recover", tx.by_keys());
    }
    pub fn change_recovery_email(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        self.account.sent = None;
        self.account.note.clear();
        self.code = TextEdit::new("").secure();
        tx.focus_when_shown("license-email", tx.by_keys());
    }
    pub fn send_recovery_code(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        let email = self.email.text.trim().to_owned();
        let ring = tx.by_keys();
        if !looks_like_email(&email) {
            self.tell(
                "Enter the email address you used to buy PatchTray Pro.",
                true,
                tx,
            );
            tx.focus("license-email", ring);
            return;
        }
        let button = if self.account.sent.is_some() {
            "license-resend"
        } else {
            "license-send"
        };
        self.license_work(
            button,
            tx,
            move |_| controls::request_license_recovery(email),
            move |s, result, tx| {
                match result {
                    Ok(reply) => {
                        let text = sent_message(&reply.message, reply.expires_in_seconds);
                        // Short-lived and copied by eye, so it starts out readable.
                        s.code = TextEdit::new("").secure().revealed(true);
                        s.tell(text.clone(), false, tx);
                        s.account.note.clear();
                        s.account.sent = Some(text);
                        s.license_focus("license-code", ring, tx);
                    }
                    Err(e) => s.tell(e, true, tx),
                }
            },
        );
    }
    pub fn recover_license(&mut self, tx: &mut Tx) {
        if self.licensing {
            return;
        }
        let email = self.email.text.trim().to_owned();
        let ring = tx.by_keys();
        let Some(code) = recovery_code(&self.code.text) else {
            self.tell(
                format!("Enter all {CODE_LENGTH} letters and numbers from the email."),
                true,
                tx,
            );
            tx.focus("license-code", ring);
            return;
        };
        self.license_work(
            "license-replace",
            tx,
            move |license| controls::confirm_license_recovery(email, code, license),
            move |s, result, tx| match result {
                Ok(_) => s.license_ready(ring, tx),
                Err(e) => {
                    s.tell(e, true, tx);
                    s.license_focus("license-code", ring, tx);
                }
            },
        );
    }

    pub fn open_pricing(&mut self, tx: &mut Tx) {
        self.browse(PRICING_URL, tx);
    }
    /// Opens a page in the default browser. If that fails, somebody can still go there.
    pub(crate) fn browse(&mut self, url: &'static str, tx: &mut Tx) {
        let queued = tx.open_url_then(url, move |s: &mut State, result, tx| {
            if result.is_err() {
                s.browser_failed(url, tx);
            }
        });
        if queued.is_err() {
            self.browser_failed(url, tx);
        }
    }
    pub(crate) fn browser_failed(&mut self, url: &str, tx: &mut Tx) {
        self.tell(
            format!("Your browser did not open. Visit {url} instead."),
            true,
            tx,
        );
    }

    pub fn toggle_key(&mut self) {
        let show = !self.key.is_revealed();
        self.key.set_revealed(show);
    }
    pub fn toggle_code(&mut self) {
        let show = !self.code.is_revealed();
        self.code.set_revealed(show);
    }

    pub fn license_managed(&self) -> bool {
        self.license.management_mode.as_deref() == Some("admin")
    }

    fn license_work<T: Send + 'static>(
        &mut self,
        button: &'static str,
        tx: &mut Tx,
        run: impl FnOnce(&AppLicenseState) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut State, Result<T, String>, &mut Tx) + Send + 'static,
    ) {
        if self.licensing {
            return;
        }
        let (Some(license), Some(handle)) =
            (self.host.as_ref().map(|h| h.license.clone()), self.reply())
        else {
            self.tell("License services are unavailable in this view.", true, tx);
            return;
        };
        self.licensing = true;
        self.account.work = Some(button);
        self.tell("Contacting the license service…", false, tx);
        runtime::pool().spawn_blocking(move || {
            let result = {
                let _turn = WRITER.lock().unwrap_or_else(|e| e.into_inner());
                // An unexpected panic must not leave the dialog busy for good.
                catch_unwind(AssertUnwindSafe(|| run(&license))).unwrap_or_else(|_| {
                    Err("The license request stopped unexpectedly. Try again.".into())
                })
            };
            handle.update(move |s, tx| {
                s.licensing = false;
                s.account.work = None;
                if !s.closing {
                    done(s, result, tx);
                }
            });
        });
    }

    /// The engine authorizes patches from `AppLicenseState`, so the view shows
    /// exactly what it holds instead of a copy carried back by a worker.
    fn sync_license(&mut self) {
        let Some(host) = &self.host else {
            return;
        };
        self.license = controls::get_license_info(&host.license);
        self.refresh_presets();
    }

    fn license_ready(&mut self, ring: bool, tx: &mut Tx) {
        self.sync_license();
        self.end_recovery();
        if self.license.is_pro {
            self.key = TextEdit::new("").secure();
            self.tell("PatchTray Pro is active on this device.", false, tx);
        } else if self.license_managed() {
            self.tell("No active renewal yet. Contact your PatchTray administrator if you expected access.",true,tx);
        } else {
            self.tell(
                "The license service replied, but Pro is not active on this device yet.",
                true,
                tx,
            );
        }
        self.license_focus("license-refresh", ring, tx);
    }

    fn end_recovery(&mut self) {
        self.recovering = false;
        self.account.sent = None;
        self.code = TextEdit::new("").secure();
    }

    /// Say it where the user is: in the open dialog, or in the main window if
    /// they closed it while the request was running.
    fn tell(&mut self, text: impl Into<String>, error: bool, tx: &mut Tx) {
        let text = text.into();
        if self.dialog == Dialog::License {
            tx.announce(
                text.clone(),
                if error {
                    LiveRegion::Assertive
                } else {
                    LiveRegion::Polite
                },
            );
        } else if error {
            self.fail(&text);
        } else {
            self.notice(text.clone());
        }
        self.account.error = error;
        self.account.note = text;
    }

    fn license_focus(&self, key: &str, ring: bool, tx: &mut Tx) {
        if self.dialog == Dialog::License {
            tx.focus_when_shown(key, ring);
        }
    }
}

/// What the launch check means for the stored license.
enum Verdict {
    Replace(Box<LocalLicenseState>),
    Remove,
    Reread,
    Keep,
}

impl Verdict {
    fn of(
        local: &LocalLicenseState,
        answer: Result<LocalLicenseState, LicenseServiceError>,
    ) -> Self {
        match answer {
            Ok(updated) => Self::Replace(Box::new(updated)),
            // An administrator can renew this term, so its key has to survive.
            Err(e) if e.is_expired() && local.management_mode == "admin" => Self::Reread,
            Err(e) if e.is_terminal() => Self::Remove,
            Err(_) => Self::Keep,
        }
    }
}

/// Store the launch check's answer unless the user activated, recovered or
/// deactivated meanwhile. Returns whether the view should read it again.
fn store(license: &AppLicenseState, checked: &LocalLicenseState, verdict: Verdict) -> bool {
    let _turn = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let current = license.state.read().ok().is_some_and(|held| {
        held.as_ref().is_some_and(|now| {
            now.license_key == checked.license_key
                && now.instance_id == checked.instance_id
                && now.lease == checked.lease
        })
    });
    if !current {
        return false;
    }
    let next = match verdict {
        Verdict::Keep => return false,
        Verdict::Reread => return true,
        // The new lease is still good for this run if the disk refuses it.
        Verdict::Replace(updated) => {
            let _ = license_manager::save_local_license(&license.license_path, &updated);
            Some(*updated)
        }
        Verdict::Remove => {
            let _ = license_manager::delete_local_license(&license.license_path);
            None
        }
    };
    let Ok(mut held) = license.state.write() else {
        return false;
    };
    *held = next;
    true
}

fn looks_like_email(value: &str) -> bool {
    !value.contains(char::is_whitespace)
        && value
            .rsplit_once('@')
            .is_some_and(|(name, domain)| !name.is_empty() && !domain.is_empty())
}

/// Codes arrive as XXXXX-XXXXX. Accept any case, spacing or dashes.
fn recovery_code(typed: &str) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == CODE_LENGTH).then_some(code)
}

fn sent_message(reply: &str, seconds: u64) -> String {
    let minutes = seconds.div_ceil(60).max(1);
    format!(
        "{} The code expires in {minutes} minute{}.",
        reply.trim(),
        if minutes == 1 { "" } else { "s" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::Path, sync::RwLock};

    fn stored(key: &str, lease: &str) -> LocalLicenseState {
        LocalLicenseState {
            schema_version: 2,
            provider: "patchtray".into(),
            management_mode: "customer".into(),
            license_key: key.into(),
            instance_id: "activation".into(),
            machine_uid: "machine".into(),
            customer_name: None,
            customer_email: None,
            product_name: None,
            status: "active".into(),
            activated_at: 0,
            last_verified_at: 0,
            device_id: None,
            device_hash: None,
            lease: Some(lease.into()),
            max_activations: None,
            refresh_after: None,
            valid_until: None,
        }
    }
    fn holding(dir: &Path, held: Option<LocalLicenseState>) -> AppLicenseState {
        let license_path = dir.join("license.dat");
        std::fs::write(&license_path, b"before").unwrap();
        AppLicenseState {
            state: RwLock::new(held),
            license_path,
        }
    }
    fn lease(license: &AppLicenseState) -> Option<String> {
        license
            .state
            .read()
            .unwrap()
            .as_ref()
            .and_then(|held| held.lease.clone())
    }

    #[test]
    fn a_late_launch_check_never_overrides_what_the_user_did_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let checked = stored("old", "one");
        for held in [None, Some(stored("new", "one")), Some(stored("old", "two"))] {
            let expected = held.as_ref().and_then(|h| h.lease.clone());
            let license = holding(dir.path(), held);
            assert!(!store(&license, &checked, Verdict::Remove));
            assert!(!store(
                &license,
                &checked,
                Verdict::Replace(Box::new(stored("old", "late")))
            ));
            assert_eq!(lease(&license), expected);
            assert_eq!(std::fs::read(&license.license_path).unwrap(), b"before");
        }
    }

    #[test]
    fn only_a_definite_answer_touches_the_stored_license() {
        let dir = tempfile::tempdir().unwrap();
        let checked = stored("old", "one");
        let license = holding(dir.path(), Some(checked.clone()));
        assert!(!store(&license, &checked, Verdict::Keep));
        assert!(store(&license, &checked, Verdict::Reread));
        assert_eq!(lease(&license).as_deref(), Some("one"));
        assert_eq!(std::fs::read(&license.license_path).unwrap(), b"before");

        assert!(store(
            &license,
            &checked,
            Verdict::Replace(Box::new(stored("old", "two")))
        ));
        assert_eq!(lease(&license).as_deref(), Some("two"));
        assert_ne!(std::fs::read(&license.license_path).unwrap(), b"before");

        assert!(store(&license, &stored("old", "two"), Verdict::Remove));
        assert_eq!(lease(&license), None);
        assert!(!license.license_path.exists());
    }

    #[test]
    fn recovery_input_is_forgiving_but_complete() {
        assert_eq!(
            recovery_code(" abcde-12345 ").as_deref(),
            Some("ABCDE12345")
        );
        assert_eq!(recovery_code("ABCDE 1234"), None);
        assert_eq!(recovery_code("ABCDE-123456"), None);
        assert!(looks_like_email("you@example.com"));
        for bad in ["", "you", "@example.com", "you@", "you @example.com"] {
            assert!(!looks_like_email(bad), "{bad}");
        }
        assert_eq!(
            sent_message("Sent. ", 900),
            "Sent. The code expires in 15 minutes."
        );
        assert_eq!(
            sent_message("Sent.", 0),
            "Sent. The code expires in 1 minute."
        );
    }

    #[test]
    fn closing_keeps_a_requested_code_but_not_a_deactivation_prompt() {
        let mut account = AccountExtras {
            confirming: true,
            sent: Some("sent".into()),
            note: "note".into(),
            error: true,
            ..Default::default()
        };
        account.close();
        assert!(!account.confirming && !account.error && account.note.is_empty());
        assert!(account.sent.is_some());
    }
}
