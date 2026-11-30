//! Perceptually uniform Oklab / OKLCH color math used by theme derivation.
//!
//! Blending and contrast-lifting in sRGB pulls chromatic hues toward muddy grey
//! or chalky pink. Performing surface interpolation and contrast bisection in
//! Oklab/OKLCH preserves each theme's hue and chroma while still meeting exact
//! WCAG luminance-contrast floors.

use super::contrast;

#[inline]
fn srgb_to_linear(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Converts a packed 24-bit sRGB color (`0xRRGGBB`) to Oklab `(L, a, b)`.
pub(super) fn rgb_to_oklab(rgb: u32) -> (f32, f32, f32) {
    let r = srgb_to_linear((rgb >> 16) as u8);
    let g = srgb_to_linear((rgb >> 8) as u8);
    let b = srgb_to_linear(rgb as u8);

    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    (
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    )
}

#[inline]
fn oklab_to_linear_srgb(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    (
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
    )
}

#[inline]
fn in_srgb_gamut(r: f32, g: f32, b: f32) -> bool {
    const EPS: f32 = 1e-4;
    (-EPS..=1.0 + EPS).contains(&r)
        && (-EPS..=1.0 + EPS).contains(&g)
        && (-EPS..=1.0 + EPS).contains(&b)
}

/// Converts Oklab `(L, a, b)` to packed 24-bit sRGB, preserving `L` and hue by
/// scaling chroma inward whenever the requested point lies outside the sRGB gamut.
pub(super) fn oklab_to_rgb(l: f32, a: f32, b: f32) -> u32 {
    let l = l.clamp(0.0, 1.0);
    if l <= 1e-5 {
        return 0x000000;
    }
    if l >= 1.0 - 1e-5 {
        return 0xffffff;
    }

    let (r, g, b_lin) = oklab_to_linear_srgb(l, a, b);
    let (r, g, b_lin) = if in_srgb_gamut(r, g, b_lin) {
        (r, g, b_lin)
    } else {
        // Binary search the maximum chroma factor in [0, 1] that fits inside sRGB.
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..14 {
            let mid = 0.5 * (lo + hi);
            let (cr, cg, cb) = oklab_to_linear_srgb(l, a * mid, b * mid);
            if in_srgb_gamut(cr, cg, cb) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        oklab_to_linear_srgb(l, a * lo, b * lo)
    };

    ((linear_to_srgb(r) as u32) << 16)
        | ((linear_to_srgb(g) as u32) << 8)
        | (linear_to_srgb(b_lin) as u32)
}

/// Perceptually uniform blend between two packed sRGB colors in Oklab space.
pub fn oklab_mix(c1: u32, c2: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return c1 & 0xff_ffff;
    }
    if t >= 1.0 {
        return c2 & 0xff_ffff;
    }
    let (l1, a1, b1) = rgb_to_oklab(c1);
    let (l2, a2, b2) = rgb_to_oklab(c2);
    oklab_to_rgb(
        l1 + (l2 - l1) * t,
        a1 + (a2 - a1) * t,
        b1 + (b2 - b1) * t,
    )
}

/// Shifts `seed`'s OKLCH lightness (preserving hue and keeping as much chroma
/// as the sRGB gamut allows) until it reaches at least `floor` contrast against
/// `against`. Returns `seed` unchanged when it already clears `floor`.
pub(super) fn oklch_legible_ink(against: u32, seed: u32, floor: f32) -> u32 {
    if contrast(seed, against) >= floor {
        return seed & 0xff_ffff;
    }
    let (l0, a0, b0) = rgb_to_oklab(seed);
    let lighter = contrast(0xffffff, against) >= contrast(0x000000, against);
    let target_l = if lighter { 1.0f32 } else { 0.0f32 };

    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        let l = l0 + (target_l - l0) * mid;
        let candidate = oklab_to_rgb(l, a0, b0);
        if contrast(candidate, against) >= floor {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let l = l0 + (target_l - l0) * hi;
    let candidate = oklab_to_rgb(l, a0, b0);
    if contrast(candidate, against) >= floor {
        candidate
    } else if lighter {
        0xffffff
    } else {
        0x000000
    }
}

/// Gently harmonizes a semantic seed (danger / success / warning) with the
/// theme's neutral temperature without touching terminal ANSI colors.
///
/// The nudge is clamped to a small chromaticity radius so red, green and amber
/// always remain unmistakably distinct even on strongly tinted themes.
pub(super) fn temper_semantic(seed: u32, bg: u32, fg: u32) -> u32 {
    let (ls, as_, bs) = rgb_to_oklab(seed);
    let (_, ab, bb) = rgb_to_oklab(bg);
    let (_, af, bf) = rgb_to_oklab(fg);
    // Average neutral tint of the theme canvas and ink, capped so extreme
    // monochrome-tinted themes cannot bend a semantic hue into another role.
    let tint_a = 0.65 * ab + 0.35 * af;
    let tint_b = 0.65 * bb + 0.35 * bf;
    let mag = (tint_a * tint_a + tint_b * tint_b).sqrt();
    let max_tint = 0.025f32;
    let scale = if mag > max_tint { max_tint / mag } else { 1.0 };
    let (ta, tb) = (tint_a * scale, tint_b * scale);
    // Keep ~92% of seed chroma for Zed-like restraint and add a subtle ambient cast.
    oklab_to_rgb(ls, as_ * 0.92 + ta * 0.45, bs * 0.92 + tb * 0.45)
}
