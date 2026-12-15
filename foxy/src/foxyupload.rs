//! Iced adapter for the shared FTP transport. The production OS keyring
//! namespace and existing Iced translations stay here.
use foxy_services::ftp::{self, KitRead};
pub use foxy_services::ftp::{
    Profile, Plan, Job, Report, Snapshot, KitManifest, GridMatch, safe_filename, fetch_kit,
};

const SERVICE: &str = "FoxyXplorer.FoxyUpload";
const ACCOUNT: &str = "ftp-connection";

fn credential_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| format!("{}: {e}", crate::t!("msg_0266")))
}

/// All connection fields (including hostname) are stored ONLY in the OS keyring.
/// Nothing is written to config.json or session files.
pub fn load_profile() -> Result<Option<Profile>, String> {
    let entry = credential_entry()?;
    match entry.get_password() {
        Ok(json) => {
            let profile: Profile = serde_json::from_str(&json).map_err(|e| format!("{}: {e}", crate::t!("msg_0267")))?;
            profile.validate(crate::i18n::translate)?;
            Ok(Some(profile))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("{}: {e}", crate::t!("msg_0268"))),
    }
}

pub fn save_profile(profile: &Profile) -> Result<(), String> {
    profile.validate(crate::i18n::translate)?;
    let json = serde_json::to_string(profile).map_err(|e| e.to_string())?;
    credential_entry()?.set_password(&json).map_err(|e| format!("{}: {e}", crate::t!("msg_0269")))
}

pub fn validate_folder(folder: &str) -> Result<&str, String> {
    ftp::validate_folder(folder, crate::i18n::translate)
}

pub(crate) fn scan_kit(profile: Profile, folder: String) -> KitRead<Option<KitManifest>> {
    ftp::scan_kit(profile, folder, crate::i18n::translate)
}
