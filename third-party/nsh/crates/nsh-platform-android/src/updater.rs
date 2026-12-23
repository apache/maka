//! Android APK self-update bridge (`Updater.java`) for `nsh/updater`.

use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

use jni::{
    JNIEnv,
    objects::{JClass, JString, JValue},
    signature::{Primitive, ReturnType},
    sys::jlong,
};
use nsh_core::runtime::AndroidInstallOutcome;
use rustc_hash::FxHashMap;
use tokio::sync::oneshot;

use crate::java::{java, try_with_env};

type Answer = Result<AndroidInstallOutcome, String>;

static PENDING: Mutex<Option<FxHashMap<i64, oneshot::Sender<Answer>>>> = Mutex::new(None);
static NEXT: AtomicI64 = AtomicI64::new(1);

/// Platform updater hook registered in `JNI_OnLoad`.
pub(crate) struct AndroidUpdater;

impl nsh_core::runtime::AndroidUpdater for AndroidUpdater {
    fn can_install(&self, config: &[u8]) -> bool {
        try_with_env(|env| {
            let bytes = env.byte_array_from_slice(config)?;
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_static_method_unchecked(
                    <&JClass<'_>>::from(java().updater.as_obj()),
                    java().updater_can_install,
                    ReturnType::Primitive(Primitive::Boolean),
                    &[JValue::Object(&bytes).as_jni()],
                )
            }?
            .z()
        })
        .unwrap_or_else(|err| {
            log::warn!("updater: cannot check Android install capability: {err}");
            false
        })
    }

    fn staging_dir(&self) -> Option<PathBuf> {
        try_with_env(|env| {
            // SAFETY: matches the signature checked in `java::init`.
            let dir = unsafe {
                env.call_static_method_unchecked(
                    <&JClass<'_>>::from(java().updater.as_obj()),
                    java().updater_staging_dir,
                    ReturnType::Object,
                    &[],
                )
            }?
            .l()?;
            if dir.is_null() {
                return Ok(None);
            }
            Ok(Some(PathBuf::from(String::from(
                env.get_string(&JString::from(dir))?,
            ))))
        })
        .unwrap_or_else(|err| {
            log::warn!("updater: cannot read Android cache directory: {err}");
            None
        })
    }

    fn install_apk(&self, apk: &Path) -> Pin<Box<dyn Future<Output = Answer> + Send>> {
        let Some(path_str) = apk.to_str() else {
            return Box::pin(async { Err("downloaded APK path is not valid UTF-8".to_owned()) });
        };
        let (sender, receiver) = oneshot::channel();
        let key = NEXT.fetch_add(1, Ordering::Relaxed);
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(FxHashMap::default)
            .insert(key, sender);
        let started = try_with_env(|env| {
            let arg = env.new_string(path_str)?;
            // SAFETY: matches the signature checked in `java::init`.
            unsafe {
                env.call_static_method_unchecked(
                    <&JClass<'_>>::from(java().updater.as_obj()),
                    java().updater_install_apk,
                    ReturnType::Primitive(Primitive::Void),
                    &[JValue::Object(&arg).as_jni(), JValue::Long(key).as_jni()],
                )
            }
            .map(|_| ())
        });
        if let Err(err) = started {
            answer(
                key,
                Err(format!("cannot launch Android APK installer: {err}")),
            );
        }
        Box::pin(async move {
            receiver
                .await
                .unwrap_or_else(|_| Err("Android APK installer did not respond".to_owned()))
        })
    }
}

fn answer(key: i64, result: Answer) {
    let sender = PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .and_then(|pending| pending.remove(&key));
    if let Some(sender) = sender {
        let _ = sender.send(result);
    }
}

fn decode_install_result(status: &str, message: Option<String>) -> Answer {
    match status {
        "launched" => Ok(AndroidInstallOutcome::Launched),
        "permission-required" => Ok(AndroidInstallOutcome::PermissionRequired(
            message.filter(|m| !m.is_empty()).unwrap_or_else(|| {
                "install permission was not granted: allow installing apps from this source in Settings"
                    .to_owned()
            }),
        )),
        _ => Err(message
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "cannot launch Android package installer".to_owned())),
    }
}

fn read_jstring(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Result<Option<String>, String> {
    if value.is_null() {
        return Ok(None);
    }
    match env.get_string(value) {
        Ok(text) => Ok(Some(String::from(text))),
        Err(err) => {
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            Err(format!(
                "cannot read Android installer callback string: {err}"
            ))
        }
    }
}

/// `Updater.nativeInstallResult`: install request `key`'s outcome.
#[unsafe(no_mangle)]
extern "system" fn Java_com_longbridge_nsh_Updater_nativeInstallResult(
    mut env: JNIEnv<'_>,
    _: JClass<'_>,
    key: jlong,
    status: JString<'_>,
    message: JString<'_>,
) {
    let result = match read_jstring(&mut env, &status) {
        Ok(status) => match read_jstring(&mut env, &message) {
            Ok(message) => decode_install_result(status.as_deref().unwrap_or_default(), message),
            Err(err) => {
                log::warn!("updater: {err}");
                Err(err)
            }
        },
        Err(err) => {
            log::warn!("updater: {err}");
            Err(err)
        }
    };
    answer(key, result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_java_install_statuses() {
        assert_eq!(
            decode_install_result("launched", None),
            Ok(AndroidInstallOutcome::Launched)
        );
        assert_eq!(
            decode_install_result("permission-required", Some("denied".into())),
            Ok(AndroidInstallOutcome::PermissionRequired("denied".into()))
        );
        assert!(matches!(
            decode_install_result("permission-required", None),
            Ok(AndroidInstallOutcome::PermissionRequired(msg)) if !msg.is_empty()
        ));
        assert_eq!(
            decode_install_result("failed", Some("no installer".into())),
            Err("no installer".into())
        );
        assert!(decode_install_result("unknown", None).is_err());
    }
}
