use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use smartbox_q2_cleaner::workflow;

#[derive(Debug, Parser)]
#[command(
    name = "smartbox-q2",
    version,
    about = "Безопасный ADB cleaner и профили для Smart Box Q2"
)]
struct Cli {
    /// Путь к adb.exe
    #[arg(long, global = true, value_name = "PATH")]
    adb_path: Option<PathBuf>,

    /// Папка локальных диагностик и бэкапов
    #[arg(long, global = true, value_name = "DIR")]
    data_root: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Показать версию ADB
    Doctor,
    /// Перечислить подключённые устройства
    Devices,
    /// Собрать диагностику устройства в JSON
    Diagnose {
        #[arg(long)]
        serial: String,
    },
    /// Проверить профиль без подключения к устройству
    ProfileValidate { profile: PathBuf },
    /// Показать dry-run план и verification token
    Plan {
        #[arg(long)]
        serial: String,
        #[arg(long)]
        profile: PathBuf,
    },
    /// Выполнить план после подтверждения token
    Apply {
        #[arg(long)]
        serial: String,
        #[arg(long)]
        profile: PathBuf,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        token: Option<String>,
    },
    /// Восстановить изменённые пакеты из бэкапа
    Restore {
        #[arg(long)]
        serial: String,
        #[arg(long)]
        backup: PathBuf,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        token: Option<String>,
    },
    /// Установить APK лаунчера, не меняя Home
    InstallLauncher {
        #[arg(long)]
        serial: String,
        #[arg(long)]
        apk: PathBuf,
        #[arg(long)]
        apply: bool,
    },
    /// Открыть системный выбор Home
    OpenHomeSelector {
        #[arg(long)]
        serial: String,
    },
}

fn default_data_root() -> PathBuf {
    if let Some(path) = std::env::var_os("SMARTBOX_Q2_DATA_ROOT") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1) {
            if ancestor.join("device-data").is_dir() {
                return ancestor.join("device-data");
            }
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("device-data")
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let adb_path = cli.adb_path.as_deref();
    let data_root = cli.data_root.unwrap_or_else(default_data_root);
    let result = match &cli.command {
        Commands::Doctor => workflow::cmd_doctor(adb_path),
        Commands::Devices => workflow::cmd_devices(adb_path),
        Commands::Diagnose { serial } => workflow::cmd_diagnose(adb_path, serial, &data_root),
        Commands::ProfileValidate { profile } => workflow::cmd_validate_profile(profile),
        Commands::Plan { serial, profile } => workflow::cmd_plan(adb_path, serial, profile),
        Commands::Apply {
            serial,
            profile,
            apply,
            token,
        } => workflow::cmd_apply(
            adb_path,
            serial,
            profile,
            &data_root,
            *apply,
            token.as_deref(),
        ),
        Commands::Restore {
            serial,
            backup,
            apply,
            token,
        } => workflow::cmd_restore(adb_path, serial, backup, *apply, token.as_deref()),
        Commands::InstallLauncher { serial, apk, apply } => {
            workflow::cmd_install_launcher(adb_path, serial, apk, *apply)
        }
        Commands::OpenHomeSelector { serial } => workflow::cmd_open_home_selector(adb_path, serial),
    };
    match result {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            eprintln!("ОШИБКА: {error}");
            ExitCode::from(2)
        }
    }
}
