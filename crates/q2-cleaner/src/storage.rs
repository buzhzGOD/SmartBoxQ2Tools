use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Utc;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{CleanerError, Result};

pub fn timestamp() -> String {
    Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// Канонический JSON: ключи объектов отсортированы (BTreeMap в serde_json),
/// без пробелов, UTF-8 без \u-экранирования.
pub fn canonical_json(value: &Value) -> String {
    serde_json::to_string(value).expect("сериализация Value не может завершиться ошибкой")
}

pub fn digest_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn digest(value: &Value) -> String {
    digest_bytes(canonical_json(value).as_bytes())
}

pub fn read_json(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).map_err(|error| {
        CleanerError::data(format!(
            "Не удалось прочитать JSON {}: {error}",
            path.display()
        ))
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        CleanerError::data(format!("Некорректный JSON {}: {error}", path.display()))
    })?;
    if !value.is_object() {
        return Err(CleanerError::data(format!(
            "JSON верхнего уровня должен быть объектом: {}",
            path.display()
        )));
    }
    Ok(value)
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            CleanerError::data(format!(
                "Не удалось создать директорию {}: {error}",
                parent.display()
            ))
        })?;
    }
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|error| CleanerError::data(format!("Ошибка сериализации JSON: {error}")))?;
    text.push('\n');

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data.json".to_string());
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_path = path.with_file_name(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        unique
    ));

    let write_result = (|| -> Result<()> {
        let mut temp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|error| {
                CleanerError::data(format!(
                    "Не удалось создать временный файл {}: {error}",
                    temp_path.display()
                ))
            })?;
        temp.write_all(text.as_bytes()).map_err(|error| {
            CleanerError::data(format!(
                "Не удалось записать {}: {error}",
                temp_path.display()
            ))
        })?;
        temp.sync_all().map_err(|error| {
            CleanerError::data(format!(
                "Не удалось сбросить на диск {}: {error}",
                temp_path.display()
            ))
        })?;
        drop(temp);
        fs::rename(&temp_path, path).map_err(|error| {
            CleanerError::data(format!(
                "Не удалось атомарно заменить {}: {error}",
                path.display()
            ))
        })?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result
}

pub fn device_key(serial: &str, fingerprint: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serial.as_bytes());
    hasher.update([0]);
    hasher.update(fingerprint.as_bytes());
    format!("{:x}", hasher.finalize())[..16].to_string()
}

pub fn verification_token(serial: &str, profile_hash: &str, count: usize) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serial.as_bytes());
    hasher.update([0]);
    hasher.update(profile_hash.as_bytes());
    hasher.update([0]);
    hasher.update(count.to_string().as_bytes());
    format!("{:x}", hasher.finalize())[..12].to_uppercase()
}
