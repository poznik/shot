//! WIN-017. This test replaces the clipboard repeatedly. Only a disposable GitHub-hosted
//! Windows runner may opt in. The guard also runs in every writer and reader subprocess.

#[cfg(windows)]
#[path = "clipboard_ci/windows.rs"]
mod bench;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, path::Path};
    let enabled = [
        ("GITHUB_ACTIONS", "true"),
        ("SHOT_CLIPBOARD_CI", "1"),
        ("SHOT_RUNNER_ENVIRONMENT", "github-hosted"),
        ("RUNNER_OS", "Windows"),
    ]
    .into_iter()
    .all(|(name, expected)| env::var(name).is_ok_and(|v| v == expected));
    if !enabled
        || env::var("RUNNER_ENVIRONMENT").is_ok_and(|v| v != "github-hosted")
        || !env::var("GITHUB_RUN_ID").is_ok_and(|v| v.parse::<u64>().is_ok_and(|id| id > 0))
        || !env::var_os("RUNNER_TEMP").is_some_and(|p| Path::new(&p).is_dir())
    {
        return Err(
            "clipboard_ci requires explicit opt-in on a GitHub-hosted Windows runner".into(),
        );
    }
    // Simulate a child stuck in its loader, before it can read even the first byte.
    if env::var_os("SHOT_CI_STALL").is_some()
        && env::args_os()
            .nth(1)
            .is_some_and(|s| s == "--shot-clipboard-dib")
    {
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    if let Some(code) = shot_platform::win::Clipboard::run_helper() {
        std::process::exit(code);
    }
    bench::run()
}

#[cfg(not(windows))]
fn main() {
    panic!("This benchmark requires a GitHub-hosted Windows runner");
}
