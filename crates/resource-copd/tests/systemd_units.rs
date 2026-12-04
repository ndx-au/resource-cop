#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;

#[test]
fn systemd_units_contain_required_anti_casualty_directives() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();

    let system_unit = fs::read_to_string(repo_root.join("packaging/systemd/resource-copd.service"))
        .expect("system unit must exist");

    for directive in [
        "OOMScoreAdjust=-1000",
        "LimitMEMLOCK=infinity",
        "MemoryMin=16M",
        "MemoryLow=32M",
        "CPUWeight=10000",
        "IOWeight=10000",
        "CAP_SYS_RESOURCE",
        "CAP_SYS_NICE",
        "CAP_DAC_READ_SEARCH",
        "MemoryDenyWriteExecute=yes",
    ] {
        assert!(
            system_unit.contains(directive),
            "system unit missing directive: {directive}"
        );
    }

    let user_unit =
        fs::read_to_string(repo_root.join("packaging/systemd/resource-copd-user.service"))
            .expect("user unit must exist");

    assert!(user_unit.contains("ExecStart="));
    assert!(user_unit.contains("MemoryMin=16M"));
    assert!(user_unit.contains("WantedBy=default.target"));

    for slice in [
        "workstation-containers.slice",
        "rcop-builds.slice",
        "rcop-ai-local.slice",
    ] {
        let content = fs::read_to_string(repo_root.join("packaging/systemd").join(slice))
            .unwrap_or_else(|e| panic!("missing {slice}: {e}"));
        assert!(content.contains("[Slice]"), "{slice} missing [Slice]");
        assert!(
            content.contains("MemoryHigh="),
            "{slice} missing MemoryHigh="
        );
        assert!(content.contains("MemoryMax="), "{slice} missing MemoryMax=");
    }
}
