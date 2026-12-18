//! Offline validation of release assets with the compiled production trust
//! roots. This command never accepts or creates trust anchors or signing keys.

use std::path::{Path, PathBuf};

use agent_usage_monitor_core::update::{
    Arch, MacReleasePaths, expected_macos_dmg_name, parse_release_version,
    verify_production_macos_release,
};

fn basename(path: &str) -> Option<&str> {
    Path::new(path).file_name()?.to_str()
}

fn require_basename(path: &str, expected: &str) -> Result<(), String> {
    if basename(path) == Some(expected) {
        Ok(())
    } else {
        Err(format!("expected {expected} in this argument position"))
    }
}

fn parse_args(args: &[String]) -> Result<MacReleasePaths, String> {
    if args.len() != 7 {
        return Err(concat!(
            "usage: verify-macos-release key-status.json key-status.json.sig ",
            "release-manifest.json release-manifest.json.sig VERSION INTEL.dmg ARM64.dmg"
        )
        .to_owned());
    }
    require_basename(&args[0], "key-status.json")?;
    require_basename(&args[1], "key-status.json.sig")?;
    require_basename(&args[2], "release-manifest.json")?;
    require_basename(&args[3], "release-manifest.json.sig")?;
    let version = parse_release_version(&args[4]).map_err(|_| "invalid release version")?;
    if version.to_string() != args[4] {
        return Err("release version must use canonical SemVer spelling".into());
    }
    require_basename(&args[5], &expected_macos_dmg_name(&args[4], Arch::X86_64))?;
    require_basename(&args[6], &expected_macos_dmg_name(&args[4], Arch::Arm64))?;
    Ok(MacReleasePaths {
        status: PathBuf::from(&args[0]),
        status_signature: PathBuf::from(&args[1]),
        manifest: PathBuf::from(&args[2]),
        manifest_signature: PathBuf::from(&args[3]),
        version: args[4].clone(),
        intel_dmg: PathBuf::from(&args[5]),
        arm64_dmg: PathBuf::from(&args[6]),
    })
}

fn run(args: &[String]) -> Result<(), String> {
    let paths = parse_args(args)?;
    let verified = verify_production_macos_release(&paths).map_err(|error| error.to_string())?;
    println!("verified production statement_id={}", verified.statement_id);
    println!("manifest_sha256={}", verified.manifest_sha256);
    println!(
        "intel_dmg name={} size={} sha256={}",
        verified.intel.name, verified.intel.size, verified.intel.sha256
    );
    println!(
        "arm64_dmg name={} size={} sha256={}",
        verified.arm64.name, verified.arm64.size, verified.arm64.sha256
    );
    Ok(())
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if let Err(error) = run(&args) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_args() -> Vec<String> {
        vec![
            "release/key-status.json".into(),
            "release/key-status.json.sig".into(),
            "release/release-manifest.json".into(),
            "release/release-manifest.json.sig".into(),
            "0.4.1".into(),
            "release/Agent-Usage-Monitor-0.4.1-macOS-Intel.dmg".into(),
            "release/Agent-Usage-Monitor-0.4.1-macOS-Apple-Silicon.dmg".into(),
        ]
    }

    #[test]
    fn command_accepts_the_documented_argument_order() {
        assert!(parse_args(&valid_args()).is_ok());
    }

    #[test]
    fn command_rejects_swapped_document_and_dmg_arguments() {
        let mut args = valid_args();
        args.swap(0, 2);
        assert!(parse_args(&args).is_err());

        let mut args = valid_args();
        args.swap(5, 6);
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn command_requires_a_valid_release_version() {
        let mut args = valid_args();
        args[4] = "0.4".into();
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn command_rejects_incomplete_arguments() {
        assert!(parse_args(&[]).unwrap_err().starts_with("usage:"));
    }
}
