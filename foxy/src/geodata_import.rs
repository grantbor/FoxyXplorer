//! Iced adapter: worker results are translated here, not in the shared service.
use std::path::PathBuf;
use crate::wpt_import::Batch;
use foxy_services::geodata_import::{self, Notice};

pub(crate) use foxy_services::geodata_import::Job;

#[derive(Debug, Clone)]
pub(crate) struct Parsed {
    pub(crate) batch: Batch,
    pub(crate) notice: Option<String>,
    pub(crate) failed: usize,
    pub(crate) last_error: Option<String>,
}

pub(crate) fn parse(paths: Vec<PathBuf>, grid: Option<&grid::Grid>, job: &Job) -> Option<Parsed> {
    geodata_import::parse(paths, grid, job).map(|parsed| Parsed {
        batch: parsed.batch,
        notice: parsed.notice.map(localize_notice),
        failed: parsed.failed,
        last_error: parsed.last_error.map(crate::io::localized),
    })
}

fn localize_notice(notice: Notice) -> String {
    match notice {
        Notice::Loaded { file, notes } => {
            let mut notice = crate::tf!("msg_0393", file = file);
            if !notes.is_empty() {
                notice += &crate::tf!("msg_0394", notes = notes.join("; "));
            }
            notice
        }
        Notice::Failed(error) => crate::tf!("msg_0392", error = crate::io::localized(error)),
    }
}
