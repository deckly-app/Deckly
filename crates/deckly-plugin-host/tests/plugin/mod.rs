//! Programs for test plugins. A test says what its plugin does in a few lines
//! of shell. On Linux and macOS `/bin/sh` runs them. Windows has none, so
//! there they are put behind a small program (`program.rs`) that understands
//! as much of it as the tests need. `DECKLY_TEST_PLUGIN=1` uses that one
//! everywhere, which most tests can do with. So does a script with `hold`,
//! which is no shell word: it leaves a program running that uses the folder.
//!
//! `rustc` compiles it when the first test asks for it: a file of the tests
//! only, which no build of Deckly makes.

use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

const MARK: &[u8] = b"\n#!deckly-test-plugin\n";

/// The bytes of a program that does what `script` says.
pub fn program(script: &str) -> Result<Vec<u8>, String> {
    let hold = script.lines().any(|line| line.starts_with("hold "));
    if hold || cfg!(windows) || std::env::var_os("DECKLY_TEST_PLUGIN").is_some() {
        static PROGRAM: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();
        let program = PROGRAM.get_or_init(compile).as_ref()?;
        return Ok([program, MARK, script.as_bytes(), b"\n"].concat());
    }
    Ok(format!("#!/bin/sh\n{script}\n").into_bytes())
}

fn compile() -> Result<Vec<u8>, String> {
    let name = format!("deckly-test-plugin-{}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    let built = compile_in(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    built
}

fn compile_in(dir: &Path) -> Result<Vec<u8>, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let source = dir.join("program.rs");
    let program = dir.join(format!("program{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, include_str!("program.rs")).map_err(|e| e.to_string())?;
    // An already compiled one, where there is no compiler.
    if let Some(built) = std::env::var_os("DECKLY_TEST_PLUGIN_BUILT") {
        return std::fs::read(built).map_err(|e| e.to_string());
    }
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    // Small, because every test plugin is a copy of it.
    let done = Command::new(rustc)
        .args([
            "--edition",
            "2024",
            "-C",
            "opt-level=s",
            "-C",
            "panic=abort",
        ])
        .args(["-C", "strip=symbols", "-o"])
        .args([&program, &source])
        .output()
        .map_err(|e| format!("cannot run rustc for the test plugin: {e}"))?;
    if !done.status.success() {
        let why = String::from_utf8_lossy(&done.stderr);
        return Err(format!("the test plugin does not compile:\n{why}"));
    }
    std::fs::read(&program).map_err(|e| e.to_string())
}

/// Writes the program of a plugin, ready to run.
#[cfg(test)]
#[allow(dead_code)]
pub fn write_program(path: &Path, script: &str) {
    std::fs::write(path, program(script).unwrap()).unwrap();
    make_executable(path);
}

#[cfg(test)]
#[allow(dead_code)]
pub fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Copies a folder to a place where there is nothing yet.
#[cfg(test)]
#[allow(dead_code)]
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}
