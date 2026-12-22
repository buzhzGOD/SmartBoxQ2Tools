use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde_json::{json, Value};
use smartbox_q2_cleaner::adb::{AdbClient, AdbOps, CommandResult};
use smartbox_q2_cleaner::error::CleanerError;
use smartbox_q2_cleaner::policy::{assert_safe_target, protection_reason, PackageFact};
use smartbox_q2_cleaner::storage::{
    canonical_json, device_key, digest, read_json, timestamp, verification_token, write_json,
};
use smartbox_q2_cleaner::workflow::{
    apply_with_adb, build_plan, collect_snapshot, facts_for_profile, load_backup_manifest,
    load_profile, restore_with_ops, validate_constraints, BackupEntry, BackupManifest,
    DeviceSnapshot, PackageState,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "smartbox-q2-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fact(name: &str, apk_path: Option<&str>) -> PackageFact {
    PackageFact {
        name: name.to_string(),
        apk_path: apk_path.map(str::to_string),
        is_home_handler: false,
        is_current_home: false,
        is_active_ime: false,
        enabled: true,
    }
}

fn snapshot(packages: &[(&str, &str, bool)]) -> DeviceSnapshot {
    let mut properties = BTreeMap::new();
    properties.insert("ro.build.fingerprint".to_string(), "fp-test".to_string());
    properties.insert("ro.build.version.sdk".to_string(), "33".to_string());
    properties.insert("ro.product.manufacturer".to_string(), "Test".to_string());
    properties.insert("ro.product.model".to_string(), "Q2".to_string());
    properties.insert("ro.build.version.release".to_string(), "12".to_string());
    let mut package_map = BTreeMap::new();
    for (name, apk, enabled) in packages {
        package_map.insert(
            (*name).to_string(),
            PackageState {
                apk_path: Some((*apk).to_string()),
                enabled: *enabled,
                disabled: !*enabled,
            },
        );
    }
    DeviceSnapshot {
        serial: "SER123".to_string(),
        properties,
        current_home: Some("com.example.home".to_string()),
        home_packages: ["com.example.home".to_string()].into_iter().collect(),
        active_ime: Some("com.example.ime".to_string()),
        packages: package_map,
    }
}

fn valid_profile_json(id: &str, packages: Value) -> Value {
    json!({
        "schemaVersion": 1,
        "profileId": id,
        "name": "Тестовый профиль",
        "description": "Описание",
        "targetConstraints": {
            "fingerprint": "fp-test",
            "apiLevel": 33,
            "manufacturer": "Test",
            "model": "Q2"
        },
        "operation": "disable-user",
        "userId": 0,
        "packages": packages
    })
}

fn profile_packages(names: &[&str]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| {
                json!({
                    "package": name,
                    "rationale": "Пользовательское приложение",
                    "riskLevel": "low"
                })
            })
            .collect(),
    )
}

fn write_profile(dir: &TempDir, names: &[&str]) -> (PathBuf, Value) {
    let profile = valid_profile_json("test-profile", profile_packages(names));
    let path = dir.path().join("profile.json");
    write_json(&path, &profile).unwrap();
    (path, profile)
}

#[derive(Debug, Clone)]
struct FakePackage {
    apk_path: String,
    enabled: bool,
    disabled: bool,
    keep_enabled_after_disable: bool,
}

#[derive(Debug)]
struct FakeState {
    serial: String,
    fingerprint: String,
    current_home: String,
    home_packages: Vec<String>,
    active_ime: String,
    packages: BTreeMap<String, FakePackage>,
    unhealthy_enable: BTreeSet<String>,
    fail_enable: BTreeSet<String>,
    calls: Vec<Vec<String>>,
}

struct FakeAdb {
    state: Mutex<FakeState>,
}

impl FakeAdb {
    fn new(serial: &str, fingerprint: &str, package_names: &[&str]) -> Self {
        let mut packages = BTreeMap::new();
        packages.insert(
            "com.example.home".to_string(),
            FakePackage {
                apk_path: "/system/priv-app/Home/Home.apk".to_string(),
                enabled: true,
                disabled: false,
                keep_enabled_after_disable: false,
            },
        );
        packages.insert(
            "com.example.ime".to_string(),
            FakePackage {
                apk_path: "/system/priv-app/Ime/Ime.apk".to_string(),
                enabled: true,
                disabled: false,
                keep_enabled_after_disable: false,
            },
        );
        for name in package_names {
            packages.insert(
                (*name).to_string(),
                FakePackage {
                    apk_path: format!("/data/app/~~id/{name}/base.apk"),
                    enabled: true,
                    disabled: false,
                    keep_enabled_after_disable: false,
                },
            );
        }
        Self {
            state: Mutex::new(FakeState {
                serial: serial.to_string(),
                fingerprint: fingerprint.to_string(),
                current_home: "com.example.home".to_string(),
                home_packages: vec!["com.example.home".to_string()],
                active_ime: "com.example.ime".to_string(),
                packages,
                unhealthy_enable: BTreeSet::new(),
                fail_enable: BTreeSet::new(),
                calls: Vec::new(),
            }),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.state.lock().unwrap().calls.clone()
    }

    fn clear_calls(&self) {
        self.state.lock().unwrap().calls.clear();
    }

    fn set_enabled(&self, name: &str, enabled: bool) {
        let mut state = self.state.lock().unwrap();
        let package = state.packages.get_mut(name).unwrap();
        package.enabled = enabled;
        package.disabled = !enabled;
    }

    fn is_enabled(&self, name: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .packages
            .get(name)
            .is_some_and(|package| package.enabled && !package.disabled)
    }

    fn enable_call_count(&self, name: &str) -> usize {
        self.calls()
            .iter()
            .filter(|args| {
                args.windows(2)
                    .any(|window| window[0] == "pm" && window[1] == "enable")
                    && args.last().is_some_and(|last| last == name)
            })
            .count()
    }

    fn disable_call_count(&self, name: &str) -> usize {
        self.calls()
            .iter()
            .filter(|args| {
                args.windows(2)
                    .any(|window| window[0] == "disable-user" && window[1] == "--user")
                    && args.last().is_some_and(|last| last == name)
            })
            .count()
    }
}

impl AdbOps for FakeAdb {
    fn execute(&self, args: &[String], check: bool) -> Result<CommandResult, CleanerError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(args.to_vec());
        let shell = args.iter().position(|arg| arg == "shell");
        let command: &[String] = shell.map(|index| &args[index + 1..]).unwrap_or(args);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();

        let (returncode, stdout, stderr): (i32, String, String) = if args
            .first()
            .is_some_and(|a| a == "devices")
        {
            (
                0,
                format!(
                    "List of devices attached\n{}\tdevice product:q2 model:SmartBoxQ2 device:q2 transport_id:1",
                    state.serial
                ),
                String::new(),
            )
        } else if command.first() == Some(&"getprop".to_string()) {
            let name = words.get(1).copied().unwrap_or("");
            let value = match name {
                "ro.build.fingerprint" => state.fingerprint.clone(),
                "ro.build.version.sdk" => "33".to_string(),
                "ro.build.version.release" => "12".to_string(),
                "ro.product.manufacturer" => "Test".to_string(),
                "ro.product.model" => "Q2".to_string(),
                "ro.product.device" => "q2".to_string(),
                "ro.board.platform" => "amlogic".to_string(),
                "ro.product.cpu.abi" => "arm64-v8a".to_string(),
                _ => String::new(),
            };
            (0, value, String::new())
        } else if words.starts_with(&["pm", "list", "packages", "-f"]) {
            let mut lines = Vec::new();
            for (name, package) in &state.packages {
                lines.push(format!("package:{}={}", package.apk_path, name));
            }
            (0, lines.join("\n"), String::new())
        } else if words.starts_with(&["pm", "list", "packages", "-d"]) {
            let lines: Vec<String> = state
                .packages
                .iter()
                .filter(|(_, package)| package.disabled)
                .map(|(name, _)| format!("package:{name}"))
                .collect();
            (0, lines.join("\n"), String::new())
        } else if words.starts_with(&["pm", "list", "packages", "-e"]) {
            let lines: Vec<String> = state
                .packages
                .iter()
                .filter(|(_, package)| package.enabled)
                .map(|(name, _)| format!("package:{name}"))
                .collect();
            (0, lines.join("\n"), String::new())
        } else if words.starts_with(&["cmd", "package", "resolve-activity"]) {
            (
                0,
                format!("priority=0\n{}/.HomeActivity", state.current_home),
                String::new(),
            )
        } else if words.starts_with(&["cmd", "package", "query-activities"]) {
            let lines: Vec<String> = state
                .home_packages
                .iter()
                .map(|name| format!("{name}/.HomeActivity"))
                .collect();
            (0, lines.join("\n"), String::new())
        } else if words.starts_with(&["settings", "get", "secure", "default_input_method"]) {
            (
                0,
                format!("{}/.ImeService", state.active_ime),
                String::new(),
            )
        } else if words.starts_with(&["pm", "disable-user", "--user", "0"]) {
            let name = words.last().copied().unwrap_or("");
            if let Some(package) = state.packages.get_mut(name) {
                if !package.keep_enabled_after_disable {
                    package.enabled = false;
                    package.disabled = true;
                }
                (
                    0,
                    format!("Package {name} new state: disabled-user"),
                    String::new(),
                )
            } else {
                (1, String::new(), format!("Unknown package: {name}"))
            }
        } else if words.starts_with(&["pm", "enable", "--user", "0"]) {
            let name = words.last().copied().unwrap_or("");
            if state.fail_enable.contains(name) {
                return Ok(CommandResult {
                    args: args.to_vec(),
                    returncode: 1,
                    stdout: String::new(),
                    stderr: format!("enable failed for {name}"),
                });
            }
            let healthy = !state.unhealthy_enable.contains(name);
            if let Some(package) = state.packages.get_mut(name) {
                if healthy {
                    package.enabled = true;
                    package.disabled = false;
                }
                (
                    0,
                    format!("Package {name} new state: enabled"),
                    String::new(),
                )
            } else {
                (1, String::new(), format!("Unknown package: {name}"))
            }
        } else if words == ["version"] {
            (
                0,
                "Android Debug Bridge version 1.0.41".to_string(),
                String::new(),
            )
        } else {
            (
                1,
                String::new(),
                format!("unexpected fake adb command: {}", args.join(" ")),
            )
        };

        let result = CommandResult {
            args: args.to_vec(),
            returncode,
            stdout,
            stderr,
        };
        if check && returncode != 0 {
            let detail = if !result.stderr.is_empty() {
                result.stderr.clone()
            } else {
                "без дополнительного вывода".to_string()
            };
            return Err(CleanerError::adb(format!(
                "ADB-команда завершилась с кодом {returncode}: {detail}"
            )));
        }
        Ok(result)
    }
}

fn try_find_manifest(data_root: &Path) -> Option<BackupManifest> {
    let mut stack = vec![data_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|name| name == "manifest.json") {
                return Some(load_backup_manifest(&path).unwrap());
            }
        }
    }
    None
}

fn find_manifest(data_root: &Path) -> BackupManifest {
    try_find_manifest(data_root)
        .unwrap_or_else(|| panic!("manifest.json не найден в {}", data_root.display()))
}

#[test]
fn storage_writes_readable_json_and_preserves_unicode() {
    let dir = TempDir::new("storage");
    let path = dir.path().join("nested").join("backup.json");
    let value = json!({"name": "Тест", "packages": ["com.example.app"]});
    write_json(&path, &value).unwrap();
    assert_eq!(read_json(&path).unwrap(), value);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.ends_with('\n'));
    assert!(text.contains("Тест"));
    assert!(text.contains("\n  \"name\""));
}

#[test]
fn storage_atomic_replace_keeps_original_on_failure_and_cleans_temp() {
    let dir = TempDir::new("atomic");
    let path = dir.path().join("data.json");
    write_json(&path, &json!({"version": 1})).unwrap();
    write_json(&path, &json!({"version": 2})).unwrap();
    assert_eq!(read_json(&path).unwrap(), json!({"version": 2}));

    let broken = dir.path().join("broken.json");
    fs::create_dir(&broken).unwrap();
    let result = write_json(&broken, &json!({"version": 3}));
    assert!(result.is_err());
    assert!(broken.is_dir());
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "временные файлы остались: {leftovers:?}"
    );
}

#[test]
fn storage_canonical_json_digest_and_tokens_are_stable() {
    let value = json!({"b": "тест", "a": 1});
    assert_eq!(canonical_json(&value), r#"{"a":1,"b":"тест"}"#);
    assert_eq!(digest(&value), digest(&json!({"a": 1, "b": "тест"})));
    assert_eq!(digest(&value).len(), 64);
    let key = device_key("SER123", "fp");
    assert_eq!(key.len(), 16);
    assert_eq!(key, device_key("SER123", "fp"));
    assert_ne!(key, device_key("SER123", "fp2"));
    let token = verification_token("SER123", &"a".repeat(64), 2);
    assert_eq!(token.len(), 12);
    assert_eq!(token, token.to_uppercase());
    assert_ne!(token, verification_token("SER123", &"a".repeat(64), 3));
    assert_eq!(timestamp().len(), 16);
}

#[test]
fn policy_allows_user_app_and_blocks_protected_roles() {
    let allowed = fact(
        "com.example.game",
        Some("/data/app/~~id/com.example.game/base.apk"),
    );
    assert_eq!(protection_reason(&allowed), None);
    assert_safe_target(&allowed).unwrap();

    let home = PackageFact {
        is_home_handler: true,
        ..allowed.clone()
    };
    assert!(assert_safe_target(&home)
        .unwrap_err()
        .to_string()
        .contains("резервный обработчик Home"));

    let current_home = PackageFact {
        is_current_home: true,
        ..allowed.clone()
    };
    assert!(assert_safe_target(&current_home)
        .unwrap_err()
        .to_string()
        .contains("текущим обработчиком Home"));

    let active_ime = PackageFact {
        is_active_ime: true,
        ..allowed.clone()
    };
    assert!(assert_safe_target(&active_ime)
        .unwrap_err()
        .to_string()
        .contains("активной экранной клавиатурой"));

    let system = fact("com.example.system", Some("/system/app/System.apk"));
    assert!(assert_safe_target(&system)
        .unwrap_err()
        .to_string()
        .contains("только вручную проверенные пользовательские"));

    let exact = fact("com.android.settings", Some("/data/app/x/base.apk"));
    assert!(assert_safe_target(&exact)
        .unwrap_err()
        .to_string()
        .contains("обязательному системному компоненту"));

    let pattern = fact("com.example.settings", Some("/data/app/x/base.apk"));
    assert!(assert_safe_target(&pattern)
        .unwrap_err()
        .to_string()
        .contains("похоже на защищённую системную роль"));

    let disabled = PackageFact {
        enabled: false,
        ..allowed
    };
    assert!(assert_safe_target(&disabled)
        .unwrap_err()
        .to_string()
        .contains("уже отключён"));
}

#[test]
fn profile_validation_accepts_valid_file_and_reports_invalid() {
    let dir = TempDir::new("profile");
    let (path, raw) = write_profile(&dir, &["com.example.game"]);
    let profile = load_profile(&path).unwrap();
    assert_eq!(profile.id, "test-profile");
    assert_eq!(profile.packages.len(), 1);
    assert_eq!(
        profile.constraints.get("apiLevel").map(String::as_str),
        Some("33")
    );
    assert_eq!(profile.raw, raw);

    let invalid_package = valid_profile_json(
        "bad",
        json!([{"package": "bad name!", "rationale": "x", "riskLevel": "low"}]),
    );
    let invalid_path = dir.path().join("invalid.json");
    write_json(&invalid_path, &invalid_package).unwrap();
    assert!(load_profile(&invalid_path)
        .unwrap_err()
        .to_string()
        .contains("корректное поле package"));

    let invalid_header = json!({
        "schemaVersion": 1,
        "profileId": "x",
        "targetConstraints": {"fingerprint": "fp-test"},
        "operation": "disable-user",
        "userId": 1,
        "packages": [{"package": "com.example.app", "rationale": "x", "riskLevel": "low"}]
    });
    let header_path = dir.path().join("header.json");
    write_json(&header_path, &invalid_header).unwrap();
    assert!(load_profile(&header_path)
        .unwrap_err()
        .to_string()
        .contains("schemaVersion=1"));

    let mut unexpected = valid_profile_json("x", profile_packages(&["com.example.app"]));
    unexpected["extra"] = json!(true);
    let unexpected_path = dir.path().join("unexpected.json");
    write_json(&unexpected_path, &unexpected).unwrap();
    assert!(load_profile(&unexpected_path)
        .unwrap_err()
        .to_string()
        .contains("неподдерживаемые поля: extra"));

    let mut unsupported_constraint =
        valid_profile_json("x", profile_packages(&["com.example.app"]));
    unsupported_constraint["targetConstraints"]["serial"] = json!("SER123");
    let constraint_path = dir.path().join("constraint.json");
    write_json(&constraint_path, &unsupported_constraint).unwrap();
    assert!(load_profile(&constraint_path)
        .unwrap_err()
        .to_string()
        .contains("неподдерживаемые поля: serial"));
}

#[test]
fn plan_checks_constraints_packages_and_home() {
    let dir = TempDir::new("plan");
    let (path, mut mismatch_raw) =
        write_profile(&dir, &["com.example.game", "com.example.missing"]);
    mismatch_raw["targetConstraints"]["fingerprint"] = json!("fp-other");
    write_json(&path, &mismatch_raw).unwrap();
    let mismatch = load_profile(&path).unwrap();
    let snap = snapshot(&[
        ("com.example.home", "/system/Home.apk", true),
        ("com.example.game", "/data/app/game/base.apk", true),
    ]);
    let error = validate_constraints(&mismatch, &snap)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Профиль не подходит этому устройству"));
    assert!(error.contains("fingerprint"));

    let (matching_path, _) = write_profile(&dir, &["com.example.game", "com.example.missing"]);
    let matching = load_profile(&matching_path).unwrap();
    validate_constraints(&matching, &snap).unwrap();
    let error = facts_for_profile(&matching, &snap).unwrap_err().to_string();
    assert!(error.contains("com.example.missing: пакет не установлен"));

    let (allowed_path, _) = write_profile(&dir, &["com.example.game"]);
    let allowed = load_profile(&allowed_path).unwrap();
    let facts = build_plan(&allowed, &snap).unwrap();
    assert_eq!(facts.len(), 1);

    let mut no_home = snap;
    no_home.current_home = None;
    no_home.home_packages.clear();
    let error = build_plan(&allowed, &no_home).unwrap_err().to_string();
    assert!(error.contains("не удалось надёжно определить обработчик Home"));
}

#[test]
fn apply_disables_package_and_records_backup_after_token_check() {
    let dir = TempDir::new("apply-ok");
    let data_root = TempDir::new("apply-data");
    let (path, raw) = write_profile(&dir, &["com.example.game"]);
    let profile = load_profile(&path).unwrap();
    let adb = FakeAdb::new("SER123", "fp-test", &["com.example.game"]);
    let token = verification_token("SER123", &digest(&profile.raw), 1);
    assert_eq!(digest(&profile.raw), digest(&raw));

    let code = apply_with_adb(&adb, "SER123", &path, data_root.path(), true, Some(&token)).unwrap();
    assert_eq!(code, 0);
    assert!(!adb.is_enabled("com.example.game"));
    assert_eq!(adb.disable_call_count("com.example.game"), 1);
    let manifest = find_manifest(data_root.path());
    assert_eq!(manifest.kind, "smartbox-q2-backup");
    assert_eq!(manifest.serial, "SER123");
    assert_eq!(manifest.fingerprint, "fp-test");
    assert_eq!(manifest.profile_hash, digest(&profile.raw));
    assert_eq!(manifest.packages.len(), 1);
    assert!(manifest.packages[0].changed);
}

#[test]
fn apply_dry_run_and_bad_token_do_not_modify_device() {
    let dir = TempDir::new("apply-dry");
    let data_root = TempDir::new("apply-dry-data");
    let (path, _) = write_profile(&dir, &["com.example.game"]);
    let profile = load_profile(&path).unwrap();
    let adb = FakeAdb::new("SER123", "fp-test", &["com.example.game"]);

    let code = apply_with_adb(&adb, "SER123", &path, data_root.path(), false, None).unwrap();
    assert_eq!(code, 0);
    assert_eq!(adb.disable_call_count("com.example.game"), 0);
    assert!(
        try_find_manifest(data_root.path()).is_none(),
        "dry-run не должен создавать бэкап"
    );

    let token = verification_token("SER123", &digest(&profile.raw), 1);
    let wrong = format!("{}0", &token[..11]);
    let error = apply_with_adb(&adb, "SER123", &path, data_root.path(), true, Some(&wrong))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Неверный verification token"));
    assert_eq!(adb.disable_call_count("com.example.game"), 0);
}

#[test]
fn failed_health_check_rolls_back_all_changed_packages() {
    let dir = TempDir::new("apply-rollback");
    let data_root = TempDir::new("apply-rollback-data");
    let (path, _) = write_profile(&dir, &["com.example.first", "com.example.sticky"]);
    let profile = load_profile(&path).unwrap();
    let adb = FakeAdb::new(
        "SER123",
        "fp-test",
        &["com.example.first", "com.example.sticky"],
    );
    adb.state
        .lock()
        .unwrap()
        .packages
        .get_mut("com.example.sticky")
        .unwrap()
        .keep_enabled_after_disable = true;
    let token = verification_token("SER123", &digest(&profile.raw), 2);

    let error = apply_with_adb(&adb, "SER123", &path, data_root.path(), true, Some(&token))
        .unwrap_err()
        .to_string();
    assert!(error.contains("После изменения com.example.sticky health check не пройден"));
    assert!(error.contains("Автоматический откат успешно восстановил"));
    assert!(adb.is_enabled("com.example.first"));
    assert!(adb.is_enabled("com.example.sticky"));
    assert_eq!(adb.enable_call_count("com.example.first"), 1);
    assert_eq!(adb.enable_call_count("com.example.sticky"), 1);
    let manifest = find_manifest(data_root.path());
    assert!(manifest.packages.iter().all(|entry| !entry.changed));
}

#[test]
fn failed_rollback_is_reported_in_error() {
    let dir = TempDir::new("apply-rollback-fail");
    let data_root = TempDir::new("apply-rollback-fail-data");
    let (path, _) = write_profile(&dir, &["com.example.sticky"]);
    let profile = load_profile(&path).unwrap();
    let adb = FakeAdb::new("SER123", "fp-test", &["com.example.sticky"]);
    {
        let mut state = adb.state.lock().unwrap();
        state
            .packages
            .get_mut("com.example.sticky")
            .unwrap()
            .keep_enabled_after_disable = true;
        state.fail_enable.insert("com.example.sticky".to_string());
    }
    let token = verification_token("SER123", &digest(&profile.raw), 1);
    let error = apply_with_adb(&adb, "SER123", &path, data_root.path(), true, Some(&token))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Не удалось автоматически восстановить: com.example.sticky"));
    assert!(error.contains("Используйте restore"));
    let manifest = find_manifest(data_root.path());
    assert!(manifest.packages[0].changed);
}

fn write_backup(
    backup_dir: &Path,
    serial: &str,
    fingerprint: &str,
    packages: &[(&str, bool)],
) -> BackupManifest {
    let manifest = BackupManifest {
        schema_version: 1,
        kind: "smartbox-q2-backup".to_string(),
        created_at: "20260101T000000Z".to_string(),
        serial: serial.to_string(),
        fingerprint: fingerprint.to_string(),
        profile_hash: "a".repeat(64),
        current_home_package: Some("com.example.home".to_string()),
        packages: packages
            .iter()
            .map(|(name, changed)| BackupEntry {
                package: (*name).to_string(),
                original_enabled: true,
                changed: *changed,
            })
            .collect(),
    };
    write_json(
        &backup_dir.join("manifest.json"),
        &serde_json::to_value(&manifest).unwrap(),
    )
    .unwrap();
    manifest
}

#[test]
fn restore_handles_partial_failure_and_retries_only_remaining() {
    let dir = TempDir::new("restore");
    let backup = dir.path().join("backup");
    let manifest = write_backup(
        &backup,
        "SER123",
        "fp-test",
        &[("com.example.first", true), ("com.example.second", true)],
    );
    assert!(manifest.packages.iter().all(|entry| entry.changed));
    let adb = FakeAdb::new(
        "SER123",
        "fp-test",
        &["com.example.first", "com.example.second"],
    );
    adb.set_enabled("com.example.first", false);
    adb.set_enabled("com.example.second", false);
    adb.state
        .lock()
        .unwrap()
        .unhealthy_enable
        .insert("com.example.second".to_string());
    let token = verification_token("SER123", &manifest.profile_hash, 2);

    let error = restore_with_ops(&adb, "SER123", &backup, true, Some(&token))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Подтверждённо восстановлены: com.example.first."));
    assert!(error.contains("будут обработаны только оставшиеся: com.example.second"));
    assert!(adb.is_enabled("com.example.first"));
    assert!(!adb.is_enabled("com.example.second"));
    let saved = load_backup_manifest(&backup.join("manifest.json")).unwrap();
    assert!(!saved.packages[0].changed);
    assert!(saved.packages[1].changed);

    adb.state.lock().unwrap().unhealthy_enable.clear();
    adb.clear_calls();
    let retry_token = verification_token("SER123", &manifest.profile_hash, 1);
    let code = restore_with_ops(&adb, "SER123", &backup, true, Some(&retry_token)).unwrap();
    assert_eq!(code, 0);
    assert!(adb.is_enabled("com.example.second"));
    assert_eq!(adb.enable_call_count("com.example.first"), 0);
    assert_eq!(adb.enable_call_count("com.example.second"), 1);
    let saved = load_backup_manifest(&backup.join("manifest.json")).unwrap();
    assert!(saved.packages.iter().all(|entry| !entry.changed));
}

#[test]
fn restore_blocks_wrong_device_wrong_token_and_dry_run() {
    let dir = TempDir::new("restore-guards");
    let backup = dir.path().join("backup");
    let manifest = write_backup(
        &backup,
        "SER123",
        "fp-other",
        &[("com.example.first", true)],
    );
    let adb = FakeAdb::new("SER123", "fp-test", &["com.example.first"]);
    adb.set_enabled("com.example.first", false);
    let token = verification_token("SER123", &manifest.profile_hash, 1);

    let error = restore_with_ops(&adb, "SER123", &backup, true, Some(&token))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Бэкап принадлежит другому устройству или прошивке"));
    assert_eq!(adb.enable_call_count("com.example.first"), 0);

    adb.clear_calls();
    let code = restore_with_ops(&adb, "SER123", &backup, false, None).unwrap();
    assert_eq!(code, 0);
    assert!(adb.calls().is_empty());
    assert!(!adb.is_enabled("com.example.first"));

    let error = restore_with_ops(&adb, "SER123", &backup, true, Some("BADTOKEN"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Неверный verification token для восстановления"));
    assert!(adb.calls().is_empty());

    let mut bad_manifest = json!({
        "schemaVersion": 1,
        "kind": "smartbox-q2-backup",
        "createdAt": "x",
        "serial": "SER123",
        "fingerprint": "fp-test",
        "profileHash": "a".repeat(64),
        "currentHomePackage": null,
        "packages": [{"package": "com.example.first", "originalEnabled": false, "changed": true}]
    });
    let bad_dir = dir.path().join("bad");
    write_json(&bad_dir.join("manifest.json"), &bad_manifest).unwrap();
    assert!(
        restore_with_ops(&adb, "SER123", &bad_dir, true, Some(&token))
            .unwrap_err()
            .to_string()
            .contains("не был включён")
    );
    assert!(
        adb.calls().is_empty(),
        "невалидный манифест не должен обращаться к ADB"
    );
    bad_manifest["packages"] =
        json!([{"package": "com.example.first", "originalEnabled": true, "changed": true}]);
}

#[test]
fn adb_client_reads_large_output_without_deadlock_and_reports_failure() {
    #[cfg(windows)]
    {
        let dir = TempDir::new("adb");
        let script = dir.path().join("large.cmd");
        fs::write(
            &script,
            "@echo off\r\nfor /L %%i in (1,1,2500) do @echo line-%%i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\r\n",
        )
        .unwrap();
        let cmd = std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
        let client = AdbClient::new(Some(Path::new(&cmd))).unwrap();
        let output = client
            .execute(
                &[
                    "/C".to_string(),
                    script.to_string_lossy().into_owned(),
                    "large".to_string(),
                ],
                true,
            )
            .unwrap();
        assert_eq!(output.returncode, 0);
        assert_eq!(output.stdout.lines().count(), 2500);

        let error = client
            .execute(
                &["/C".to_string(), "exit".to_string(), "3".to_string()],
                true,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("кодом 3"));
    }

    #[cfg(not(windows))]
    {
        let client = AdbClient::new(Some(Path::new("/bin/sh"))).unwrap();
        let output = client
            .execute(
                &[
                    "-c".to_string(),
                    "i=0; while [ $i -lt 2500 ]; do echo line-$i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done".to_string(),
                    "large".to_string(),
                ],
                true,
            )
            .unwrap();
        assert_eq!(output.returncode, 0);
        assert_eq!(output.stdout.lines().count(), 2500);

        let error = client
            .execute(
                &["-c".to_string(), "exit 3".to_string(), "large".to_string()],
                true,
            )
            .unwrap_err()
            .to_string();
        assert!(error.contains("кодом 3"));
    }
}

#[test]
fn cli_help_profile_validate_and_missing_adb_exit_codes() {
    let bin = env!("CARGO_BIN_EXE_smartbox-q2");
    let help = Command::new(bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    for command in [
        "doctor",
        "devices",
        "diagnose",
        "profile-validate",
        "plan",
        "apply",
        "restore",
        "install-launcher",
        "open-home-selector",
    ] {
        assert!(text.contains(command), "в --help нет команды {command}");
    }

    let dir = TempDir::new("cli");
    let (path, _) = write_profile(&dir, &["com.example.game"]);
    let validated = Command::new(bin)
        .args(["profile-validate"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(validated.status.success());
    let stdout = String::from_utf8_lossy(&validated.stdout);
    assert!(stdout.contains("Профиль test-profile корректен; пакетов: 1"));

    let missing = dir.path().join("missing-adb.exe");
    let failed = Command::new(bin)
        .arg("--adb-path")
        .arg(&missing)
        .arg("doctor")
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(stderr.contains("ОШИБКА:"));
    assert!(stderr.contains("--adb-path"));

    let bad_args = Command::new(bin).arg("unknown-command").output().unwrap();
    assert_eq!(bad_args.status.code(), Some(2));
}

#[test]
fn collect_snapshot_parses_fake_device() {
    let adb = FakeAdb::new("SER123", "fp-test", &["com.example.game"]);
    let snap = collect_snapshot(&adb, "SER123").unwrap();
    assert_eq!(snap.serial, "SER123");
    assert_eq!(snap.fingerprint(), "fp-test");
    assert_eq!(snap.current_home.as_deref(), Some("com.example.home"));
    assert!(snap.home_packages.contains("com.example.home"));
    assert_eq!(snap.active_ime.as_deref(), Some("com.example.ime"));
    assert!(snap.packages["com.example.game"].enabled);
}
