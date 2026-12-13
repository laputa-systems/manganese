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
    /// Opens an existing `Local State`. An absent file stays absent. An invalid document is an error.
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
    pub fn save(&self) -> Result<(), Error> {
        stage_document(&self.path, &self.document)?.commit()
    }
}
