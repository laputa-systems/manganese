use std::path::{Path, PathBuf};

use serde_json_lenient::{Map, Value};

use super::{Error, load_document, stage_document};

/// Chromium's browser-wide `Local State` document for an offline profile handoff.
#[derive(Debug)]
pub struct LocalState {
    path: PathBuf,
    document: Map<String, Value>,
}

impl LocalState {
    /// Opens an existing `Local State`. An absent file stays absent.
    ///
    /// # Errors
    /// Returns an error for an unreadable file or a document that is not a valid JSON object.
    pub fn load(profile: &Path) -> Result<Option<Self>, Error> {
        let path = profile.join("Local State");
        let document = load_document(&path)?;
        Ok(document.map(|document| Self { path, document }))
    }

    /// Returns the entire JSON object, including entries owned by Hydrogen.
    pub fn document(&self) -> &Map<String, Value> {
        &self.document
    }

    /// Atomically republishes the loaded document. The caller must own the profile exclusively
    /// from load through save, since the snapshot includes browser-owned settings.
    ///
    /// # Errors
    /// Returns an error on serialization or I/O failure. A symlink at the target path is replaced.
    pub fn save(&self) -> Result<(), Error> {
        stage_document(&self.path, &self.document)?.commit()
    }
}
