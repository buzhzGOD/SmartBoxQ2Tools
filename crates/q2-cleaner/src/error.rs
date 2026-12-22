use std::fmt;

/// Ожидаемые ошибки CLI. Все они печатаются как `ОШИБКА: ...` и дают код выхода 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanerError {
    Adb(String),
    Data(String),
    Policy(String),
}

impl CleanerError {
    pub fn adb(message: impl Into<String>) -> Self {
        Self::Adb(message.into())
    }

    pub fn data(message: impl Into<String>) -> Self {
        Self::Data(message.into())
    }

    pub fn policy(message: impl Into<String>) -> Self {
        Self::Policy(message.into())
    }
}

impl fmt::Display for CleanerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Adb(message) | Self::Data(message) | Self::Policy(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for CleanerError {}

pub type Result<T> = std::result::Result<T, CleanerError>;
