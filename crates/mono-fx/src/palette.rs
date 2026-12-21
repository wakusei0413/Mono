//! Perceptual Oklab color math and ambient mesh backdrop palette shared
//! across GPU (`shaders/backdrop.wgsl`) and CPU reference paths.

/// Perceptual color in Bjorn Ottosson's Oklab space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

impl Oklab {
    pub const fn new(l: f32, a: f32, b: f32) -> Self {
        Self { l, a, b }
    }

    pub fn from_lch(l: f32, c: f32, h: f32) -> Self {
        Self {
            l,
            a: c * h.cos(),
            b: c * h.sin(),
        }
    }

    pub fn chroma(self) -> f32 {
        self.a.hypot(self.b)
    }

    pub fn hue(self) -> f32 {
        self.b.atan2(self.a)
    }

    pub fn dist_sq(self, other: Self) -> f32 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        dl * dl + da * da + db * db
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            l: self.l + (other.l - self.l) * t,
            a: self.a + (other.a - self.a) * t,
            b: self.b + (other.b - self.b) * t,
        }
    }
}

/// Curated 4-role dark-surface palette extracted from an album cover.
#[derive(Debug, Clone, Copy)]
pub struct BackdropPalette {
    /// Deep ambient canvas foundation.
    pub base: Oklab,
    /// Hero glow positioned behind the album artwork on the left.
    pub primary: Oklab,
    /// Atmospheric wash sweeping behind the lyrics on the right/bottom-right.
    pub secondary: Oklab,
    /// Subtle luminous accent near the upper-right for depth.
    pub accent: Oklab,
    /// Gentle deterministic layout variation derived from the cover hue.
    pub seed_angle: f32,
}

impl BackdropPalette {
    /// Refined dark twilight slate used when a track has no cover art yet.
    pub fn default_neutral() -> Self {
        Self {
            base: srgb_u8_to_oklab(22, 26, 33),
            primary: srgb_u8_to_oklab(48, 59, 76),
            secondary: srgb_u8_to_oklab(33, 41, 54),
            accent: srgb_u8_to_oklab(58, 66, 84),
            seed_angle: 0.4,
        }
    }
}

/// Deterministic CPU reference implementation of the Oklab Gaussian mesh gradient.
pub fn render_mesh_bgra_cpu(palette: &BackdropPalette, width: u32, height: u32) -> Vec<u8> {
    struct Lobe {
        cx: f32,
        cy: f32,
        inv_rx2: f32,
        inv_ry2: f32,
        cos_t: f32,
        sin_t: f32,
        strength: f32,
        color: Oklab,
    }

    impl Lobe {
        #[allow(clippy::too_many_arguments)]
        fn new(
            cx: f32,
            cy: f32,
            rx: f32,
            ry: f32,
            angle: f32,
            strength: f32,
            color: Oklab,
        ) -> Self {
            Self {
                cx,
                cy,
                inv_rx2: 1.0 / (rx * rx),
                inv_ry2: 1.0 / (ry * ry),
                cos_t: angle.cos(),
                sin_t: angle.sin(),
                strength,
                color,
            }
        }

        #[inline]
        fn weight(&self, u: f32, v: f32) -> f32 {
            let dx = u - self.cx;
            let dy = v - self.cy;
            let rx = dx * self.cos_t + dy * self.sin_t;
            let ry = -dx * self.sin_t + dy * self.cos_t;
            let d2 = rx * rx * self.inv_rx2 + ry * ry * self.inv_ry2;
            self.strength * (-d2).exp()
        }
    }

    let jx = palette.seed_angle.cos() * 0.045;
    let jy = palette.seed_angle.sin() * 0.04;
    let deep_shadow = Oklab::from_lch(
        (palette.base.l * 0.72).clamp(0.10, 0.16),
        palette.base.chroma() * 0.75,
        palette.base.hue(),
    );

    let lobes = [
        Lobe::new(
            0.24 + jx,
            0.40 + jy,
            0.56,
            0.64,
            -0.35,
            1.35,
            palette.primary,
        ),
        Lobe::new(
            0.78 - jx * 0.8,
            0.66 - jy,
            0.64,
            0.58,
            0.42,
            1.15,
            palette.secondary,
        ),
        Lobe::new(
            0.74 + jy,
            0.18 - jx * 0.5,
            0.52,
            0.46,
            -0.55,
            0.88,
            palette.accent,
        ),
        Lobe::new(
            0.44 - jy * 0.6,
            0.22 + jx * 0.6,
            0.46,
            0.42,
            0.25,
            0.45,
            palette.primary.lerp(palette.accent, 0.5),
        ),
        Lobe::new(0.16, 0.94, 0.62, 0.40, 0.15, 0.95, deep_shadow),
    ];

    let base_weight = 0.52_f32;
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let inv_w = 1.0 / width.max(1) as f32;
    let inv_h = 1.0 / height.max(1) as f32;

    for y in 0..height {
        let v = (y as f32 + 0.5) * inv_h;
        let bottom_veil = smoothstep(0.66, 1.0, v) * 0.19;
        let top_veil = (1.0 - smoothstep(0.0, 0.16, v)) * 0.05;

        for x in 0..width {
            let u = (x as f32 + 0.5) * inv_w;

            let mut w_sum = base_weight;
            let mut l_sum = palette.base.l * base_weight;
            let mut a_sum = palette.base.a * base_weight;
            let mut b_sum = palette.base.b * base_weight;

            for lobe in &lobes {
                let w = lobe.weight(u, v);
                w_sum += w;
                l_sum += lobe.color.l * w;
                a_sum += lobe.color.a * w;
                b_sum += lobe.color.b * w;
            }

            let inv_w_sum = 1.0 / w_sum;
            let mut mixed = Oklab::new(l_sum * inv_w_sum, a_sum * inv_w_sum, b_sum * inv_w_sum);

            let right_calm = smoothstep(0.42, 0.96, u) * 0.08;
            let vx = (u - 0.46) * 1.15;
            let vy = (v - 0.45) * 1.15;
            let vignette = ((vx * vx + vy * vy) * 0.16).min(0.18);
            let shade = (1.0 - bottom_veil - top_veil - right_calm - vignette).clamp(0.55, 1.0);
            mixed.l *= shade;
            mixed.a *= 0.85 + 0.15 * shade;
            mixed.b *= 0.85 + 0.15 * shade;

            let (r, g, b) = oklab_to_srgb_f32(mixed);

            let dither = ign_triangular(x as f32, y as f32) * (1.25 / 255.0);
            let rb = ((r + dither).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let gb = ((g + dither).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let bb = ((b + dither).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;

            let idx = ((y * width + x) as usize) * 4;
            out[idx] = bb;
            out[idx + 1] = gb;
            out[idx + 2] = rb;
            out[idx + 3] = 255;
        }
    }

    out
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn ign_triangular(x: f32, y: f32) -> f32 {
    let n1 = (52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract();
    let n2 = (52.982_918 * (0.067_110_56 * (x + 17.0) + 0.005_837_15 * (y + 31.0)).fract()).fract();
    n1 - n2
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn srgb_u8_to_oklab(r: u8, g: u8, b: u8) -> Oklab {
    let r = srgb_to_linear(r as f32 / 255.0);
    let g = srgb_to_linear(g as f32 / 255.0);
    let b = srgb_to_linear(b as f32 / 255.0);

    let l = 0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    Oklab {
        l: 0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        a: 1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        b: 0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    }
}

#[inline]
pub fn oklab_to_linear_rgb(c: Oklab) -> (f32, f32, f32) {
    let l_ = c.l + 0.396_337_78 * c.a + 0.215_803_76 * c.b;
    let m_ = c.l - 0.105_561_346 * c.a - 0.063_854_17 * c.b;
    let s_ = c.l - 0.089_484_18 * c.a - 1.291_485_5 * c.b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r = 4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s;
    let g = -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s;
    let b = -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s;
    (r, g, b)
}

#[inline]
pub fn oklab_to_srgb_f32(c: Oklab) -> (f32, f32, f32) {
    let (r, g, b) = oklab_to_linear_rgb(c);
    (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
}
