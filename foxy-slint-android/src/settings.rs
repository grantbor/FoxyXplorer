//! Mobile preferences independent of the current kit and camera session.
//! Document identifiers are opaque; the platform adapter owns access grants.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentRef {
    pub uri: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub root: Option<DocumentRef>,
    pub img: Option<DocumentRef>,
    // Store tenths of a metre, like the desktop slider.
    pub simplify_tenths: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { root: None, img: None,
            simplify_tenths: (foxy_core::domain::simplify::DEFAULT_TOLERANCE_M * 10.0).round() as u32 }
    }
}

impl Settings {
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => {
                let mut settings: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                if !(1..=100).contains(&settings.simplify_tenths) {
                    settings.simplify_tenths = Self::default().simplify_tenths;
                }
                Ok(settings)
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| io::Error::other("Нет папки настроек"))?,
        )?;
        serde_json::to_writer(&mut file, self).map_err(io::Error::other)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}
