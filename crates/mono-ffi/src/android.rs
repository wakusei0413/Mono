//! Android-only JNI: start-up (the audio backend looks up the JVM and the
//! application context through `ndk-context`) and drawing the crystal
//! cover, the backdrop and the lyrics' motion every frame.

use std::sync::{Mutex, Once};

use jni::JNIEnv;
use jni::objects::{JClass, JFloatArray, JObject};

use crate::crystal::{Cover, Crystal};
use crate::lyrics::Stage;

/// `com.mono.mobile.NativeContext.init(context)`, called once before the core opens.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_NativeContext_init(
    mut env: JNIEnv,
    _class: JClass,
    context: JObject,
) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_tag("mono")
                .with_max_level(log::LevelFilter::Info),
        );
        log::info!("Mono core {}", env!("CARGO_PKG_VERSION"));
        let (Ok(vm), Ok(context)) = (env.get_java_vm(), env.new_global_ref(context)) else {
            log::error!("cannot obtain the Android context");
            return;
        };
        // SAFETY: both pointers stay valid for the whole process: the JVM never
        // goes away and the global reference is leaked on purpose.
        unsafe {
            ndk_context::initialize_android_context(
                vm.get_java_vm_pointer().cast(),
                context.as_obj().as_raw().cast(),
            );
        }
        std::mem::forget(context);
        dac::install(&mut env);
    });
}

// ------------------------------------------------------------------ USB DAC

/// `com.mono.mobile.UsbDac`, called from the audio thread.
mod dac {
    use std::sync::OnceLock;

    use jni::objects::{GlobalRef, JClass, JIntArray, JValue};
    use jni::{JNIEnv, JavaVM};
    use mono_audio::usb_dac::{self, DacFormat};

    /// Found while Java calls: later threads only see the system's classes.
    static CLASS: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

    pub fn install(env: &mut JNIEnv) {
        let class = env
            .find_class("com/mono/mobile/UsbDac")
            .and_then(|c| env.new_global_ref(c));
        match (env.get_java_vm(), class) {
            (Ok(vm), Ok(class)) => {
                let _ = CLASS.set((vm, class));
                usb_dac::install(claim, release, wireless);
            }
            _ => {
                let _ = env.exception_clear();
                log::error!("UsbDac is missing");
            }
        }
    }

    fn call<T>(run: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>) -> Option<T> {
        let (vm, class) = CLASS.get()?;
        let mut env = vm.attach_current_thread().ok()?;
        let result = run(&mut env, <&JClass>::from(class.as_obj()));
        if let Err(e) = &result {
            log::warn!("UsbDac: {e}");
            let _ = env.exception_clear();
        }
        result.ok()
    }

    fn claim(rate: u32) -> Result<DacFormat, String> {
        // Device id, sample rate and encoding, or one code when there is none.
        let answer = call(|env, class| {
            let array: JIntArray = env
                .call_static_method(class, "claim", "(I)[I", &[JValue::Int(rate as i32)])?
                .l()?
                .into();
            let mut out = vec![0i32; env.get_array_length(&array)? as usize];
            env.get_int_array_region(&array, 0, &mut out)?;
            Ok(out)
        });
        let format = match answer.as_deref() {
            Some(&[device, rate, encoding]) => DacFormat::new(device, rate as u32, encoding),
            Some([1]) => return Err(usb_dac::NO_DAC.into()),
            Some([2]) => return Err(usb_dac::OLD_SYSTEM.into()),
            _ => None,
        };
        format.ok_or_else(|| usb_dac::UNSUPPORTED.into())
    }

    fn wireless(device: i32) -> bool {
        call(|env, class| {
            env.call_static_method(class, "isWireless", "(I)Z", &[JValue::Int(device)])?
                .z()
        })
        .unwrap_or(false)
    }

    fn release() {
        call(|env, class| {
            env.call_static_method(class, "release", "()V", &[])
                .map(drop)
        });
    }
}

// ------------------------------------------------------------- crystal cover

mod bitmap {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    pub struct Info {
        pub width: u32,
        pub height: u32,
        pub stride: u32,
        pub format: i32,
        pub flags: u32,
    }

    pub const RGBA_8888: i32 = 1;

    #[link(name = "jnigraphics")]
    unsafe extern "C" {
        pub fn AndroidBitmap_getInfo(
            env: *mut jni::sys::JNIEnv,
            bitmap: jni::sys::jobject,
            info: *mut Info,
        ) -> i32;
        pub fn AndroidBitmap_lockPixels(
            env: *mut jni::sys::JNIEnv,
            bitmap: jni::sys::jobject,
            pixels: *mut *mut c_void,
        ) -> i32;
        pub fn AndroidBitmap_unlockPixels(
            env: *mut jni::sys::JNIEnv,
            bitmap: jni::sys::jobject,
        ) -> i32;
    }
}

/// Run `f` on the rows of an `ARGB_8888` bitmap: `(width, height, stride, pixels)`.
fn with_pixels<R>(
    env: &JNIEnv,
    bitmap: &JObject,
    f: impl FnOnce(usize, usize, usize, &mut [u8]) -> R,
) -> Option<R> {
    let (env, bitmap) = (env.get_raw(), bitmap.as_raw());
    let mut info = bitmap::Info::default();
    let mut pixels = std::ptr::null_mut();
    // SAFETY: `bitmap` is a live local reference; the pixels stay locked while
    // `f` runs and span `stride * height` bytes.
    unsafe {
        if bitmap::AndroidBitmap_getInfo(env, bitmap, &mut info) != 0
            || info.format != bitmap::RGBA_8888
            || bitmap::AndroidBitmap_lockPixels(env, bitmap, &mut pixels) != 0
        {
            return None;
        }
        let (w, h, stride) = (
            info.width as usize,
            info.height as usize,
            info.stride as usize,
        );
        let out = f(
            w,
            h,
            stride,
            std::slice::from_raw_parts_mut(pixels.cast(), stride * h),
        );
        bitmap::AndroidBitmap_unlockPixels(env, bitmap);
        Some(out)
    }
}

type Handle = Mutex<Crystal>;

/// SAFETY: Kotlin's `Crystal` passes the pointer from `create` until `destroy`.
unsafe fn crystal<'a>(handle: i64) -> &'a Handle {
    unsafe { &*(handle as *const Handle) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Crystal_create(
    _env: JNIEnv,
    _class: JClass,
    front: bool,
    round: bool,
    heart: bool,
    accent: i32,
) -> i64 {
    let channel = |shift: i32| ((accent >> shift) & 0xff) as f32 / 255.0;
    let accent = [channel(16), channel(8), channel(0)];
    Box::into_raw(Box::new(Mutex::new(Crystal::new(
        front, round, heart, accent,
    )))) as i64
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Crystal_destroy(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
) {
    // SAFETY: the last use of the pointer from `create`.
    drop(unsafe { Box::from_raw(handle as *mut Handle) });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Crystal_setCover(
    env: JNIEnv,
    _class: JClass,
    handle: i64,
    key: i64,
    bitmap: JObject,
) {
    let cover = with_pixels(&env, &bitmap, |w, h, stride, pixels| {
        let mut bgra = Vec::with_capacity(w * h * 4);
        for row in pixels.chunks_exact(stride) {
            for p in row[..w * 4].chunks_exact(4) {
                bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        Cover {
            key: key as u64,
            width: w as u32,
            height: h as u32,
            tint: mono_fx::cover_tint(&bgra, w, h),
            bgra,
        }
    });
    if let Some(cover) = cover {
        unsafe { crystal(handle) }.lock().unwrap().set_cover(cover);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Crystal_drag(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
    dx: f32,
    dy: f32,
    seconds: f32,
) {
    unsafe { crystal(handle) }
        .lock()
        .unwrap()
        .drag(dx, dy, seconds);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Crystal_release(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
) {
    unsafe { crystal(handle) }.lock().unwrap().release();
}

/// Draw the current pose into `bitmap`: 0 = no GPU, 1 = at rest, 2 = moving.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Crystal_render(
    env: JNIEnv,
    _class: JClass,
    handle: i64,
    bitmap: JObject,
    playing: bool,
    upright: bool,
    turn: f32,
) -> i32 {
    let (moving, (params, cover)) = {
        let mut crystal = unsafe { crystal(handle) }.lock().unwrap();
        (crystal.step(playing, upright, turn), crystal.frame())
    };
    let drawn = with_pixels(&env, &bitmap, |w, h, stride, pixels| {
        let cover = cover
            .as_ref()
            .map(|c| (c.key, c.width, c.height, c.bgra.as_slice()));
        let bgra = mono_fx::render_crystal_cover(w as u32, h as u32, &params, cover)?;
        copy_premultiplied(&bgra, w, stride, pixels);
        Some(())
    });
    match drawn.flatten() {
        None => 0,
        Some(()) if moving => 2,
        Some(()) => 1,
    }
}

/// Copy straight-alpha BGRA rows into a bitmap, which holds premultiplied RGBA.
fn copy_premultiplied(bgra: &[u8], w: usize, stride: usize, pixels: &mut [u8]) {
    for (to, from) in pixels
        .chunks_exact_mut(stride)
        .zip(bgra.chunks_exact(w * 4))
    {
        for (to, from) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
            // Exact division by 255 that the compiler can vectorize.
            let a = u16::from(from[3]);
            let mix = |c: u8| {
                let t = u16::from(c) * a + 128;
                ((t + (t >> 8)) >> 8) as u8
            };
            to[0] = mix(from[2]);
            to[1] = mix(from[1]);
            to[2] = mix(from[0]);
            to[3] = from[3];
        }
    }
}

// ---------------------------------------------------------------- backdrop

/// Copy straight-alpha BGRA rows into an opaque Android bitmap.
fn copy_opaque(bgra: &[u8], w: usize, stride: usize, pixels: &mut [u8]) {
    for (to, from) in pixels
        .chunks_exact_mut(stride)
        .zip(bgra.chunks_exact(w * 4))
    {
        for (to, from) in to.chunks_exact_mut(4).zip(from.chunks_exact(4)) {
            to.copy_from_slice(&[from[2], from[1], from[0], 255]);
        }
    }
}

/// The colors a cover gives to the backdrop: 4 Oklab colors and the seed angle.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Backdrop_palette<'a>(
    env: JNIEnv<'a>,
    _class: JClass,
    bitmap: JObject,
) -> JFloatArray<'a> {
    let palette = with_pixels(&env, &bitmap, |w, h, stride, pixels| {
        let mut bgra = Vec::with_capacity(w * h * 4);
        for row in pixels.chunks_exact(stride) {
            for p in row[..w * 4].chunks_exact(4) {
                bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        mono_fx::extract_palette_from_bgra(&bgra, w as u32, h as u32)
    })
    .unwrap_or_else(mono_fx::BackdropPalette::default_neutral);
    let mut floats = Vec::with_capacity(13);
    for c in [
        palette.base,
        palette.primary,
        palette.secondary,
        palette.accent,
    ] {
        floats.extend([c.l, c.a, c.b]);
    }
    floats.push(palette.seed_angle);
    let array = env.new_float_array(13).unwrap_or_default();
    let _ = env.set_float_array_region(&array, 0, &floats);
    array
}

/// Draw the flowing mesh gradient; false when it could not be drawn.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_Backdrop_render(
    env: JNIEnv,
    _class: JClass,
    bitmap: JObject,
    palette: JFloatArray,
    seconds: f32,
) -> bool {
    let mut p = [0.0f32; 13];
    if env.get_float_array_region(&palette, 0, &mut p).is_err() {
        return false;
    }
    let color = |i: usize| mono_fx::Oklab::new(p[i], p[i + 1], p[i + 2]);
    let palette = mono_fx::BackdropPalette {
        base: color(0),
        primary: color(3),
        secondary: color(6),
        accent: color(9),
        seed_angle: p[12],
    };
    with_pixels(&env, &bitmap, |w, h, stride, pixels| {
        let (tw, th) = (w as u32, h as u32);
        let bgra = match mono_fx::render_backdrop(&palette, tw, th, seconds, 1.0, false, 0.0) {
            Some(frame) => frame.mesh_bgra,
            None => mono_fx::render_mesh_bgra_cpu(&palette, tw, th),
        };
        copy_opaque(&bgra, w, stride, pixels);
    })
    .is_some()
}

// ------------------------------------------------------------------ lyrics

/// SAFETY: as [`crystal`], for Kotlin's `LyricsStage`, which stays on one thread.
unsafe fn stage<'a>(handle: i64) -> &'a mut Stage {
    unsafe { &mut *(handle as *mut Stage) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_LyricsStage_create(
    _env: JNIEnv,
    _class: JClass,
) -> i64 {
    Box::into_raw(Box::<Stage>::default()) as i64
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_LyricsStage_destroy(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
) {
    // SAFETY: the last use of the pointer from `create`.
    drop(unsafe { Box::from_raw(handle as *mut Stage) });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_LyricsStage_scroll(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
    dy: f32,
) {
    unsafe { stage(handle) }.scroll(dy);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_LyricsStage_press(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
    line: i32,
) {
    unsafe { stage(handle) }.press(usize::try_from(line).ok());
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_LyricsStage_seek(
    _env: JNIEnv,
    _class: JClass,
    handle: i64,
    line: i32,
) {
    unsafe { stage(handle) }.seek(line.max(0) as usize);
}

/// Fill `out`: -1 = `heights` or `out` do not fit the lyrics, 0 = at rest, 1 = moving.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_mono_mobile_LyricsStage_frame(
    env: JNIEnv,
    _class: JClass,
    handle: i64,
    position_sec: f64,
    dt: f32,
    viewport: f32,
    heights: JFloatArray,
    out: JFloatArray,
    reduce_motion: bool,
) -> i32 {
    let lines = env.get_array_length(&heights).unwrap_or(0) as usize;
    let mut line_heights = vec![0.0; lines];
    if env
        .get_float_array_region(&heights, 0, &mut line_heights)
        .is_err()
    {
        return -1;
    }
    let mut frame = Vec::new();
    let stage = unsafe { stage(handle) };
    stage.reduce_motion = reduce_motion;
    let Some(moving) = stage.frame(position_sec, dt, viewport, &line_heights, &mut frame) else {
        return -1;
    };
    if env.get_array_length(&out).ok() != Some(frame.len() as i32)
        || env.set_float_array_region(&out, 0, &frame).is_err()
    {
        return -1;
    }
    i32::from(moving)
}
