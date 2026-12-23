//! Local diagnostics are an allow-list. No names, operating system paths,
//! endpoints, device IDs, license material, audio or raw logs are included.
use super::*;
use serde_json::json;
use std::io::Read;
use std::path::Path;

#[derive(Default)]
pub struct Support {
    pub report: String,
    pub copied: bool,
    pub notices: Option<Result<Book, String>>,
    pub reading: bool,
}

pub struct Book {
    pub pages: Vec<String>,
    lower: Vec<String>,
    pub query: TextEdit,
    pub page: usize,
    pub index: SearchResults,
}
impl Book {
    pub fn from_text(text: &str) -> Self {
        // Split only at line boundaries, preserving every byte and keeping the
        // text layout work bounded even for long dependency notices.
        let mut pages = Vec::new();
        let mut page = String::new();
        for line in text.split_inclusive('\n') {
            if !page.is_empty() && page.len() + line.len() > 3200 {
                pages.push(std::mem::take(&mut page));
            }
            page.push_str(line);
        }
        if !page.is_empty() {
            pages.push(page);
        }
        let lower = pages.iter().map(|page| page.to_lowercase()).collect();
        Self {
            pages,
            lower,
            query: TextEdit::new(""),
            page: 0,
            index: Default::default(),
        }
    }
    pub fn results(&self) -> Arc<[u32]> {
        self.index.get("licenses", &self.query.text, (0, 0), |q| {
            self.lower
                .iter()
                .enumerate()
                .filter(|(_, p)| q.is_empty() || p.contains(q))
                .map(|(ix, _)| ix as u32)
                .collect()
        })
    }
}

fn read_notices(directory: &Path) -> Result<String, String> {
    const LIMIT: u64 = 6 * 1024 * 1024;
    let file = ["THIRD_PARTY_NOTICES_NATIVE.txt", "THIRD_PARTY_NOTICES_NATIVE.md"]
        .into_iter().map(|name| directory.join(name))
        .find_map(|p| std::fs::File::open(p).ok())
        .ok_or("No native notices file was found beside PatchTray.exe. Use the complete Windows package to read these notices.")?;
    let mut body = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut body)
        .map_err(|_| "The notices file could not be read as UTF-8 text.")?;
    if body.trim().is_empty() || body.len() as u64 > LIMIT || body.lines().any(|l| l.len() > 32768)
    {
        return Err("The notices file is empty or too large to display. Open the text file beside PatchTray.exe.".into());
    }
    Ok(body)
}

impl State {
    pub fn refresh_report(&mut self) {
        self.support.copied = false;
        let session = &self.session;
        let device = session
            .device
            .as_ref()
            .or(self.settings.audio_device.as_ref());
        let channels = session.caps.as_ref().map(|c| {
            json!({
                "inputs": c.input_channel_names.len(), "outputs": c.output_channel_names.len(),
            })
        });
        let stats = self.levels.stats().map(|v| {
            json!({
                "cpu_percent": (v.cpu_load * 1000.).round()/10.,
                "xruns": v.xrun_count, "device_xruns": v.device_xrun_count,
                "dsp_xruns": v.dsp_xrun_count, "callbacks": v.callback_count
            })
        });
        let snapshot = json!({
            "patchtray": env!("CARGO_PKG_VERSION"),
            "interface": "Rune",
            "platform": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "status": format!("{:?}",session.status),
            "backend": device.map(|d| d.backend.as_str()),
            "independent_devices": device.is_some_and(|d| crate::audio_config::is_independent(d.backend,d.container_id.as_deref())),
            "automatic_reconnect": device.is_some_and(|d| d.auto_reconnect),
            "channels": channels,
            "sample_rate_hz": self.running().then_some(session.rate),
            "buffer_samples": self.running().then_some(session.buffer),
            "reported_latency_ms": session.total_latency().filter(|_| self.running()).map(|v| (v*10.).round()/10.),
            "performance": stats,
            "headphone_monitor": format!("{:?}", self.headphones.report.status),
            "headphone_gaps": self.headphones.report.xruns,
            "insert_warnings": self.insert_warnings.len(),
            "effects_in_patch": self.editor.graph.nodes.iter().filter(|n| n.kind == Kind::Plugin).count(),
            "connections": self.editor.graph.connections.len(),
            "blocked_plugins": self.files.quarantine.len(),
            "edits_pending": session.changed
        });
        self.support.report = serde_json::to_string_pretty(&snapshot).expect("only JSON values");
    }
    pub fn read_credits(&mut self) {
        self.open(Dialog::Notices);
        if self.support.reading || matches!(self.support.notices, Some(Ok(_))) {
            return;
        }
        self.support.notices = None;
        let Some(handle) = self.handle.clone() else {
            return;
        };
        self.support.reading = true;
        runtime::pool().spawn_blocking(move || {
            let result = std::env::current_exe()
                .map_err(|_| "Cannot locate the PatchTray installation.".to_string())
                .and_then(|exe| read_notices(exe.parent().unwrap_or(&exe)))
                .map(|text| Book::from_text(&text));
            handle.update(move |s, _| {
                s.support.reading = false;
                s.support.notices = Some(result);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_report_never_contains_identifiers_names_or_paths() {
        let mut s = State::default();
        let row = crate::devices::fixture::pair("PRIVATE-MIC", "PRIVATE-DAC");
        s.picker.set_catalog(
            state::DeviceCatalogCache {
                revision: 1,
                descriptors: vec![row.clone()],
            },
            None,
        );
        s.picker.choose(&row.catalog_id);
        s.picker.accept(crate::devices::fixture::caps(&row));
        s.settings.audio_device = s.picker.config();
        s.files.current = Some("PRIVATE-PRESET".into());
        s.editor
            .graph
            .add_plugin("C:/PRIVATE/secret.vst3", "PRIVATE-NAME")
            .unwrap();
        s.fail("PRIVATE ERROR MESSAGE");
        s.refresh_report();
        assert!(!s.support.report.contains("PRIVATE"));
        let snapshot: Value = serde_json::from_str(&s.support.report).unwrap();
        assert_eq!(snapshot["effects_in_patch"], 1);
        assert_eq!(snapshot["backend"], "wasapi_shared");
    }

    #[test]
    fn notices_are_read_only_from_the_bundle_and_page_losslessly() {
        let temp = tempfile::tempdir().unwrap();
        assert!(read_notices(temp.path()).is_err());
        let file = temp.path().join("THIRD_PARTY_NOTICES_NATIVE.txt");
        let text = "A licensed library — 著作権\r\n".repeat(250) + "Only ONCE\n";
        std::fs::write(&file, &text).unwrap();
        let mut book = Book::from_text(&read_notices(temp.path()).unwrap());
        assert_eq!(book.pages.concat(), text);
        assert!(book.results().len() > 1);
        book.query = TextEdit::new("only once");
        assert_eq!(book.results().len(), 1);
        std::fs::write(&file, [0xff]).unwrap();
        assert!(read_notices(temp.path()).is_err());
    }
}
