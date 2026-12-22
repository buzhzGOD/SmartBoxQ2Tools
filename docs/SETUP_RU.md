# Безопасная настройка Smart Box Q2

Все команды ниже используют Rust-CLI `smartbox-q2`. Соберите его один раз из корня репозитория:

```powershell
cargo build --release -p smartbox-q2-cleaner
```

Далее `.\target\release\smartbox-q2.exe` можно вызывать напрямую или заменить на `cargo run -p smartbox-q2-cleaner --`.

## 1. Подготовка приставки

1. На Q2 включите режим разработчика и **USB debugging** или **Wireless debugging**.
2. Подключите приставку к ПК по USB либо выполните штатное pairing/`adb connect` с Android Platform Tools.
3. Подтвердите RSA-отпечаток компьютера на экране телевизора.
4. Установите [Android SDK Platform Tools](https://developer.android.com/tools/releases/platform-tools). При установке через Android Studio или Command-line Tools стандартный путь в Windows — `$env:LOCALAPPDATA\Android\Sdk`; в нём должен существовать `platform-tools\adb.exe`.

Проверка:

```powershell
.\target\release\smartbox-q2.exe doctor
.\target\release\smartbox-q2.exe devices
```

Если `adb` не добавлен в `PATH`, укажите его явно перед подкомандой:

```powershell
.\target\release\smartbox-q2.exe --adb-path "C:\Android\Sdk\platform-tools\adb.exe" devices
```

Если устройств несколько, всегда используйте точный `--serial`. Инструмент не выберет первое найденное устройство. Папку для диагностик и бэкапов можно переопределить флагом `--data-root DIR` или переменной окружения `SMARTBOX_Q2_DATA_ROOT`; по умолчанию используется `device-data/` в корне репозитория.

## 2. Диагностика — обязательный первый шаг

```powershell
.\target\release\smartbox-q2.exe diagnose --serial YOUR_SERIAL
```

Команда создаёт локальный JSON в `device-data\<device-key>\diagnostics\TIMESTAMP.json`: Android API, fingerprint, модель, текущий Home, кандидаты Home, активная клавиатура и состояния пакетов. Эти данные не отправляются в сеть.

Не применяйте готовый профиль от другой приставки: даже две Q2 могут иметь разные Android-версии и наборы системных пакетов.

## 3. Сборка и установка launcher

Launcher **Q2 Home** написан на Rust: Kotlin/Java-исходников и Gradle в проекте нет.

Нужны:

- Rust-таргеты: `rustup target add aarch64-linux-android armv7-linux-androideabi`;
- Android SDK: `platforms;android-35`, `build-tools;35.0.0`;
- Android NDK `27.2.12479018`;
- JDK 17+ (для `keytool`/`apksigner`);
- `cargo install cargo-apk --version 0.10.0 --locked`.

```powershell
$env:ANDROID_HOME = "C:\Android\Sdk"
$env:ANDROID_SDK_ROOT = "C:\Android\Sdk" # нужно cargo-apk 0.10.0
$env:ANDROID_NDK_HOME = "C:\Android\Sdk\ndk\27.2.12479018"
$env:JAVA_HOME = "C:\Program Files\Microsoft\jdk-17.0.21.21-hotspot"
cargo apk build -p smartbox-q2-launcher
```

Готовый debug APK: `target\debug\apk\SmartBoxQ2Home.apk`. Для release-сборки добавьте `--release` и задайте `CARGO_APK_RELEASE_KEYSTORE` и `CARGO_APK_RELEASE_KEYSTORE_PASSWORD` (свой keystore; не храните его в репозитории).

Проверочная установка не меняет Home:

```powershell
.\target\release\smartbox-q2.exe install-launcher --serial YOUR_SERIAL --apk .\target\debug\apk\SmartBoxQ2Home.apk --apply
```

Без `--apply` команда только проверяет путь к APK и наличие устройства. Откройте **Q2 Home** через обычный launcher. На Android 11+ приложение видит пакеты, объявляющие категории `LEANBACK_LAUNCHER` или `LAUNCHER`; прошивки могут дополнительно ограничивать видимость пакетов. Проверьте на приставке:

- навигацию D-pad и фокус плиток;
- запуск приложений по OK;
- добавление/удаление избранного удержанием OK и пункт «Сбросить избранное»;
- открытие плитки «Настройки Android»;
- меню по кнопке **Back** (пункты «Использовать как Home», «Открыть настройки Android», «Сбросить избранное», «Перезагрузить приставку»).

Лишь затем в меню Q2 Home выберите **«Использовать как Home»** и подтвердите системный диалог (на Android 10+ вызывается RoleManager, иначе открываются системные настройки Home).

Пункт «Перезагрузить приставку» не пытается выполнить скрытый OEM-сброс: обычное приложение на разных прошивках не имеет права на перезагрузку, поэтому Q2 Home показывает предупреждение и предлагает открыть настройки Android. Приложение не назначает Home скрытыми командами и не отключает заводской launcher. Для удалённой перезагрузки через авторизованный ПК:

```powershell
& "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe" -s YOUR_SERIAL reboot
```

## 4. Профиль и безопасное отключение

Скопируйте [шаблон](../profiles/templates/q2-profile.template.json) в `profiles/user/`, перенесите **точные** значения fingerprint/API/model из диагностики. В `packages` указывайте только вручную проверенные пользовательские приложения из `/data/app`.

```powershell
.\target\release\smartbox-q2.exe profile-validate .\profiles\user\my-q2.json
.\target\release\smartbox-q2.exe plan --serial YOUR_SERIAL --profile .\profiles\user\my-q2.json
```

`plan` печатает verification token. После проверки списка передайте token дословно:

```powershell
.\target\release\smartbox-q2.exe apply --serial YOUR_SERIAL --profile .\profiles\user\my-q2.json --apply --token TOKEN_FROM_PLAN
```

До первой операции создаётся бэкап в `device-data\<device-key>\backups\TIMESTAMP\manifest.json`. Если отключение пакета или health check завершается ошибкой, инструмент пытается автоматически включить все пакеты, изменённые в текущем запуске; при частичном сбое отката он укажет пакеты, которые нужно восстановить командой `restore`. Блокируются системные/vendor-пакеты, Settings, SystemUI, установщик приложений, Home-обработчики, активная клавиатура и всё вне `/data/app`.

## 5. Восстановление

Если после применения что-то работает неправильно, не отключайте новые пакеты. Укажите путь к папке бэкапа из вывода:

```powershell
.\target\release\smartbox-q2.exe restore --serial YOUR_SERIAL --backup .\device-data\<device-key>\backups\TIMESTAMP
```

Проверьте список и token, затем повторите с `--apply --token TOKEN_FROM_PLAN`. Cleaner строго проверяет структуру бэкапа до обращения к ADB, а после каждого подтверждённо включённого пакета атомарно сохраняет прогресс. Если соединение или включение следующего пакета завершится ошибкой, исправьте проблему и снова выполните `restore`: новый список и token будут содержать только ещё не восстановленные пакеты.

Если Home недоступен, подключите ADB и сначала запустите системный выбор Home:

```powershell
.\target\release\smartbox-q2.exe open-home-selector --serial YOUR_SERIAL
```

После обслуживания отключите отладку на Q2 и отзовите авторизованные компьютеры в настройках разработчика.
