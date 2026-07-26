//! Free-tier preset authorization.
//!
//! Authorization is derived from the on-disk preset listing first and from the
//! recorded `active_preset` only as a tie-breaker. `active_preset` is written by
//! Rust after an authorized save, load, rename, or delete — it is deliberately
//! absent from the settings document the frontend may write, so it can never be
//! used to hand a Free installation a second preset slot.

/// The single preset a Free installation may use, if any.
///
/// Resolution order:
/// 1. Exactly one preset on disk — that file, regardless of any recorded name.
///    This is a fact about the filesystem, not mutable state, and it also lets a
///    fresh install with a blank `active_preset` keep working.
/// 2. Otherwise the recorded `active_preset`, when it still exists on disk. This
///    is the lapsed-Pro case: several presets remain and the most recently used
///    one stays available.
/// 3. Otherwise the first preset in the (sorted) listing. The recorded name can
///    be absent or stale — notably right after deleting the active preset while
///    others remain — and without a fallback the installation would be left with
///    no slot it may use and no preset it is allowed to delete. The count is
///    what Free limits, so exposing a deterministic one is no weaker.
/// 4. Nothing on disk, nothing to use.
pub fn free_slot<'a>(existing: &'a [String], active: &str) -> Option<&'a str> {
    if existing.len() == 1 {
        return Some(existing[0].as_str());
    }
    let active = active.trim();
    if !active.is_empty() {
        if let Some(recorded) = existing.iter().find(|name| name.as_str() == active) {
            return Some(recorded.as_str());
        }
    }
    existing.first().map(String::as_str)
}

/// Whether `name` may be created or overwritten. Free may create a preset when
/// none exist, and may otherwise only overwrite its own slot.
pub fn can_save(existing: &[String], active: &str, name: &str, is_pro: bool) -> bool {
    if is_pro || existing.is_empty() {
        return true;
    }
    free_slot(existing, active) == Some(name)
}

/// Whether `name` may be loaded, deleted, or renamed.
pub fn can_access(existing: &[String], active: &str, name: &str, is_pro: bool) -> bool {
    if is_pro {
        return true;
    }
    free_slot(existing, active) == Some(name)
}

/// The presets that may be enumerated for the current entitlement.
pub fn visible(existing: &[String], active: &str, is_pro: bool) -> Vec<String> {
    if is_pro {
        return existing.to_vec();
    }
    free_slot(existing, active)
        .map(|name| vec![name.to_string()])
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn a_single_preset_on_disk_is_the_slot_even_without_a_recorded_name() {
        let existing = names(&["only"]);
        assert_eq!(free_slot(&existing, ""), Some("only"));
        assert_eq!(free_slot(&existing, "stale"), Some("only"));
        assert!(can_access(&existing, "", "only", false));
        assert!(can_save(&existing, "", "only", false));
        assert_eq!(visible(&existing, "", false), names(&["only"]));
    }

    #[test]
    fn free_cannot_create_a_second_preset() {
        let existing = names(&["only"]);
        assert!(!can_save(&existing, "", "another", false));
        assert!(!can_access(&existing, "", "another", false));
    }

    #[test]
    fn free_may_create_the_first_preset() {
        let existing: Vec<String> = Vec::new();
        assert!(can_save(&existing, "", "first", false));
        // Nothing exists yet, so nothing can be loaded or deleted.
        assert!(!can_access(&existing, "", "first", false));
        assert_eq!(free_slot(&existing, "stale"), None);
        assert_eq!(free_slot(&existing, ""), None);
        assert!(visible(&existing, "", false).is_empty());
    }

    #[test]
    fn lapsed_pro_keeps_the_last_active_preset_only() {
        let existing = names(&["alpha", "beta", "gamma"]);
        assert_eq!(free_slot(&existing, "beta"), Some("beta"));
        assert!(can_access(&existing, "beta", "beta", false));
        assert!(can_save(&existing, "beta", "beta", false));
        assert!(!can_access(&existing, "beta", "alpha", false));
        assert!(!can_save(&existing, "beta", "gamma", false));
        assert!(!can_save(&existing, "beta", "new", false));
        assert_eq!(visible(&existing, "beta", false), names(&["beta"]));
    }

    /// A stale or missing recorded name must still leave exactly one usable
    /// slot. Deleting the active preset while others remain is the path that
    /// gets here, and it must not strand the installation with no preset it may
    /// use and none it may delete.
    #[test]
    fn a_stale_or_missing_active_name_falls_back_to_one_deterministic_slot() {
        let existing = names(&["alpha", "beta"]);
        assert_eq!(free_slot(&existing, ""), Some("alpha"));
        assert_eq!(free_slot(&existing, "deleted"), Some("alpha"));
        assert!(can_access(&existing, "deleted", "alpha", false));
        assert!(!can_access(&existing, "deleted", "beta", false));
        assert!(can_save(&existing, "", "alpha", false));
        assert!(!can_save(&existing, "", "beta", false));
        assert!(!can_save(&existing, "", "new", false));
        assert_eq!(visible(&existing, "deleted", false), names(&["alpha"]));
    }

    #[test]
    fn recorded_name_is_trimmed_before_matching() {
        let existing = names(&["alpha", "beta"]);
        assert_eq!(free_slot(&existing, "  beta  "), Some("beta"));
        assert_eq!(free_slot(&existing, "   "), Some("alpha"));
    }

    #[test]
    fn pro_is_unrestricted() {
        let existing = names(&["alpha", "beta", "gamma"]);
        assert!(can_save(&existing, "", "delta", true));
        assert!(can_access(&existing, "", "gamma", true));
        assert_eq!(visible(&existing, "", true), existing);
        assert_eq!(visible(&[], "", true), Vec::<String>::new());
    }
}
