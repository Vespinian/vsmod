use std::{fs, io::Write, process::Command};

#[test]
fn removal_dry_run_and_noninteractive_protection() {
    let temp = tempfile::tempdir().unwrap();
    let mods = temp.path().join("Mods");
    fs::create_dir(&mods).unwrap();
    let file = mods.join("test.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&file).unwrap());
    zip.start_file("modinfo.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(br#"{"modid":"testmod","name":"Test Mod","version":"1.0"}"#)
        .unwrap();
    zip.finish().unwrap();
    let before = fs::read(&file).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vsmod"))
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env("XDG_DATA_HOME", temp.path().join("data"))
            .arg("--mods-dir")
            .arg(&mods)
            .args(args)
            .output()
            .unwrap()
    };
    let dry = run(&["remove", "testmod", "--dry-run"]);
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(String::from_utf8_lossy(&dry.stdout).contains("Dry run"));
    assert_eq!(fs::read(&file).unwrap(), before);
    assert!(!temp.path().join("data").exists());
    let blocked = run(&["remove", "testmod"]);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("--yes"));
    assert_eq!(fs::read(&file).unwrap(), before);
    assert!(!temp.path().join("data").exists());
}

#[test]
fn completions_and_cli_policy_override() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("vsmod");
    fs::create_dir(&config).unwrap();
    fs::write(config.join("config.toml"), "compatibility = 'strict'\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_vsmod"))
        .env("XDG_CONFIG_HOME", temp.path())
        .args(["config", "show", "--compatibility", "patch"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("compatibility = \"patch\""));
    let completion = Command::new(env!("CARGO_BIN_EXE_vsmod"))
        .env("XDG_CONFIG_HOME", temp.path())
        .args(["completions", "fish"])
        .output()
        .unwrap();
    assert!(completion.status.success());
    assert!(String::from_utf8_lossy(&completion.stdout).contains("complete"));
    let pins = Command::new(env!("CARGO_BIN_EXE_vsmod"))
        .env("XDG_CONFIG_HOME", temp.path())
        .args(["pin", "--list"])
        .output()
        .unwrap();
    assert!(pins.status.success());
    assert!(String::from_utf8_lossy(&pins.stdout).contains("No pinned mods"));
}
