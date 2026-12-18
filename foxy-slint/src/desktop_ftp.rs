//! Development FTP credentials and presentation for the Slint desktop.
//! No production credential lookup, plaintext preference, or network I/O on
//! the GUI thread. The FTP transport itself lives in foxy-services.
use foxy_services::ftp::{Profile, Translate};
use std::{io, sync::mpsc::{self, Receiver, TryRecvError}, thread::{self, JoinHandle}};

const SERVICE: &str = "FoxyXplorer.SlintDev.FoxyUpload";
const ACCOUNT: &str = "ftp-connection";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoreError { Unavailable, Invalid, Worker }

impl StoreError {
    pub(crate) fn text(self, english: bool) -> &'static str {
        match (self, english) {
            (Self::Unavailable, true) => "Cannot access the Slint development credential store.",
            (Self::Unavailable, false) => "Нет доступа к хранилищу учётных данных Slint (разработка).",
            (Self::Invalid, true) => "The stored Slint FTP profile is invalid.",
            (Self::Invalid, false) => "Сохранённый FTP-профиль Slint некорректен.",
            (Self::Worker, true) => "The credential store task failed.",
            (Self::Worker, false) => "Ошибка задачи хранилища учётных данных.",
        }
    }
}

fn entry() -> Result<keyring::Entry, StoreError> {
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|_| StoreError::Unavailable)
}

pub(crate) fn load_profile() -> Result<Option<Profile>, StoreError> {
    match entry()?.get_password() {
        Ok(json) => decode_profile(&json).map(Some),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(StoreError::Unavailable),
    }
}

fn decode_profile(json: &str) -> Result<Profile, StoreError> {
    let profile: Profile = serde_json::from_str(json).map_err(|_| StoreError::Invalid)?;
    profile.validate(translate_en).map_err(|_| StoreError::Invalid)?;
    Ok(profile)
}

pub(crate) fn save_profile(profile: &Profile) -> Result<(), StoreError> {
    profile.validate(translate_en).map_err(|_| StoreError::Invalid)?;
    let json = serde_json::to_string(profile).map_err(|_| StoreError::Invalid)?;
    entry()?.set_password(&json).map_err(|_| StoreError::Unavailable)
}

/// Roll back the FTP edit if a second credential could not be saved.
pub(crate) fn restore_profile(previous: Option<&Profile>) -> Result<(), StoreError> {
    match previous {
        Some(profile) => save_profile(profile),
        None => match entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(StoreError::Unavailable),
        },
    }
}

/// The stored password is never returned to a text field. A blank password
/// keeps it only for exactly the same host, port and username.
pub(crate) fn edited_profile(host: &str, port: &str, username: &str, password: String,
    existing: Option<&Profile>, english: bool) -> Result<Profile, String> {
    let translate = translator(english);
    let port = port.trim().parse::<u16>().map_err(|_| translate("msg_0263").to_owned())?;
    let host = host.trim().to_owned();
    let username = username.to_owned();
    let password = if password.is_empty() {
        existing.filter(|p| p.host == host && p.port == port && p.username == username)
            .map(|p| p.password.clone()).unwrap_or_default()
    } else { password };
    let profile = Profile { host, port, username, password };
    profile.validate(translate)?;
    Ok(profile)
}

/// A credential store may open its own OS unlock dialog. Never block the UI
/// on it. Abandoned reads cannot change settings or publish a stale result;
/// writes must finish before the user leaves the settings dialog.
pub(crate) struct CredentialTask<T> {
    receiver: Receiver<Result<T, StoreError>>,
    writer: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> CredentialTask<T> {
    pub(crate) fn start(write: bool, action: impl FnOnce() -> Result<T, StoreError> + Send + 'static) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new().name("desktop-ftp-credentials".into()).spawn(move || {
            let _ = sender.send(action());
        })?;
        Ok(Self { receiver, writer: write.then_some(thread) })
    }

    pub(crate) fn poll(&mut self) -> Option<Result<T, StoreError>> {
        let result = match self.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(StoreError::Worker),
        };
        if let Some(thread) = self.writer.take() {
            if thread.join().is_err() { return Some(Err(StoreError::Worker)); }
        }
        Some(result)
    }
}

impl<T> Drop for CredentialTask<T> {
    fn drop(&mut self) {
        if let Some(thread) = self.writer.take() { let _ = thread.join(); }
    }
}

pub(crate) fn translator(english: bool) -> Translate {
    if english { translate_en } else { translate_ru }
}
fn translate_en(key: &'static str) -> &'static str { translations(key).map_or(key, |(en, _)| en) }
fn translate_ru(key: &'static str) -> &'static str { translations(key).map_or(key, |(_, ru)| ru) }

// Snapshot the existing Iced FTP wording in the desktop adapter, without a
// runtime dependency on Iced assets or any shared global locale. Keep keys
// and named placeholders compatible with the shared transport.
fn translations(key: &str) -> Option<(&'static str, &'static str)> {
    Some(match key {
        "ftp_attempt" => ("{file}: attempt {attempt}/{total}", "{file}: попытка {attempt}/{total}"),
        "ftp_cancel_requested" => ("Cancellation requested; closing network connections", "Запрошена отмена; закрытие сетевых соединений"),
        "ftp_cancelled" => ("Upload cancelled", "Загрузка отменена"),
        "ftp_cancelled_status" => ("Upload cancelled; confirmed files: {uploaded}", "Загрузка отменена; подтверждено файлов: {uploaded}"),
        "ftp_error" => ("Error", "Ошибка"),
        "ftp_file_confirmed" => ("File transfer confirmed", "Передача файла подтверждена"),
        "ftp_job_started" => ("Starting FTP upload", "Начало FTP-загрузки"),
        "ftp_retry_wait" => ("Retry in {seconds} s", "Повтор через {seconds} с"),
        "ftp_wait_greeting" => ("Waiting for server greeting (220)", "Ожидание приветствия сервера (220)"),
        "ftp_wait_transfer_reply" => ("Waiting for transfer confirmation (226/250)", "Ожидание подтверждения передачи (226/250)"),
        "kit_ftp_changed" => ("The FTP folder contents or grid changed after the check. Automatic import was cancelled.", "Содержимое FTP-папки или сетка изменились после проверки. Автоматическая загрузка отменена."),
        "kit_ftp_fetching" => ("Downloading tracks and waypoints from the FTP server…", "Скачивание треков и точек с FTP-сервера…"),
        "kit_ftp_limit" => ("FTP data size limit exceeded.", "Превышено ограничение объёма данных FTP."),
        "kit_ftp_names" => ("Invalid FTP file or directory name.", "Недопустимое имя файла или каталога FTP."),
        "kit_ftp_saved" => ("FTP download complete. Files saved: {count}.", "Скачивание с FTP завершено. Сохранено файлов: {count}."),
        "msg_0263" => ("Enter FTP host, port, username and password", "Заполните FTP-сервер, порт, логин и пароль"),
        "msg_0264" => ("Invalid character in FTP settings", "Недопустимый символ в параметрах FTP"),
        "msg_0265" => ("Enter the FTP host without ftp:// or port (port is a separate field)", "Укажите имя FTP-сервера без ftp:// и без порта (порт — отдельно)"),
        "msg_0270" => ("Enter a simple FTP folder name (no /, \\ or control characters)", "Укажите простое имя папки FTP (без /, \\ и управляющих символов)"),
        "msg_0271" => ("No FTP addresses available", "Нет доступных адресов FTP"),
        "msg_0272" => ("Connection", "Подключение"),
        "msg_0273" => ("FTP greeting", "Приветствие FTP"),
        "msg_0274" => ("Authentication", "Авторизация"),
        "msg_0275" => ("Invalid FTP username or password", "Неверный логин или пароль FTP"),
        "msg_0276" => ("Binary mode", "Бинарный режим"),
        "msg_0277" => ("FTP folder", "Папка FTP"),
        "msg_0278" => ("FTP response", "Ответ FTP"),
        "msg_0279" => ("FTP closed the connection", "FTP закрыл соединение"),
        "msg_0280" => ("FTP response too long", "Слишком длинный ответ FTP"),
        "msg_0281" => ("FTP reply", "ответ FTP"),
        "msg_0282" => ("FTP command", "Команда FTP"),
        "msg_0283" => ("FTP server does not support SIZE; cannot safely check the existing grid", "FTP-сервер не поддерживает SIZE; существующую сетку нельзя безопасно проверить"),
        "msg_0284" => ("Grid check", "Проверка сетки"),
        "msg_0285" => ("Invalid EPSV response", "Некорректный EPSV"),
        "msg_0286" => ("Invalid EPSV port", "Некорректный порт EPSV"),
        "msg_0287" => ("Invalid PASV response", "Некорректный PASV"),
        "msg_0288" => ("Invalid PASV address", "Некорректный адрес PASV"),
        "msg_0289" => ("Invalid filename", "Недопустимое имя файла"),
        "msg_0290" => ("Invalid FTP filename", "Недопустимое имя FTP-файла"),
        "msg_0291" => ("Transfer", "Передача"),
        "msg_0292" => ("Finishing transfer", "Завершение передачи"),
        "msg_0293" => ("Finish", "Завершение"),
        "msg_0294" => ("size", "размер"),
        "msg_0295" => ("instead of", "вместо"),
        "msg_0296" => ("Grid filename is not UTF-8", "Имя сетки не UTF-8"),
        "msg_0307" => ("Existing server grid was left unchanged.", "Существующая сетка на сервере не изменена."),
        "msg_0336" => ("Network task error", "Ошибка сетевой задачи"),
        "msg_0372" => ("FTP: {uploaded} files uploaded", "FTP: передано {uploaded} файлов"),
        "msg_0373" => ("FTP: {uploaded} uploaded, {errors} errors — manual intervention required", "FTP: передано {uploaded}, ошибок {errors} — требуется вмешательство"),
        "msg_0401" => ("{error} (failed after up to {attempts} attempts or permanent error)", "{error} (не удалось за {attempts} попыток или ошибка постоянная)"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_dev_namespace_and_profile_schema() {
        assert_ne!(SERVICE, "FoxyXplorer.FoxyUpload");
        let json = r#"{"host":"example.invalid","port":21,"username":"fixture","password":"secret"}"#;
        let p = decode_profile(json).unwrap();
        assert_eq!(p.host, "example.invalid");
        assert_eq!(p.port, 21);
        assert!(p.password == "secret");
        assert_eq!(decode_profile("invalid").err(), Some(StoreError::Invalid));
        assert_eq!(decode_profile(r#"{"host":"x","port":0,"username":"a","password":"b"}"#).err(), Some(StoreError::Invalid));
    }

    #[test]
    fn blank_password_keeps_only_the_same_connection() {
        let original = edited_profile("ftp.example.invalid", "21", "fixture", "secret".into(), None, true).unwrap();
        let retained = edited_profile(&original.host, "21", &original.username, String::new(), Some(&original), true).unwrap();
        assert!(retained == original);
        assert!(edited_profile("other.invalid", "21", "fixture", String::new(), Some(&original), true).is_err());
        assert!(edited_profile(&original.host, "22", "fixture", String::new(), Some(&original), true).is_err());
        assert!(edited_profile(&original.host, "21", "other", String::new(), Some(&original), true).is_err());
        assert!(edited_profile("ftp://example.invalid", "21", "fixture", "secret".into(), None, false).is_err());
        assert!(edited_profile(&original.host, "65536", "fixture", "secret".into(), None, false).is_err());
        assert!(edited_profile(&original.host, "21", "fixture", "secret\n".into(), None, false).is_err());
    }

    #[test]
    fn locale_is_explicit_and_credential_errors_do_not_include_raw_details() {
        assert_eq!(translator(true)("msg_0275"), "Invalid FTP username or password");
        assert_eq!(translator(false)("msg_0275"), "Неверный логин или пароль FTP");
        assert!(!StoreError::Invalid.text(true).contains("secret"));
    }

    #[test]
    fn credential_worker_returns_result_without_real_keyring() {
        let mut task = CredentialTask::start(false, || Ok(42)).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(result) = task.poll() { assert_eq!(result, Ok(42)); break; }
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
