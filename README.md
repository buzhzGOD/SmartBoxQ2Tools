# SmartBoxQ2Tools

Инструменты для Android TV-приставки Smart Box Q2, полностью написанные на Rust:

- `crates/q2-cleaner/` — CLI `smartbox-q2`: диагностика ADB, проверка профилей, планирование, обратимое отключение пакетов и восстановление;
- `launcher/` — нативный Android TV Home launcher **Q2 Home** на Rust (`android-activity` + `eframe`/`egui`, JNI без Kotlin/Java и Gradle);
- `profiles/` — шаблон профиля и пользовательские профили;
- `shared/schemas/` — JSON-схема профиля v1;
- `docs/` — инструкция по безопасной установке и восстановлению.

## Границы безопасности

Инструмент не требует root, не удаляет APK, данные приложений или прошивку. По умолчанию CLI только читает состояние устройства. Изменения возможны лишь после явного профиля, dry-run, резервной копии, `--apply` и verification token. Отключаются только вручную проверенные пользовательские пакеты из `/data/app`; системные и vendor-пакеты, обработчики Home, активная клавиатура, Settings, SystemUI и компоненты установки заблокированы. Ошибка health check запускает автоматический откат изменённых в текущем запуске пакетов.

> «Smart Box Q2» не определяет конкретную прошивку. Сначала выполните `diagnose`; не применяйте профиль с другого устройства.

## Быстрый старт

Нужны [Rust](https://rustup.rs/) и [Android SDK Platform Tools](https://developer.android.com/tools/releases/platform-tools) (`adb`). Python и JDK для CLI не требуются.

```powershell
cargo build --release -p smartbox-q2-cleaner
.\target\release\smartbox-q2.exe doctor
.\target\release\smartbox-q2.exe devices
.\target\release\smartbox-q2.exe diagnose --serial YOUR_SERIAL
```

Или без отдельной сборки: `cargo run -p smartbox-q2-cleaner -- doctor`.

Если `adb` не в `PATH`, передайте `--adb-path` перед подкомандой:

```powershell
.\target\release\smartbox-q2.exe --adb-path "C:\Android\Sdk\platform-tools\adb.exe" devices
```

Подробный безопасный порядок действий — в [docs/SETUP_RU.md](docs/SETUP_RU.md).

## Сборка Android launcher

Нужны Rust-таргеты Android, Android SDK (API 35, build-tools 35.0.0), NDK `27.2.12479018` и `cargo-apk` 0.10.0:

```powershell
rustup target add aarch64-linux-android armv7-linux-androideabi
cargo install cargo-apk --version 0.10.0 --locked

$env:ANDROID_HOME = "C:\Android\Sdk"
$env:ANDROID_SDK_ROOT = "C:\Android\Sdk" # нужно cargo-apk 0.10.0
$env:ANDROID_NDK_HOME = "C:\Android\Sdk\ndk\27.2.12479018"
$env:JAVA_HOME = "C:\Program Files\Microsoft\jdk-17.0.21.21-hotspot"

# Debug APK (подписывается автоматически debug-ключом)
cargo apk build -p smartbox-q2-launcher
# Release APK: укажите собственный keystore через переменные окружения
$env:CARGO_APK_RELEASE_KEYSTORE = "C:\path\to\release.keystore"
$env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD = "password"
cargo apk build -p smartbox-q2-launcher --release
```

APK содержит `lib/arm64-v8a/libmain.so` и `lib/armeabi-v7a/libmain.so`; готовый файл — `target\debug\apk\SmartBoxQ2Home.apk` или `target\release\apk\SmartBoxQ2Home.apk`.

## Проверка

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p smartbox-q2-cleaner
```

CI (`.github/workflows/ci.yml`) выполняет форматирование, clippy, тесты CLI на Linux и Windows, а также собирает debug APK launcher.

Работа launcher на реальной приставке требует отдельной аппаратной проверки: D-pad, избранное (удержание OK), меню (Back), запуск приложений, настройки Android и системный выбор Home.
