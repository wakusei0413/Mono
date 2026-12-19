//! Self-contained Windows 7 SP1 DirectWrite 1.0 text system fallback for `gpui-pre-windows`.
//!
//! Upstream GPUI requires Windows 10 1703+ (`IDWriteFactory5`, `IDWriteInMemoryFontFileLoader`,
//! `IDWriteFontSetBuilder1`, `IDWriteFontFace3`). When `DWriteCreateFactory::<IDWriteFactory5>`
//! fails on Windows 7 SP1 / 8 / 8.1, `WindowsPlatform::new` transparently falls back to this
//! module, which uses only base Windows 7 DirectWrite 1.0 interfaces (`IDWriteFactory`,
//! `IDWriteFontCollection`, `IDWriteFontFace`, `IDWriteTextFormat`, `IDWriteTextLayout`,
//! `IDWriteGlyphRunAnalysis`) plus a pure-Rust COM in-memory font loader for `add_fonts`.

use std::{
    borrow::Cow,
    ffi::c_void,
    mem::ManuallyDrop,
    sync::{Arc, atomic::AtomicU32},
};

use anyhow::{Context, Result};
use collections::HashMap;
use gpui::*;
use gpui_util::ResultExt;
use parking_lot::{RwLock, RwLockUpgradableReadGuard};
use smallvec::SmallVec;
use windows::{
    Win32::{
        Foundation::*,
        Globalization::GetUserDefaultLocaleName,
        Graphics::{DirectWrite::*, Gdi::LOGFONTW},
        System::SystemServices::LOCALE_NAME_MAX_LENGTH,
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

// ------------------------------------------------ Win7 in-memory font loader

#[derive(Default)]
struct MemoryFontStore {
    blobs: Vec<Arc<[u8]>>,
}

#[implement(IDWriteFontFileStream)]
struct MemoryFontStream {
    data: Arc<[u8]>,
}

#[allow(non_snake_case)]
impl IDWriteFontFileStream_Impl for MemoryFontStream_Impl {
    fn ReadFileFragment(
        &self,
        fragmentstart: *mut *mut c_void,
        fileoffset: u64,
        fragmentsize: u64,
        fragmentcontext: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if fragmentstart.is_null() || fragmentcontext.is_null() {
            return Err(Error::new(E_POINTER, "null output pointer"));
        }
        let start = usize::try_from(fileoffset)
            .map_err(|_| Error::new(E_INVALIDARG, "font offset out of range"))?;
        let size = usize::try_from(fragmentsize)
            .map_err(|_| Error::new(E_INVALIDARG, "font fragment size out of range"))?;
        let end = start
            .checked_add(size)
            .ok_or_else(|| Error::new(E_INVALIDARG, "font fragment overflow"))?;
        if end > self.data.len() {
            return Err(Error::new(E_INVALIDARG, "font fragment out of range"));
        }
        unsafe {
            *fragmentstart = self.data.as_ptr().add(start).cast_mut().cast();
            *fragmentcontext = std::ptr::null_mut();
        }
        Ok(())
    }

    fn ReleaseFileFragment(&self, _fragmentcontext: *mut c_void) {}

    fn GetFileSize(&self) -> windows::core::Result<u64> {
        Ok(self.data.len() as u64)
    }

    fn GetLastWriteTime(&self) -> windows::core::Result<u64> {
        Ok(0)
    }
}

#[implement(IDWriteFontFileLoader)]
struct MemoryFontFileLoader {
    store: Arc<RwLock<MemoryFontStore>>,
}

#[allow(non_snake_case)]
impl IDWriteFontFileLoader_Impl for MemoryFontFileLoader_Impl {
    fn CreateStreamFromKey(
        &self,
        fontfileReferencekey: *const c_void,
        fontfilereferencekeysize: u32,
    ) -> windows::core::Result<IDWriteFontFileStream> {
        if fontfileReferencekey.is_null()
            || fontfilereferencekeysize as usize != std::mem::size_of::<u32>()
        {
            return Err(Error::new(E_INVALIDARG, "invalid font key"));
        }
        let idx = unsafe { *(fontfileReferencekey.cast::<u32>()) } as usize;
        let data = self
            .store
            .read()
            .blobs
            .get(idx)
            .cloned()
            .ok_or_else(|| Error::new(E_INVALIDARG, "font index out of range"))?;
        Ok(MemoryFontStream { data }.into())
    }
}

#[implement(IDWriteFontFileEnumerator)]
struct MemoryFontFileEnumerator {
    factory: IDWriteFactory,
    file_loader: IDWriteFontFileLoader,
    keys: Vec<u32>,
    next_index: std::sync::atomic::AtomicUsize,
    current_file: parking_lot::Mutex<Option<IDWriteFontFile>>,
}

#[allow(non_snake_case)]
impl IDWriteFontFileEnumerator_Impl for MemoryFontFileEnumerator_Impl {
    fn MoveNext(&self) -> windows::core::Result<BOOL> {
        let idx = self
            .next_index
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(&key) = self.keys.get(idx) else {
            *self.current_file.lock() = None;
            return Ok(BOOL(0));
        };
        let file = unsafe {
            self.factory.CreateCustomFontFileReference(
                (&raw const key).cast(),
                std::mem::size_of::<u32>() as u32,
                &self.file_loader,
            )?
        };
        *self.current_file.lock() = Some(file);
        Ok(BOOL(1))
    }

    fn GetCurrentFontFile(&self) -> windows::core::Result<IDWriteFontFile> {
        self.current_file
            .lock()
            .clone()
            .ok_or_else(|| Error::new(E_FAIL, "no current font file"))
    }
}

#[implement(IDWriteFontCollectionLoader)]
struct MemoryFontCollectionLoader {
    file_loader: IDWriteFontFileLoader,
    store: Arc<RwLock<MemoryFontStore>>,
}

#[allow(non_snake_case)]
impl IDWriteFontCollectionLoader_Impl for MemoryFontCollectionLoader_Impl {
    fn CreateEnumeratorFromKey(
        &self,
        factory: Ref<IDWriteFactory>,
        _collectionkey: *const c_void,
        _collectionkeysize: u32,
    ) -> windows::core::Result<IDWriteFontFileEnumerator> {
        let factory = factory
            .as_ref()
            .ok_or_else(|| Error::new(E_INVALIDARG, "missing factory"))?
            .clone();
        let count = self.store.read().blobs.len();
        let keys = (0..count as u32).collect();
        Ok(MemoryFontFileEnumerator {
            factory,
            file_loader: self.file_loader.clone(),
            keys,
            next_index: std::sync::atomic::AtomicUsize::new(0),
            current_file: parking_lot::Mutex::new(None),
        }
        .into())
    }
}

// -------------------------------------------------- Win7 DirectWriteTextSystem

struct Win7FontInfo {
    font_family_h: HSTRING,
    font_face: IDWriteFontFace,
    weight: DWRITE_FONT_WEIGHT,
    style: DWRITE_FONT_STYLE,
    features: IDWriteTypography,
    font_collection: IDWriteFontCollection,
}

struct Win7Components {
    locale: HSTRING,
    factory: IDWriteFactory,
    rendering_params: IDWriteRenderingParams,
    file_loader: IDWriteFontFileLoader,
    collection_loader: IDWriteFontCollectionLoader,
    store: Arc<RwLock<MemoryFontStore>>,
    collection_gen: AtomicU32,
    text_renderer: Win7TextRendererWrapper,
    system_ui_font_name: SharedString,
    system_subpixel_rendering: bool,
}

impl Drop for Win7Components {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .factory
                .UnregisterFontCollectionLoader(&self.collection_loader);
            let _ = self.factory.UnregisterFontFileLoader(&self.file_loader);
        }
    }
}

struct Win7State {
    system_font_collection: IDWriteFontCollection,
    custom_font_collection: Option<IDWriteFontCollection>,
    fonts: Vec<Win7FontInfo>,
    font_to_font_id: HashMap<Font, FontId>,
    font_face_cache: HashMap<usize, FontId>,
    layout_line_scratch: Vec<u16>,
}

pub(crate) struct DirectWriteWin7TextSystem {
    components: Win7Components,
    state: RwLock<Win7State>,
}

impl DirectWriteWin7TextSystem {
    pub(crate) fn new() -> Result<Self> {
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let rendering_params = unsafe { factory.CreateRenderingParams()? };

        let store = Arc::new(RwLock::new(MemoryFontStore::default()));
        let file_loader: IDWriteFontFileLoader = MemoryFontFileLoader {
            store: store.clone(),
        }
        .into();
        let collection_loader: IDWriteFontCollectionLoader = MemoryFontCollectionLoader {
            file_loader: file_loader.clone(),
            store: store.clone(),
        }
        .into();
        unsafe {
            factory.RegisterFontFileLoader(&file_loader)?;
            factory.RegisterFontCollectionLoader(&collection_loader)?;
        }

        let mut locale = [0u16; LOCALE_NAME_MAX_LENGTH as usize];
        unsafe { GetUserDefaultLocaleName(&mut locale) };
        let locale_len = locale.iter().position(|&c| c == 0).unwrap_or(locale.len());
        let locale = HSTRING::from_wide(&locale[..locale_len]);

        let system_subpixel_rendering = get_system_subpixel_rendering();
        let system_ui_font_name = get_system_ui_font_name();
        let text_renderer = Win7TextRendererWrapper::new();

        let mut sys_col = None;
        unsafe {
            factory.GetSystemFontCollection(&mut sys_col, false)?;
        }
        let system_font_collection = sys_col.context("Failed to get Win7 system font collection")?;

        log::info!("DirectWrite 1.0 Windows 7 compatibility text system initialized");

        Ok(Self {
            components: Win7Components {
                locale,
                factory,
                rendering_params,
                file_loader,
                collection_loader,
                store,
                collection_gen: AtomicU32::new(1),
                text_renderer,
                system_ui_font_name,
                system_subpixel_rendering,
            },
            state: RwLock::new(Win7State {
                system_font_collection,
                custom_font_collection: None,
                fonts: Vec::new(),
                font_to_font_id: HashMap::default(),
                font_face_cache: HashMap::default(),
                layout_line_scratch: Vec::new(),
            }),
        })
    }
}

impl PlatformTextSystem for DirectWriteWin7TextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        if fonts.is_empty() {
            return Ok(());
        }
        {
            let mut store = self.components.store.write();
            for data in fonts {
                store.blobs.push(Arc::from(data.into_owned()));
            }
        }
        let gen_key = self
            .components
            .collection_gen
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let custom = unsafe {
            self.components.factory.CreateCustomFontCollection(
                &self.components.collection_loader,
                (&raw const gen_key).cast(),
                std::mem::size_of::<u32>() as u32,
            )?
        };
        self.state.write().custom_font_collection = Some(custom);
        Ok(())
    }

    fn all_font_names(&self) -> Vec<String> {
        let state = self.state.read();
        let mut result = get_font_names_win7(&state.system_font_collection, &self.components.locale);
        if let Some(ref custom) = state.custom_font_collection {
            result.extend(get_font_names_win7(custom, &self.components.locale));
        }
        result
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        let lock = self.state.upgradable_read();
        if let Some(font_id) = lock.font_to_font_id.get(font) {
            return Ok(*font_id);
        }
        RwLockUpgradableReadGuard::upgrade(lock)
            .select_and_cache_font(&self.components, font)
            .with_context(|| format!("Failed to select Win7 font: {:?}", font))
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let state = self.state.read();
        let face = &state.fonts[font_id.0].font_face;
        unsafe {
            let mut m = DWRITE_FONT_METRICS::default();
            face.GetMetrics(&mut m);
            let upm = m.designUnitsPerEm as f32;
            let ascent = m.ascent as f32;
            let descent = -(m.descent as f32);
            FontMetrics {
                units_per_em: m.designUnitsPerEm as _,
                ascent,
                descent,
                line_gap: m.lineGap as _,
                underline_position: m.underlinePosition as _,
                underline_thickness: m.underlineThickness as _,
                cap_height: m.capHeight as _,
                x_height: m.xHeight as _,
                bounding_box: Bounds {
                    origin: Point { x: 0.0, y: descent },
                    size: Size {
                        width: upm,
                        height: ascent - descent,
                    },
                },
            }
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        let state = self.state.read();
        let face = &state.fonts[font_id.0].font_face;
        unsafe {
            let glyph_indices = [glyph_id.0 as u16];
            let mut metrics = [DWRITE_GLYPH_METRICS::default()];
            face.GetDesignGlyphMetrics(glyph_indices.as_ptr(), 1, metrics.as_mut_ptr(), false)?;
            let m = &metrics[0];
            let advance_width = m.advanceWidth as i32;
            let advance_height = m.advanceHeight as i32;
            let y_offset = m.verticalOriginY + m.bottomSideBearing - advance_height;
            let width = advance_width - (m.leftSideBearing + m.rightSideBearing);
            let height = advance_height - (m.topSideBearing + m.bottomSideBearing);
            Ok(Bounds {
                origin: Point {
                    x: m.leftSideBearing as f32,
                    y: y_offset as f32,
                },
                size: Size {
                    width: width as f32,
                    height: height as f32,
                },
            })
        }
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let state = self.state.read();
        let face = &state.fonts[font_id.0].font_face;
        unsafe {
            let glyph_indices = [glyph_id.0 as u16];
            let mut metrics = [DWRITE_GLYPH_METRICS::default()];
            face.GetDesignGlyphMetrics(glyph_indices.as_ptr(), 1, metrics.as_mut_ptr(), false)?;
            Ok(Size {
                width: metrics[0].advanceWidth as f32,
                height: 0.0,
            })
        }
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let state = self.state.read();
        let face = &state.fonts[font_id.0].font_face;
        let cp = ch as u32;
        let mut gi = 0u16;
        unsafe { face.GetGlyphIndices(&raw const cp, 1, &raw mut gi).log_err() }
            .map(|_| GlyphId(gi as u32))
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let state = self.state.read();
        let analysis = state.glyph_analysis(&self.components, params)?;
        // DirectWrite 1.0 (`IDWriteFactory::CreateGlyphRunAnalysis`) has no `antialiasMode`
        // parameter, so antialiased rendering modes populate `DWRITE_TEXTURE_CLEARTYPE_3x1`
        // (and return an empty rect for `DWRITE_TEXTURE_ALIASED_1x1`). Query ClearType 3x1
        // first and fall back to Aliased 1x1 only if empty.
        let mut rect = unsafe { analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)? };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            rect = unsafe { analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1)? };
        }
        Ok(Bounds::from_corners(
            point(rect.left.into(), rect.top.into()),
            point(rect.right.into(), rect.bottom.into()),
        ))
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 <= 0 || glyph_bounds.size.height.0 <= 0 {
            anyhow::bail!("glyph bounds are empty");
        }
        let state = self.state.read();
        let analysis = state.glyph_analysis(&self.components, params)?;
        let rect = RECT {
            left: glyph_bounds.origin.x.0,
            top: glyph_bounds.origin.y.0,
            right: glyph_bounds.size.width.0.saturating_add(glyph_bounds.origin.x.0),
            bottom: glyph_bounds.size.height.0.saturating_add(glyph_bounds.origin.y.0),
        };
        let width = glyph_bounds.size.width.0 as usize;
        let height = glyph_bounds.size.height.0 as usize;
        let pixel_count = width
            .checked_mul(height)
            .context("glyph pixel count overflow")?;
        let rgba_len = pixel_count
            .checked_mul(4)
            .context("glyph RGBA buffer overflow")?;
        let rgb_len = pixel_count
            .checked_mul(3)
            .context("glyph RGB buffer overflow")?;

        let ct_rect = unsafe {
            analysis
                .GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)
                .unwrap_or_default()
        };
        let has_cleartype = ct_rect.right > ct_rect.left && ct_rect.bottom > ct_rect.top;

        let bitmap_data = if params.subpixel_rendering && !params.is_emoji {
            let mut buf = vec![0u8; rgba_len];
            if has_cleartype {
                unsafe {
                    analysis.CreateAlphaTexture(
                        DWRITE_TEXTURE_CLEARTYPE_3x1,
                        &rect,
                        &mut buf[..rgb_len],
                    )?;
                }
                for pixel_ix in (0..pixel_count).rev() {
                    let src = pixel_ix * 3;
                    let dst = pixel_ix * 4;
                    (buf[dst], buf[dst + 1], buf[dst + 2], buf[dst + 3]) =
                        (buf[src], buf[src + 1], buf[src + 2], 0);
                }
            } else {
                let mut mono = vec![0u8; pixel_count];
                unsafe {
                    analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &rect, &mut mono)?;
                }
                for (pixel_ix, &a) in mono.iter().enumerate() {
                    let dst = pixel_ix * 4;
                    (buf[dst], buf[dst + 1], buf[dst + 2], buf[dst + 3]) = (a, a, a, 0);
                }
            }
            buf
        } else {
            let mono = if has_cleartype {
                let mut rgb = vec![0u8; rgb_len];
                unsafe {
                    analysis.CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &rect, &mut rgb)?;
                }
                let mut out = vec![0u8; pixel_count];
                for i in 0..pixel_count {
                    let s = i * 3;
                    out[i] = ((rgb[s] as u16 + rgb[s + 1] as u16 + rgb[s + 2] as u16) / 3) as u8;
                }
                out
            } else {
                let mut out = vec![0u8; pixel_count];
                unsafe {
                    analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &rect, &mut out)?;
                }
                out
            };
            if params.is_emoji {
                mono.into_iter().flat_map(|a| [0, 0, 0, a]).collect()
            } else {
                mono
            }
        };

        Ok((glyph_bounds.size, bitmap_data))
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.state
            .write()
            .layout_line(&self.components, text, font_size, runs)
            .log_err()
            .unwrap_or(LineLayout {
                font_size,
                ..Default::default()
            })
    }

    fn recommended_rendering_mode(
        &self,
        _font_id: FontId,
        _font_size: Pixels,
    ) -> TextRenderingMode {
        if self.components.system_subpixel_rendering {
            TextRenderingMode::Subpixel
        } else {
            TextRenderingMode::Grayscale
        }
    }
}

impl Win7State {
    fn select_and_cache_font(
        &mut self,
        components: &Win7Components,
        font: &Font,
    ) -> Option<FontId> {
        let mut collections: SmallVec<[&IDWriteFontCollection; 2]> = SmallVec::new();
        if let Some(ref custom) = self.custom_font_collection {
            collections.push(custom);
        }
        collections.push(&self.system_font_collection);

        let info = collections
            .iter()
            .find_map(|col| make_win7_font(font, col, components))
            // Last-resort fallback to system UI font (Segoe UI / Microsoft YaHei) so layout never fails.
            .or_else(|| {
                let fallback_font = Font {
                    family: components.system_ui_font_name.clone(),
                    ..font.clone()
                };
                make_win7_font(&fallback_font, &self.system_font_collection, components)
            })?;

        let font_id = FontId(self.fonts.len());
        let face_key = info.font_face.cast::<IUnknown>().ok()?.as_raw().addr();
        self.fonts.push(info);
        self.font_face_cache.insert(face_key, font_id);
        self.font_to_font_id.insert(font.clone(), font_id);
        Some(font_id)
    }

    fn cache_raw_font_face(
        &mut self,
        components: &Win7Components,
        font_face: &IDWriteFontFace,
    ) -> windows::core::Result<FontId> {
        let face_key = font_face.cast::<IUnknown>()?.as_raw().addr();
        if let Some(&id) = self.font_face_cache.get(&face_key) {
            return Ok(id);
        }
        let features = unsafe { components.factory.CreateTypography()? };
        let font_id = FontId(self.fonts.len());
        self.fonts.push(Win7FontInfo {
            font_family_h: HSTRING::from(components.system_ui_font_name.as_str()),
            font_face: font_face.clone(),
            weight: DWRITE_FONT_WEIGHT_NORMAL,
            style: DWRITE_FONT_STYLE_NORMAL,
            features,
            font_collection: self.system_font_collection.clone(),
        });
        self.font_face_cache.insert(face_key, font_id);
        Ok(font_id)
    }

    fn glyph_analysis(
        &self,
        components: &Win7Components,
        params: &RenderGlyphParams,
    ) -> Result<IDWriteGlyphRunAnalysis> {
        let font = &self.fonts[params.font_id.0];
        let em_size = params.font_size.as_f32() * params.scale_factor;
        let rec_mode = unsafe {
            font.font_face
                .GetRecommendedRenderingMode(
                    em_size,
                    1.0,
                    DWRITE_MEASURING_MODE_NATURAL,
                    &components.rendering_params,
                )
                .unwrap_or(DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC)
        };
        let rendering_mode = match rec_mode {
            DWRITE_RENDERING_MODE_OUTLINE => DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
            m => m,
        };
        let glyph_id = [params.glyph_id.0 as u16];
        let advance = [0.0f32];
        let offset = [DWRITE_GLYPH_OFFSET::default()];
        let glyph_run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(font.font_face.clone())),
            fontEmSize: em_size,
            glyphCount: 1,
            glyphIndices: glyph_id.as_ptr(),
            glyphAdvances: advance.as_ptr(),
            glyphOffsets: offset.as_ptr(),
            isSideways: BOOL(0),
            bidiLevel: 0,
        };
        let origin_x = params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32;
        let origin_y = params.subpixel_variant.y as f32 / gpui::SUBPIXEL_VARIANTS_Y as f32;
        let result = unsafe {
            components.factory.CreateGlyphRunAnalysis(
                &glyph_run,
                1.0,
                None,
                rendering_mode,
                DWRITE_MEASURING_MODE_NATURAL,
                origin_x,
                origin_y,
            )
        };
        // Always drop the cloned COM ref held inside ManuallyDrop, including on error.
        unsafe {
            let mut face_slot = glyph_run.fontFace;
            ManuallyDrop::drop(&mut face_slot);
        }
        Ok(result?)
    }

    fn layout_line(
        &mut self,
        components: &Win7Components,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> Result<LineLayout> {
        if !text.contains(is_line_separator) {
            return self.layout_line_without_separators(components, text, font_size, font_runs);
        }
        let mut layout = LineLayout {
            font_size,
            len: text.len(),
            ..Default::default()
        };
        let mut remaining_runs = font_runs;
        let mut run_offset = 0;
        let mut text_offset = 0;
        let mut segment_runs = SmallVec::<[FontRun; 4]>::new();
        for segment in text.split_inclusive(is_line_separator) {
            segment_runs.clear();
            let mut remaining_bytes = segment.len();
            while remaining_bytes > 0 {
                let Some(run) = remaining_runs.first() else {
                    break;
                };
                let len = remaining_bytes.min(run.len - run_offset);
                if len > 0 {
                    segment_runs.push(FontRun {
                        len,
                        font_id: run.font_id,
                    });
                }
                remaining_bytes -= len;
                run_offset += len;
                if run_offset == run.len {
                    remaining_runs = &remaining_runs[1..];
                    run_offset = 0;
                }
            }
            let seg = self.layout_line_without_separators(
                components,
                segment,
                font_size,
                &segment_runs,
            )?;
            for mut run in seg.runs {
                for glyph in &mut run.glyphs {
                    glyph.index += text_offset;
                    glyph.position.x += layout.width;
                }
                if let Some(last) = layout.runs.last_mut()
                    && last.font_id == run.font_id
                {
                    last.glyphs.append(&mut run.glyphs);
                } else {
                    layout.runs.push(run);
                }
            }
            layout.width += seg.width;
            layout.ascent = layout.ascent.max(seg.ascent);
            layout.descent = layout.descent.max(seg.descent);
            text_offset += segment.len();
        }
        Ok(layout)
    }

    fn layout_line_without_separators(
        &mut self,
        components: &Win7Components,
        text: &str,
        font_size: Pixels,
        font_runs: &[FontRun],
    ) -> Result<LineLayout> {
        if font_runs.is_empty() {
            return Ok(LineLayout {
                font_size,
                ..Default::default()
            });
        }
        unsafe {
            self.layout_line_scratch.clear();
            self.layout_line_scratch.extend(text.encode_utf16());
            let text_wide = &*self.layout_line_scratch;

            let mut utf8_offset = 0usize;
            let mut utf16_offset = 0u32;
            let text_layout = {
                let first_run = &font_runs[0];
                let font_info = &self.fonts[first_run.font_id.0];
                let format: IDWriteTextFormat = components.factory.CreateTextFormat(
                    &font_info.font_family_h,
                    &font_info.font_collection,
                    font_info.weight,
                    font_info.style,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font_size.as_f32(),
                    &components.locale,
                )?;
                let layout = components.factory.CreateTextLayout(
                    text_wide,
                    &format,
                    f32::INFINITY,
                    f32::INFINITY,
                )?;
                let first_end = utf8_offset
                    .checked_add(first_run.len)
                    .context("first font run offset overflow")?;
                let current_text = text
                    .get(utf8_offset..first_end)
                    .context("first font run outside UTF-8 text bounds")?;
                utf8_offset = first_end;
                let current_utf16_len = current_text.encode_utf16().count() as u32;
                let range = DWRITE_TEXT_RANGE {
                    startPosition: utf16_offset,
                    length: current_utf16_len,
                };
                layout.SetTypography(&font_info.features, range)?;
                utf16_offset += current_utf16_len;
                layout
            };

            let (ascent, descent) = {
                let mut first_metrics = [DWRITE_LINE_METRICS::default(); 4];
                let mut line_count = 0u32;
                text_layout.GetLineMetrics(Some(&mut first_metrics), &mut line_count)?;
                (
                    px(first_metrics[0].baseline),
                    px(first_metrics[0].height - first_metrics[0].baseline),
                )
            };

            let mut break_ligatures = true;
            for run in &font_runs[1..] {
                let font_info = &self.fonts[run.font_id.0];
                let run_end = utf8_offset
                    .checked_add(run.len)
                    .context("font run offset overflow")?;
                let current_text = text
                    .get(utf8_offset..run_end)
                    .context("font run outside UTF-8 text bounds")?;
                utf8_offset = run_end;
                let current_utf16_len = current_text.encode_utf16().count() as u32;
                let range = DWRITE_TEXT_RANGE {
                    startPosition: utf16_offset,
                    length: current_utf16_len,
                };
                utf16_offset += current_utf16_len;
                text_layout.SetFontCollection(&font_info.font_collection, range)?;
                text_layout.SetFontFamilyName(&font_info.font_family_h, range)?;
                let size_f = if break_ligatures {
                    font_size.as_f32().next_up()
                } else {
                    font_size.as_f32()
                };
                text_layout.SetFontSize(size_f, range)?;
                text_layout.SetFontStyle(font_info.style, range)?;
                text_layout.SetFontWeight(font_info.weight, range)?;
                text_layout.SetTypography(&font_info.features, range)?;
                break_ligatures = !break_ligatures;
            }

            let mut runs = Vec::new();
            let mut ctx = Win7RendererContext {
                state: self,
                components,
                index_converter: Win7IndexConverter::new(text),
                runs: &mut runs,
                layout: &text_layout,
                width: 0.0,
            };
            text_layout.Draw(
                Some((&raw mut ctx).cast::<c_void>().cast_const()),
                &components.text_renderer.0,
                0.0,
                0.0,
            )?;

            Ok(LineLayout {
                font_size,
                width: px(ctx.width),
                ascent,
                descent,
                runs,
                len: text.len(),
            })
        }
    }
}

fn make_win7_font(
    font: &Font,
    collection: &IDWriteFontCollection,
    components: &Win7Components,
) -> Option<Win7FontInfo> {
    const SYSTEM_UI_FONT_NAME: &str = ".SystemUIFont";
    let family = if font.family == SYSTEM_UI_FONT_NAME {
        &components.system_ui_font_name
    } else {
        gpui::font_name_with_fallbacks_shared(&font.family, &components.system_ui_font_name)
    };
    let family_h = HSTRING::from(family.as_str());
    unsafe {
        let mut index = 0u32;
        let mut exists = BOOL(0);
        collection
            .FindFamilyName(&family_h, &mut index, &mut exists)
            .ok()?;
        if !exists.as_bool() {
            return None;
        }
        let fam = collection.GetFontFamily(index).ok()?;
        let weight = DWRITE_FONT_WEIGHT(font.weight.0 as i32);
        let style = match font.style {
            FontStyle::Normal => DWRITE_FONT_STYLE_NORMAL,
            FontStyle::Italic => DWRITE_FONT_STYLE_ITALIC,
            FontStyle::Oblique => DWRITE_FONT_STYLE_OBLIQUE,
        };
        let dw_font = fam
            .GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style)
            .ok()?;
        let font_face = dw_font.CreateFontFace().ok()?;
        let features = components.factory.CreateTypography().ok()?;
        apply_win7_font_features(&features, &font.features).ok()?;
        Some(Win7FontInfo {
            font_family_h: family_h,
            font_face,
            weight: dw_font.GetWeight(),
            style: dw_font.GetStyle(),
            features,
            font_collection: collection.clone(),
        })
    }
}

fn apply_win7_font_features(
    typography: &IDWriteTypography,
    features: &FontFeatures,
) -> Result<()> {
    let make = |tag: &str, parameter: u32| {
        let b = tag.as_bytes();
        let raw = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        DWRITE_FONT_FEATURE {
            nameTag: DWRITE_FONT_FEATURE_TAG(raw),
            parameter,
        }
    };
    let mut liga = make("liga", 1);
    let mut clig = make("clig", 1);
    let mut calt = make("calt", 1);
    for (tag, val) in features.tag_value_list() {
        if tag.as_str() == "liga" && *val == 0 {
            liga.parameter = 0;
            continue;
        }
        if tag.as_str() == "clig" && *val == 0 {
            clig.parameter = 0;
            continue;
        }
        if tag.as_str() == "calt" && *val == 0 {
            calt.parameter = 0;
            continue;
        }
        if tag.len() == 4 {
            unsafe { typography.AddFontFeature(make(tag, *val))? };
        }
    }
    unsafe {
        typography.AddFontFeature(liga)?;
        typography.AddFontFeature(clig)?;
        typography.AddFontFeature(calt)?;
    }
    Ok(())
}

// -------------------------------------------------- Win7 IDWriteTextRenderer

struct Win7TextRendererWrapper(IDWriteTextRenderer);

impl Win7TextRendererWrapper {
    fn new() -> Self {
        Self(Win7TextRenderer.into())
    }
}

#[implement(IDWriteTextRenderer)]
struct Win7TextRenderer;

struct Win7RendererContext<'t, 'a, 'b> {
    state: &'t mut Win7State,
    components: &'a Win7Components,
    index_converter: Win7IndexConverter<'a>,
    runs: &'b mut Vec<ShapedRun>,
    layout: &'b IDWriteTextLayout,
    width: f32,
}

#[allow(non_snake_case)]
impl IDWritePixelSnapping_Impl for Win7TextRenderer_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> windows::core::Result<BOOL> {
        Ok(BOOL(0))
    }

    fn GetCurrentTransform(
        &self,
        _: *const c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> windows::core::Result<()> {
        if transform.is_null() {
            return Err(Error::new(E_POINTER, "null transform pointer"));
        }
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _: *const c_void) -> windows::core::Result<f32> {
        Ok(1.0)
    }
}

#[allow(non_snake_case)]
impl IDWriteTextRenderer_Impl for Win7TextRenderer_Impl {
    fn DrawGlyphRun(
        &self,
        clientdrawingcontext: *const c_void,
        _baselineoriginx: f32,
        _baselineoriginy: f32,
        _measuringmode: DWRITE_MEASURING_MODE,
        glyphrun: *const DWRITE_GLYPH_RUN,
        glyphrundescription: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _clientdrawingeffect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        if glyphrun.is_null() || glyphrundescription.is_null() || clientdrawingcontext.is_null() {
            return Err(Error::new(E_POINTER, "null DrawGlyphRun pointer"));
        }
        let glyphrun = unsafe { &*glyphrun };
        let glyph_count = glyphrun.glyphCount as usize;
        let desc = unsafe { &*glyphrundescription };
        let context =
            unsafe { &mut *(clientdrawingcontext.cast::<Win7RendererContext>().cast_mut()) };
        let Some(font_face) = glyphrun.fontFace.as_ref() else {
            return Ok(());
        };
        let font_id = context
            .state
            .cache_raw_font_face(context.components, font_face)?;

        if glyph_count == 0 {
            if !desc.string.is_null() && desc.stringLength > 0 {
                let text = unsafe {
                    std::slice::from_raw_parts(desc.string.as_ptr(), desc.stringLength as usize)
                };
                let mut glyphs = Vec::new();
                for (offset, &ch) in text.iter().enumerate() {
                    if ch != u16::from(b'\t') {
                        continue;
                    }
                    let position = desc.textPosition + offset as u32;
                    let (mut x, mut y) = (0.0f32, 0.0f32);
                    let mut metrics = DWRITE_HIT_TEST_METRICS::default();
                    let mut space = 0u16;
                    unsafe {
                        context
                            .layout
                            .HitTestTextPosition(position, false, &mut x, &mut y, &mut metrics)?;
                        font_face.GetGlyphIndices(&u32::from(b' '), 1, &mut space)?;
                    }
                    context
                        .index_converter
                        .advance_to_utf16_ix(position as usize);
                    glyphs.push(ShapedGlyph {
                        id: GlyphId(u32::from(space)),
                        position: point(px(context.width), px(0.0)),
                        index: context.index_converter.utf8_ix,
                        is_emoji: false,
                    });
                    context.width += metrics.width;
                }
                if !glyphs.is_empty() {
                    context.runs.push(ShapedRun { font_id, glyphs });
                }
            }
            return Ok(());
        }

        if glyphrun.glyphIndices.is_null() {
            return Err(Error::new(E_INVALIDARG, "null glyphIndices with non-zero glyphCount"));
        }
        let glyph_ids = unsafe { std::slice::from_raw_parts(glyphrun.glyphIndices, glyph_count) };
        let glyph_advances = (!glyphrun.glyphAdvances.is_null())
            .then(|| unsafe { std::slice::from_raw_parts(glyphrun.glyphAdvances, glyph_count) });
        let glyph_offsets = (!glyphrun.glyphOffsets.is_null())
            .then(|| unsafe { std::slice::from_raw_parts(glyphrun.glyphOffsets, glyph_count) });
        let cluster_map = if desc.clusterMap.is_null() || desc.stringLength == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(desc.clusterMap, desc.stringLength as usize) }
        };

        let mut utf16_idx = desc.textPosition as usize;
        let mut glyphs = Vec::with_capacity(glyph_count);
        if cluster_map.is_empty() {
            context.index_converter.advance_to_utf16_ix(utf16_idx);
            for (gi, &gid) in glyph_ids.iter().enumerate() {
                let offset = glyph_offsets.map_or(DWRITE_GLYPH_OFFSET::default(), |o| o[gi]);
                let advance = glyph_advances.map_or(0.0, |a| a[gi]);
                glyphs.push(ShapedGlyph {
                    id: GlyphId(gid as u32),
                    position: point(
                        px(context.width + offset.advanceOffset),
                        px(-offset.ascenderOffset),
                    ),
                    index: context.index_converter.utf8_ix,
                    is_emoji: false,
                });
                context.width += advance;
            }
        } else {
            let mut cm_idx = 0usize;
            while cm_idx < cluster_map.len() {
                let cur_glyph = cluster_map[cm_idx] as usize;
                let start_cm = cm_idx;
                cm_idx += 1;
                while cm_idx < cluster_map.len() && cluster_map[cm_idx] as usize == cur_glyph {
                    cm_idx += 1;
                }
                let cluster_utf16_len = cm_idx - start_cm;
                let next_glyph = if cm_idx < cluster_map.len() {
                    cluster_map[cm_idx] as usize
                } else {
                    glyph_count
                };
                let cluster_glyph_count = next_glyph.saturating_sub(cur_glyph);
                context.index_converter.advance_to_utf16_ix(utf16_idx);
                utf16_idx += cluster_utf16_len;
                for offset_in_cluster in 0..cluster_glyph_count {
                    let Some(gi) = cur_glyph.checked_add(offset_in_cluster) else {
                        break;
                    };
                    if gi >= glyph_count {
                        break;
                    }
                    let offset = glyph_offsets.map_or(DWRITE_GLYPH_OFFSET::default(), |o| o[gi]);
                    let advance = glyph_advances.map_or(0.0, |a| a[gi]);
                    glyphs.push(ShapedGlyph {
                        id: GlyphId(glyph_ids[gi] as u32),
                        position: point(
                            px(context.width + offset.advanceOffset),
                            px(-offset.ascenderOffset),
                        ),
                        index: context.index_converter.utf8_ix,
                        is_emoji: false,
                    });
                    context.width += advance;
                }
            }
        }
        context.runs.push(ShapedRun { font_id, glyphs });
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_UNDERLINE,
        _: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Err(Error::new(E_NOTIMPL, "DrawUnderline unimplemented"))
    }

    fn DrawStrikethrough(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: *const DWRITE_STRIKETHROUGH,
        _: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Err(Error::new(E_NOTIMPL, "DrawStrikethrough unimplemented"))
    }

    fn DrawInlineObject(
        &self,
        _: *const c_void,
        _: f32,
        _: f32,
        _: Ref<IDWriteInlineObject>,
        _: BOOL,
        _: BOOL,
        _: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Err(Error::new(E_NOTIMPL, "DrawInlineObject unimplemented"))
    }
}

struct Win7IndexConverter<'a> {
    text: &'a str,
    utf8_ix: usize,
    utf16_ix: usize,
}

impl<'a> Win7IndexConverter<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            utf8_ix: 0,
            utf16_ix: 0,
        }
    }

    fn advance_to_utf16_ix(&mut self, utf16_target: usize) {
        for (ix, c) in self.text[self.utf8_ix..].char_indices() {
            if self.utf16_ix >= utf16_target {
                self.utf8_ix += ix;
                return;
            }
            self.utf16_ix += c.len_utf16();
        }
        self.utf8_ix = self.text.len();
    }
}

fn is_line_separator(ch: char) -> bool {
    matches!(ch, '\u{2028}' | '\u{2029}' | '\r' | '\n')
}

fn get_font_names_win7(collection: &IDWriteFontCollection, locale: &HSTRING) -> Vec<String> {
    let mut result = Vec::new();
    unsafe {
        let count = collection.GetFontFamilyCount();
        for i in 0..count {
            let Ok(family) = collection.GetFontFamily(i) else {
                continue;
            };
            let Ok(names) = family.GetFamilyNames() else {
                continue;
            };
            if let Some(name) = read_localized_name(&names, locale) {
                result.push(name);
            }
        }
    }
    result
}

fn read_localized_name(names: &IDWriteLocalizedStrings, locale: &HSTRING) -> Option<String> {
    unsafe {
        let mut idx = 0u32;
        let mut exists = BOOL(0);
        if names.FindLocaleName(locale, &mut idx, &mut exists).is_err() || !exists.as_bool() {
            let en = w!("en-us");
            if names.FindLocaleName(en, &mut idx, &mut exists).is_err() || !exists.as_bool() {
                idx = 0;
            }
        }
        let len = names.GetStringLength(idx).ok()? as usize;
        let mut buf = vec![0u16; len + 1];
        names.GetString(idx, &mut buf).ok()?;
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..nul]))
    }
}

fn get_system_subpixel_rendering() -> bool {
    let mut smoothing = BOOL(0);
    let mut smoothing_type = 0u32;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETFONTSMOOTHING,
            0,
            Some((&raw mut smoothing).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let _ = SystemParametersInfoW(
            SPI_GETFONTSMOOTHINGTYPE,
            0,
            Some((&raw mut smoothing_type).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    smoothing.as_bool() && smoothing_type == FE_FONTSMOOTHINGCLEARTYPE
}

fn get_system_ui_font_name() -> SharedString {
    unsafe {
        let mut info = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            info.cbSize,
            Some((&raw mut info).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            let lf: LOGFONTW = info.lfMessageFont;
            let len = lf
                .lfFaceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(lf.lfFaceName.len());
            let name = String::from_utf16_lossy(&lf.lfFaceName[..len]);
            if !name.is_empty() {
                return name.into();
            }
        }
    }
    "Segoe UI".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    #[::core::prelude::v1::test]
    fn win7_directwrite_layouts_and_rasterizes_cjk_and_latin() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let ts = DirectWriteWin7TextSystem::new().expect("DirectWrite 1.0 init");
        let names = ts.all_font_names();
        assert!(!names.is_empty(), "expected installed system fonts");

        let font = Font {
            family: ".SystemUIFont".into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        };
        let font_id = ts.font_id(&font).expect("resolve .SystemUIFont");
        let metrics = ts.font_metrics(font_id);
        assert!(metrics.units_per_em > 0);
        assert!(metrics.ascent > 0.0);

        let text = "你好 Mono\t123";
        let layout = ts.layout_line(
            text,
            px(16.0),
            &[FontRun {
                len: text.len(),
                font_id,
            }],
        );
        assert!(layout.width > px(0.0));
        assert!(!layout.runs.is_empty());

        let first_run = &layout.runs[0];
        let first_glyph = first_run
            .glyphs
            .iter()
            .find(|g| g.id.0 != 0)
            .expect("non-zero glyph");
        let params = RenderGlyphParams {
            font_id: first_run.font_id,
            glyph_id: first_glyph.id,
            font_size: px(16.0),
            subpixel_variant: Point { x: 0, y: 0 },
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = ts
            .glyph_raster_bounds(&params)
            .expect("glyph_raster_bounds");
        assert!(!bounds.is_empty());
        let (sz, pixels) = ts
            .rasterize_glyph(&params, bounds)
            .expect("rasterize_glyph grayscale");
        assert_eq!(pixels.len(), (sz.width.0 * sz.height.0) as usize);

        let subpixel_params = RenderGlyphParams {
            subpixel_rendering: true,
            ..params
        };
        let sp_bounds = ts
            .glyph_raster_bounds(&subpixel_params)
            .expect("glyph_raster_bounds subpixel");
        let (sp_sz, sp_pixels) = ts
            .rasterize_glyph(&subpixel_params, sp_bounds)
            .expect("rasterize_glyph subpixel");
        assert_eq!(sp_pixels.len(), (sp_sz.width.0 * sp_sz.height.0 * 4) as usize);
    }
}
