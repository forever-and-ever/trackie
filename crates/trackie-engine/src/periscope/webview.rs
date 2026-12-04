//! Android's lens: the system `WebView`, offscreen, driven through `android/…/Lens.java`, which
//! the build compiles to a dex and the first lookup loads into the process.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use jni::{
    Env, JValue, JValueOwned, JavaVM, jni_sig, jni_str,
    objects::{JClass, JObject, JString},
    refs::Global,
    signature::MethodSignature,
    strings::JNIStr,
};
use serde::de::DeserializeOwned;

use super::{Lens, rest};

static DEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/classes.dex"));
/// How long closing the view may hold the worker once the lookup has ended.
const CLOSING: Duration = Duration::from_secs(2);

pub struct WebLens {
    vm: JavaVM,
    view: Global<JObject<'static>>,
    deadline: Instant,
}

impl WebLens {
    #[expect(
        unsafe_code,
        reason = "Android exposes its VM and activity only through raw JNI pointers"
    )]
    pub fn open(deadline: Instant) -> Result<Self> {
        let android = ndk_context::android_context();
        // SAFETY: Android owns the process's one VM for the life of the process.
        let vm = unsafe { JavaVM::from_raw(android.vm().cast()) };
        let timeout = remaining(deadline)?;
        let view = vm.attach_current_thread(|env| -> Result<_> {
            // SAFETY: the activity is a global reference Android keeps for the life of the
            // activity; the wrapper borrows it without deleting it.
            let activity = unsafe { JObject::from_raw(env, android.context().cast()) };
            let lens = lens_class(env, &activity)?;
            let view = env
                .call_static_method(
                    lens,
                    jni_str!("open"),
                    jni_sig!("(Landroid/content/Context;J)Lmoe/eternalist/trackie/Lens;"),
                    &[JValue::Object(&activity), JValue::Long(timeout)],
                )?
                .l()?;
            Ok(env.new_global_ref(view)?)
        })?;
        Ok(Self { vm, view, deadline })
    }

    /// Calls the view's `name(argument, timeout)` and hands its result to `read`.
    fn call<'sig, 'args, R>(
        &self,
        name: &JNIStr,
        signature: impl AsRef<MethodSignature<'sig, 'args>>,
        argument: &str,
        read: impl FnOnce(&mut Env<'_>, JValueOwned<'_>) -> Result<R>,
    ) -> Result<R> {
        let timeout = remaining(self.deadline)?;
        self.vm.attach_current_thread(|env| -> Result<R> {
            let argument = env.new_string(argument)?;
            let value = env.call_method(
                &self.view,
                name,
                signature,
                &[JValue::Object(&argument), JValue::Long(timeout)],
            )?;
            read(env, value)
        })
    }
}

impl Lens for WebLens {
    fn prelude(&mut self, script: &str) -> Result<()> {
        self.call(
            jni_str!("prelude"),
            jni_sig!("(Ljava/lang/String;J)V"),
            script,
            |_, _| Ok(()),
        )
    }

    fn navigate(&mut self, address: &str) -> Result<()> {
        self.call(
            jni_str!("navigate"),
            jni_sig!("(Ljava/lang/String;J)V"),
            address,
            |_, _| Ok(()),
        )
    }

    fn evaluate<T: DeserializeOwned>(&mut self, expression: &str) -> Result<T> {
        let value = self.call(
            jni_str!("evaluate"),
            jni_sig!("(Ljava/lang/String;J)Ljava/lang/String;"),
            expression,
            |env, value| {
                Ok(env
                    .cast_local::<JString<'_>>(value.l()?)?
                    .try_to_string(env)?)
            },
        )?;
        serde_json::from_str(&value).context("unrecognized page value")
    }

    fn rest(&self, pause: Duration) -> Result<()> {
        rest(pause, self.deadline)
    }
}

impl Drop for WebLens {
    fn drop(&mut self) {
        let _ = self.vm.attach_current_thread(|env| -> Result<()> {
            env.call_method(
                &self.view,
                jni_str!("close"),
                jni_sig!("(J)V"),
                &[JValue::Long(millis(CLOSING))],
            )?;
            Ok(())
        });
    }
}

/// The lens class, loaded once from the dex into a loader beside the application's own.
#[expect(
    unsafe_code,
    reason = "a direct buffer is the only way to hand Java the dex without copying it"
)]
fn lens_class(
    env: &mut Env<'_>,
    activity: &JObject<'_>,
) -> Result<&'static Global<JClass<'static>>> {
    static LENS: OnceLock<Global<JClass<'static>>> = OnceLock::new();
    if let Some(lens) = LENS.get() {
        return Ok(lens);
    }
    let parent = env
        .call_method(
            activity,
            jni_str!("getClassLoader"),
            jni_sig!("()Ljava/lang/ClassLoader;"),
            &[],
        )?
        .l()?;
    // SAFETY: the dex is immutable static data, alive as long as any loader that reads it, and
    // the loader only reads the buffer.
    let dex = unsafe { env.new_direct_byte_buffer(DEX.as_ptr().cast_mut(), DEX.len())? };
    let loader = env.new_object(
        jni_str!("dalvik/system/InMemoryDexClassLoader"),
        jni_sig!("(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V"),
        &[JValue::Object(&dex), JValue::Object(&parent)],
    )?;
    let name = env.new_string("moe.eternalist.trackie.Lens")?;
    let lens = env
        .call_method(
            &loader,
            jni_str!("loadClass"),
            jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"),
            &[JValue::Object(&name)],
        )?
        .l()?;
    let lens = env.new_global_ref(env.cast_local::<JClass<'_>>(lens)?)?;
    Ok(LENS.get_or_init(|| lens))
}

fn remaining(deadline: Instant) -> Result<i64> {
    let left = deadline.saturating_duration_since(Instant::now());
    ensure!(!left.is_zero(), "the browser did not finish in time");
    Ok(millis(left))
}

fn millis(span: Duration) -> i64 {
    i64::try_from(span.as_millis()).unwrap_or(i64::MAX)
}
