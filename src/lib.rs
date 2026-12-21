//! Launcher minimalis: grid 5x8, ikon 48 px, latar hitam, tanpa kode Java.
use android_activity::input::{InputEvent, Keycode, MotionAction};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use jni::objects::{JIntArray, JObject, JString, JValue};
use jni::{errors::Result, JNIEnv, JavaVM};
use ndk::hardware_buffer_format::HardwareBufferFormat;
use std::time::{Duration, Instant};

const COLS: usize = 5;
const ROWS: usize = 8;
const ICON: usize = 48; // ukuran ikon dalam piksel
const BLACK: u32 = 0xFF00_0000;
const TAP_SLOP: f32 = 16.0;

struct Item {
    label: String,
    package: String,
    class: String,
    pixels: Vec<u32>, // ICON x ICON, sekitar 9 KB per aplikasi
}

#[derive(Default)]
struct State {
    items: Vec<Item>,
    scroll: f32,
    velocity: f32, // piksel per detik
    down: (f32, f32),
    last_y: f32,
    last_time: i64,
    touching: bool,
    dragging: bool,
}

/// Area tampil: (kiri, atas, lebar, tinggi)
fn area(app: &AndroidApp) -> (i32, i32, i32, i32) {
    let r = app.content_rect();
    if r.right > r.left && r.bottom > r.top {
        return (r.left, r.top, r.right - r.left, r.bottom - r.top);
    }
    match app.native_window() {
        Some(w) => (0, 0, w.width(), w.height()),
        None => (0, 0, 0, 0),
    }
}

fn max_scroll(count: usize, height: i32) -> f32 {
    let rows = (count + COLS - 1) / COLS;
    (rows as f32 * (height / ROWS as i32) as f32 - height as f32).max(0.0)
}

fn java_string(env: &mut JNIEnv, obj: JObject) -> Result<String> {
    let s = JString::from(obj);
    let out = env.get_string(&s)?.into();
    Ok(out)
}

fn launcher_intent<'a>(env: &mut JNIEnv<'a>) -> Result<JObject<'a>> {
    let action = env.new_string("android.intent.action.MAIN")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;)V",
        &[JValue::Object(&action)],
    )?;
    let category = env.new_string("android.intent.category.LAUNCHER")?;
    env.call_method(
        &intent,
        "addCategory",
        "(Ljava/lang/String;)Landroid/content/Intent;",
        &[JValue::Object(&category)],
    )?;
    Ok(intent)
}

/// Gambar Drawable ke bitmap 48x48 lalu salin pikselnya.
fn render_icon(env: &mut JNIEnv, drawable: &JObject) -> Result<Vec<u32>> {
    let size = ICON as i32;
    let config = env
        .get_static_field(
            "android/graphics/Bitmap$Config",
            "ARGB_8888",
            "Landroid/graphics/Bitmap$Config;",
        )?
        .l()?;
    let bitmap = env
        .call_static_method(
            "android/graphics/Bitmap",
            "createBitmap",
            "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;",
            &[JValue::Int(size), JValue::Int(size), JValue::Object(&config)],
        )?
        .l()?;
    let canvas = env.new_object(
        "android/graphics/Canvas",
        "(Landroid/graphics/Bitmap;)V",
        &[JValue::Object(&bitmap)],
    )?;
    env.call_method(
        drawable,
        "setBounds",
        "(IIII)V",
        &[JValue::Int(0), JValue::Int(0), JValue::Int(size), JValue::Int(size)],
    )?;
    env.call_method(
        drawable,
        "draw",
        "(Landroid/graphics/Canvas;)V",
        &[JValue::Object(&canvas)],
    )?;

    let array: JIntArray = env.new_int_array(size * size)?;
    env.call_method(
        &bitmap,
        "getPixels",
        "([IIIIIII)V",
        &[
            JValue::Object(&array),
            JValue::Int(0),
            JValue::Int(size),
            JValue::Int(0),
            JValue::Int(0),
            JValue::Int(size),
            JValue::Int(size),
        ],
    )?;
    let mut raw = vec![0i32; ICON * ICON];
    env.get_int_array_region(&array, 0, &mut raw)?;
    env.call_method(&bitmap, "recycle", "()V", &[])?;

    // ARGB -> RGBA, dicampur dengan latar hitam
    Ok(raw
        .into_iter()
        .map(|p| {
            let p = p as u32;
            let a = p >> 24;
            let mix = |shift: u32| ((p >> shift) & 0xFF) * a / 255;
            BLACK | (mix(0) << 16) | (mix(8) << 8) | mix(16)
        })
        .collect())
}

/// Muat daftar aplikasi. Ikon yang sudah ada dipakai ulang.
fn load_apps(env: &mut JNIEnv, activity: &JObject, old: &mut Vec<Item>) -> Result<Vec<Item>> {
    env.with_local_frame(16, |env| -> Result<Vec<Item>> {
        let pm = env
            .call_method(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?
            .l()?;
        let own = env
            .call_method(activity, "getPackageName", "()Ljava/lang/String;", &[])?
            .l()?;
        let own = java_string(env, own)?;
        let intent = launcher_intent(env)?;
        let list = env
            .call_method(
                &pm,
                "queryIntentActivities",
                "(Landroid/content/Intent;I)Ljava/util/List;",
                &[JValue::Object(&intent), JValue::Int(0)],
            )?
            .l()?;
        let count = env.call_method(&list, "size", "()I", &[])?.i()?;
        let mut items = Vec::with_capacity(count as usize);

        for i in 0..count {
            let item = env.with_local_frame(32, |env| -> Result<Option<Item>> {
                let info = env
                    .call_method(&list, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?
                    .l()?;
                let ai = env
                    .get_field(&info, "activityInfo", "Landroid/content/pm/ActivityInfo;")?
                    .l()?;
                let package = env.get_field(&ai, "packageName", "Ljava/lang/String;")?.l()?;
                let package = java_string(env, package)?;
                if package == own {
                    return Ok(None);
                }
                let class = env.get_field(&ai, "name", "Ljava/lang/String;")?.l()?;
                let class = java_string(env, class)?;
                if let Some(k) = old.iter().position(|o| o.package == package && o.class == class) {
                    return Ok(Some(old.swap_remove(k)));
                }
                let label = env
                    .call_method(
                        &info,
                        "loadLabel",
                        "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;",
                        &[JValue::Object(&pm)],
                    )?
                    .l()?;
                let label = env
                    .call_method(&label, "toString", "()Ljava/lang/String;", &[])?
                    .l()?;
                let label = java_string(env, label)?.to_lowercase();
                let drawable = env
                    .call_method(
                        &info,
                        "loadIcon",
                        "(Landroid/content/pm/PackageManager;)Landroid/graphics/drawable/Drawable;",
                        &[JValue::Object(&pm)],
                    )?
                    .l()?;
                let pixels = render_icon(env, &drawable)?;
                Ok(Some(Item { label, package, class, pixels }))
            });
            match item {
                Ok(Some(item)) => items.push(item),
                Ok(None) => {}
                Err(_) => env.exception_clear()?,
            }
        }
        items.sort_by(|a, b| a.label.cmp(&b.label));
        Ok(items)
    })
}

fn open_app(env: &mut JNIEnv, activity: &JObject, item: &Item) -> Result<()> {
    env.with_local_frame(16, |env| -> Result<()> {
        let intent = launcher_intent(env)?;
        let package = env.new_string(&item.package)?;
        let class = env.new_string(&item.class)?;
        env.call_method(
            &intent,
            "setClassName",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&package), JValue::Object(&class)],
        )?;
        // NEW_TASK | RESET_TASK_IF_NEEDED
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x1020_0000)],
        )?;
        env.call_method(
            activity,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )?;
        Ok(())
    })
}

/// Hanya ikon yang terlihat di layar yang digambar.
fn draw(app: &AndroidApp, state: &State) {
    let Some(window) = app.native_window() else { return };
    let (left, top, width, height) = area(app);
    let Ok(mut buffer) = window.lock(None) else { return };
    let (bw, bh, stride) = (buffer.width() as i32, buffer.height() as i32, buffer.stride() as usize);
    // SAFETY: buffer RGBA_8888 berukuran stride x tinggi selama terkunci
    let screen = unsafe {
        std::slice::from_raw_parts_mut(buffer.bits() as *mut u32, stride * bh as usize)
    };
    screen.fill(BLACK);

    let (cw, ch) = (width / COLS as i32, height / ROWS as i32);
    let size = ICON as i32;
    for (i, item) in state.items.iter().enumerate() {
        let x = left + (i % COLS) as i32 * cw + (cw - size) / 2;
        let y = top + (i / COLS) as i32 * ch + (ch - size) / 2 - state.scroll as i32;
        if y + size <= top || y >= top + height {
            continue;
        }
        for row in 0..size {
            let sy = y + row;
            if sy < top.max(0) || sy >= (top + height).min(bh) {
                continue;
            }
            for col in 0..size {
                let sx = x + col;
                if sx >= 0 && sx < bw {
                    screen[sy as usize * stride + sx as usize] =
                        item.pixels[(row * size + col) as usize];
                }
            }
        }
    }
}

#[no_mangle]
fn android_main(app: AndroidApp) {
    // SAFETY: pointer VM dan activity valid selama android_main berjalan
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.expect("JavaVM");
    let mut env = vm.attach_current_thread().expect("attach");
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };

    let mut state = State::default();
    let mut dirty = false;
    let mut quit = false;
    let mut frame = Instant::now();

    while !quit {
        let flinging = !state.touching && state.velocity != 0.0;
        let timeout = flinging.then(|| Duration::from_millis(16));
        let mut reload = false;

        app.poll_events(timeout, |event| {
            if let PollEvent::Main(event) = event {
                match event {
                    MainEvent::InitWindow { .. } => {
                        if let Some(w) = app.native_window() {
                            let _ = w.set_buffers_geometry(
                                0,
                                0,
                                Some(HardwareBufferFormat::R8G8B8A8_UNORM),
                            );
                        }
                        dirty = true;
                    }
                    MainEvent::Resume { .. } => {
                        reload = true;
                        dirty = true;
                    }
                    MainEvent::WindowResized { .. }
                    | MainEvent::RedrawNeeded { .. }
                    | MainEvent::ContentRectChanged { .. }
                    | MainEvent::GainedFocus => dirty = true,
                    MainEvent::Destroy => quit = true,
                    _ => {}
                }
            }
        });

        if reload {
            match load_apps(&mut env, &activity, &mut state.items) {
                Ok(items) => state.items = items,
                Err(_) => {
                    let _ = env.exception_clear();
                }
            }
        }

        let (left, top, width, height) = area(&app);
        let limit = max_scroll(state.items.len(), height);
        let mut tapped = None;

        if let Ok(mut events) = app.input_events_iter() {
            while events.next(|event| match event {
                InputEvent::MotionEvent(m) => {
                    let p = m.pointer_at_index(0);
                    let (x, y, t) = (p.x(), p.y(), m.event_time());
                    match m.action() {
                        MotionAction::Down => {
                            // sentuhan saat meluncur hanya menghentikan luncuran
                            state.dragging = state.velocity != 0.0;
                            state.velocity = 0.0;
                            state.touching = true;
                            state.down = (x, y);
                            state.last_y = y;
                            state.last_time = t;
                        }
                        MotionAction::Move => {
                            if (x - state.down.0).abs() > TAP_SLOP
                                || (y - state.down.1).abs() > TAP_SLOP
                            {
                                state.dragging = true;
                            }
                            if state.dragging {
                                let dy = state.last_y - y;
                                let dt = (t - state.last_time) as f32 / 1e9;
                                state.scroll = (state.scroll + dy).clamp(0.0, limit);
                                if dt > 0.0 {
                                    state.velocity = dy / dt;
                                }
                                state.last_y = y;
                                state.last_time = t;
                                dirty = true;
                            }
                        }
                        MotionAction::Up => {
                            state.touching = false;
                            if !state.dragging {
                                tapped = Some((x, y));
                                state.velocity = 0.0;
                            } else if t - state.last_time > 100_000_000 {
                                state.velocity = 0.0;
                            }
                            frame = Instant::now();
                        }
                        MotionAction::Cancel => {
                            state.touching = false;
                            state.velocity = 0.0;
                        }
                        _ => {}
                    }
                    InputStatus::Handled
                }
                // tombol Back tidak boleh menutup launcher
                InputEvent::KeyEvent(k) if k.key_code() == Keycode::Back => InputStatus::Handled,
                _ => InputStatus::Unhandled,
            }) {}
        }

        if let Some((x, y)) = tapped {
            let (cw, ch) = (width / COLS as i32, height / ROWS as i32);
            let (rx, ry) = (x as i32 - left, y as i32 - top);
            if cw > 0 && ch > 0 && rx >= 0 && rx < cw * COLS as i32 && ry >= 0 && ry < height {
                let row = (ry + state.scroll as i32) / ch;
                let index = row as usize * COLS + (rx / cw) as usize;
                if let Some(item) = state.items.get(index) {
                    if open_app(&mut env, &activity, item).is_err() {
                        let _ = env.exception_clear();
                    }
                }
            }
        }

        if !state.touching && state.velocity != 0.0 {
            let dt = frame.elapsed().as_secs_f32().min(0.05);
            frame = Instant::now();
            state.scroll = (state.scroll + state.velocity * dt).clamp(0.0, limit);
            state.velocity *= (-4.0 * dt).exp();
            if state.velocity.abs() < 20.0 || state.scroll <= 0.0 || state.scroll >= limit {
                state.velocity = 0.0;
            }
            dirty = true;
        }

        if dirty {
            state.scroll = state.scroll.min(limit);
            draw(&app, &state);
            dirty = false;
        }
    }
}
