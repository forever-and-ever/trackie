//! On Android, compiles the `WebView` lens in `android/` to the dex `periscope::webview` loads.

use std::env::var_os;
use std::fs::{create_dir_all, read_dir};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, ensure};

fn main() -> Result<()> {
    println!("cargo::rerun-if-changed=android");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return Ok(());
    }
    println!("cargo::rerun-if-env-changed=ANDROID_HOME");
    let sdk = PathBuf::from(var_os("ANDROID_HOME").context("ANDROID_HOME is required")?);
    let platform = newest(&sdk.join("platforms"), "android-")?.join("android.jar");
    let d8 = newest(&sdk.join("build-tools"), "")?.join("d8");
    let out = PathBuf::from(var_os("OUT_DIR").context("OUT_DIR is unset")?);
    let classes = out.join("lens-classes");
    create_dir_all(&classes)?;
    let mut javac = Command::new("javac");
    javac
        .args(["--release", "8", "-Xlint:-options", "-classpath"])
        .arg(&platform)
        .arg("-d")
        .arg(&classes);
    sources(Path::new("android"), ".java", &mut |source| {
        javac.arg(source);
    })?;
    run(&mut javac)?;
    let mut dex = Command::new(d8);
    dex.args(["--release", "--min-api", "28", "--lib"])
        .arg(&platform)
        .arg("--output")
        .arg(&out);
    sources(&classes, ".class", &mut |class| {
        dex.arg(class);
    })?;
    run(&mut dex)
}

/// The child of `root` named `prefix` and a version, with the greatest version.
fn newest(root: &Path, prefix: &str) -> Result<PathBuf> {
    let version = |path: &Path| -> Option<Vec<u32>> {
        let name = path.file_name()?.to_str()?.strip_prefix(prefix)?;
        name.split('.').map(|part| part.parse().ok()).collect()
    };
    read_dir(root)
        .with_context(|| format!("read {}", root.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter_map(|path| version(&path).map(|version| (version, path)))
        .max()
        .map(|(_, path)| path)
        .with_context(|| format!("{} holds no {prefix}versions", root.display()))
}

fn sources(root: &Path, suffix: &str, take: &mut impl FnMut(PathBuf)) -> Result<()> {
    for entry in read_dir(root).with_context(|| format!("read {}", root.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            sources(&path, suffix, take)?;
        } else if path.to_str().is_some_and(|path| path.ends_with(suffix)) {
            take(path);
        }
    }
    Ok(())
}

fn run(command: &mut Command) -> Result<()> {
    let program = Path::new(command.get_program()).display().to_string();
    let status = command.status().with_context(|| format!("run {program}"))?;
    ensure!(status.success(), "{program} failed: {status}");
    Ok(())
}
