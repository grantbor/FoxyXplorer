//! Iced presentation and optional FTP orchestration of the shared kit downloader.
use std::path::PathBuf;
pub(crate) use foxy_services::kit_download::{
    Plan, Error, Progress, ProgressPhase, ProgressSnapshot, check,
};
use foxy_services::kit_download::download;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage { Input, Checking, Choosing, Downloading, FtpOffer, FtpFetching }

pub(crate) fn error_message(error: &Error) -> String {
    match error {
        Error::NotFound => crate::t!("kit_download_not_found").into(),
        // Keep the existing outer error prefix for an existing destination.
        Error::AlreadyExists => crate::tf!("kit_download_error", detail = crate::t!("kit_download_exists")),
        Error::Failed(detail) => crate::tf!("kit_download_error", detail = detail),
        Error::Cancelled => crate::t!("kit_download_cancelled").into(),
        Error::Partial { path, cause } => crate::tf!("kit_download_partial", path = path.display(), detail = error_message(cause)),
    }
}

/// HTTPS always retains its normal success/failure semantics. FTP errors are
/// independent, and cannot prevent a successfully downloaded kit from opening.
#[derive(Debug, Clone)]
pub(crate) struct Outcome {
    pub(crate) path: PathBuf,
    pub(crate) ftp: Option<Result<Option<crate::foxyupload::KitManifest>, String>>,
}

#[derive(Debug, Clone)]
pub(crate) struct FtpOffer {
    pub(crate) kit: PathBuf,
    pub(crate) message: String,
    pub(crate) manifest: Option<crate::foxyupload::KitManifest>,
}

fn ftp_count_form(n: usize) -> usize {
    if crate::i18n::current_lang() != "ru" { return if n == 1 { 0 } else { 2 }; }
    match (n % 10, n % 100) {
        (_, 11..=14) => 2,
        (1, _) => 0,
        (2..=4, _) => 1,
        _ => 2,
    }
}

impl FtpOffer {
    pub(crate) fn new(kit: PathBuf, result: Result<Option<crate::foxyupload::KitManifest>, String>, local: Option<&grid::Grid>) -> Self {
        use crate::foxyupload::GridMatch;
        let folder = kit.file_name().unwrap_or_default().to_string_lossy();
        let (message, manifest) = match result {
            Ok(Some(manifest)) => {
                let (tracks, points) = manifest.counts();
                let tracks = format!("{} {}", tracks, [crate::t!("kit_ftp_track_one"), crate::t!("kit_ftp_track_few"), crate::t!("kit_ftp_track_many")][ftp_count_form(tracks)]);
                let points = format!("{} {}", points, [crate::t!("kit_ftp_point_file_one"), crate::t!("kit_ftp_point_file_few"), crate::t!("kit_ftp_point_file_many")][ftp_count_form(points)]);
                match manifest.compare_grid(local) {
                    GridMatch::Different => (crate::tf!("kit_ftp_different", folder = folder), None),
                    state => {
                        let message = if state == GridMatch::Matches {
                            crate::tf!("kit_ftp_matches", folder = folder, tracks = tracks, points = points)
                        } else {
                            crate::tf!("kit_ftp_missing_grid", folder = folder, tracks = tracks, points = points)
                        };
                        (message, Some(manifest))
                    }
                }
            }
            Ok(None) => (crate::tf!("kit_ftp_no_folder", folder = folder), None),
            Err(error) => (crate::tf!("kit_ftp_error", error = error), None),
        };
        Self { kit, message, manifest }
    }
}

pub(crate) async fn download_with_ftp(plan: Plan, parent: PathBuf, progress: Progress,
    profile: Option<crate::foxyupload::Profile>, ftp_progress: Progress) -> Result<Outcome, Error> {
    // The detached FTP worker starts before the first HTTPS transfer is awaited.
    let scan = profile.map(|profile| crate::foxyupload::scan_kit(profile, plan.name().to_owned()));
    let has_ftp = scan.is_some();
    let maps = async {
        let path = download(plan, parent, progress.clone()).await?;
        if has_ftp { progress.checking_ftp(); }
        Ok::<_, Error>(path)
    };
    let ftp = async {
        let result = match scan {
            Some(scan) => Some(scan.wait(&ftp_progress).await),
            None => None,
        };
        Ok::<_, Error>(result)
    };
    // A map failure drops the FTP future and closes its sockets immediately.
    let (path, ftp) = tokio::try_join!(maps, ftp)?;
    Ok(Outcome { path, ftp })
}


#[cfg(test)]
mod ftp_offer_tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    #[tokio::test]
    async fn offer_uses_the_checked_grid_and_missing_folder_policy() {
        // Obtain the opaque manifest through the actual shared FTP service,
        // rather than adding an unchecked public manifest constructor.
        for has_grid in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let profile = crate::foxyupload::Profile {
                host: "127.0.0.1".into(), port: listener.local_addr().unwrap().port(),
                username: "fixture-user".into(), password: "fixture-password".into(),
            };
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                stream.write_all(b"220 Ready\r\n").unwrap();
                let mut passive: Option<TcpListener> = None;
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    match line.trim_end() {
                        "USER fixture-user" => stream.write_all(b"331 Password\r\n").unwrap(),
                        "PASS fixture-password" => stream.write_all(b"230 OK\r\n").unwrap(),
                        "TYPE I" => stream.write_all(b"200 Binary\r\n").unwrap(),
                        "CWD kit" => stream.write_all(b"250 OK\r\n").unwrap(),
                        "EPSV" => {
                            let data = TcpListener::bind("127.0.0.1:0").unwrap();
                            write!(stream, "229 (|||{}|)\r\n", data.local_addr().unwrap().port()).unwrap();
                            passive = Some(data);
                        }
                        cmd @ ("MLSD" | "RETR grid.gpx") => {
                            let bytes: &[u8] = match cmd {
                                "MLSD" if has_grid => b"type=file; track.plt\r\ntype=file; grid.gpx\r\n",
                                "MLSD" => b"type=file; track.plt\r\n",
                                _ => b"<gpx><wpt lat=\"55\" lon=\"83\"><name>A1</name></wpt></gpx>",
                            };
                            stream.write_all(b"150 Opening\r\n").unwrap();
                            let (mut data, _) = passive.take().unwrap().accept().unwrap();
                            data.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                            data.write_all(bytes).unwrap();
                            drop(data);
                            stream.write_all(b"226 Complete\r\n").unwrap();
                        }
                        "QUIT" => { stream.write_all(b"221 Bye\r\n").unwrap(); break; }
                        _ => panic!("unexpected FTP fixture command"),
                    }
                }
            });
            let progress = Progress::default();
            let manifest = crate::foxyupload::scan_kit(profile, "kit".into())
                .wait(&progress).await.unwrap().unwrap();
            server.join().unwrap();
            let local = grid::Grid::from_gpx(r#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#).unwrap();
            assert!(FtpOffer::new("kit".into(), Ok(Some(manifest.clone())), Some(&local)).manifest.is_some());
            let mut shifted = local.clone();
            shifted.nodes[0].lat += 0.00001;
            assert_eq!(FtpOffer::new("kit".into(), Ok(Some(manifest)), Some(&shifted)).manifest.is_some(), !has_grid);
            assert!(FtpOffer::new("kit".into(), Ok(None), Some(&local)).manifest.is_none());
            assert!(FtpOffer::new("kit".into(), Err("fixture error".into()), Some(&local)).manifest.is_none());
        }
    }
}
