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

#[test]
fn init_remains_unavailable_without_interactive_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_vsmod"))
        .env("XDG_CONFIG_HOME", temp.path())
        .args(["init"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
    assert!(!temp.path().join("vsmod/config.toml").exists());
}

#[test]
fn unpacked_only_check_and_targeted_update_work_without_network() {
    let temp = tempfile::tempdir().unwrap();
    let mods = temp.path().join("Mods");
    let dev = mods.join("local dev");
    fs::create_dir_all(&dev).unwrap();
    let metadata = dev.join("modinfo.json");
    let original = r#"{"modid":"devlib","name":"Local Dev","version":"1.2"}"#;
    fs::write(&metadata, original).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vsmod"))
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("ALL_PROXY", "http://127.0.0.1:1")
            .env("NO_PROXY", "")
            .arg("--mods-dir")
            .arg(&mods)
            .args(["--game-version", "1.22.8"])
            .args(args)
            .output()
            .unwrap()
    };
    let check = run(&["check"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(String::from_utf8_lossy(&check.stdout).contains("Local mod (skipped)"));
    let update_all = run(&["update", "--dry-run"]);
    assert!(
        update_all.status.success(),
        "{}",
        String::from_utf8_lossy(&update_all.stderr)
    );
    assert!(String::from_utf8_lossy(&update_all.stdout).contains("Local mod (skipped)"));
    let zip_path = mods.join("other.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
    zip.start_file("modinfo.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(br#"{"modid":"other","version":"1.0"}"#)
        .unwrap();
    zip.finish().unwrap();
    let update = run(&["update", "devlib", "--dry-run"]);
    assert!(
        update.status.success(),
        "{}",
        String::from_utf8_lossy(&update.stderr)
    );
    assert!(String::from_utf8_lossy(&update.stdout).contains("Local mod (skipped)"));
    let list = run(&["list"]);
    assert!(String::from_utf8_lossy(&list.stdout).contains("Local Dev"));
    assert_eq!(fs::read_to_string(metadata).unwrap(), original);
}

#[test]
fn auto_target_show_override_and_optional_commands() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config/vsmod");
    let game = temp.path().join("game");
    let mods = temp.path().join("Mods");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(game.join("assets")).unwrap();
    fs::create_dir(&mods).unwrap();
    fs::write(game.join("VintagestoryAPI.dll"), b"fixture").unwrap();
    fs::write(game.join("assets/version-1.23.0-rc.2.txt"), b"").unwrap();
    fs::write(
        config.join("config.toml"),
        format!(
            "game_version = 'auto'\ngame_dir = '{}'\nmods_dir = '{}'\nallow_prerelease = 'auto'\n",
            game.display(),
            mods.display()
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vsmod"))
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .args(args)
            .output()
            .unwrap()
    };
    let detected = run(&["config", "show"]);
    let text = String::from_utf8(detected.stdout).unwrap();
    assert!(detected.status.success());
    assert!(text.contains("1.23.0-rc.2") && text.contains("asset marker"));
    assert!(
        text.contains("Configured prerelease policy: auto")
            && text.contains("Effective prerelease policy: always")
    );
    let override_result = run(&["--game-version", "1.22.8", "config", "show"]);
    let text = String::from_utf8(override_result.stdout).unwrap();
    assert!(text.contains("Effective game version: 1.22.8 (CLI override)"));
    assert!(text.contains("Effective prerelease policy: never"));
    fs::remove_file(game.join("assets/version-1.23.0-rc.2.txt")).unwrap();
    let show = run(&["config", "show"]);
    assert!(show.status.success());
    assert!(
        String::from_utf8(show.stdout)
            .unwrap()
            .contains("Effective game version: unavailable")
    );
    assert!(run(&["list"]).status.success());
    let check = run(&["check"]);
    assert!(!check.status.success());
    assert!(
        String::from_utf8(check.stderr)
            .unwrap()
            .contains("automatic game version detection failed")
    );
}
