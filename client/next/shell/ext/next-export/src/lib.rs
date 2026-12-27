//! A temporary export belongs to one VM. The workspace can offer a filename,
//! bytes and length. It cannot provide a path, a URL, or a sharing destination.
mod transfer;

#[cfg(feature = "module")]
use nsh_core::{element::Local, prelude::*};
#[cfg(feature = "module")]
use std::sync::{Arc, Mutex};

#[cfg(feature = "module")]
#[derive(Default)]
struct Slot(Arc<Mutex<transfer::Sink>>);

#[cfg(feature = "module")]
impl Local for Slot {
    fn close(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = transfer::Sink::default();
        }
    }
}

#[cfg(feature = "module")]
/// One private file transfer per WebView host.
#[module]
pub struct ExportFile;

#[cfg(feature = "module")]
#[module]
impl ExportFile {
    /// Start one temporary file below the private export directory.
    pub async fn begin(id: String, name: String, size: f64, sys: System) -> Result<(), String> {
        let data = sys.data_dir.as_ref().ok_or("storage")?;
        let root = sys
            .access
            .authorize_file(&data.join("next-exports"), data, true)
            .map_err(|_| "permission")?;
        let state = sys.locals.get::<Slot>().0.clone();
        blocking(move || {
            state
                .lock()
                .map_err(|_| "busy")?
                .begin(&root, id, name, size)
        })
        .await
        .map_err(|_| "storage")?
    }

    /// Append to this transfer only, at exactly the expected offset.
    pub async fn append(id: String, offset: f64, chunk: String, sys: System) -> Result<(), String> {
        let state = sys.locals.get::<Slot>().0.clone();
        blocking(move || {
            state
                .lock()
                .map_err(|_| "busy")?
                .append(&id, offset, &chunk)
        })
        .await
        .map_err(|_| "storage")?
    }

    /// A complete file is available to the system share sheet.
    pub async fn finish(id: String, sys: System) -> Result<String, String> {
        let state = sys.locals.get::<Slot>().0.clone();
        blocking(move || state.lock().map_err(|_| "busy")?.finish(&id))
            .await
            .map_err(|_| "storage")?
    }

    /// Drop an incomplete file if its transfer is still active.
    pub async fn cancel(id: String, sys: System) -> Result<(), String> {
        let state = sys.locals.get::<Slot>().0.clone();
        blocking(move || state.lock().map_err(|_| "busy")?.cancel(&id))
            .await
            .map_err(|_| "storage")?
    }
}

#[cfg(feature = "module")]
#[native_module("next-export")]
fn native(registry: &mut Registry) {
    registry.module::<ExportFile>();
}
