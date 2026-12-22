use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

use crate::adb::{AdbClient, AdbOps};
use crate::error::{CleanerError, Result};
use crate::policy::{assert_safe_target, PackageFact, PACKAGE_NAME_PATTERN};
use crate::storage::{device_key, digest, read_json, timestamp, verification_token, write_json};

pub const PROFILE_REQUIRED_KEYS: &[&str] = &[
    "schemaVersion",
    "profileId",
    "targetConstraints",
    "operation",
    "userId",
    "packages",
];
pub const PROFILE_ALLOWED_KEYS: &[&str] = &[
    "schemaVersion",
    "profileId",
    "targetConstraints",
    "operation",
    "userId",
    "packages",
    "name",
    "description",
];
pub const PROFILE_CONSTRAINT_KEYS: &[&str] = &["fingerprint", "apiLevel", "manufacturer", "model"];
pub const BACKUP_REQUIRED_KEYS: &[&str] = &[
    "schemaVersion",
    "kind",
    "createdAt",
    "serial",
    "fingerprint",
    "profileHash",
    "currentHomePackage",
    "packages",
];
pub const BACKUP_PACKAGE_KEYS: &[&str] = &["package", "originalEnabled", "changed"];

static PROFILE_HASH_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{64}$").expect("корректный regex"));

#[derive(Debug, Clone)]
pub struct DeviceSnapshot {
    pub serial: String,
    pub properties: BTreeMap<String, String>,
    pub current_home: Option<String>,
    pub home_packages: BTreeSet<String>,
    pub active_ime: Option<String>,
    pub packages: BTreeMap<String, PackageState>,
}

impl DeviceSnapshot {
    pub fn fingerprint(&self) -> &str {
        self.property("ro.build.fingerprint")
    }

    pub fn property(&self, name: &str) -> &str {
        self.properties.get(name).map(String::as_str).unwrap_or("")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageState {
    pub apk_path: Option<String>,
    pub enabled: bool,
    pub disabled: bool,
}

#[derive(Debug, Clone)]
pub struct ProfilePackage {
    pub package: String,
    pub rationale: String,
    pub risk_level: String,
}

#[derive(Debug, Clone)]
pub struct Profile {
    pub raw: Value,
    pub id: String,
    pub constraints: BTreeMap<String, String>,
    pub packages: Vec<ProfilePackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub package: String,
    pub original_enabled: bool,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub schema_version: u32,
    pub kind: String,
    pub created_at: String,
    pub serial: String,
    pub fingerprint: String,
    pub profile_hash: String,
    pub current_home_package: Option<String>,
    pub packages: Vec<BackupEntry>,
}

fn sorted_keys(value: &Map<String, Value>) -> Vec<&str> {
    let mut keys: Vec<&str> = value.keys().map(String::as_str).collect();
    keys.sort_unstable();
    keys
}

fn missing_and_unexpected(
    map: &Map<String, Value>,
    required: &[&str],
    allowed: &[&str],
) -> (Vec<String>, Vec<String>) {
    let missing = required
        .iter()
        .filter(|key| !map.contains_key(**key))
        .map(|key| (*key).to_string())
        .collect();
    let unexpected = sorted_keys(map)
        .into_iter()
        .filter(|key| !allowed.contains(key))
        .map(str::to_string)
        .collect();
    (missing, unexpected)
}

fn non_empty_string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

pub fn package_from_component(text: &str) -> Option<String> {
    for line in text.lines().rev() {
        let candidate = line.trim();
        if candidate.contains('/') && !candidate.starts_with("Warning") {
            return candidate
                .split_once('/')
                .map(|(package, _)| package.to_string());
        }
    }
    None
}

fn property_value(adb: &dyn AdbOps, serial: &str, name: &str) -> Result<String> {
    Ok(adb.shell(serial, &["getprop", name], true)?.stdout)
}

fn package_paths(adb: &dyn AdbOps, serial: &str) -> Result<BTreeMap<String, String>> {
    let output = adb
        .shell(
            serial,
            &["pm", "list", "packages", "-f", "--user", "0"],
            true,
        )?
        .stdout;
    let mut paths = BTreeMap::new();
    for line in output.lines() {
        let Some(rest) = line.strip_prefix("package:") else {
            continue;
        };
        let Some((apk_path, package_name)) = rest.rsplit_once('=') else {
            continue;
        };
        paths.insert(package_name.to_string(), apk_path.to_string());
    }
    Ok(paths)
}

fn package_set(adb: &dyn AdbOps, serial: &str, flag: &str) -> Result<BTreeSet<String>> {
    let output = adb
        .shell(
            serial,
            &["pm", "list", "packages", flag, "--user", "0"],
            true,
        )?
        .stdout;
    Ok(output
        .lines()
        .filter_map(|line| line.strip_prefix("package:"))
        .map(str::to_string)
        .collect())
}

fn home_handlers(adb: &dyn AdbOps, serial: &str) -> Result<BTreeSet<String>> {
    let output = adb
        .shell(
            serial,
            &[
                "cmd",
                "package",
                "query-activities",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.HOME",
            ],
            false,
        )?
        .stdout;
    Ok(output.lines().filter_map(package_from_component).collect())
}

pub fn collect_snapshot(adb: &dyn AdbOps, serial: &str) -> Result<DeviceSnapshot> {
    let mut properties = BTreeMap::new();
    for name in [
        "ro.build.version.release",
        "ro.build.version.sdk",
        "ro.build.fingerprint",
        "ro.product.manufacturer",
        "ro.product.model",
        "ro.product.device",
        "ro.board.platform",
        "ro.product.cpu.abi",
    ] {
        properties.insert(name.to_string(), property_value(adb, serial, name)?);
    }

    let current_home_output = adb
        .shell(
            serial,
            &[
                "cmd",
                "package",
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.HOME",
            ],
            false,
        )?
        .stdout;
    let current_home = package_from_component(&current_home_output);

    let paths = package_paths(adb, serial)?;
    let disabled = package_set(adb, serial, "-d")?;
    let enabled = package_set(adb, serial, "-e")?;
    let active_ime_output = adb
        .shell(
            serial,
            &["settings", "get", "secure", "default_input_method"],
            false,
        )?
        .stdout;
    let active_ime = package_from_component(&active_ime_output);
    let handlers = home_handlers(adb, serial)?;

    let packages = paths
        .into_iter()
        .map(|(name, apk_path)| {
            let is_disabled = disabled.contains(&name);
            let is_enabled = enabled.contains(&name) && !is_disabled;
            (
                name,
                PackageState {
                    apk_path: Some(apk_path),
                    enabled: is_enabled,
                    disabled: is_disabled,
                },
            )
        })
        .collect();

    Ok(DeviceSnapshot {
        serial: serial.to_string(),
        properties,
        current_home,
        home_packages: handlers,
        active_ime,
        packages,
    })
}

pub fn snapshot_json(snapshot: &DeviceSnapshot, adb_version: &str) -> Value {
    let packages: Map<String, Value> = snapshot
        .packages
        .iter()
        .map(|(name, state)| {
            (
                name.clone(),
                json!({
                    "apkPath": state.apk_path,
                    "enabled": state.enabled,
                    "disabled": state.disabled,
                }),
            )
        })
        .collect();
    json!({
        "schemaVersion": 1,
        "kind": "smartbox-q2-diagnostic",
        "createdAt": timestamp(),
        "adbVersion": adb_version,
        "serial": snapshot.serial,
        "device": snapshot.properties,
        "currentHomePackage": snapshot.current_home,
        "homePackages": snapshot.home_packages,
        "activeImePackage": snapshot.active_ime,
        "packages": packages,
    })
}

pub fn load_profile(path: &Path) -> Result<Profile> {
    let raw = read_json(path)?;
    let object = raw.as_object().expect("read_json гарантирует объект");

    let (missing, unexpected) =
        missing_and_unexpected(object, PROFILE_REQUIRED_KEYS, PROFILE_ALLOWED_KEYS);
    if !missing.is_empty() {
        return Err(CleanerError::data(format!(
            "Профиль не содержит обязательные поля: {}",
            missing.join(", ")
        )));
    }
    if !unexpected.is_empty() {
        return Err(CleanerError::data(format!(
            "Профиль содержит неподдерживаемые поля: {}",
            unexpected.join(", ")
        )));
    }
    let valid_header = object.get("schemaVersion") == Some(&json!(1))
        && object.get("operation").and_then(Value::as_str) == Some("disable-user")
        && object.get("userId") == Some(&json!(0));
    if !valid_header {
        return Err(CleanerError::data(
            "MVP принимает только profile schemaVersion=1, operation=disable-user, userId=0",
        ));
    }
    let Some(profile_id) = non_empty_string(object.get("profileId")) else {
        return Err(CleanerError::data("profileId должен быть непустой строкой"));
    };
    for field in ["name", "description"] {
        if let Some(value) = object.get(field) {
            if !value.is_string() {
                return Err(CleanerError::data(format!("{field} должен быть строкой")));
            }
        }
    }

    let Some(constraints_value) = object.get("targetConstraints") else {
        return Err(CleanerError::data(
            "targetConstraints должен точно привязывать профиль к диагностированному устройству",
        ));
    };
    let Some(constraints_object) = constraints_value.as_object().filter(|map| !map.is_empty())
    else {
        return Err(CleanerError::data(
            "targetConstraints должен точно привязывать профиль к диагностированному устройству",
        ));
    };
    let unsupported: Vec<&str> = sorted_keys(constraints_object)
        .into_iter()
        .filter(|key| !PROFILE_CONSTRAINT_KEYS.contains(key))
        .collect();
    if !unsupported.is_empty() {
        return Err(CleanerError::data(format!(
            "targetConstraints содержит неподдерживаемые поля: {}",
            unsupported.join(", ")
        )));
    }
    let mut constraints = BTreeMap::new();
    for (key, value) in constraints_object {
        let text = if key == "apiLevel" {
            match value {
                Value::String(text) if !text.trim().is_empty() => text.clone(),
                Value::Number(number) if number.is_i64() || number.is_u64() => number.to_string(),
                _ => {
                    return Err(CleanerError::data(format!(
                        "targetConstraints.{key} имеет недопустимое значение"
                    )));
                }
            }
        } else {
            match non_empty_string(Some(value)) {
                Some(text) => text.to_string(),
                None => {
                    return Err(CleanerError::data(format!(
                        "targetConstraints.{key} имеет недопустимое значение"
                    )));
                }
            }
        };
        constraints.insert(key.clone(), text);
    }

    let Some(package_values) = object.get("packages").and_then(Value::as_array) else {
        return Err(CleanerError::data(
            "packages должен быть непустым списком объектов",
        ));
    };
    if package_values.is_empty() || !package_values.iter().all(Value::is_object) {
        return Err(CleanerError::data(
            "packages должен быть непустым списком объектов",
        ));
    }
    let mut names = BTreeSet::new();
    for item in package_values {
        let Some(name) = item.get("package").and_then(Value::as_str) else {
            return Err(CleanerError::data(
                "каждая запись packages должна иметь уникальное корректное поле package",
            ));
        };
        if !PACKAGE_NAME_PATTERN.is_match(name) || !names.insert(name.to_string()) {
            return Err(CleanerError::data(
                "каждая запись packages должна иметь уникальное корректное поле package",
            ));
        }
    }
    let mut packages = Vec::with_capacity(package_values.len());
    for item in package_values {
        let Some(item_object) = item.as_object() else {
            unreachable!("проверено выше");
        };
        let keys: BTreeSet<&str> = item_object.keys().map(String::as_str).collect();
        let expected: BTreeSet<&str> = ["package", "rationale", "riskLevel"].into_iter().collect();
        if keys != expected {
            return Err(CleanerError::data(
                "каждая запись packages должна содержать только package, rationale и riskLevel",
            ));
        }
        let package = item_object["package"]
            .as_str()
            .expect("проверено выше")
            .to_string();
        let Some(rationale) = non_empty_string(item_object.get("rationale")) else {
            return Err(CleanerError::data("rationale должен быть непустым текстом"));
        };
        let Some(risk_level) = item_object
            .get("riskLevel")
            .and_then(Value::as_str)
            .filter(|value| matches!(*value, "low" | "medium"))
        else {
            return Err(CleanerError::data("riskLevel должен быть low или medium"));
        };
        packages.push(ProfilePackage {
            package,
            rationale: rationale.to_string(),
            risk_level: risk_level.to_string(),
        });
    }

    Ok(Profile {
        raw: raw.clone(),
        id: profile_id.to_string(),
        constraints,
        packages,
    })
}

pub fn validate_constraints(profile: &Profile, snapshot: &DeviceSnapshot) -> Result<()> {
    let actual = [
        ("fingerprint", snapshot.fingerprint().to_string()),
        (
            "apiLevel",
            snapshot.property("ro.build.version.sdk").to_string(),
        ),
        (
            "manufacturer",
            snapshot.property("ro.product.manufacturer").to_string(),
        ),
        ("model", snapshot.property("ro.product.model").to_string()),
    ];
    let mismatches: Vec<&str> = profile
        .constraints
        .iter()
        .filter_map(|(key, value)| {
            let matches = actual
                .iter()
                .find(|(name, _)| name == key)
                .is_some_and(|(_, actual_value)| actual_value == value);
            (!matches).then_some(key.as_str())
        })
        .collect();
    if !mismatches.is_empty() {
        return Err(CleanerError::policy(format!(
            "Профиль не подходит этому устройству: {}",
            mismatches.join(", ")
        )));
    }
    Ok(())
}

pub fn facts_for_profile(profile: &Profile, snapshot: &DeviceSnapshot) -> Result<Vec<PackageFact>> {
    let mut facts = Vec::with_capacity(profile.packages.len());
    for item in &profile.packages {
        let Some(package) = snapshot.packages.get(&item.package) else {
            return Err(CleanerError::policy(format!(
                "{}: пакет не установлен для пользователя 0",
                item.package
            )));
        };
        facts.push(PackageFact {
            name: item.package.clone(),
            apk_path: package.apk_path.clone(),
            is_home_handler: snapshot.home_packages.contains(&item.package),
            is_current_home: snapshot.current_home.as_deref() == Some(item.package.as_str()),
            is_active_ime: snapshot.active_ime.as_deref() == Some(item.package.as_str()),
            enabled: package.enabled,
        });
    }
    Ok(facts)
}

pub fn build_plan(profile: &Profile, snapshot: &DeviceSnapshot) -> Result<Vec<PackageFact>> {
    validate_constraints(profile, snapshot)?;
    let facts = facts_for_profile(profile, snapshot)?;
    for fact in &facts {
        assert_safe_target(fact)?;
    }
    if snapshot.current_home.is_none() || snapshot.home_packages.is_empty() {
        return Err(CleanerError::policy(
            "не удалось надёжно определить обработчик Home; изменения заблокированы",
        ));
    }
    Ok(facts)
}

pub fn backup_path(data_root: &Path, snapshot: &DeviceSnapshot) -> PathBuf {
    data_root
        .join(device_key(&snapshot.serial, snapshot.fingerprint()))
        .join("backups")
        .join(timestamp())
}

pub fn create_backup(
    data_root: &Path,
    profile: &Profile,
    snapshot: &DeviceSnapshot,
    facts: &[PackageFact],
) -> Result<(PathBuf, BackupManifest)> {
    let path = backup_path(data_root, snapshot);
    let manifest = BackupManifest {
        schema_version: 1,
        kind: "smartbox-q2-backup".to_string(),
        created_at: timestamp(),
        serial: snapshot.serial.clone(),
        fingerprint: snapshot.fingerprint().to_string(),
        profile_hash: digest(&profile.raw),
        current_home_package: snapshot.current_home.clone(),
        packages: facts
            .iter()
            .map(|fact| BackupEntry {
                package: fact.name.clone(),
                original_enabled: fact.enabled,
                changed: false,
            })
            .collect(),
    };
    write_json(
        &path.join("manifest.json"),
        &serde_json::to_value(&manifest).expect("сериализация манифеста"),
    )?;
    Ok((path, manifest))
}

fn write_manifest(path: &Path, manifest: &BackupManifest) -> Result<()> {
    write_json(
        path,
        &serde_json::to_value(manifest).expect("сериализация манифеста"),
    )
}

pub fn load_backup_manifest(path: &Path) -> Result<BackupManifest> {
    let raw = read_json(path)?;
    let object = raw.as_object().expect("read_json гарантирует объект");
    let (missing, unexpected) =
        missing_and_unexpected(object, BACKUP_REQUIRED_KEYS, BACKUP_REQUIRED_KEYS);
    if !missing.is_empty() {
        return Err(CleanerError::data(format!(
            "Бэкап не содержит обязательные поля: {}",
            missing.join(", ")
        )));
    }
    if !unexpected.is_empty() {
        return Err(CleanerError::data(format!(
            "Бэкап содержит неподдерживаемые поля: {}",
            unexpected.join(", ")
        )));
    }
    let valid_header = object.get("schemaVersion") == Some(&json!(1))
        && object.get("kind").and_then(Value::as_str) == Some("smartbox-q2-backup");
    if !valid_header {
        return Err(CleanerError::data("Неподдерживаемый формат бэкапа"));
    }
    for field in ["createdAt", "serial", "fingerprint"] {
        if non_empty_string(object.get(field)).is_none() {
            return Err(CleanerError::data(format!(
                "Бэкап содержит недопустимое поле {field}"
            )));
        }
    }
    let Some(profile_hash) = object
        .get("profileHash")
        .and_then(Value::as_str)
        .filter(|value| PROFILE_HASH_PATTERN.is_match(value))
    else {
        return Err(CleanerError::data(
            "Бэкап содержит недопустимое поле profileHash",
        ));
    };
    let current_home_package = match object.get("currentHomePackage") {
        Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        _ => {
            return Err(CleanerError::data(
                "Бэкап содержит недопустимое поле currentHomePackage",
            ));
        }
    };
    let Some(package_values) = object
        .get("packages")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    else {
        return Err(CleanerError::data(
            "Бэкап должен содержать непустой список packages",
        ));
    };
    let mut names = BTreeSet::new();
    let mut packages = Vec::with_capacity(package_values.len());
    for entry in package_values {
        let Some(entry_object) = entry.as_object() else {
            return Err(CleanerError::data(
                "Каждая запись packages в бэкапе должна содержать только package, originalEnabled и changed",
            ));
        };
        let keys: BTreeSet<&str> = entry_object.keys().map(String::as_str).collect();
        let expected: BTreeSet<&str> = BACKUP_PACKAGE_KEYS.iter().copied().collect();
        if keys != expected {
            return Err(CleanerError::data(
                "Каждая запись packages в бэкапе должна содержать только package, originalEnabled и changed",
            ));
        }
        let Some(name) = entry_object
            .get("package")
            .and_then(Value::as_str)
            .filter(|name| PACKAGE_NAME_PATTERN.is_match(name))
        else {
            return Err(CleanerError::data("Бэкап содержит недопустимое имя пакета"));
        };
        let (Some(original_enabled), Some(changed)) = (
            entry_object.get("originalEnabled").and_then(Value::as_bool),
            entry_object.get("changed").and_then(Value::as_bool),
        ) else {
            return Err(CleanerError::data(
                "Бэкап содержит недопустимые состояния пакета",
            ));
        };
        if !original_enabled {
            return Err(CleanerError::data(
                "Бэкап содержит пакет, который не был включён до применения",
            ));
        }
        if !names.insert(name.to_string()) {
            return Err(CleanerError::data("Бэкап содержит повторяющиеся пакеты"));
        }
        packages.push(BackupEntry {
            package: name.to_string(),
            original_enabled,
            changed,
        });
    }

    Ok(BackupManifest {
        schema_version: 1,
        kind: "smartbox-q2-backup".to_string(),
        created_at: object["createdAt"].as_str().expect("проверено").to_string(),
        serial: object["serial"].as_str().expect("проверено").to_string(),
        fingerprint: object["fingerprint"]
            .as_str()
            .expect("проверено")
            .to_string(),
        profile_hash: profile_hash.to_string(),
        current_home_package,
        packages,
    })
}

pub fn print_plan(facts: &[PackageFact], serial: &str, profile: &Profile) -> String {
    let token = verification_token(serial, &digest(&profile.raw), facts.len());
    println!("План изменений (dry-run):");
    for fact in facts {
        println!(
            "  disable-user --user 0 {} ({})",
            fact.name,
            fact.apk_path.as_deref().unwrap_or("")
        );
    }
    println!("Verification token: {token}");
    token
}

fn adb_client(adb_path: Option<&Path>) -> Result<AdbClient> {
    AdbClient::new(adb_path)
}

pub fn cmd_doctor(adb_path: Option<&Path>) -> Result<i32> {
    let adb = adb_client(adb_path)?;
    println!("{}", adb.version()?);
    Ok(0)
}

pub fn cmd_devices(adb_path: Option<&Path>) -> Result<i32> {
    let adb = adb_client(adb_path)?;
    for device in adb.devices()? {
        println!(
            "{}\t{}\t{}",
            device.serial,
            device.state,
            device.field("model").unwrap_or("unknown")
        );
    }
    Ok(0)
}

pub fn cmd_diagnose(adb_path: Option<&Path>, serial: &str, data_root: &Path) -> Result<i32> {
    let adb = adb_client(adb_path)?;
    adb.require_device(serial)?;
    let snapshot = collect_snapshot(&adb, serial)?;
    let result = snapshot_json(&snapshot, &adb.version()?);
    let destination = data_root
        .join(device_key(&snapshot.serial, snapshot.fingerprint()))
        .join("diagnostics")
        .join(format!("{}.json", timestamp()));
    write_json(&destination, &result)?;
    println!("Диагностика сохранена: {}", destination.display());
    println!(
        "Android: {} (API {})",
        snapshot.property("ro.build.version.release"),
        snapshot.property("ro.build.version.sdk")
    );
    println!(
        "Устройство: {} {}",
        snapshot.property("ro.product.manufacturer"),
        snapshot.property("ro.product.model")
    );
    let homes: Vec<&str> = snapshot.home_packages.iter().map(String::as_str).collect();
    println!(
        "Home: {}; candidates: {}",
        snapshot.current_home.as_deref().unwrap_or("не определён"),
        if homes.is_empty() {
            "нет".to_string()
        } else {
            homes.join(", ")
        }
    );
    Ok(0)
}

pub fn cmd_validate_profile(profile_path: &Path) -> Result<i32> {
    let profile = load_profile(profile_path)?;
    println!(
        "Профиль {} корректен; пакетов: {}",
        profile.id,
        profile.packages.len()
    );
    Ok(0)
}

fn plan_from_args(
    adb: &dyn AdbOps,
    serial: &str,
    profile_path: &Path,
) -> Result<(Profile, DeviceSnapshot, Vec<PackageFact>)> {
    adb.require_device(serial)?;
    let profile = load_profile(profile_path)?;
    let snapshot = collect_snapshot(adb, serial)?;
    let facts = build_plan(&profile, &snapshot)?;
    Ok((profile, snapshot, facts))
}

pub fn cmd_plan(adb_path: Option<&Path>, serial: &str, profile_path: &Path) -> Result<i32> {
    let adb = adb_client(adb_path)?;
    let (profile, snapshot, facts) = plan_from_args(&adb, serial, profile_path)?;
    print_plan(&facts, &snapshot.serial, &profile);
    Ok(0)
}

pub fn cmd_apply(
    adb_path: Option<&Path>,
    serial: &str,
    profile_path: &Path,
    data_root: &Path,
    apply: bool,
    token: Option<&str>,
) -> Result<i32> {
    let adb = adb_client(adb_path)?;
    apply_with_adb(&adb, serial, profile_path, data_root, apply, token)
}

pub fn apply_with_adb(
    adb: &dyn AdbOps,
    serial: &str,
    profile_path: &Path,
    data_root: &Path,
    apply: bool,
    token: Option<&str>,
) -> Result<i32> {
    let (profile, snapshot, facts) = plan_from_args(adb, serial, profile_path)?;
    let expected_token = print_plan(&facts, &snapshot.serial, &profile);
    if !apply {
        println!("Изменения не выполнены: добавьте --apply после проверки плана.");
        return Ok(0);
    }
    if token != Some(expected_token.as_str()) {
        return Err(CleanerError::policy(
            "Неверный verification token. Выполните plan заново и передайте показанный token.",
        ));
    }

    let (backup, mut manifest) = create_backup(data_root, &profile, &snapshot, &facts)?;
    let manifest_path = backup.join("manifest.json");
    let mut changed: Vec<String> = Vec::new();

    let apply_result: Result<()> = (|| {
        for index in 0..facts.len() {
            let name = facts[index].name.clone();
            adb.shell(
                &snapshot.serial,
                &["pm", "disable-user", "--user", "0", &name],
                true,
            )?;
            manifest.packages[index].changed = true;
            changed.push(name.clone());
            write_manifest(&manifest_path, &manifest)?;
            let refreshed = collect_snapshot(adb, &snapshot.serial)?;
            let updated_enabled = refreshed
                .packages
                .get(&name)
                .map(|state| state.enabled)
                .unwrap_or(true);
            if updated_enabled
                || refreshed.current_home != snapshot.current_home
                || refreshed.home_packages.is_empty()
            {
                return Err(CleanerError::policy(format!(
                    "После изменения {name} health check не пройден; дальнейшие изменения остановлены"
                )));
            }
        }
        Ok(())
    })();

    if let Err(error) = apply_result {
        let mut rollback_failures: Vec<String> = Vec::new();
        for package in changed.iter().rev() {
            match adb.shell(
                &snapshot.serial,
                &["pm", "enable", "--user", "0", package],
                false,
            ) {
                Ok(result) if result.returncode == 0 => {
                    for entry in &mut manifest.packages {
                        if entry.package == *package {
                            entry.changed = false;
                            break;
                        }
                    }
                    write_manifest(&manifest_path, &manifest)?;
                }
                _ => rollback_failures.push(package.clone()),
            }
        }
        let detail = if rollback_failures.is_empty() {
            "Автоматический откат успешно восстановил уже изменённые пакеты.".to_string()
        } else {
            format!(
                "Не удалось автоматически восстановить: {}. Используйте restore с созданным бэкапом.",
                rollback_failures.join(", ")
            )
        };
        return Err(CleanerError::policy(format!("{error} {detail}")));
    }

    println!(
        "Изменения завершены. Бэкап для восстановления: {}",
        backup.display()
    );
    Ok(0)
}

struct RestorePreview {
    manifest_path: PathBuf,
    manifest: BackupManifest,
    changed_entries: Vec<usize>,
}

fn preview_restore(
    serial: &str,
    backup_path: &Path,
    apply: bool,
    token: Option<&str>,
) -> Result<Option<RestorePreview>> {
    let manifest_path = backup_path.join("manifest.json");
    let manifest = load_backup_manifest(&manifest_path)?;
    let changed_entries: Vec<usize> = manifest
        .packages
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| entry.changed.then_some(index))
        .collect();
    if changed_entries.is_empty() {
        println!("В бэкапе нет успешно изменённых пакетов.");
        return Ok(None);
    }
    let expected_token = verification_token(serial, &manifest.profile_hash, changed_entries.len());
    let package_names: Vec<&str> = changed_entries
        .iter()
        .map(|index| manifest.packages[*index].package.as_str())
        .collect();
    println!("Будут восстановлены: {}", package_names.join(", "));
    println!("Verification token: {expected_token}");
    if !apply {
        println!("Восстановление не выполнено: добавьте --apply после проверки списка.");
        return Ok(None);
    }
    if token != Some(expected_token.as_str()) {
        return Err(CleanerError::policy(
            "Неверный verification token для восстановления",
        ));
    }
    Ok(Some(RestorePreview {
        manifest_path,
        manifest,
        changed_entries,
    }))
}

/// Восстановление через переданную реализацию ADB (для тестов и CLI).
pub fn restore_with_ops(
    adb: &dyn AdbOps,
    serial: &str,
    backup_path: &Path,
    apply: bool,
    token: Option<&str>,
) -> Result<i32> {
    let Some(preview) = preview_restore(serial, backup_path, apply, token)? else {
        return Ok(0);
    };
    execute_restore(adb, serial, preview)
}

pub fn cmd_restore(
    adb_path: Option<&Path>,
    serial: &str,
    backup_path: &Path,
    apply: bool,
    token: Option<&str>,
) -> Result<i32> {
    let Some(preview) = preview_restore(serial, backup_path, apply, token)? else {
        return Ok(0);
    };
    let adb = adb_client(adb_path)?;
    execute_restore(&adb, serial, preview)
}

fn execute_restore(adb: &dyn AdbOps, serial: &str, preview: RestorePreview) -> Result<i32> {
    let RestorePreview {
        manifest_path,
        mut manifest,
        changed_entries,
    } = preview;
    adb.require_device(serial)?;
    let snapshot = collect_snapshot(adb, serial)?;
    if manifest.serial != serial || manifest.fingerprint != snapshot.fingerprint() {
        return Err(CleanerError::policy(
            "Бэкап принадлежит другому устройству или прошивке; восстановление заблокировано",
        ));
    }

    let mut restored: Vec<String> = Vec::new();
    let restore_result: Result<()> = (|| {
        for index in changed_entries {
            let package = manifest.packages[index].package.clone();
            adb.shell(serial, &["pm", "enable", "--user", "0", &package], true)?;
            let refreshed = collect_snapshot(adb, serial)?;
            let healthy = refreshed
                .packages
                .get(&package)
                .is_some_and(|state| !state.disabled && state.enabled);
            if !healthy {
                return Err(CleanerError::policy(format!(
                    "После восстановления {package} health check не пройден"
                )));
            }
            manifest.packages[index].changed = false;
            write_manifest(&manifest_path, &manifest)?;
            restored.push(package);
        }
        Ok(())
    })();

    if let Err(error) = restore_result {
        let remaining: Vec<&str> = manifest
            .packages
            .iter()
            .filter(|entry| entry.changed)
            .map(|entry| entry.package.as_str())
            .collect();
        let detail = if restored.is_empty() {
            "Подтверждённо восстановленных пакетов нет.".to_string()
        } else {
            format!("Подтверждённо восстановлены: {}.", restored.join(", "))
        };
        return Err(CleanerError::policy(format!(
            "{error} {detail} Повторите restore с этим бэкапом; будут обработаны только оставшиеся: {}",
            remaining.join(", ")
        )));
    }
    println!("Восстановление завершено и подтверждено.");
    Ok(0)
}

pub fn cmd_install_launcher(
    adb_path: Option<&Path>,
    serial: &str,
    apk: &Path,
    apply: bool,
) -> Result<i32> {
    let resolved = if apk.is_absolute() {
        apk.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                CleanerError::data(format!("Не удалось определить текущую папку: {error}"))
            })?
            .join(apk)
    };
    let valid_apk = resolved.is_file()
        && resolved
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("apk"));
    if !valid_apk {
        return Err(CleanerError::data(
            "--apk должен указывать на существующий APK",
        ));
    }
    let adb = adb_client(adb_path)?;
    adb.require_device(serial)?;
    if !apply {
        println!(
            "Будет установлен: {}. Добавьте --apply для выполнения.",
            resolved.display()
        );
        return Ok(0);
    }
    println!("{}", adb.install(serial, &resolved)?.stdout);
    Ok(0)
}

pub fn cmd_open_home_selector(adb_path: Option<&Path>, serial: &str) -> Result<i32> {
    let adb = adb_client(adb_path)?;
    adb.require_device(serial)?;
    println!(
        "{}",
        adb.shell(
            serial,
            &[
                "am",
                "start",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.HOME",
            ],
            true,
        )?
        .stdout
    );
    Ok(0)
}
