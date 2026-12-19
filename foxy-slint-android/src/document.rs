//! Only this boundary knows about Android document URIs and JNI.
use jni::{
    JavaVM,
    objects::{JObject, JString},
};
use slint::android::AndroidApp;
use std::{fs::File, os::fd::FromRawFd};

pub enum Selection {
    Pending,
    Cancelled,
    Failed(String),
    File(File, String),
}

pub fn picker(app: &AndroidApp, start: bool) -> Selection {
    match call(app, start) {
        Ok(result) => result,
        Err(err) => Selection::Failed(format!("Диалог Android: {err}")),
    }
}

fn call(app: &AndroidApp, start: bool) -> jni::errors::Result<Selection> {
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
        if start {
            env.call_method(&activity, "chooseImg", "()V", &[])?;
            return Ok(Selection::Pending);
        }
        let fd = env.call_method(&activity, "takeImgFd", "()I", &[])?.i()?;
        let file = match fd {
            -1 => return Ok(Selection::Pending),
            -2 => return Ok(Selection::Cancelled),
            // SAFETY: takeImgFd detaches a live descriptor once. Adopt it before
            // any other fallible operation so an error also closes the file.
            0.. => Some(unsafe { File::from_raw_fd(fd) }),
            _ => None,
        };
        let label = JString::from(
            env.call_method(&activity, "imgLabel", "()Ljava/lang/String;", &[])?
                .l()?,
        );
        let label = env.get_string(&label)?.into();
        Ok(match file {
            Some(file) => Selection::File(file, label),
            None => Selection::Failed(label),
        })
    });
    if result.is_err() {
        let _ = env.exception_clear();
    }
    result
}
