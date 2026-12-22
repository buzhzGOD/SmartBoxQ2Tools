use regex::Regex;
use std::sync::LazyLock;

use crate::error::{CleanerError, Result};

pub const EXACT_PROTECTED_PACKAGES: &[&str] = &[
    "android",
    "com.android.systemui",
    "com.android.settings",
    "com.android.permissioncontroller",
    "com.google.android.permissioncontroller",
    "com.android.packageinstaller",
    "com.google.android.packageinstaller",
    "com.android.shell",
    "com.android.adb",
    "com.google.android.gms",
    "com.android.vending",
    "com.google.android.gsf",
];

const PROTECTED_NAME_PATTERNS: &[&str] = &[
    r"(?:^|[._-])(settings|systemui|permissioncontroller|packageinstaller)(?:$|[._-])",
    r"(?:^|[._-])(setupwizard|provision|inputmethod|ime|bluetooth|wifi|network)(?:$|[._-])",
    r"(?:^|[._-])(deviceadmin|devicepolicy|managedprovisioning|ota|updater)(?:$|[._-])",
];

pub static PACKAGE_NAME_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+$").expect("корректный regex")
});

static PROTECTED_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    PROTECTED_NAME_PATTERNS
        .iter()
        .map(|pattern| Regex::new(&format!("(?i){pattern}")).expect("корректный regex"))
        .collect()
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFact {
    pub name: String,
    pub apk_path: Option<String>,
    pub is_home_handler: bool,
    pub is_current_home: bool,
    pub is_active_ime: bool,
    pub enabled: bool,
}

pub fn protection_reason(fact: &PackageFact) -> Option<&'static str> {
    let name = fact.name.as_str();
    if EXACT_PROTECTED_PACKAGES.contains(&name) {
        return Some("пакет относится к обязательному системному компоненту");
    }
    if fact.is_current_home {
        return Some("пакет является текущим обработчиком Home");
    }
    if fact.is_home_handler {
        return Some("пакет зарегистрирован как резервный обработчик Home");
    }
    if fact.is_active_ime {
        return Some("пакет является активной экранной клавиатурой");
    }
    if !fact
        .apk_path
        .as_deref()
        .is_some_and(|path| path.starts_with("/data/app/"))
    {
        return Some("MVP разрешает отключать только вручную проверенные пользовательские приложения из /data/app");
    }
    if PROTECTED_PATTERNS
        .iter()
        .any(|pattern| pattern.is_match(name))
    {
        return Some("имя пакета похоже на защищённую системную роль");
    }
    None
}

pub fn assert_safe_target(fact: &PackageFact) -> Result<()> {
    if let Some(reason) = protection_reason(fact) {
        return Err(CleanerError::policy(format!("{}: {reason}", fact.name)));
    }
    if !fact.enabled {
        return Err(CleanerError::policy(format!(
            "{}: пакет уже отключён или имеет неизвестное состояние",
            fact.name
        )));
    }
    Ok(())
}
