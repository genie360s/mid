//! Post-download safety screen and quarantine.
//!
//! Every finished transfer is screened **before** it gets its final name. A file mid cannot
//! vouch for is held as `<name>.quarantined` and the download ends in
//! [`crate::Error::Quarantined`] until the user accepts ([`release`]) or deletes it — the same
//! model browsers use for a "dangerous download" (kept under a temporary name until "Keep").
//!
//! The screen has three layers, cheapest first:
//! 1. **Static inspection** ([`inspect`], pure): the first bytes against the name. An
//!    executable hiding behind a harmless extension, a double extension, or bidi/whitespace
//!    tricks in the name are *suspicious* on their own.
//! 2. **Scanners** the machine already has: a user-configured command ([`ScannerCommand`]),
//!    Microsoft Defender (Windows), ClamAV (anywhere it is installed), and Gatekeeper's
//!    signature/notarization assessment for macOS installers. A detection is *malicious*.
//! 3. **The "not sure" rule**: a program/installer/script that nothing vouches for is
//!    *suspicious* — mid does not guess. Two things can vouch for it: a scanner that cleared
//!    it, or its **source** — it was fetched over HTTPS (so the server's identity is
//!    cryptographically verified) from a publisher the user trusts ([`Policy::trusted_hosts`]).
//!
//! Independently of the verdict, [`mark_origin`] stamps the file the way browsers do (macOS
//! `com.apple.quarantine`, Windows `Zone.Identifier`), so the operating system's own checks
//! (Gatekeeper/XProtect, SmartScreen/Defender, Office Protected View) run when it is opened.
//!
//! mid is not an antivirus: a `Clean` verdict means "nothing here objected", not "safe".
// ponytail: archives are not unpacked and no hash-reputation service is queried (privacy + API
// keys). The OS mark propagates to extracted files; add an opt-in lookup if users ask for it.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Suffix of a held file: `setup.exe` is kept as `setup.exe.quarantined`.
pub const QUARANTINE_SUFFIX: &str = ".quarantined";

/// Longest a single scanner may run before it is killed and counted as "no answer".
const SCAN_TIMEOUT: Duration = Duration::from_secs(300);

/// Outcome of the screen, in increasing severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Nothing objected.
    Clean,
    /// mid is not sure; held until the user accepts.
    Suspicious,
    /// A scanner identified malware; held, and released only with an explicit force.
    Malicious,
}

/// The screen's result for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub verdict: Verdict,
    /// Human-readable reasons (empty when clean).
    pub reasons: Vec<String>,
    /// Scanners that ran and cleared the file.
    pub cleared_by: Vec<String>,
}

/// A user-supplied scanner: `program` is run with `args`, where `{file}` is replaced by the
/// file's path (appended when no argument mentions it). Exit status 0 means clean.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannerCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// How downloads are screened. The default screens everything with whatever the OS offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Screen finished downloads (and stamp their origin). Off = files are delivered as-is.
    pub enabled: bool,
    /// An additional scanner to run on every download.
    #[serde(default)]
    pub scanner: Option<ScannerCommand>,
    /// Publishers whose own download servers are trusted: a program fetched over HTTPS from
    /// one of these domains (or a subdomain) is not held merely because no scanner could
    /// check it. Deception checks and scanner detections still apply to it.
    #[serde(default = "default_trusted_hosts")]
    pub trusted_hosts: Vec<String>,
}

/// Vendors' own distribution domains. Deliberately short and first-party only: no general
/// file hosts (anyone can upload there).
fn default_trusted_hosts() -> Vec<String> {
    [
        "microsoft.com",
        "windowsupdate.com",
        "apple.com",
        "mozilla.org",
        "mozilla.net",
        "dl.google.com",
        "ubuntu.com",
        "debian.org",
        "fedoraproject.org",
        "kernel.org",
        "python.org",
        "nodejs.org",
        "rust-lang.org",
    ]
    .map(String::from)
    .to_vec()
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            enabled: true,
            scanner: None,
            trusted_hosts: default_trusted_hosts(),
        }
    }
}

impl Policy {
    /// The trusted publisher domain that `origin` belongs to, if it is an `https` URL on one.
    /// Plain `http` never qualifies: without TLS the server's identity is unverified.
    fn trusted_source(&self, origin: &str) -> Option<&str> {
        let url = url::Url::parse(origin).ok()?;
        let host = url.host_str()?.to_ascii_lowercase();
        if url.scheme() != "https" {
            return None;
        }
        self.trusted_hosts
            .iter()
            .map(|d| d.trim().trim_start_matches('.'))
            .find(|d| {
                !d.is_empty()
                    && (host == d.to_ascii_lowercase()
                        || host.ends_with(&format!(".{}", d.to_ascii_lowercase())))
            })
    }
}

// ---- layer 1: static inspection (pure) ----

/// Extensions that run code when opened, on any desktop OS: programs, installers, scripts
/// with a default handler, shortcuts, macro-enabled documents, and mountable images (which
/// carry files past the OS origin mark).
#[rustfmt::skip]
const RISKY_EXTENSIONS: &[&str] = &[
    // Windows: programs, installers, drivers, script-host and shell types
    "exe", "msi", "msix", "msixbundle", "appx", "appxbundle", "msp", "mst", "scr", "com", "pif",
    "cpl", "dll", "ocx", "drv", "sys", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse",
    "wsf", "wsh", "wsc", "sct", "hta", "lnk", "url", "scf", "reg", "msc", "inf", "chm", "hlp",
    "jar", "jnlp", "xll", "xbap", "application", "appref-ms", "gadget", "diagcab", "website",
    "settingcontent-ms", "library-ms", "search-ms",
    // macOS: installers, images, scripts and profile/location files that act when opened
    "dmg", "pkg", "mpkg", "xip", "app", "command", "terminal", "action", "workflow", "wflow",
    "scpt", "scptd", "applescript", "osax", "service", "mobileconfig", "configprofile",
    "sparseimage", "sparsebundle", "webloc", "inetloc", "fileloc",
    // Linux / Unix (`.bin`/`.out` are too generic to list; native binaries are caught by content)
    "sh", "bash", "csh", "ksh", "tcsh", "zsh", "run", "appimage", "deb", "rpm", "desktop",
    "flatpak", "snap", "apk",
    // Macro-enabled Office documents and add-ins
    "docm", "dotm", "xlsm", "xltm", "xlam", "xla", "pptm", "potm", "ppam", "ppa", "ppsm", "sldm",
    // Mountable images
    "iso", "img", "vhd", "vhdx",
];

/// Extensions people expect to be inert; a risky extension stacked after one of these
/// (`invoice.pdf.exe`) is a classic lure.
#[rustfmt::skip]
const DECOY_EXTENSIONS: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "txt", "csv", "jpg", "jpeg", "png",
    "gif", "bmp", "webp", "mp3", "mp4", "mkv", "avi", "mov", "wav", "zip", "rar", "7z", "html",
    "htm",
];

/// Lower-cased final extension of `name`, if any. Trailing dots and spaces are ignored, as
/// Windows drops them when it resolves a name.
fn extension(name: &str) -> Option<String> {
    let (stem, ext) = name.trim_end_matches(['.', ' ']).rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

/// Whether `name`'s extension is a type that runs code when opened.
pub fn is_risky_name(name: &str) -> bool {
    extension(name).is_some_and(|e| RISKY_EXTENSIONS.contains(&e.as_str()))
}

/// How much of a file [`screen`] reads for [`sniff_executable`].
const HEAD_LEN: usize = 4096;

/// Identify native executable content from a file's first bytes.
pub fn sniff_executable(head: &[u8]) -> Option<&'static str> {
    let word = |i: usize| head.get(i..i + 4).map(|b| [b[0], b[1], b[2], b[3]]);
    let be32 = |i: usize| word(i).map(u32::from_be_bytes);
    match be32(0)? {
        0x7f45_4c46 => Some("ELF executable"),
        0xfeed_face | 0xfeed_facf | 0xcefa_edfe | 0xcffa_edfe => Some("Mach-O executable"),
        // Universal Mach-O shares its magic with Java class files; as file(1) does, tell them
        // apart by the next word: a small architecture count vs. a class version (>= 45).
        0xcafe_babe if be32(4).is_some_and(|n| (1..=30).contains(&n)) => {
            Some("Mach-O universal executable")
        }
        0x4c00_0000 if be32(4) == Some(0x0114_0200) => Some("Windows shortcut"),
        // "MZ" alone is just two letters; a real PE points at a "PE\0\0" signature.
        _ if head.starts_with(b"MZ") => {
            let pe = word(0x3c).map(u32::from_le_bytes)? as usize;
            let is_pe = match word(pe) {
                Some(signature) => signature == *b"PE\0\0",
                // The signature lies beyond the bytes we were given. A real header can be
                // pushed out that far on purpose; text that merely starts with "MZ" yields an
                // absurd offset (ASCII bytes read as a number), so a plausible one counts.
                None => head.len() >= HEAD_LEN && pe < 16 * 1024 * 1024,
            };
            is_pe.then_some("Windows executable")
        }
        _ => None,
    }
}

/// Static findings for a file called `name` whose content starts with `head`. Each finding is
/// a reason the file is suspicious; an empty list means the name and content agree.
pub fn inspect(name: &str, head: &[u8]) -> Vec<String> {
    let mut reasons = Vec::new();
    let ext = extension(name);

    // A native program whose name claims to be something else. (No extension at all is not a
    // claim: that is how Unix programs are normally named — the "not sure" rule covers those.)
    if let (Some(kind), Some(e)) = (sniff_executable(head), &ext) {
        if !is_risky_name(name) {
            reasons.push(format!("content is a {kind}, but the name claims .{e}"));
        }
    }
    if let (true, Some((stem, _))) = (is_risky_name(name), name.rsplit_once('.')) {
        if extension(stem).is_some_and(|inner| DECOY_EXTENSIONS.contains(&inner.as_str())) {
            reasons.push("double extension hides the real file type".to_string());
        }
        let blank = |c: char| c.is_whitespace() || c == '\u{200B}';
        let padded = stem
            .chars()
            .collect::<Vec<_>>()
            .windows(3)
            .any(|w| w.iter().all(|c| blank(*c)));
        if padded || stem.ends_with(blank) || stem.ends_with('.') {
            reasons.push("padding before the extension hides the real file type".to_string());
        }
    }
    // Bidirectional controls can make `photo<U+202E>gpj.exe` display as `photoexe.jpg`.
    if name.chars().any(|c| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')) {
        reasons.push("name contains text-direction control characters".to_string());
    }
    reasons
}

// ---- layer 2: scanners ----

/// What one scanner said about one file.
#[derive(Debug, PartialEq, Eq)]
enum Scan {
    Clean,
    /// Detected, with the scanner's own description.
    Infected(String),
    /// The file is not vouched for, though nothing was detected (e.g. unsigned installer).
    Unverified(String),
    /// Not installed, not applicable, failed to run, or timed out.
    NoAnswer,
}

/// Run `program args…` to completion (bounded by [`SCAN_TIMEOUT`]). `None` when it cannot be
/// started or is killed for running too long.
fn run(program: &str, args: &[&str]) -> Option<(i32, String)> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // The desktop app has no console; do not let each scan flash one open.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().ok()?;
    // Drain stdout on a thread so a chatty scanner cannot block on a full pipe.
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut out);
        let _ = tx.send(out);
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait().ok()? {
            Some(s) => break s,
            None if started.elapsed() > SCAN_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                tracing::warn!(target: "mid_core::safety", program, "scanner timed out");
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    // The scanner has exited; a child it left behind may still hold the pipe open, so the
    // output is waited for only briefly.
    let out = rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    Some((status.code()?, out))
}

fn scan_custom(cmd: &ScannerCommand, file: &str) -> Scan {
    let mut args: Vec<String> = cmd.args.iter().map(|a| a.replace("{file}", file)).collect();
    if !cmd.args.iter().any(|a| a.contains("{file}")) {
        args.push(file.to_string());
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&cmd.program, &args) {
        Some((0, _)) => Scan::Clean,
        Some((code, out)) => Scan::Infected(format!(
            "exit {code}{}",
            out.lines()
                .last()
                .map(|l| format!(": {}", l.trim()))
                .unwrap_or_default()
        )),
        // The user asked for this scanner on every download. If it could not run (missing,
        // crashed, timed out) that is not a pass.
        None => Scan::Unverified("could not be run".into()),
    }
}

/// ClamAV skips files above its size limit (100 MiB by default) and still exits 0, so a pass
/// on a larger file is not an answer.
const CLAM_MAX_BYTES: u64 = 100 * 1024 * 1024;

/// ClamAV: exit 0 = clean, 1 = virus found (`<path>: <Signature> FOUND`), 2 = error.
fn scan_clam(program: &str, extra: &[&str], file: &str) -> Scan {
    if std::fs::metadata(file).map_or(true, |m| m.len() > CLAM_MAX_BYTES) {
        return Scan::NoAnswer;
    }
    let mut args = vec!["--no-summary"];
    args.extend_from_slice(extra);
    args.push(file);
    match run(program, &args) {
        Some((0, _)) => Scan::Clean,
        Some((1, out)) => Scan::Infected(
            out.lines()
                .find_map(|l| l.trim().strip_suffix(" FOUND"))
                .and_then(|l| l.rsplit_once(": "))
                .map_or_else(|| "virus found".to_string(), |(_, sig)| sig.to_string()),
        ),
        _ => Scan::NoAnswer,
    }
}

/// Microsoft Defender's command-line scanner: the newest platform build, else the copy that
/// ships with Windows.
#[cfg(windows)]
fn defender_path() -> Option<PathBuf> {
    let newest = std::env::var_os("ProgramData").and_then(|d| {
        std::fs::read_dir(PathBuf::from(d).join("Microsoft\\Windows Defender\\Platform"))
            .ok()?
            .flatten()
            .map(|e| e.path().join("MpCmdRun.exe"))
            .filter(|p| p.exists())
            .max()
    });
    let shipped = std::env::var_os("ProgramFiles")
        .map(|d| PathBuf::from(d).join("Windows Defender\\MpCmdRun.exe"))
        .filter(|p| p.exists());
    newest.or(shipped)
}

/// Microsoft Defender custom scan. Documented exits: 0 = no malware; 2 = malware found *or*
/// the scan could not finish — so 2 only counts as a detection when a threat is named.
// ponytail: exit 0 is trusted as "scanned"; if Defender is disabled by another antivirus this
// may be a no-op. Add that product through `Policy::scanner` in that case.
#[cfg(windows)]
fn scan_defender(file: &str) -> Scan {
    let Some(exe) = defender_path() else {
        return Scan::NoAnswer;
    };
    let args = [
        "-Scan",
        "-ScanType",
        "3",
        "-File",
        file,
        "-DisableRemediation",
    ];
    match run(&exe.to_string_lossy(), &args) {
        Some((0, _)) => Scan::Clean,
        Some((2, out)) => out
            .lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix("Threat")?
                    .trim_start()
                    .strip_prefix(':')
            })
            .map_or_else(
                || Scan::Unverified("reported a threat or could not finish the scan".into()),
                |threat| Scan::Infected(threat.trim().to_string()),
            ),
        _ => Scan::NoAnswer,
    }
}

/// Gatekeeper's verdict on a macOS installer's signature and notarization.
///
/// - Accepted: cleared.
/// - A rejected `.pkg`: withholds the all-clear (installer packages are normally signed).
/// - A rejected `.dmg`: says nothing. Publishers routinely sign the app *inside* an unsigned
///   disk image (Mozilla's Firefox image is one), so an unsigned container is not evidence.
#[cfg(target_os = "macos")]
fn scan_gatekeeper(name: &str, file: &Path) -> Scan {
    let ext = extension(name).unwrap_or_default();
    let kind: &[&str] = match ext.as_str() {
        "pkg" | "mpkg" => &["--type", "install"],
        "dmg" => &["--type", "open", "--context", "context:primary-signature"],
        _ => return Scan::NoAnswer,
    };
    // The file is still under its working name; assess it through a link that carries the
    // real extension, since the tool decides what it is looking at from the name.
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let link = file.with_file_name(format!(".mid-check-{}-{unique}.{ext}", std::process::id()));
    if std::fs::hard_link(file, &link).is_err() {
        return Scan::NoAnswer;
    }
    let mut args = vec!["--assess"];
    args.extend_from_slice(kind);
    let link_path = link.to_string_lossy().into_owned();
    args.push(&link_path);
    let result = run("/usr/sbin/spctl", &args);
    let _ = std::fs::remove_file(&link);
    match result {
        Some((0, _)) => Scan::Clean,
        // spctl: 3 = assessment denied; anything else means it could not assess at all.
        Some((3, _)) if ext != "dmg" => {
            Scan::Unverified("not signed and notarized by an identified developer".into())
        }
        _ => Scan::NoAnswer,
    }
}

/// Every scanner applicable on this machine, as `(name, verdict)`.
fn run_scanners(
    file: &Path,
    name: &str,
    risky: bool,
    policy: &Policy,
) -> Vec<(&'static str, Scan)> {
    let path = file.to_string_lossy();
    let mut out = Vec::new();
    if let Some(cmd) = &policy.scanner {
        out.push(("custom scanner", scan_custom(cmd, &path)));
    }
    // `MID_OS_SCANNERS=0` skips the scanners installed on the machine (the test suite sets it
    // for speed and determinism). It cannot relax anything: with no scanner to clear it, a
    // risky file is held by the "not sure" rule.
    if std::env::var_os("MID_OS_SCANNERS").is_some_and(|v| v == "0") {
        return out;
    }
    #[cfg(windows)]
    out.push(("Microsoft Defender", scan_defender(&path)));
    #[cfg(target_os = "macos")]
    out.push(("Gatekeeper", scan_gatekeeper(name, file)));
    #[cfg(not(target_os = "macos"))]
    let _ = name;

    // The daemon client answers in milliseconds; the standalone scanner reloads its whole
    // signature database per run (many seconds), so it is reserved for risky files.
    let mut clam = scan_clam("clamdscan", &["--fdpass"], &path);
    if clam == Scan::NoAnswer && risky {
        clam = scan_clam("clamscan", &[], &path);
    }
    out.push(("ClamAV", clam));
    out
}

// ---- the screen ----

/// Screen `file` (still under its temporary name), judged as if it were called `name`.
/// `origin` is the URL it was downloaded from, when known. Blocking: reads the file's head and
/// may run external scanners.
pub fn screen(file: &Path, name: &str, origin: Option<&str>, policy: &Policy) -> Report {
    let mut head = Vec::with_capacity(HEAD_LEN);
    if let Ok(f) = std::fs::File::open(file) {
        let _ = std::io::Read::read_to_end(&mut std::io::Read::take(f, HEAD_LEN as u64), &mut head);
    }
    let risky = is_risky_name(name) || sniff_executable(&head).is_some();
    let source = origin.and_then(|o| policy.trusted_source(o));
    judge(name, &head, run_scanners(file, name, risky, policy), source)
}

/// Combine static findings and scanner answers into a verdict (pure).
fn judge(
    name: &str,
    head: &[u8],
    scans: Vec<(&'static str, Scan)>,
    trusted_source: Option<&str>,
) -> Report {
    let mut reasons = inspect(name, head);
    let mut verdict = if reasons.is_empty() {
        Verdict::Clean
    } else {
        Verdict::Suspicious
    };
    let mut cleared_by = Vec::new();
    for (scanner, scan) in scans {
        match scan {
            Scan::Clean => cleared_by.push(scanner.to_string()),
            Scan::Infected(what) => {
                verdict = Verdict::Malicious;
                reasons.push(format!("{scanner} detected {what}"));
            }
            Scan::Unverified(why) => {
                verdict = verdict.max(Verdict::Suspicious);
                reasons.push(format!("{scanner}: {why}"));
            }
            Scan::NoAnswer => {}
        }
    }
    let risky = is_risky_name(name) || sniff_executable(head).is_some();
    if risky && cleared_by.is_empty() && verdict == Verdict::Clean {
        match trusted_source {
            // Nothing scanned it, but it came straight from a publisher the user trusts.
            Some(domain) => cleared_by.push(format!("trusted source {domain} (HTTPS)")),
            None => {
                verdict = Verdict::Suspicious;
                reasons.push(
                    "this file type can run code, no malware scanner was available to check it, \
                     and it did not come from a trusted site"
                        .into(),
                );
            }
        }
    }
    Report {
        verdict,
        reasons,
        cleared_by,
    }
}

// ---- OS origin mark ----

/// Stamp `file` as downloaded from `url`, the way browsers do, so the OS screens it on open.
/// Best-effort: a filesystem without the facility just goes unmarked.
pub fn mark_origin(file: &Path, url: &str) {
    #[cfg(target_os = "macos")]
    {
        // "0081" (what browsers write) = downloaded, not yet approved by the user; then hex
        // epoch seconds and the agent name. The attribute alone makes Gatekeeper assess the
        // file on first open, and it survives the rename that releases a held file.
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let value = format!("0081;{secs:08x};mid;");
        let _ = run(
            "/usr/bin/xattr",
            &[
                "-w",
                "com.apple.quarantine",
                &value,
                &file.to_string_lossy(),
            ],
        );
        let _ = url;
    }
    #[cfg(windows)]
    {
        // Mark of the Web: an alternate data stream; ZoneId 3 = Internet.
        let mut ads = file.as_os_str().to_os_string();
        ads.push(":Zone.Identifier");
        // The stream is plain text other programs read: no credentials, no control characters.
        let host_url = url::Url::parse(url).map_or("about:internet".to_string(), |mut u| {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.to_string()
        });
        let _ = std::fs::write(
            ads,
            format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={host_url}\r\n"),
        );
    }
    // ponytail: no enforced equivalent on Linux, so nothing is written there.
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = (file, url);
}

// ---- quarantine ----

/// Where `dest` is held while quarantined: `dest` + [`QUARANTINE_SUFFIX`].
pub fn quarantine_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_os_string();
    s.push(QUARANTINE_SUFFIX);
    PathBuf::from(s)
}

/// The user accepted a held file: give it its real name and return that path. Refuses to
/// replace an existing file.
pub fn release(held: &Path) -> Result<PathBuf> {
    let dest = held
        .to_str()
        .and_then(|s| s.strip_suffix(QUARANTINE_SUFFIX))
        .map(PathBuf::from)
        .ok_or_else(|| Error::other(format!("{} is not a quarantined file", held.display())))?;
    if dest.exists() {
        return Err(Error::other(format!("{} already exists", dest.display())));
    }
    std::fs::rename(held, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest header a real Windows executable has: "MZ", and at 0x3c the offset of
    /// the "PE\0\0" signature.
    fn pe() -> Vec<u8> {
        let mut h = vec![0u8; 0x44];
        h[..2].copy_from_slice(b"MZ");
        h[0x3c] = 0x40;
        h[0x40..].copy_from_slice(b"PE\0\0");
        h
    }
    const PDF: &[u8] = b"%PDF-1.7\n";

    #[test]
    fn sniffs_native_executables_only() {
        assert_eq!(sniff_executable(&pe()), Some("Windows executable"));
        assert_eq!(sniff_executable(b"MZ is how this text file starts, nothing more than that. Really, it is only text here."), None);
        assert_eq!(
            sniff_executable(b"\x7fELF\x02\x01\x01\x00"),
            Some("ELF executable")
        );
        assert_eq!(
            sniff_executable(b"\xcf\xfa\xed\xfe\x07\x00\x00\x01"),
            Some("Mach-O executable")
        );
        // Universal Mach-O with 2 architectures vs. a Java 8 class file (version 52).
        assert_eq!(
            sniff_executable(b"\xca\xfe\xba\xbe\x00\x00\x00\x02"),
            Some("Mach-O universal executable")
        );
        assert_eq!(sniff_executable(b"\xca\xfe\xba\xbe\x00\x00\x00\x34"), None);
        assert_eq!(
            sniff_executable(b"MZ\x90\x00\xff\xff\xff\xff"),
            None,
            "truncated header"
        );
        // A header whose PE signature sits beyond the bytes read is still a program.
        let mut far = vec![0u8; HEAD_LEN];
        far[..2].copy_from_slice(b"MZ");
        far[0x3c..0x40].copy_from_slice(&0x2000u32.to_le_bytes());
        assert_eq!(sniff_executable(&far), Some("Windows executable"));
        let mut text = b"MZ".to_vec();
        text.resize(HEAD_LEN, b'a');
        assert_eq!(sniff_executable(&text), None, "long text starting with MZ");
        assert_eq!(sniff_executable(PDF), None);
        assert_eq!(sniff_executable(b"PK\x03\x04"), None);
        assert_eq!(sniff_executable(b"M"), None, "short input never panics");
        assert_eq!(sniff_executable(b""), None);
    }

    #[test]
    fn honest_files_have_no_findings() {
        assert!(inspect("report.pdf", PDF).is_empty());
        assert!(
            inspect("setup.exe", &pe()).is_empty(),
            "an exe that says so is not deceptive"
        );
        assert!(inspect("archive.tar.gz", b"\x1f\x8b\x08").is_empty());
        assert!(inspect("notes.final.txt", b"hello").is_empty());
        assert!(inspect("README", b"hello").is_empty());
    }

    #[test]
    fn deceptions_are_flagged() {
        let masked = inspect("invoice.pdf", &pe());
        assert_eq!(masked.len(), 1);
        assert!(masked[0].contains("Windows executable") && masked[0].contains(".pdf"));
        assert!(
            inspect("tool", b"\x7fELF").is_empty(),
            "no extension makes no false claim"
        );
        assert!(inspect("invoice.pdf.exe", &pe())
            .iter()
            .any(|r| r.contains("double extension")));
        assert!(inspect("photo.jpg   .scr", &pe())
            .iter()
            .any(|r| r.contains("padding")));
        assert!(inspect("photo\u{202E}gpj.exe", &pe())
            .iter()
            .any(|r| r.contains("text-direction")));
        // Windows drops trailing dots and spaces, so `setup.exe.` still runs as a program.
        assert!(is_risky_name("setup.exe. ") && is_risky_name("Setup.EXE"));
        assert!(
            !is_risky_name("notes.txt")
                && !is_risky_name(".bashrc")
                && !is_risky_name("firmware.bin")
        );
    }

    #[test]
    fn verdict_rules() {
        let none = Vec::new;
        // Inert, honest file: clean without any scanner.
        assert_eq!(judge("a.pdf", PDF, none(), None).verdict, Verdict::Clean);
        // A program nobody checked: not sure → suspicious.
        let unsure = judge("setup.exe", &pe(), vec![("ClamAV", Scan::NoAnswer)], None);
        assert_eq!(unsure.verdict, Verdict::Suspicious);
        assert!(unsure.reasons[0].contains("no malware scanner"));
        // An extensionless native binary (a normal Unix program) is treated the same way.
        assert_eq!(
            judge("tool", b"\x7fELF", none(), None).verdict,
            Verdict::Suspicious
        );
        let cleared = judge("tool", b"\x7fELF", vec![("ClamAV", Scan::Clean)], None);
        assert_eq!(cleared.verdict, Verdict::Clean);
        // The same program cleared by a scanner: clean.
        let cleared = judge("setup.exe", &pe(), vec![("ClamAV", Scan::Clean)], None);
        assert_eq!(cleared.verdict, Verdict::Clean);
        assert_eq!(cleared.cleared_by, vec!["ClamAV"]);
        // A scanner's all-clear does not excuse a deceptive name.
        assert_eq!(
            judge(
                "invoice.pdf.exe",
                &pe(),
                vec![("ClamAV", Scan::Clean)],
                None
            )
            .verdict,
            Verdict::Suspicious
        );
        // An unsigned installer is not sure, even if another scanner found nothing.
        let unsigned = judge(
            "app.dmg",
            b"",
            vec![
                ("Gatekeeper", Scan::Unverified("not signed".into())),
                ("ClamAV", Scan::Clean),
            ],
            None,
        );
        assert_eq!(unsigned.verdict, Verdict::Suspicious);
        // A detection wins over everything, including another scanner's all-clear.
        let bad = judge(
            "a.pdf",
            PDF,
            vec![
                ("custom scanner", Scan::Clean),
                ("ClamAV", Scan::Infected("Eicar-Signature".into())),
            ],
            None,
        );
        assert_eq!(bad.verdict, Verdict::Malicious);
        assert_eq!(bad.reasons, vec!["ClamAV detected Eicar-Signature"]);
    }

    #[test]
    fn a_program_from_a_trusted_publisher_over_https_is_not_held() {
        let policy = Policy::default();
        assert_eq!(
            policy.trusted_source("https://download.microsoft.com/x/setup.exe"),
            Some("microsoft.com")
        );
        assert_eq!(
            policy.trusted_source("https://MICROSOFT.com/setup.exe"),
            Some("microsoft.com")
        );
        // Not trusted: no TLS, look-alike domains, a trusted name used as a subdomain or path.
        for url in [
            "http://download.microsoft.com/setup.exe",
            "https://microsoft.com.evil.example/setup.exe",
            "https://notmicrosoft.com/setup.exe",
            "https://evil.example/microsoft.com/setup.exe",
            "ftp://microsoft.com/setup.exe",
            "not a url",
        ] {
            assert_eq!(policy.trusted_source(url), None, "{url}");
        }

        // The user's case: an installer from the publisher's own server, no scanner around.
        let official = judge(
            "setup.exe",
            &pe(),
            vec![("ClamAV", Scan::NoAnswer)],
            Some("microsoft.com"),
        );
        assert_eq!(official.verdict, Verdict::Clean);
        assert_eq!(
            official.cleared_by,
            vec!["trusted source microsoft.com (HTTPS)"]
        );
        // A trusted source does not excuse deception or outrank a detection.
        assert_eq!(
            judge("invoice.pdf.exe", &pe(), Vec::new(), Some("microsoft.com")).verdict,
            Verdict::Suspicious
        );
        let detected = judge(
            "setup.exe",
            &pe(),
            vec![("ClamAV", Scan::Infected("X".into()))],
            Some("microsoft.com"),
        );
        assert_eq!(detected.verdict, Verdict::Malicious);
    }

    #[test]
    fn quarantine_release_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("setup.exe");
        let held = quarantine_path(&dest);
        assert_eq!(held, dir.path().join("setup.exe.quarantined"));
        std::fs::write(&held, b"x").unwrap();
        assert_eq!(release(&held).unwrap(), dest);
        assert!(dest.exists() && !held.exists());

        // Never clobbers an existing file, and rejects paths that are not held files.
        std::fs::write(&held, b"y").unwrap();
        assert!(release(&held).is_err());
        assert!(release(&dest).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn custom_scanner_exit_status_decides() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.pdf");
        std::fs::write(&file, PDF).unwrap();
        let scanner = |script: &str| Policy {
            scanner: Some(ScannerCommand {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), script.into(), "sh".into(), "{file}".into()],
            }),
            ..Default::default()
        };
        // The scanner really receives the path: it succeeds only if that file exists.
        let ok = screen(&file, "a.pdf", None, &scanner("test -f \"$1\""));
        assert_eq!(ok.verdict, Verdict::Clean);
        assert!(ok.cleared_by.contains(&"custom scanner".to_string()));

        let bad = screen(&file, "a.pdf", None, &scanner("echo Test.Virus; exit 1"));
        assert_eq!(bad.verdict, Verdict::Malicious);
        assert!(bad.reasons[0].contains("Test.Virus"), "{:?}", bad.reasons);

        // A configured scanner that cannot run is not a pass: the file is held.
        let missing = Policy {
            scanner: Some(ScannerCommand {
                program: "/nonexistent/scanner".into(),
                args: vec![],
            }),
            ..Default::default()
        };
        let unrun = screen(&file, "a.pdf", None, &missing);
        assert_eq!(unrun.verdict, Verdict::Suspicious);
        assert_eq!(unrun.reasons, vec!["custom scanner: could not be run"]);

        // A scanner that exits at once but leaves a child holding its output pipe must not
        // hang the screen.
        let started = Instant::now();
        let lingering = screen(&file, "a.pdf", None, &scanner("sleep 30 & exit 0"));
        assert_eq!(lingering.verdict, Verdict::Clean);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn origin_mark_sets_the_quarantine_attribute() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.bin");
        std::fs::write(&file, b"x").unwrap();
        mark_origin(&file, "https://example.com/a.bin");
        let (code, value) = run(
            "/usr/bin/xattr",
            &["-p", "com.apple.quarantine", &file.to_string_lossy()],
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(
            value.starts_with("0081;") && value.trim_end().ends_with(";mid;"),
            "{value}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn origin_mark_writes_the_zone_identifier() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.bin");
        std::fs::write(&file, b"x").unwrap();
        mark_origin(&file, "https://example.com/a.bin");
        let mut ads = file.into_os_string();
        ads.push(":Zone.Identifier");
        let zone = std::fs::read_to_string(ads).unwrap();
        assert!(zone.contains("ZoneId=3") && zone.contains("HostUrl=https://example.com/a.bin"));
    }
}
