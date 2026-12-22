//! Прямые JNI-вызовы Android API из Rust. Java/Kotlin-кода в приложении нет:
//! PackageManager, Intent, SharedPreferences, Toast и RoleManager вызываются через JNI.

use std::collections::BTreeMap;

use android_activity::AndroidApp;
use jni::objects::{JObject, JString, JValue};
use jni::sys::{jint, jobject};
use jni::{JNIEnv, JavaVM};

const SELF_PACKAGE: &str = "local.smartboxq2.launcher";
const ICON_SIZE: usize = 96;
const FLAG_ACTIVITY_NEW_TASK: jint = 0x1000_0000;
const FLAG_ACTIVITY_RESET_TASK_IF_NEEDED: jint = 0x0020_0000;

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub package: String,
    pub label: String,
    pub activity: String,
    pub icon: Option<Vec<u8>>,
}

pub struct AndroidApi {
    app: AndroidApp,
}

impl AndroidApi {
    pub fn new(app: AndroidApp) -> Self {
        Self { app }
    }

    fn vm(&self) -> JavaVM {
        // SAFETY: `AndroidApp` хранит валидный указатель на JavaVM на всё время жизни приложения.
        unsafe { JavaVM::from_raw(self.app.vm_as_ptr().cast()).expect("valid JavaVM") }
    }

    // SAFETY: activity — валидная глобальная JNI-ссылка, принадлежащая `AndroidApp`.
    fn activity<'a>(&self) -> JObject<'a> {
        unsafe { JObject::from_raw(self.app.activity_as_ptr() as jobject) }
    }

    pub fn list_apps(&self) -> Vec<AppEntry> {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return Vec::new();
        };
        let activity = self.activity();
        // Локальные JNI-ссылки в нативном потоке не освобождаются автоматически:
        // ограничиваем кадр, иначе таблица ссылок переполняется на большом списке приложений.
        env.with_local_frame(64, |env| fetch_apps(env, &activity))
            .unwrap_or_default()
    }

    pub fn load_favorites(&self) -> Vec<String> {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return Vec::new();
        };
        let activity = self.activity();
        let result = env.with_local_frame(16, |env| -> jni::errors::Result<String> {
            let name = env.new_string("launcher")?;
            let prefs = env
                .call_method(
                    &activity,
                    "getSharedPreferences",
                    "(Ljava/lang/String;I)Landroid/content/SharedPreferences;",
                    &[JValue::Object(&name), JValue::Int(0)],
                )?
                .l()?;
            let key = env.new_string("favorites")?;
            let default = env.new_string("")?;
            let value = env
                .call_method(
                    &prefs,
                    "getString",
                    "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&key), JValue::Object(&default)],
                )?
                .l()?;
            if value.is_null() {
                return Ok(String::new());
            }
            let value = JString::from(value);
            let text = env.get_string(&value)?;
            Ok(text.into())
        });
        match result {
            Ok(text) => text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn save_favorites(&self, favorites: &[String]) {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return;
        };
        let activity = self.activity();
        let _ = env.with_local_frame(16, |env| -> jni::errors::Result<()> {
            let name = env.new_string("launcher")?;
            let prefs = env
                .call_method(
                    &activity,
                    "getSharedPreferences",
                    "(Ljava/lang/String;I)Landroid/content/SharedPreferences;",
                    &[JValue::Object(&name), JValue::Int(0)],
                )?
                .l()?;
            let editor = env
                .call_method(
                    &prefs,
                    "edit",
                    "()Landroid/content/SharedPreferences$Editor;",
                    &[],
                )?
                .l()?;
            let key = env.new_string("favorites")?;
            let value = env.new_string(favorites.join("\n"))?;
            env.call_method(
                &editor,
                "putString",
                "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/SharedPreferences$Editor;",
                &[JValue::Object(&key), JValue::Object(&value)],
            )?;
            env.call_method(&editor, "apply", "()V", &[])?;
            Ok(())
        });
    }

    pub fn launch_app(&self, package: &str, activity_class: &str) -> bool {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return false;
        };
        let activity = self.activity();
        env.with_local_frame(16, |env| -> jni::errors::Result<()> {
            let intent = env.new_object("android/content/Intent", "()V", &[])?;
            let package_string = env.new_string(package)?;
            let class_string = env.new_string(activity_class)?;
            env.call_method(
                &intent,
                "setClassName",
                "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
                &[
                    JValue::Object(&package_string),
                    JValue::Object(&class_string),
                ],
            )?;
            env.call_method(
                &intent,
                "addFlags",
                "(I)Landroid/content/Intent;",
                &[JValue::Int(
                    FLAG_ACTIVITY_NEW_TASK | FLAG_ACTIVITY_RESET_TASK_IF_NEEDED,
                )],
            )?;
            env.call_method(
                &activity,
                "startActivity",
                "(Landroid/content/Intent;)V",
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })
        .is_ok()
    }

    fn start_action(&self, action: &str) -> bool {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return false;
        };
        let activity = self.activity();
        env.with_local_frame(16, |env| -> jni::errors::Result<()> {
            let action_string = env.new_string(action)?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&action_string)],
            )?;
            env.call_method(
                &intent,
                "addFlags",
                "(I)Landroid/content/Intent;",
                &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
            )?;
            env.call_method(
                &activity,
                "startActivity",
                "(Landroid/content/Intent;)V",
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })
        .is_ok()
    }

    pub fn open_settings(&self) -> bool {
        self.start_action("android.settings.SETTINGS")
    }

    pub fn open_home_settings(&self) -> bool {
        self.start_action("android.settings.HOME_SETTINGS")
    }

    /// Пытается открыть системный запрос роли HOME (Android 10+), иначе — настройки Home.
    pub fn request_home_role(&self) -> bool {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return false;
        };
        let activity = self.activity();
        let opened = env
            .with_local_frame(16, |env| -> jni::errors::Result<()> {
                let service = env.new_string("role")?;
                let manager = env
                    .call_method(
                        &activity,
                        "getSystemService",
                        "(Ljava/lang/String;)Ljava/lang/Object;",
                        &[JValue::Object(&service)],
                    )?
                    .l()?;
                if manager.is_null() {
                    return Err(jni::errors::Error::NullPtr("RoleManager"));
                }
                let home_role = env.new_string("android.app.role.HOME")?;
                let available = env
                    .call_method(
                        &manager,
                        "isRoleAvailable",
                        "(Ljava/lang/String;)Z",
                        &[JValue::Object(&home_role)],
                    )?
                    .z()?;
                if !available {
                    return Err(jni::errors::Error::NullPtr("role unavailable"));
                }
                let request = env
                    .call_method(
                        &manager,
                        "createRequestRoleIntent",
                        "(Ljava/lang/String;)Landroid/content/Intent;",
                        &[JValue::Object(&home_role)],
                    )?
                    .l()?;
                if request.is_null() {
                    return Err(jni::errors::Error::NullPtr("role intent"));
                }
                env.call_method(
                    &activity,
                    "startActivity",
                    "(Landroid/content/Intent;)V",
                    &[JValue::Object(&request)],
                )?;
                Ok(())
            })
            .is_ok();
        opened || self.open_home_settings()
    }

    #[allow(dead_code)]
    pub fn toast(&self, message: &str) {
        let vm = self.vm();
        let Ok(mut env) = vm.attach_current_thread() else {
            return;
        };
        let activity = self.activity();
        let _ = env.with_local_frame(16, |env| -> jni::errors::Result<()> {
            let text = env.new_string(message)?;
            let toast = env
                .call_static_method(
                    "android/widget/Toast",
                    "makeText",
                    "(Landroid/content/Context;Ljava/lang/CharSequence;I)Landroid/widget/Toast;",
                    &[
                        JValue::Object(&activity),
                        JValue::Object(&text),
                        JValue::Int(0),
                    ],
                )?
                .l()?;
            env.call_method(&toast, "show", "()V", &[])?;
            Ok(())
        });
    }
}

fn jstring_to_rust(env: &mut JNIEnv<'_>, object: &JObject<'_>) -> Option<String> {
    if object.is_null() {
        return None;
    }
    let string = <&JString>::from(object);
    env.get_string(&string).ok().map(Into::into)
}

fn fetch_apps(env: &mut JNIEnv<'_>, activity: &JObject<'_>) -> jni::errors::Result<Vec<AppEntry>> {
    let package_manager = env
        .call_method(
            activity,
            "getPackageManager",
            "()Landroid/content/pm/PackageManager;",
            &[],
        )?
        .l()?;

    let mut apps: BTreeMap<String, AppEntry> = BTreeMap::new();
    for category in [
        "android.intent.category.LEANBACK_LAUNCHER",
        "android.intent.category.LAUNCHER",
    ] {
        let action = env.new_string("android.intent.action.MAIN")?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;)V",
            &[JValue::Object(&action)],
        )?;
        let category_string = env.new_string(category)?;
        env.call_method(
            &intent,
            "addCategory",
            "(Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&category_string)],
        )?;
        let list = env
            .call_method(
                &package_manager,
                "queryIntentActivities",
                "(Landroid/content/Intent;I)Ljava/util/List;",
                &[JValue::Object(&intent), JValue::Int(0)],
            )?
            .l()?;
        let size = env.call_method(&list, "size", "()I", &[])?.i()?;
        for index in 0..size {
            let entry =
                env.with_local_frame(64, |env| -> jni::errors::Result<Option<AppEntry>> {
                    let resolve = env
                        .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(index)])?
                        .l()?;
                    if resolve.is_null() {
                        return Ok(None);
                    }
                    let activity_info = env
                        .get_field(
                            &resolve,
                            "activityInfo",
                            "Landroid/content/pm/ActivityInfo;",
                        )?
                        .l()?;
                    if activity_info.is_null() {
                        return Ok(None);
                    }
                    let package = match env
                        .get_field(&activity_info, "packageName", "Ljava/lang/String;")?
                        .l()
                        .ok()
                        .and_then(|value| jstring_to_rust(env, &value))
                    {
                        Some(package) if package != SELF_PACKAGE => package,
                        _ => return Ok(None),
                    };
                    if apps.contains_key(&package) {
                        return Ok(None);
                    }
                    let class_name = env
                        .get_field(&activity_info, "name", "Ljava/lang/String;")?
                        .l()
                        .ok()
                        .and_then(|value| jstring_to_rust(env, &value))
                        .unwrap_or_default();
                    let label = env
                        .call_method(
                            &resolve,
                            "loadLabel",
                            "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;",
                            &[JValue::Object(&package_manager)],
                        )
                        .ok()
                        .and_then(|value| value.l().ok())
                        .and_then(|label| {
                            env.call_method(&label, "toString", "()Ljava/lang/String;", &[])
                                .ok()
                                .and_then(|value| value.l().ok())
                                .and_then(|value| jstring_to_rust(env, &value))
                        })
                        .filter(|label| !label.trim().is_empty())
                        .unwrap_or_else(|| package.clone());
                    let drawable = env
                    .call_method(
                        &resolve,
                        "loadIcon",
                        "(Landroid/content/pm/PackageManager;)Landroid/graphics/drawable/Drawable;",
                        &[JValue::Object(&package_manager)],
                    )
                    .ok()
                    .and_then(|value| value.l().ok());
                    let icon = drawable.and_then(|drawable| load_icon(env, &drawable, ICON_SIZE));
                    Ok(Some(AppEntry {
                        package,
                        label,
                        activity: class_name,
                        icon,
                    }))
                })?;
            if let Some(entry) = entry {
                apps.insert(entry.package.clone(), entry);
            }
        }
    }

    let mut result: Vec<AppEntry> = apps.into_values().collect();
    result.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
    Ok(result)
}

fn load_icon<'a>(env: &mut JNIEnv<'a>, drawable: &JObject<'a>, size: usize) -> Option<Vec<u8>> {
    if drawable.is_null() {
        return None;
    }
    let size_i = jint::try_from(size).ok()?;
    let bitmap_class = env.find_class("android/graphics/Bitmap").ok()?;
    let config_class = env.find_class("android/graphics/Bitmap$Config").ok()?;
    let config = env
        .get_static_field(
            &config_class,
            "ARGB_8888",
            "Landroid/graphics/Bitmap$Config;",
        )
        .ok()?
        .l()
        .ok()?;
    let bitmap = env
        .call_static_method(
            &bitmap_class,
            "createBitmap",
            "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;",
            &[
                JValue::Int(size_i),
                JValue::Int(size_i),
                JValue::Object(&config),
            ],
        )
        .ok()?
        .l()
        .ok()?;
    if bitmap.is_null() {
        return None;
    }
    let canvas_class = env.find_class("android/graphics/Canvas").ok()?;
    let canvas = env
        .new_object(
            &canvas_class,
            "(Landroid/graphics/Bitmap;)V",
            &[JValue::Object(&bitmap)],
        )
        .ok()?;
    env.call_method(
        drawable,
        "setBounds",
        "(IIII)V",
        &[
            JValue::Int(0),
            JValue::Int(0),
            JValue::Int(size_i),
            JValue::Int(size_i),
        ],
    )
    .ok()?;
    env.call_method(
        drawable,
        "draw",
        "(Landroid/graphics/Canvas;)V",
        &[JValue::Object(&canvas)],
    )
    .ok()?;

    let pixel_count = i32::try_from(size.checked_mul(size)?).ok()?;
    let pixels = env.new_int_array(pixel_count).ok()?;
    env.call_method(
        &bitmap,
        "getPixels",
        "([IIIIIII)V",
        &[
            JValue::Object(&pixels),
            JValue::Int(0),
            JValue::Int(size_i),
            JValue::Int(0),
            JValue::Int(0),
            JValue::Int(size_i),
            JValue::Int(size_i),
        ],
    )
    .ok()?;
    let mut buffer = vec![0_i32; usize::try_from(pixel_count).ok()?];
    env.get_int_array_region(&pixels, 0, &mut buffer).ok()?;
    let mut rgba = Vec::with_capacity(buffer.len() * 4);
    for pixel in buffer {
        let value = pixel as u32;
        rgba.push(((value >> 16) & 0xff) as u8);
        rgba.push(((value >> 8) & 0xff) as u8);
        rgba.push((value & 0xff) as u8);
        rgba.push(((value >> 24) & 0xff) as u8);
    }
    Some(rgba)
}
