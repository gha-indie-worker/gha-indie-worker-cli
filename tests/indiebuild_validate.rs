#![forbid(unsafe_code)]

use std::process::Command;

use gha_indie_worker_cli::indiebuild::IndieBuildConfig;

#[test]
fn validates_indiebuild_as_one_complete_json_record() {
    let expected = IndieBuildConfig::parse(include_str!("../.indiebuild.toml")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_giw"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "indiebuild-validate",
            "--indiebuild-config",
            ".indiebuild.toml",
            "--json",
        ])
        .output()
        .expect("run giw");
    assert!(
        output.status.success(),
        "giw failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let record = stdout.strip_suffix('\n').expect("missing record delimiter");
    assert!(!record.contains(['\r', '\n']));
    assert_eq!(
        serde_json::from_str::<IndieBuildConfig>(record).unwrap(),
        expected
    );
}
