//! `esp32sim update [--check|--version X|--force] [--bin-dir DIR]`.
//!
//! The CLI has no subcommand parser for its emulator flags, so `run_cli` hands the first argument
//! `update` to this module before normal parsing. The installer at `install.sh` implements the same
//! release layout; this module is the in-binary equivalent for machines that already have a binary.
//!
//! Release asset naming mirrors `.github/workflows/release.yml`:
//! ```text
//! esp32sim-<version>-<platform>.tar.gz
//! esp32sim-<version>-SHA256SUMS.txt
//! ```
//! with `<platform>` in `linux-x86_64`, `linux-arm64`, `macos-arm64` and `<version>` the tag without
//! its leading `v`. No HTTP/TLS crate is pulled into the CLI: downloads go through `curl` (which
//! the installer also requires), extraction through `tar`, hashing through `sha256sum`/`shasum`.

use std::path::{Path, PathBuf};
use std::process::Command;

const REPO: &str = "danish9661/esp32-emu";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq)]
struct UpdateOpts {
    check: bool,
    version: Option<String>,
    force: bool,
    bin_dir: Option<PathBuf>,
}

/// Entry point for `esp32sim update ...`; never returns (it calls `std::process::exit`).
pub fn run(args: &[String]) -> ! {
    let opts = parse_args(args);
    let code = match execute(opts) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("esp32sim update: {e}");
            1
        }
    };
    std::process::exit(code)
}

fn help() -> ! {
    eprintln!("usage: esp32sim update [--check] [--version X.Y.Z] [--force] [--bin-dir DIR]");
    eprintln!();
    eprintln!("  --check           report the installed and latest release versions, change nothing");
    eprintln!("  --version X.Y.Z   install that release (a leading v is accepted) instead of latest");
    eprintln!("  --force           reinstall even when the target version is already installed");
    eprintln!("  --bin-dir DIR     install binaries to DIR (default: the directory of this binary)");
    eprintln!();
    eprintln!("Downloads from https://github.com/{REPO}/releases using the same assets as install.sh.");
    std::process::exit(0)
}

fn parse_args(args: &[String]) -> UpdateOpts {
    let mut o = UpdateOpts { check: false, version: None, force: false, bin_dir: None };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut value = || -> String {
            i += 1;
            args.get(i).cloned().unwrap_or_else(|| { eprintln!("esp32sim update: {a} needs a value"); std::process::exit(2) })
        };
        match a {
            "--check" => o.check = true,
            "--force" => o.force = true,
            "--version" => { let v = value(); o.version = Some(normalize_version(&v)); }
            "--bin-dir" => o.bin_dir = Some(PathBuf::from(value())),
            "-h" | "--help" => help(),
            other => { eprintln!("esp32sim update: unknown argument {other:?}"); std::process::exit(2) }
        }
        i += 1;
    }
    if o.check && (o.force || o.version.is_some()) {
        eprintln!("esp32sim update: --check cannot be combined with --force or --version");
        std::process::exit(2);
    }
    o
}

// --------------------------------------------------------------------------- pure naming/version logic

/// Map a Rust `std::env::consts::{OS, ARCH}` pair to the release.yml platform id.
/// Returns `None` for platforms the release workflow does not build (notably macos-x86_64).
pub fn platform_key(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("macos", "aarch64") => Some("macos-arm64"),
        _ => None,
    }
}

/// `esp32sim-0.4.0-linux-x86_64.tar.gz` for a tag/version and platform id.
pub fn asset_name(version: &str, platform: &str) -> String {
    format!("esp32sim-{}-{}.tar.gz", normalize_version(version), platform)
}

/// Strip a leading `v` (`v0.4.0` -> `0.4.0`); tolerate a stray `release-` prefix.
pub fn normalize_version(v: &str) -> String {
    let v = v.trim().trim_start_matches("release-");
    v.strip_prefix('v').unwrap_or(v).to_string()
}

/// Numeric semver-ish comparison: true when `candidate` is newer than `current`.
/// Non-numeric suffixes (`-rc1`) are ignored for the ordering of the numeric core; a release with
/// the same numeric core but a prerelease tag is considered older than the untagged release.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let core = |v: &str| -> (Vec<u64>, bool) {
        let v = normalize_version(v);
        let (num, pre) = v.split_once('-').map_or((v.as_str(), false), |(n, _)| (n, true));
        let parts = num.split('.').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)).collect();
        (parts, pre)
    };
    let (a, a_pre) = core(candidate);
    let (b, b_pre) = core(current);
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y { return x > y; }
    }
    // Same numeric core: a stable release beats a prerelease; two prereleases compare equal here.
    !a_pre && b_pre
}

/// Extract the tag from a `/releases/latest` final URL (`.../releases/tag/v0.4.0`) or, as a
/// fallback, from a GitHub API JSON document's first `tag_name`.
pub fn parse_latest_tag(text: &str) -> Option<String> {
    if let Some(i) = text.find("/releases/tag/") {
        let rest = &text[i + "/releases/tag/".len()..];
        let tag = rest.split(['?', '#', '/']).next().unwrap_or("").trim();
        if !tag.is_empty() { return Some(tag.to_string()); }
    }
    if let Some(i) = text.find("\"tag_name\"") {
        let after = &text[i + "\"tag_name\"".len()..];
        let colon = after.find(':')?;
        let quote = after[colon + 1..].find('"')? + colon + 2;
        let end = after[quote..].find('"')? + quote;
        return Some(after[quote..end].to_string());
    }
    None
}

// --------------------------------------------------------------------------- execution

fn execute(o: UpdateOpts) -> Result<i32, String> {
    let platform = platform_key(std::env::consts::OS, std::env::consts::ARCH)
        .ok_or_else(|| format!("no release asset for {}/{}; see https://github.com/{REPO}/releases", std::env::consts::OS, std::env::consts::ARCH))?;

    // Resolve the target version.
    let target = match &o.version {
        Some(v) => normalize_version(v),
        None => {
            eprintln!("esp32sim update: checking latest release…");
            let tag = latest_tag()?;
            normalize_version(&tag)
        }
    };
    eprintln!("esp32sim update: installed {CURRENT_VERSION}, target {target}, platform {platform}");

    let bin_dir = match o.bin_dir.clone() {
        Some(d) => d,
        None => std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf))
            .ok_or_else(|| "cannot locate this binary's directory; pass --bin-dir".to_string())?,
    };

    if o.check {
        if target == CURRENT_VERSION {
            println!("esp32sim {CURRENT_VERSION} is the target ({target}).");
        } else if is_newer(&target, CURRENT_VERSION) {
            println!("esp32sim {CURRENT_VERSION} installed; {target} available. Run `esp32sim update` to install.");
        } else {
            println!("esp32sim {CURRENT_VERSION} installed; latest release is {target} (you are ahead or on a custom build).");
        }
        println!("bin dir: {}", bin_dir.display());
        return Ok(0);
    }

    if !o.force && target == CURRENT_VERSION {
        eprintln!("esp32sim update: already at {target}; use --force to reinstall.");
        return Ok(0);
    }

    std::fs::create_dir_all(&bin_dir).map_err(|e| format!("create {}: {e}", bin_dir.display()))?;
    if !is_writable(&bin_dir) { return Err(format!("{} is not writable; pass --bin-dir DIR (e.g. ~/.local/bin)", bin_dir.display())); }

    let work = std::env::temp_dir().join(format!("esp32sim-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("create {}: {e}", work.display()))?;

    let asset = asset_name(&target, platform);
    let tag = format!("v{target}");
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let archive = work.join(&asset);
    let url = format!("{base}/{asset}");
    eprintln!("esp32sim update: downloading {url}");
    download(&url, &archive)?;

    // Checksum verification when the release publishes the sums file (release.yml does).
    let sums_name = format!("esp32sim-{target}-SHA256SUMS.txt");
    let sums_path = work.join(&sums_name);
    match download(&format!("{base}/{sums_name}"), &sums_path) {
        Ok(()) => verify_checksum(&archive, &sums_path, &asset)?,
        Err(e) => eprintln!("esp32sim update: warning: could not download {sums_name} ({e}); skipping checksum verification"),
    }

    let extract = work.join("root");
    std::fs::create_dir_all(&extract).map_err(|e| format!("extract dir: {e}"))?;
    let tar_status = Command::new("tar")
        .args(["-xzf", archive.to_str().unwrap(), "-C", extract.to_str().unwrap()])
        .status()
        .map_err(|e| format!("run tar: {e}"))?;
    if !tar_status.success() { return Err("tar extraction failed".into()); }

    // The tarball has one top-level esp32sim-<ver>-<platform>/ directory.
    let src_dir = find_bundle_dir(&extract)?;
    let mut installed = 0usize;
    for entry in std::fs::read_dir(&src_dir).map_err(|e| format!("read {}: {e}", src_dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !path.is_file() || !name.starts_with("esp32sim") { continue; }
        install_binary(&path, &bin_dir.join(name.as_ref()))?;
        installed += 1;
    }
    if installed == 0 { return Err(format!("no esp32sim binaries found in {}", src_dir.display())); }

    let _ = std::fs::remove_dir_all(&work);
    eprintln!("esp32sim update: installed {installed} binaries into {}", bin_dir.display());
    if o.bin_dir.is_some() {
        eprintln!("esp32sim update: make sure {} is on your PATH", bin_dir.display());
    }
    Ok(0)
}

fn latest_tag() -> Result<String, String> {
    // The /latest redirect resolves to /releases/tag/<tag> without hitting the GitHub API rate
    // limit; `-o /dev/null` discards the page and `-w` prints the final URL.
    let url = format!("https://github.com/{REPO}/releases/latest");
    let out = Command::new("curl").args(["-fsSL", "-o", "/dev/null", "-w", "%{url_effective}", &url])
        .output().map_err(|e| format!("curl: {e} (is curl installed?)"))?;
    if out.status.success() {
        if let Some(tag) = parse_latest_tag(&String::from_utf8_lossy(&out.stdout)) { return Ok(tag); }
    }
    // Fallback: the API's latest-release JSON.
    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let out = Command::new("curl").args(["-fsSL", &api])
        .output().map_err(|e| format!("curl: {e}"))?;
    if out.status.success() {
        if let Some(tag) = parse_latest_tag(&String::from_utf8_lossy(&out.stdout)) { return Ok(tag); }
    }
    Err("could not determine the latest release tag (network? private repo?)".into())
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    let status = Command::new("curl").args(["-fL", "--retry", "2", "-o", dest.to_str().unwrap(), url])
        .status().map_err(|e| format!("curl: {e}"))?;
    if !status.success() { return Err(format!("download failed: {url} (curl exit {status})")); }
    Ok(())
}

/// Verify `asset` against the line for its file name in the SHA256SUMS document.
fn verify_checksum(archive: &Path, sums: &Path, asset: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(sums).map_err(|e| format!("read checksums: {e}"))?;
    let expected = text.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        let hash = it.next()?;
        let file = it.next().map(|f| f.trim_start_matches('*'))?;
        if file == asset || file.ends_with(&format!("/{asset}")) { Some(hash.to_lowercase()) } else { None }
    }).ok_or_else(|| format!("no checksum line for {asset} in {}", sums.display()))?;
    let actual = sha256_file(archive)?;
    if actual != expected {
        return Err(format!("checksum mismatch for {asset}: expected {expected}, got {actual}"));
    }
    eprintln!("esp32sim update: checksum OK ({actual})");
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let try_cmd = |cmd: &str, args: &[&str]| -> Option<String> {
        let out = Command::new(cmd).args(args).arg(path).output().ok()?;
        if !out.status.success() { return None; }
        let s = String::from_utf8_lossy(&out.stdout);
        s.split_whitespace().next().map(str::to_lowercase)
    };
    try_cmd("sha256sum", &[]).or_else(|| try_cmd("shasum", &["-a", "256"]))
        .ok_or_else(|| "neither sha256sum nor shasum is available".to_string())
}

fn find_bundle_dir(extract: &Path) -> Result<PathBuf, String> {
    let mut dirs = Vec::new();
    for e in std::fs::read_dir(extract).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        if e.path().is_dir() { dirs.push(e.path()); }
    }
    match dirs.len() {
        1 => Ok(dirs.remove(0)),
        0 => Err("release archive contained no directory".into()),
        _ => {
            // Prefer the esp32sim-* directory if the archive ever gains siblings.
            dirs.iter().find(|d| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("esp32sim-")))
                .cloned().ok_or_else(|| "could not find the esp32sim bundle directory".to_string())
        }
    }
}

/// Copy a binary next to the running one, then atomically rename it into place. A direct
/// overwrite can hit ETXTBSY on a running executable; the rename replaces the directory entry
/// while the running process keeps its old inode.
fn install_binary(src: &Path, dest: &Path) -> Result<(), String> {
    let tmp = dest.with_file_name(format!(".{}.new-{}", dest.file_name().unwrap().to_string_lossy(), std::process::id()));
    std::fs::copy(src, &tmp).map_err(|e| format!("copy {} -> {}: {e}", src.display(), tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = std::fs::metadata(&tmp).map_err(|e| e.to_string())?.permissions();
        p.set_mode(0o755);
        std::fs::set_permissions(&tmp, p).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("install {}: {e}", dest.display()))?;
    Ok(())
}

fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".esp32sim-write-test-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(mut f) => { use std::io::Write; let _ = f.write_all(b"x"); drop(f); let _ = std::fs::remove_file(&probe); true }
        Err(_) => false,
    }
}

// --------------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_matches_release_yml_matrix() {
        assert_eq!(platform_key("linux", "x86_64"), Some("linux-x86_64"));
        assert_eq!(platform_key("linux", "aarch64"), Some("linux-arm64"));
        assert_eq!(platform_key("macos", "aarch64"), Some("macos-arm64"));
        // The release workflow has no Intel Mac runner/asset.
        assert_eq!(platform_key("macos", "x86_64"), None);
        assert_eq!(platform_key("windows", "x86_64"), None);
    }

    #[test]
    fn asset_names_follow_release_layout() {
        assert_eq!(asset_name("v0.4.0", "linux-x86_64"), "esp32sim-0.4.0-linux-x86_64.tar.gz");
        assert_eq!(asset_name("2.3.2", "macos-arm64"), "esp32sim-2.3.2-macos-arm64.tar.gz");
    }

    #[test]
    fn latest_tag_parses_redirect_and_api() {
        assert_eq!(parse_latest_tag("https://github.com/x/y/releases/tag/v1.2.3").as_deref(), Some("v1.2.3"));
        assert_eq!(parse_latest_tag("https://github.com/x/y/releases/tag/1.2.3?x=1").as_deref(), Some("1.2.3"));
        assert_eq!(parse_latest_tag(r#"{"tag_name":"v9.0.0","id":1}"#).as_deref(), Some("v9.0.0"));
        assert_eq!(parse_latest_tag("nothing"), None);
    }

    #[test]
    fn version_comparison_is_numeric() {
        assert!(is_newer("0.5.0", "0.4.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.4.0", "0.4.0"));
        assert!(!is_newer("0.3.9", "0.4.0"));
        assert!(is_newer("v2.3.2", "2.3.1"));
        // stable beats a prerelease of the same core
        assert!(is_newer("1.0.0", "1.0.0-rc1"));
    }

    #[test]
    fn arg_parsing_validates_combos() {
        let o = parse_args(&["--check".into()]);
        assert!(o.check && o.version.is_none());
        let o = parse_args(&["--version".into(), "v2.0".into(), "--force".into()]);
        assert_eq!(o.version.as_deref(), Some("2.0"));
        assert!(o.force);
        let o = parse_args(&["--bin-dir".into(), "/tmp/x".into()]);
        assert_eq!(o.bin_dir.as_deref(), Some(Path::new("/tmp/x")));
    }
}
