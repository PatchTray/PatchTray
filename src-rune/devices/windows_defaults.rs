//! A one-click suggestion from the same endpoints Windows reports at scan
//! time. We never change system defaults, follow them in a live session or
//! use a friendly name as identity.
use super::{Backend, Device, DeviceCatalogCache};
use windows::Win32::{
    Media::Audio::{
        eCapture, eConsole, eRender, EDataFlow, IMMDeviceEnumerator, MMDeviceEnumerator,
    },
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    },
};

#[derive(Clone, Debug)]
pub struct WindowsPair {
    pub input: String,
    pub output: String,
}

impl WindowsPair {
    /// This is run on a blocking worker. No stream or property store is opened.
    pub fn read() -> Option<Self> {
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                // SAFETY: only constructed for S_OK/S_FALSE on this thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
        fn endpoint(devices: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
            // SAFETY: 'devices' is live on this thread. A successful GetId
            // returns one nul-terminated allocation owned by this call.
            unsafe {
                let endpoint = devices.GetDefaultAudioEndpoint(flow, eConsole).ok()?;
                let raw = endpoint.GetId().ok()?;
                if raw.is_null() {
                    return None;
                }
                let id = raw.to_string();
                CoTaskMemFree(Some(raw.as_ptr().cast()));
                id.ok().filter(|s| !s.is_empty())
            }
        }
        // SAFETY: initialize COM for this scope. On a conflicting apartment
        // we simply omit the optional shortcut. Drop interfaces before COM.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .ok()?;
        let _apartment = Apartment;
        let devices: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER) }.ok()?;
        Some(Self {
            input: endpoint(&devices, eCapture)?,
            output: endpoint(&devices, eRender)?,
        })
    }

    pub fn find<'a>(&self, catalog: &'a DeviceCatalogCache) -> Option<&'a Device> {
        let mut pairs = catalog.descriptors.iter().filter(|row| {
            row.duplex
                && row.backend == Backend::WasapiShared
                && row.input_endpoint_id.as_ref() == Some(&self.input)
                && row.output_endpoint_id.as_ref() == Some(&self.output)
        });
        let first = pairs.next()?;
        // Ambiguous catalog entries need a deliberate choice by the user.
        pairs.next().is_none().then_some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::fixture::pair;
    #[test]
    fn neither_labels_nor_partially_matching_pairs_are_defaults() {
        let defaults = WindowsPair {
            input: "USB".into(),
            output: "DAC".into(),
        };
        let mut wrong = pair("other", "DAC");
        wrong.input_endpoint_name = Some("USB".into());
        let mut catalog = DeviceCatalogCache {
            revision: 3,
            descriptors: vec![wrong, pair("USB", "Speakers")],
        };
        assert!(defaults.find(&catalog).is_none());
        catalog.descriptors.push(pair("USB", "DAC"));
        assert_eq!(defaults.find(&catalog), catalog.descriptors.last());
        catalog.descriptors.push(pair("USB", "DAC"));
        assert!(defaults.find(&catalog).is_none());
        catalog.descriptors[2].duplex = false;
        assert_eq!(defaults.find(&catalog), catalog.descriptors.last());
    }
}
