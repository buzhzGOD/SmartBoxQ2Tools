use std::env;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{CleanerError, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub args: Vec<String>,
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    pub state: String,
    pub fields: Vec<(String, String)>,
}

impl Device {
    pub fn field(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }
}

/// Абстракция над ADB, чтобы workflow можно было проверять без реального устройства.
pub trait AdbOps {
    fn execute(&self, args: &[String], check: bool) -> Result<CommandResult>;

    fn version(&self) -> Result<String> {
        Ok(self.execute(&["version".to_string()], true)?.stdout)
    }

    fn devices(&self) -> Result<Vec<Device>> {
        let output = self
            .execute(&["devices".to_string(), "-l".to_string()], true)?
            .stdout;
        let mut devices = Vec::new();
        for line in output.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 2 {
                continue;
            }
            let extras = fields[2..]
                .iter()
                .filter_map(|field| field.split_once(':'))
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            devices.push(Device {
                serial: fields[0].to_string(),
                state: fields[1].to_string(),
                fields: extras,
            });
        }
        Ok(devices)
    }

    fn require_device(&self, serial: &str) -> Result<()> {
        let devices = self.devices()?;
        let Some(device) = devices.iter().find(|item| item.serial == serial) else {
            return Err(CleanerError::adb(format!(
                "Устройство '{serial}' не найдено. Используйте команду devices."
            )));
        };
        if device.state != "device" {
            return Err(CleanerError::adb(format!(
                "Устройство '{serial}' имеет состояние '{}'; подтвердите RSA-ключ и восстановите подключение перед изменениями.",
                device.state
            )));
        }
        Ok(())
    }

    fn serial_run(&self, serial: &str, args: &[String], check: bool) -> Result<CommandResult> {
        let mut command = Vec::with_capacity(args.len() + 2);
        command.push("-s".to_string());
        command.push(serial.to_string());
        command.extend(args.iter().cloned());
        self.execute(&command, check)
    }

    fn shell(&self, serial: &str, args: &[&str], check: bool) -> Result<CommandResult> {
        let mut command = Vec::with_capacity(args.len() + 1);
        command.push("shell".to_string());
        command.extend(args.iter().map(|arg| arg.to_string()));
        self.serial_run(serial, &command, check)
    }

    fn install(&self, serial: &str, apk: &Path) -> Result<CommandResult> {
        let args = vec![
            "install".to_string(),
            "-r".to_string(),
            apk.to_string_lossy().into_owned(),
        ];
        self.serial_run(serial, &args, true)
    }
}

#[derive(Debug, Clone)]
pub struct AdbClient {
    executable: PathBuf,
    timeout: Duration,
}

impl AdbClient {
    pub fn new(executable: Option<&Path>) -> Result<Self> {
        let resolved = match executable {
            Some(path) => {
                if !path.is_file() {
                    return Err(CleanerError::adb(format!(
                        "Указанный --adb-path не существует или не является файлом: {}",
                        path.display()
                    )));
                }
                path.to_path_buf()
            }
            None => find_in_path("adb").ok_or_else(|| {
                CleanerError::adb(
                    "adb не найден. Установите Android SDK Platform Tools и добавьте adb в PATH, либо передайте --adb-path.",
                )
            })?,
        };
        Ok(Self {
            executable: resolved,
            timeout: Duration::from_secs(20),
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let pathext: Vec<String> = env::var_os("PATHEXT")
        .map(|value| {
            value
                .to_string_lossy()
                .split(';')
                .filter(|ext| !ext.is_empty())
                .map(|ext| ext.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_else(|| vec![".exe".into(), ".cmd".into(), ".bat".into()]);

    for dir in env::split_paths(&env::var_os("PATH")?) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        for ext in &pathext {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

impl AdbOps for AdbClient {
    fn execute(&self, args: &[String], check: bool) -> Result<CommandResult> {
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command.spawn().map_err(|error| {
            CleanerError::adb(format!(
                "Не удалось запустить {}: {error}",
                self.executable.display()
            ))
        })?;

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_reader = thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            if let Some(pipe) = stdout_pipe.as_mut() {
                pipe.read_to_end(&mut bytes)?;
            }
            Ok(bytes)
        });
        let stderr_reader = thread::spawn(move || -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            if let Some(pipe) = stderr_pipe.as_mut() {
                pipe.read_to_end(&mut bytes)?;
            }
            Ok(bytes)
        });

        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if started.elapsed() >= self.timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_reader.join();
                        let _ = stderr_reader.join();
                        let command = joined_command(&self.executable, args);
                        return Err(CleanerError::adb(format!(
                            "ADB-команда превысила лимит {} с: {command}",
                            self.timeout.as_secs()
                        )));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(CleanerError::adb(format!("Ошибка ожидания ADB: {error}")));
                }
            }
        };

        let stdout_bytes = stdout_reader
            .join()
            .map_err(|_| CleanerError::adb("Ошибка чтения stdout ADB"))?
            .map_err(|error| CleanerError::adb(format!("Ошибка чтения stdout ADB: {error}")))?;
        let stderr_bytes = stderr_reader
            .join()
            .map_err(|_| CleanerError::adb("Ошибка чтения stderr ADB"))?
            .map_err(|error| CleanerError::adb(format!("Ошибка чтения stderr ADB: {error}")))?;
        let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

        let result = CommandResult {
            args: args.to_vec(),
            returncode: status.code().unwrap_or(-1),
            stdout,
            stderr,
        };

        if check && result.returncode != 0 {
            let detail = if !result.stderr.is_empty() {
                result.stderr.clone()
            } else if !result.stdout.is_empty() {
                result.stdout.clone()
            } else {
                "без дополнительного вывода".to_string()
            };
            return Err(CleanerError::adb(format!(
                "ADB-команда завершилась с кодом {}: {detail}",
                result.returncode
            )));
        }
        Ok(result)
    }
}

fn joined_command(executable: &Path, args: &[String]) -> String {
    let parts = std::iter::once(executable.as_os_str())
        .chain(args.iter().map(OsStr::new))
        .map(|part| part.to_string_lossy().into_owned());
    parts.collect::<Vec<_>>().join(" ")
}
