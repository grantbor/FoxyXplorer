//! Only this boundary knows about Android document URIs and JNI.
use crate::settings::DocumentRef;
use jni::{
    JavaVM,
    objects::{JObject, JString, JValue},
};
use slint::android::AndroidApp;
use std::{fs::File, os::fd::FromRawFd, path::PathBuf};

pub enum Selection {
    Pending(String),
    Cancelled,
    Failed(String),
    File(File, DocumentRef),
    Root(DocumentRef),
    Kit {
        path: PathBuf,
        document: DocumentRef,
    },
    Geodata(PathBuf),
    SessionSaved {
        name: String,
        warning: String,
    },
    ClearSession,
}

#[derive(Clone, Copy)]
pub enum Request<'a> {
    ChooseRoot,
    ChooseImg(&'a str),
    ChooseKit(&'a str),
    ChooseSession(&'a str),
    ReopenKit {
        root: &'a str,
        name: &'a str,
    },
    SaveSession {
        root: &'a str,
        path: &'a str,
        suggested: &'a str,
    },
    ConfirmClearSession,
    ReopenImg {
        root: &'a str,
        uri: &'a str,
    },
    ChooseGeodata {
        root: &'a str,
        kit: &'a str,
        excluded: &'a str,
    },
    Poll,
    ReleaseRoot(&'a str),
}

pub fn picker(app: &AndroidApp, request: Request<'_>) -> Selection {
    match call(app, request) {
        Ok(result) => result,
        Err(err) => Selection::Failed(format!("Диалог Android: {err}")),
    }
}

fn call(app: &AndroidApp, request: Request<'_>) -> jni::errors::Result<Selection> {
    // SAFETY: AndroidApp keeps the VM and its global Activity reference alive
    // for this call.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let result = env.with_local_frame(8, |env| {
        // SAFETY: this thread is attached. Wrap a fresh local reference, never
        // the Activity's global reference. The local frame releases it on return.
        let activity = unsafe {
            let raw = env.get_raw();
            let local = (**raw)
                .NewLocalRef
                .ok_or(jni::errors::Error::JNIEnvMethodNotFound("NewLocalRef"))?;
            JObject::from_raw(local(raw, app.activity_as_ptr().cast()))
        };
        if activity.is_null() {
            return Err(jni::errors::Error::NullPtr("FoxyActivity"));
        }
        match request {
            Request::ChooseRoot => {
                env.call_method(&activity, "chooseRoot", "()V", &[])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ConfirmClearSession => {
                env.call_method(&activity, "confirmClearSession", "()V", &[])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ChooseImg(uri)
            | Request::ChooseKit(uri)
            | Request::ChooseSession(uri)
            | Request::ReleaseRoot(uri) => {
                let method = match request {
                    Request::ChooseImg(_) => "chooseImg",
                    Request::ChooseKit(_) => "chooseKit",
                    Request::ChooseSession(_) => "chooseSession",
                    _ => "releaseRoot",
                };
                let uri = JObject::from(env.new_string(uri)?);
                env.call_method(
                    &activity,
                    method,
                    "(Ljava/lang/String;)V",
                    &[JValue::Object(&uri)],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ReopenImg { root, uri } | Request::ReopenKit { root, name: uri } => {
                let method = match request {
                    Request::ReopenImg { .. } => "reopenImg",
                    _ => "reopenKit",
                };
                let root = JObject::from(env.new_string(root)?);
                let uri = JObject::from(env.new_string(uri)?);
                env.call_method(
                    &activity,
                    method,
                    "(Ljava/lang/String;Ljava/lang/String;)V",
                    &[JValue::Object(&root), JValue::Object(&uri)],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::SaveSession {
                root,
                path,
                suggested,
            } => {
                let root = JObject::from(env.new_string(root)?);
                let path = JObject::from(env.new_string(path)?);
                let suggested = JObject::from(env.new_string(suggested)?);
                env.call_method(
                    &activity,
                    "saveSession",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                    &[
                        JValue::Object(&root),
                        JValue::Object(&path),
                        JValue::Object(&suggested),
                    ],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ChooseGeodata {
                root,
                kit,
                excluded,
            } => {
                let root = JObject::from(env.new_string(root)?);
                let kit = JObject::from(env.new_string(kit)?);
                let excluded = JObject::from(env.new_string(excluded)?);
                env.call_method(
                    &activity,
                    "chooseGeodata",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                    &[
                        JValue::Object(&root),
                        JValue::Object(&kit),
                        JValue::Object(&excluded),
                    ],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::Poll => {}
        }
        let string = |env: &mut jni::JNIEnv<'_>, method| -> jni::errors::Result<String> {
            let value = JString::from(
                env.call_method(&activity, method, "()Ljava/lang/String;", &[])?
                    .l()?,
            );
            Ok(env.get_string(&value)?.into())
        };
        let fd = env.call_method(&activity, "takeImgFd", "()I", &[])?.i()?;
        let file = match fd {
            -1 => return Ok(Selection::Pending(string(env, "importProgress")?)),
            -2 => return Ok(Selection::Cancelled),
            -4 => {
                return Ok(Selection::Kit {
                    path: PathBuf::from(string(env, "documentReference")?),
                    document: DocumentRef {
                        name: string(env, "imgLabel")?,
                        uri: string(env, "kitReference")?,
                    },
                });
            }
            -6 => {
                return Ok(Selection::Geodata(PathBuf::from(string(
                    env,
                    "documentReference",
                )?)));
            }
            -5 => {
                return Ok(Selection::Root(DocumentRef {
                    name: string(env, "imgLabel")?,
                    uri: string(env, "documentReference")?,
                }));
            }
            -7 => {
                return Ok(Selection::SessionSaved {
                    name: string(env, "imgLabel")?,
                    warning: string(env, "documentReference")?,
                });
            }
            -8 => return Ok(Selection::ClearSession),
            // SAFETY: takeImgFd detaches a live descriptor once. Adopt it before
            // any other fallible operation so an error also closes the file.
            0.. => Some(unsafe { File::from_raw_fd(fd) }),
            _ => None,
        };
        let label = string(env, "imgLabel")?;
        Ok(match file {
            Some(file) => Selection::File(
                file,
                DocumentRef {
                    name: label,
                    uri: string(env, "documentReference")?,
                },
            ),
            None => Selection::Failed(label),
        })
    });
    if result.is_err() {
        let _ = env.exception_clear();
    }
    result
}
