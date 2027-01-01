//! A friendly name is never enough to restore an output level. Keep the last
//! eight successful routes, bound to their endpoint IDs and channel layout.
use super::*;
use crate::{audio_config::DeviceDescriptor, settings::RememberedRoute};
use std::collections::HashSet;
#[cfg(test)]
mod tests;

/// Names the hardware behind a route. Unlike the catalog ID, it stays the same
/// when Windows groups the same two endpoints differently.
fn route_id(device: &AudioDeviceConfig) -> String {
    device
        .shared_route()
        .map_or_else(|| controls::session_catalog_id(device), |route| route.id())
}

/// Older settings store the catalog ID of the route instead.
fn is_route(id: &str, device: &AudioDeviceConfig) -> bool {
    !id.is_empty() && (id == route_id(device) || id == controls::session_catalog_id(device))
}

impl State {
    /// The catalog row that opens these exact endpoints today. Its container,
    /// and so its catalog ID, can differ from the device's.
    pub(super) fn current_row(&self, device: &AudioDeviceConfig) -> Option<&DeviceDescriptor> {
        controls::resolve_descriptor(&self.picker.catalog.descriptors, device)
            .filter(|row| row.duplex)
    }

    /// Whether `caps` were probed for these endpoints. Check the revision too
    /// before relying on them for a new stream.
    pub(super) fn caps_describe(
        &self,
        caps: &DeviceCapabilities,
        device: &AudioDeviceConfig,
    ) -> bool {
        controls::capabilities_describe(&self.picker.catalog.descriptors, caps, device)
    }

    /// Replaces catalog IDs from older settings while they can still be told
    /// apart. After a regrouping nothing links them to their endpoints.
    pub(super) fn adopt_route_ids(&mut self) {
        let rows = &self.picker.catalog.descriptors;
        let saved = self.settings.audio_device.as_ref();
        let p = &mut self.settings.preferences.native;
        let adopt = |id: &mut String| {
            let route = saved
                .filter(|device| is_route(id, device))
                .map(route_id)
                .or_else(|| {
                    let row = rows.iter().find(|row| row.catalog_id == *id)?;
                    Some(row.shared_route()?.id())
                });
            if let Some(route) = route {
                *id = route;
            }
        };
        adopt(&mut p.confirmed_route);
        // The newest entry has the level that was last used on this hardware.
        let mut seen = HashSet::from([p.confirmed_route.clone()]);
        p.recent_routes.retain_mut(|route| {
            adopt(&mut route.id);
            seen.insert(route.id.clone())
        });
    }

    pub(super) fn levels_for(&self, device: &AudioDeviceConfig) -> Option<(f64, f64)> {
        let layout = device
            .last_layout_fingerprint
            .as_deref()
            .filter(|v| !v.is_empty())?;
        let p = &self.settings.preferences.native;
        let (i, o) = if is_route(&p.confirmed_route, device) {
            // A previous single-route file carries its layout on audio_device.
            if p.confirmed_layout != layout
                && !(p.confirmed_layout.is_empty()
                    && self.settings.audio_device.as_ref().is_some_and(|d| {
                        is_route(&p.confirmed_route, d)
                            && d.last_layout_fingerprint.as_deref() == Some(layout)
                    }))
            {
                return None;
            }
            (p.input_gain_tenths, p.output_gain_tenths)
        } else {
            let item = p
                .recent_routes
                .iter()
                .find(|r| r.layout == layout && is_route(&r.id, device))?;
            (item.input_gain_tenths, item.output_gain_tenths)
        };
        Some((i as f64 / 10., o as f64 / 10.))
    }

    pub(super) fn confirmed(&self, device: &AudioDeviceConfig) -> bool {
        self.levels_for(device).is_some()
    }

    pub fn can_resume(&self) -> bool {
        self.files.current.is_some()
            && self.editor.has_path()
            && self
                .settings
                .audio_device
                .as_ref()
                .is_some_and(|d| self.confirmed(d))
            && !self.settings.preferences.native.resume_needs_start
            && !self.settings.preferences.native.resume_needs_preset
    }

    /// Why audio cannot start by itself yet: the state in a few words, and what
    /// helps as a sentence.
    pub fn resume_waits(&self) -> Option<(&'static str, &'static str)> {
        let p = &self.settings.preferences.native;
        if p.resume_needs_start {
            Some((
                "paused until you start audio once",
                "Automatic start is paused after an interrupted session. Check the route and start it manually once.",
            ))
        } else if p.resume_needs_preset || self.files.current.is_none() {
            Some((
                "no saved preset open",
                "Save or open a preset before using automatic start.",
            ))
        } else if !self.editor.has_path() {
            Some((
                "no input connected to an output",
                "Connect a source to an output and save the preset first.",
            ))
        } else if !self.can_resume() {
            Some((
                "this route has not run yet",
                "Start this route once to confirm its devices and channel layout.",
            ))
        } else {
            None
        }
    }
    pub fn resume_hint(&self) -> Option<&'static str> {
        if let Some((_, helps)) = self.resume_waits() {
            Some(helps)
        } else if self.settings.preferences.native.resume_audio {
            Some("Only the saved preset and confirmed device layout can start automatically, with any changes that were live when Windows closed PatchTray. Extra output stays off.")
        } else {
            None
        }
    }

    /// Down at once. While anything can be heard, a level climbs to a higher one
    /// (see `ui::follow_levels`).
    pub(super) fn apply_levels(&mut self, (i, o): (f64, f64)) -> bool {
        let first = self.no_louder((i, o));
        if !self.set_levels(first) {
            return false;
        }
        self.rises
            .climb(ui::Gain::Input, (first.0 < i).then_some(i));
        self.rises
            .climb(ui::Gain::Output, (first.1 < o).then_some(o));
        true
    }
    /// What can be set at once on the way to these levels.
    fn no_louder(&self, (i, o): (f64, f64)) -> (f64, f64) {
        if self.audible() {
            (
                self.session.input_gain.min(i),
                self.session.output_gain.min(o),
            )
        } else {
            (i, o)
        }
    }
    pub fn restore_gains(&mut self) {
        if let Some(levels) = self
            .settings
            .audio_device
            .as_ref()
            .and_then(|d| self.levels_for(d))
        {
            self.apply_levels(levels);
        }
    }
    /// While the old route is still audible neither end may get louder. Only
    /// restore a higher remembered setting after the device switch succeeds.
    pub(super) fn prepare_switch(
        &mut self,
        device: &AudioDeviceConfig,
    ) -> Result<Option<(f64, f64)>, ()> {
        // A first VoiceMeeter Insert carries the strip's normal level. Never
        // inherit gain or attenuation from the previous sound card.
        let target = self.levels_for(device).unwrap_or((0., 0.));
        let now = (self.session.input_gain, self.session.output_gain);
        // A level may still be climbing after the last switch.
        let before = self.levels_set();
        if before == target && now == target {
            return Ok(None);
        }
        let staged = self.no_louder(target);
        if !self.set_levels(staged) {
            return Err(());
        }
        self.rises.switching();
        self.session.restore_level = Some(before);
        Ok((staged != target).then_some(target))
    }
    /// The new route plays, and its levels come back (see `prepare_switch`). Only
    /// those of an Insert that was never used here do so at once.
    pub(super) fn finish_switch(&mut self, levels: (f64, f64), insert: bool) -> bool {
        let levels = self.rises.within(levels);
        if insert {
            self.set_levels(levels)
        } else {
            self.apply_levels(levels)
        }
    }

    /// Called after a successful native apply. Opening the picker or saving a
    /// draft never grants permission to a previously unseen endpoint.
    pub(super) fn remember_route(&mut self, device: &AudioDeviceConfig) -> bool {
        let id = route_id(device);
        let Some(layout) = device
            .last_layout_fingerprint
            .as_ref()
            .filter(|l| !l.is_empty())
        else {
            return false;
        };
        let (input, output) = self.levels_set();
        let p = &mut self.settings.preferences.native;
        let changed =
            id != p.confirmed_route || *layout != p.confirmed_layout || p.resume_needs_start;
        if !is_route(&p.confirmed_route, device) {
            p.recent_routes
                .retain(|r| !is_route(&r.id, device) && r.id != p.confirmed_route);
            if !p.confirmed_route.is_empty() && !p.confirmed_layout.is_empty() {
                p.recent_routes.insert(
                    0,
                    RememberedRoute {
                        id: std::mem::take(&mut p.confirmed_route),
                        layout: std::mem::take(&mut p.confirmed_layout),
                        input_gain_tenths: p.input_gain_tenths,
                        output_gain_tenths: p.output_gain_tenths,
                    },
                );
                p.recent_routes.truncate(7);
            }
        }
        p.confirmed_route = id;
        p.confirmed_layout.clone_from(layout);
        p.resume_needs_start = false;
        p.input_gain_tenths = (input * 10.).round() as i32;
        p.output_gain_tenths = (output * 10.).round() as i32;
        changed
    }

    /// Whether they were different before.
    pub(super) fn remember_gain(&mut self) -> bool {
        let (input, output) = self.levels_set();
        let Some(device) = &self.settings.audio_device else {
            return false;
        };
        let p = &mut self.settings.preferences.native;
        let (i, o) = if is_route(&p.confirmed_route, device) {
            (&mut p.input_gain_tenths, &mut p.output_gain_tenths)
        } else if let Some(route) = p.recent_routes.iter_mut().find(|r| is_route(&r.id, device)) {
            (&mut route.input_gain_tenths, &mut route.output_gain_tenths)
        } else {
            return false;
        };
        let next = ((input * 10.).round() as i32, (output * 10.).round() as i32);
        let changed = (*i, *o) != next;
        (*i, *o) = next;
        changed
    }
}
