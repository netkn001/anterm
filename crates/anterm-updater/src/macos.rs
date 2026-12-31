use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anterm_protocol::updater::contract::{CMD_INSTALL, CMD_VERIFY};

use crate::common::{
    UnixTailOptions as TailOptions, healthy_after_grace, log_line, report_outcome, run_checked,
    swap_and_relaunch, verify_archive, wait_for_exit,
};

pub fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let command = args
        .next()
        .and_then(|arg| arg.into_string().ok())
        .ok_or_else(usage)?;
    match command.as_str() {
        CMD_VERIFY => {
            let current = next_path(&mut args)?;
            let archive = next_path(&mut args)?;
            let checksums = next_path(&mut args)?;
            let asset_name = next_string(&mut args)?;
            let stage = next_path(&mut args)?;
            let expected_version = next_string(&mut args)?;
            reject_extra(args)?;
            verify_archive(&archive, &checksums, &asset_name)?;
            let replacement = extract_archive(&archive, &stage)?;
            verify_update(&current, &replacement, &expected_version)
        }
        CMD_INSTALL => {
            let parent_pid = next_string(&mut args)?
                .parse::<u32>()
                .map_err(|_| "parent pid is not an unsigned integer".to_string())?;
            let current = next_path(&mut args)?;
            let archive = next_path(&mut args)?;
            let checksums = next_path(&mut args)?;
            let asset_name = next_string(&mut args)?;
            let stage = next_path(&mut args)?;
            let expected_version = next_string(&mut args)?;
            let log = next_path(&mut args)?;
            let options = tail_options(args)?;
            options.apply();
            install(InstallPlan {
                parent_pid,
                current,
                archive,
                checksums,
                asset_name,
                stage,
                expected_version,
                log,
                result_file: options.result_file,
            })
        }
        _ => Err(usage()),
    }
}

fn usage() -> String {
    "usage: anterm-updater verify <current.app> <archive.zip> <checksums.txt> \
     <asset-name> <stage-dir> <version>\n\
     or: anterm-updater install <parent-pid> <current.app> <archive.zip> <checksums.txt> \
     <asset-name> <stage-dir> <version> <log-path> \
     [--config-dir <dir>] [--result-file <path>]"
        .to_string()
}

fn next_path(args: &mut impl Iterator<Item = std::ffi::OsString>) -> Result<PathBuf, String> {
    crate::common::next_path(args, usage)
}

fn next_string(args: &mut impl Iterator<Item = std::ffi::OsString>) -> Result<String, String> {
    crate::common::next_string(args, usage)
}

fn reject_extra(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    crate::common::reject_extra(args, usage)
}

fn tail_options(args: impl Iterator<Item = std::ffi::OsString>) -> Result<TailOptions, String> {
    TailOptions::parse(args, usage)
}

struct InstallPlan {
    parent_pid: u32,
    current: PathBuf,
    archive: PathBuf,
    checksums: PathBuf,
    asset_name: String,
    stage: PathBuf,
    expected_version: String,
    log: PathBuf,
    result_file: Option<PathBuf>,
}

fn install(plan: InstallPlan) -> Result<(), String> {
    install_inner(&plan)
}

fn install_inner(plan: &InstallPlan) -> Result<(), String> {
    let replacement = plan.stage.join("unpacked/anterm.app");
    wait_for_exit(plan.parent_pid);
    log_line(&plan.log, "re-verifying staged anterm update");
    let verification = verify_archive(&plan.archive, &plan.checksums, &plan.asset_name)
        .and_then(|()| verify_update(&plan.current, &replacement, &plan.expected_version));
    if let Err(error) = verification {
        log_line(&plan.log, &error);
        let _ = fs::remove_dir_all(&plan.stage);
        let result = Err(error);
        // The outcome lands before the old app does: the relaunched GUI
        // merges it at startup, and a write afterward races that merge
        // (#540).
        report_outcome(
            plan.result_file.as_deref(),
            &plan.log,
            &plan.expected_version,
            &result,
        );
        let _ = launch_app(&plan.current);
        return result;
    }
    log_line(&plan.log, &format!("replacing {}", plan.current.display()));
    let report = |result: &Result<(), String>| {
        report_outcome(
            plan.result_file.as_deref(),
            &plan.log,
            &plan.expected_version,
            result,
        );
    };
    replace_and_relaunch(&plan.current, &replacement, &plan.stage, launch_app, report)
        .inspect_err(|error| log_line(&plan.log, error))
}

fn extract_archive(archive: &Path, stage: &Path) -> Result<PathBuf, String> {
    let unpacked = stage.join("unpacked");
    fs::create_dir(&unpacked)
        .map_err(|error| format!("creating {}: {error}", unpacked.display()))?;
    run_checked(
        Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(&unpacked),
        "extracting the update archive",
    )?;
    Ok(unpacked.join("anterm.app"))
}

fn verify_update(
    current: &Path,
    replacement: &Path,
    expected_version: &str,
) -> Result<(), String> {
    let executable = replacement.join("Contents/MacOS/anterm-app");
    let updater = replacement.join("Contents/MacOS/anterm-updater");
    if !replacement.is_dir() || !executable.is_file() || !updater.is_file() {
        return Err(
            "the staged bundle is missing anterm-app or anterm-updater under Contents/MacOS"
                .to_string(),
        );
    }
    let actual_version = bundle_version(replacement)?;
    if actual_version != expected_version {
        return Err(format!(
            "the staged app reports version {actual_version}, expected {expected_version}"
        ));
    }
    run_checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(replacement),
        "verifying the staged app's code signature",
    )?;
    let current_identity = signing_identity(current)?;
    let replacement_identity = signing_identity(replacement)?;
    if let Some(requirement) = verify_signing_lineage(&current_identity, &replacement_identity)? {
        run_checked(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(format!("-R={requirement}"))
                .arg(replacement),
            "verifying the staged app satisfies the designated requirement",
        )?;
    }
    Ok(())
}

fn bundle_version(app: &Path) -> Result<String, String> {
    let output = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleShortVersionString"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .map_err(|error| format!("reading the staged app version: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "reading the staged app version: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum SigningRequirement {
    /// Explicit `designated => …` requirement on a certificate-signed bundle.
    /// Must stay invariant across updates and be satisfied under `codesign -R`.
    Designated(String),
    /// Ad-hoc signature (`Signature=adhoc` or synthesized `# designated => …`),
    /// whose implicit requirement is pinned to each build's own `cdhash`.
    AdHoc,
}

#[derive(Debug, PartialEq, Eq)]
struct SigningIdentity {
    identifier: Option<String>,
    requirement: SigningRequirement,
}

/// Parses the signing identity out of what `codesign -d -v -r-` printed.
///
/// Split from the call below so the parse can be exercised without a
/// bundle to point at — which is why nothing caught it reading the wrong
/// stream. `codesign` writes the requirement to **stdout** and puts the
/// `-dv` metadata (`Executable=…`, `Identifier=…`, `Signature=adhoc`) on
/// stderr. Both streams are scanned so a future stream shift cannot break
/// verification (#708).
///
/// For ad-hoc signed bundles (`--sign -`), `codesign` prints
/// `Signature=adhoc` and prefixes the synthesized cdhash requirement with
/// `# ` (`# designated => cdhash H"…"`). `Signature=adhoc` always takes
/// precedence over an explicit `designated => …` line so an ad-hoc bundle
/// signed with a custom `-r` cannot masquerade as certificate-signed.
fn parse_signing_identity(stdout: &str, stderr: &str) -> Result<SigningIdentity, String> {
    let mut identifier = None;
    let mut is_adhoc = false;
    let mut explicit_designated = None;
    let mut implicit_designated = None;

    for line in [stdout, stderr].into_iter().flat_map(str::lines) {
        let trimmed = line.trim();
        if identifier.is_none()
            && let Some(id) = line.strip_prefix("Identifier=")
        {
            let id = id.trim();
            if !id.is_empty() && id != "not set" {
                identifier = Some(id.to_string());
            }
        }
        if trimmed == "Signature=adhoc" {
            is_adhoc = true;
        }
        if explicit_designated.is_none()
            && let Some(req) = line.strip_prefix("designated => ")
        {
            let req = req.trim();
            if !req.is_empty() {
                explicit_designated = Some(req.to_string());
            }
        }
        if implicit_designated.is_none()
            && let Some(req) = line.strip_prefix("# designated => ")
        {
            let req = req.trim();
            if !req.is_empty() {
                implicit_designated = Some(req.to_string());
            }
        }
    }

    let requirement = if is_adhoc {
        if implicit_designated.is_some() || explicit_designated.is_some() {
            SigningRequirement::AdHoc
        } else {
            return Err("codesign did not report a designated requirement".to_string());
        }
    } else if let Some(req) = explicit_designated {
        SigningRequirement::Designated(req)
    } else if implicit_designated.is_some() {
        SigningRequirement::AdHoc
    } else {
        return Err("codesign did not report a designated requirement".to_string());
    };

    Ok(SigningIdentity {
        identifier,
        requirement,
    })
}

fn signing_identity(app: &Path) -> Result<SigningIdentity, String> {
    let output = Command::new("/usr/bin/codesign")
        .args(["-d", "-v", "-r-"])
        .arg(app)
        .output()
        .map_err(|error| {
            format!(
                "reading the code-signing requirement for {}: {error}",
                app.display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "reading the code-signing requirement for {}: {}",
            app.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    parse_signing_identity(
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

/// Checks whether `replacement` is an allowed successor to `current`, returning
/// an optional explicit designated requirement that `codesign --verify -R=...`
/// must evaluate against `replacement`.
fn verify_signing_lineage(
    current: &SigningIdentity,
    replacement: &SigningIdentity,
) -> Result<Option<String>, String> {
    match (&current.requirement, &replacement.requirement) {
        (SigningRequirement::Designated(cur_req), SigningRequirement::Designated(rep_req)) => {
            if cur_req != rep_req {
                return Err(format!(
                    "the staged app has a different designated requirement: current \
                     {cur_req:?}, staged {rep_req:?}"
                ));
            }
            Ok(Some(cur_req.clone()))
        }
        (SigningRequirement::Designated(cur_req), SigningRequirement::AdHoc) => Err(format!(
            "the staged app is ad-hoc signed, refusing to replace a certificate-signed \
             app (current designated requirement: {cur_req:?})"
        )),
        (SigningRequirement::AdHoc, SigningRequirement::AdHoc) => {
            match (current.identifier.as_deref(), replacement.identifier.as_deref()) {
                (Some(cur_id), Some(rep_id)) if cur_id == rep_id => Ok(None),
                (Some(cur_id), Some(rep_id)) => Err(format!(
                    "the staged app has a different signing identifier: current {cur_id:?}, \
                     staged {rep_id:?}"
                )),
                _ => Err(
                    "codesign did not report a signing identifier for ad-hoc bundle \
                     verification"
                        .to_string(),
                ),
            }
        }
        (SigningRequirement::AdHoc, SigningRequirement::Designated(rep_req)) => {
            match (current.identifier.as_deref(), replacement.identifier.as_deref()) {
                (Some(cur_id), Some(rep_id)) if cur_id == rep_id => Ok(Some(rep_req.clone())),
                (Some(cur_id), Some(rep_id)) => Err(format!(
                    "the staged app has a different signing identifier: current {cur_id:?}, \
                     staged {rep_id:?}"
                )),
                _ => Err(
                    "codesign did not report a signing identifier for ad-hoc bundle \
                     verification"
                        .to_string(),
                ),
            }
        }
    }
}

fn replace_and_relaunch(
    current: &Path,
    replacement: &Path,
    stage: &Path,
    launch: impl Fn(&Path) -> Result<(), String>,
    report: impl Fn(&Result<(), String>),
) -> Result<(), String> {
    swap_and_relaunch(
        current,
        replacement,
        stage,
        "previous.app",
        "app",
        |_, _| Ok(()),
        launch,
        report,
    )
}

fn launch_app(app: &Path) -> Result<(), String> {
    let executable = app.join("Contents/MacOS/anterm-app");
    let mut child = Command::new(&executable)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("launching {}: {error}", executable.display()))?;
    healthy_after_grace(&mut child)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stream split, held against `codesign` itself rather than
    /// against what the updater believes about it.
    ///
    /// This is the test #708 was missing. The parse read stderr, where
    /// `codesign` puts only the display header, so every in-app update on
    /// macOS failed — and no unit test could see it, because the parse was
    /// fused to the process call and the process needs a signed bundle.
    ///
    /// `/bin/ls` is that bundle: Apple-signed, present on every macOS, and
    /// it answers `-d -r-` with a designated requirement of its own. If
    /// this ever fails because the requirement moved streams again, the
    /// function under test already reads both — so it failing means
    /// `codesign` stopped printing one at all, which the updater must not
    /// discover from a user's failed update.
    #[test]
    fn the_designated_requirement_is_read_off_the_stream_codesign_uses() {
        let out = Command::new("/usr/bin/codesign")
            .args(["-d", "-v", "-r-", "/bin/ls"])
            .output()
            .expect("codesign is part of macOS");
        assert!(out.status.success(), "codesign refused /bin/ls");

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let identity = parse_signing_identity(&stdout, &stderr)
            .expect("codesign reports a signing identity for /bin/ls");
        assert_eq!(identity.identifier.as_deref(), Some("com.apple.ls"));
        match identity.requirement {
            SigningRequirement::Designated(requirement) => {
                assert!(
                    requirement.contains("identifier"),
                    "a designated requirement names an identifier: {requirement:?}"
                );
            }
            SigningRequirement::AdHoc => panic!("expected /bin/ls to be certificate-signed"),
        }

        // Named rather than merely relied on: the updater used to read
        // only the stream that carries none of it.
        assert!(
            stdout.contains("designated => "),
            "the requirement is on stdout; if this moved, so must the doc above"
        );
    }

    /// Reading both streams is what keeps the choice above from being a
    /// guess about a future macOS.
    #[test]
    fn a_requirement_on_either_stream_is_found_and_neither_is_an_error() {
        let line = "designated => identifier \"com.example.app\" and anchor apple";
        let want = Ok(SigningIdentity {
            identifier: None,
            requirement: SigningRequirement::Designated(
                "identifier \"com.example.app\" and anchor apple".to_string(),
            ),
        });

        assert_eq!(parse_signing_identity(line, "Executable=/x"), want);
        assert_eq!(parse_signing_identity("Executable=/x", line), want);
        assert!(parse_signing_identity("Executable=/x", "").is_err());
        assert!(parse_signing_identity("", "").is_err());
    }

    #[test]
    fn adhoc_signing_identity_is_parsed_across_streams_and_ignores_forged_explicit_requirement() {
        let adhoc_req = "# designated => cdhash H\"a07e8b7c5bcecce3e51cec55187b176807df5a40\"";
        let adhoc_meta = "Executable=/Applications/anterm.app/Contents/MacOS/anterm-app\n\
                          Identifier=com.anterm.app\n\
                          Signature=adhoc\n\
                          TeamIdentifier=not set\n";
        let want = Ok(SigningIdentity {
            identifier: Some("com.anterm.app".to_string()),
            requirement: SigningRequirement::AdHoc,
        });

        assert_eq!(parse_signing_identity(adhoc_req, adhoc_meta), want);
        assert_eq!(parse_signing_identity(adhoc_meta, adhoc_req), want);

        // Even if an ad-hoc signature carries a custom explicit `designated => ...`,
        // `Signature=adhoc` must keep it classified as AdHoc.
        let forged_req = "designated => identifier \"com.anterm.app\" and anchor apple";
        assert_eq!(parse_signing_identity(forged_req, adhoc_meta), want);
    }

    #[test]
    fn signing_lineage_enforces_transitions_across_adhoc_and_designated() {
        let adhoc_anterm = SigningIdentity {
            identifier: Some("com.anterm.app".to_string()),
            requirement: SigningRequirement::AdHoc,
        };
        let adhoc_other = SigningIdentity {
            identifier: Some("com.other.app".to_string()),
            requirement: SigningRequirement::AdHoc,
        };
        let adhoc_missing_id = SigningIdentity {
            identifier: None,
            requirement: SigningRequirement::AdHoc,
        };
        let cert_a = SigningIdentity {
            identifier: Some("com.anterm.app".to_string()),
            requirement: SigningRequirement::Designated(
                "identifier \"com.anterm.app\" and anchor apple generic".to_string(),
            ),
        };
        let cert_b = SigningIdentity {
            identifier: Some("com.anterm.app".to_string()),
            requirement: SigningRequirement::Designated(
                "identifier \"com.anterm.app\" and certificate leaf[subject.OU] = \"OTHER\""
                    .to_string(),
            ),
        };
        let cert_other_id = SigningIdentity {
            identifier: Some("com.other.app".to_string()),
            requirement: SigningRequirement::Designated(
                "identifier \"com.other.app\" and anchor apple generic".to_string(),
            ),
        };

        // AdHoc -> AdHoc
        assert_eq!(verify_signing_lineage(&adhoc_anterm, &adhoc_anterm), Ok(None));
        assert!(
            verify_signing_lineage(&adhoc_anterm, &adhoc_other)
                .unwrap_err()
                .contains("different signing identifier")
        );
        assert!(
            verify_signing_lineage(&adhoc_anterm, &adhoc_missing_id)
                .unwrap_err()
                .contains("did not report a signing identifier")
        );
        assert!(
            verify_signing_lineage(&adhoc_missing_id, &adhoc_anterm)
                .unwrap_err()
                .contains("did not report a signing identifier")
        );

        // AdHoc -> Designated (upgrade path)
        assert_eq!(
            verify_signing_lineage(&adhoc_anterm, &cert_a),
            Ok(Some(
                "identifier \"com.anterm.app\" and anchor apple generic".to_string()
            ))
        );
        assert!(
            verify_signing_lineage(&adhoc_anterm, &cert_other_id)
                .unwrap_err()
                .contains("different signing identifier")
        );

        // Designated -> Designated
        assert_eq!(
            verify_signing_lineage(&cert_a, &cert_a),
            Ok(Some(
                "identifier \"com.anterm.app\" and anchor apple generic".to_string()
            ))
        );
        assert!(
            verify_signing_lineage(&cert_a, &cert_b)
                .unwrap_err()
                .contains("different designated requirement")
        );

        // Designated -> AdHoc (downgrade rejected)
        assert!(
            verify_signing_lineage(&cert_a, &adhoc_anterm)
                .unwrap_err()
                .contains("ad-hoc signed")
        );
    }

    fn signed_adhoc_bundle(
        path: &Path,
        identifier: &str,
        version: &str,
        extra_sign_args: &[&str],
    ) {
        let macos = path.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        let exe = std::env::current_exe().unwrap();
        fs::copy(&exe, macos.join("anterm-app")).unwrap();
        fs::copy(&exe, macos.join("anterm-updater")).unwrap();
        fs::write(
            path.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>anterm-app</string>
    <key>CFBundleIdentifier</key>
    <string>{identifier}</string>
    <key>CFBundleName</key>
    <string>anterm</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>{version}</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
</dict>
</plist>
"#
            ),
        )
        .unwrap();
        let status = Command::new("/usr/bin/codesign")
            .args(["--force", "--deep"])
            .args(extra_sign_args)
            .args(["--sign", "-"])
            .arg(path)
            .status()
            .expect("codesign is part of macOS");
        assert!(status.success(), "codesign failed on {}", path.display());
    }

    #[test]
    fn adhoc_signed_update_with_different_cdhash_verifies() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current.app");
        let replacement = root.path().join("replacement.app");
        signed_adhoc_bundle(&current, "com.anterm.app", "0.5.0", &[]);
        signed_adhoc_bundle(&replacement, "com.anterm.app", "0.6.2", &[]);

        // Confirm the two builds genuinely have distinct ad-hoc cdhashes.
        let cur_out = Command::new("/usr/bin/codesign")
            .args(["-d", "-r-"])
            .arg(&current)
            .output()
            .unwrap();
        let rep_out = Command::new("/usr/bin/codesign")
            .args(["-d", "-r-"])
            .arg(&replacement)
            .output()
            .unwrap();
        assert_ne!(cur_out.stdout, rep_out.stdout);

        verify_update(&current, &replacement, "0.6.2").unwrap();
    }

    #[test]
    fn adhoc_signed_update_rejects_mismatched_bundle_identifier() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current.app");
        let replacement = root.path().join("replacement.app");
        signed_adhoc_bundle(&current, "com.anterm.app", "0.5.0", &[]);
        signed_adhoc_bundle(&replacement, "com.other.app", "0.6.2", &[]);

        let error = verify_update(&current, &replacement, "0.6.2").unwrap_err();
        assert!(error.contains("different signing identifier"), "{error}");
    }

    #[test]
    fn adhoc_bundle_with_explicit_requirement_cannot_masquerade_as_designated() {
        let root = tempfile::tempdir().unwrap();
        let forged = root.path().join("forged.app");
        signed_adhoc_bundle(
            &forged,
            "com.anterm.app",
            "0.6.2",
            &["-r=designated => identifier \"com.anterm.app\" and anchor apple"],
        );

        let identity = signing_identity(&forged).unwrap();
        assert_eq!(identity.identifier.as_deref(), Some("com.anterm.app"));
        assert_eq!(identity.requirement, SigningRequirement::AdHoc);
    }

    fn bundle(path: &Path, marker: &str) {
        fs::create_dir_all(path.join("Contents/MacOS")).unwrap();
        fs::write(path.join("marker"), marker).unwrap();
    }

    #[test]
    fn successful_launch_commits_the_replacement() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("anterm.app");
        let stage = root.path().join("stage");
        let replacement = stage.join("anterm.app");
        bundle(&current, "old");
        bundle(&replacement, "new");

        replace_and_relaunch(&current, &replacement, &stage, |_| Ok(()), |_| ()).unwrap();

        assert_eq!(fs::read_to_string(current.join("marker")).unwrap(), "new");
        assert!(!stage.exists());
        assert!(!root.path().join(".anterm.app.anterm-update-backup").exists());
    }

    #[test]
    fn failed_launch_restores_and_relaunches_the_previous_app() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("anterm.app");
        let stage = root.path().join("stage");
        let replacement = stage.join("anterm.app");
        bundle(&current, "old");
        bundle(&replacement, "new");
        let launches = std::cell::Cell::new(0);
        let reported_after_launches = std::cell::Cell::new(usize::MAX);

        let error = replace_and_relaunch(
            &current,
            &replacement,
            &stage,
            |_| {
                launches.set(launches.get() + 1);
                if launches.get() == 1 {
                    Err("new app failed".to_string())
                } else {
                    Ok(())
                }
            },
            |_| reported_after_launches.set(launches.get()),
        )
        .unwrap_err();

        assert_eq!(error, "new app failed");
        assert_eq!(launches.get(), 2);
        // The outcome is reported after the failed first launch but before
        // the old app comes back — the relaunched GUI must find it already
        // on disk at startup (#540).
        assert_eq!(reported_after_launches.get(), 1);
        assert_eq!(fs::read_to_string(current.join("marker")).unwrap(), "old");
        assert!(!stage.exists());
    }

    #[test]
    fn replacement_does_not_remove_a_fixed_name_sibling() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("anterm.app");
        let stage = root.path().join("stage");
        let replacement = stage.join("anterm.app");
        let sibling = root.path().join(".anterm.app.anterm-update-backup");
        bundle(&current, "old");
        bundle(&replacement, "new");
        bundle(&sibling, "keep");

        replace_and_relaunch(&current, &replacement, &stage, |_| Ok(()), |_| ()).unwrap();

        assert_eq!(fs::read_to_string(current.join("marker")).unwrap(), "new");
        assert_eq!(fs::read_to_string(sibling.join("marker")).unwrap(), "keep");
    }

    #[test]
    fn verify_rejects_a_bundle_without_the_helper() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current.app");
        let replacement = root.path().join("replacement.app");
        bundle(&current, "old");
        fs::create_dir_all(replacement.join("Contents/MacOS")).unwrap();
        fs::write(replacement.join("Contents/MacOS/anterm-app"), b"app").unwrap();

        let error = verify_update(&current, &replacement, "1.0.0").unwrap_err();
        assert!(
            error.contains("missing anterm-app or anterm-updater"),
            "{error}"
        );
    }

    #[test]
    fn archive_verification_rejects_bytes_that_do_not_match_the_manifest() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("anterm.zip");
        let manifest = root.path().join("checksums.txt");
        fs::write(&archive, b"downloaded bytes").unwrap();
        fs::write(
            &manifest,
            format!(
                "{}  anterm.zip\n",
                anterm_protocol::updater::checksums::hex(
                    &anterm_protocol::updater::checksums::sha256(b"published bytes")
                )
            ),
        )
        .unwrap();

        let error = verify_archive(&archive, &manifest, "anterm.zip").unwrap_err();
        assert!(error.contains("failed sha256 verification"), "{error}");
    }

    #[test]
    fn bundle_version_preserves_the_complete_nightly_identity() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("anterm.app");
        let contents = app.join("Contents");
        fs::create_dir_all(&contents).unwrap();
        fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>CFBundleShortVersionString</key>
<string>26.8.2-nightly.20260803</string>
</dict>
</plist>
"#,
        )
        .unwrap();

        assert_eq!(bundle_version(&app).unwrap(), "26.8.2-nightly.20260803");
    }
}
