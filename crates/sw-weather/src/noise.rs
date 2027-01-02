//! OpenSimplex2 noise (CC0 reference port).

/// K.jpg's OpenSimplex 2 faster variant (`OpenSimplex2.java`), `f64` API.
pub struct OpenSimplex2 {
    seed: i64,
}

impl OpenSimplex2 {
    /// `seed` as `i64` bit pattern.
    pub fn new(seed: u64) -> Self {
        Self { seed: seed as i64 }
    }

    /// ≈[-1, 1]
    pub fn noise2(&self, x: f64, y: f64) -> f64 {
        noise2_impl(self.seed, x, y) as f64
    }

    /// ≈[-1, 1] (`noise3_ImproveXY` orientation).
    pub fn noise3(&self, x: f64, y: f64, z: f64) -> f64 {
        noise3_impl(self.seed, x, y, z) as f64
    }
}

/// Fractional Brownian motion, normalized by the sum of amplitudes to ≈[-1, 1].
pub fn fbm2(n: &OpenSimplex2, x: f64, y: f64, octaves: u32, lacunarity: f64, gain: f64) -> f64 {
    fbm(
        |nx, ny, _| n.noise2(nx, ny),
        x,
        y,
        0.0,
        octaves,
        lacunarity,
        gain,
    )
}

/// Fractional Brownian motion, normalized by the sum of amplitudes to ≈[-1, 1].
pub fn fbm3(
    n: &OpenSimplex2,
    x: f64,
    y: f64,
    z: f64,
    octaves: u32,
    lacunarity: f64,
    gain: f64,
) -> f64 {
    fbm(
        |nx, ny, nz| n.noise3(nx, ny, nz),
        x,
        y,
        z,
        octaves,
        lacunarity,
        gain,
    )
}

fn fbm(
    noise: impl Fn(f64, f64, f64) -> f64,
    x: f64,
    y: f64,
    z: f64,
    octaves: u32,
    lacunarity: f64,
    gain: f64,
) -> f64 {
    let mut amp = 1.0;
    let mut freq = 1.0;
    let mut sum = 0.0;
    let mut norm = 0.0;
    for _ in 0..octaves {
        sum += amp * noise(x * freq, y * freq, z * freq);
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    sum / norm
}

use std::{num::Wrapping, sync::OnceLock};

const PRIME_X: i64 = 0x5205402B9270C86F;
const PRIME_Y: i64 = 0x598CD327003817B5;
const PRIME_Z: i64 = 0x5BCC226E9FA0BACB;
const PRIME_W: i64 = 0x56CC5227E58F554B;
const HASH_MULTIPLIER: i64 = 0x53A3F72DEEC546F5;
const SEED_FLIP_3D: i64 = -0x52D547B2E96ED629;
const SEED_OFFSET_4D: i64 = 0xE83DC3E0DA7164D;

const ROOT2OVER2: f64 = 0.7071067811865476;
const SKEW_2D: f64 = 0.366025403784439;
const UNSKEW_2D: f64 = -0.21132486540518713;

const ROOT3OVER3: f64 = 0.577350269189626;
const FALLBACK_ROTATE_3D: f64 = 2.0 / 3.0;
const ROTATE_3D_ORTHOGONALIZER: f64 = UNSKEW_2D;

const SKEW_4D: f32 = -0.138196601125011;
const UNSKEW_4D: f32 = 0.309016994374947;
const LATTICE_STEP_4D: f32 = 0.2;

const N_GRADS_2D_EXPONENT: i32 = 7;
const N_GRADS_3D_EXPONENT: i32 = 8;
const N_GRADS_4D_EXPONENT: i32 = 9;
const N_GRADS_2D: i32 = 1 << N_GRADS_2D_EXPONENT;
const N_GRADS_3D: i32 = 1 << N_GRADS_3D_EXPONENT;
const N_GRADS_4D: i32 = 1 << N_GRADS_4D_EXPONENT;

const NORMALIZER_2D: f64 = 0.01001634121365712;
const NORMALIZER_3D: f64 = 0.07969837668935331;
const NORMALIZER_4D: f64 = 0.0220065933241897;

const RSQUARED_2D: f32 = 0.5;
const RSQUARED_3D: f32 = 0.6;
const RSQUARED_4D: f32 = 0.6;

fn noise2_impl(seed: i64, x: f64, y: f64) -> f32 {
    // Get points for A2* lattice
    let s = SKEW_2D * (x + y);
    let xs = x + s;
    let ys = y + s;

    noise2_UnskewedBase(seed, xs, ys)
}

fn noise2_UnskewedBase(seed: i64, xs: f64, ys: f64) -> f32 {
    let seed = Wrapping(seed);

    // Get base points and offsets.
    let xsb = fastFloor(xs);
    let ysb = fastFloor(ys);
    let xi = (xs - xsb as f64) as f32;
    let yi = (ys - ysb as f64) as f32;

    // Prime pre-multiplication for hash.
    let xsbp = Wrapping(xsb as i64) * Wrapping(PRIME_X);
    let ysbp = Wrapping(ysb as i64) * Wrapping(PRIME_Y);

    // Unskew.
    let t = (xi + yi) * UNSKEW_2D as f32;
    let dx0 = xi + t;
    let dy0 = yi + t;

    // First vertex.
    let mut value = 0.0;
    let a0 = RSQUARED_2D - dx0 * dx0 - dy0 * dy0;
    if a0 > 0.0 {
        value = (a0 * a0) * (a0 * a0) * grad2(seed, xsbp, ysbp, dx0, dy0);
    }

    // Second vertex.
    let a1 = (2.0 * (1.0 + 2.0 * UNSKEW_2D) * (1.0 / UNSKEW_2D + 2.0)) as f32 * t
        + ((-2.0 * (1.0 + 2.0 * UNSKEW_2D) * (1.0 + 2.0 * UNSKEW_2D)) as f32 + a0);
    if a1 > 0.0 {
        let dx1 = dx0 - (1.0 + 2.0 * UNSKEW_2D) as f32;
        let dy1 = dy0 - (1.0 + 2.0 * UNSKEW_2D) as f32;
        value += (a1 * a1)
            * (a1 * a1)
            * grad2(
                seed,
                xsbp + Wrapping(PRIME_X),
                ysbp + Wrapping(PRIME_Y),
                dx1,
                dy1,
            );
    }

    // Third vertex.
    if dy0 > dx0 {
        let dx2 = dx0 - UNSKEW_2D as f32;
        let dy2 = dy0 - (UNSKEW_2D + 1.0) as f32;
        let a2 = RSQUARED_2D - dx2 * dx2 - dy2 * dy2;
        if a2 > 0.0 {
            value += (a2 * a2) * (a2 * a2) * grad2(seed, xsbp, ysbp + Wrapping(PRIME_Y), dx2, dy2);
        }
    } else {
        let dx2 = dx0 - (UNSKEW_2D + 1.0) as f32;
        let dy2 = dy0 - UNSKEW_2D as f32;
        let a2 = RSQUARED_2D - dx2 * dx2 - dy2 * dy2;
        if a2 > 0.0 {
            value += (a2 * a2) * (a2 * a2) * grad2(seed, xsbp + Wrapping(PRIME_X), ysbp, dx2, dy2);
        }
    }

    value
}

fn noise3_impl(seed: i64, x: f64, y: f64, z: f64) -> f32 {
    // Re-orient the cubic lattices without skewing, so Z points up the main lattice diagonal,
    // and the planes formed by XY are moved far out of alignment with the cube faces.
    // Orthonormal rotation. Not a skew transform.
    let xy = x + y;
    let s2 = xy * ROTATE_3D_ORTHOGONALIZER;
    let zz = z * ROOT3OVER3;
    let xr = x + s2 + zz;
    let yr = y + s2 + zz;
    let zr = xy * -ROOT3OVER3 + zz;

    // Evaluate both lattices to form a BCC lattice.
    noise3_UnrotatedBase(seed, xr, yr, zr)
}

fn noise3_UnrotatedBase(seed: i64, xr: f64, yr: f64, zr: f64) -> f32 {
    let mut seed = Wrapping(seed);

    // Get base points and offsets.
    let xrb = fastRound(xr);
    let yrb = fastRound(yr);
    let zrb = fastRound(zr);
    let mut xri = (xr - xrb as f64) as f32;
    let mut yri = (yr - yrb as f64) as f32;
    let mut zri = (zr - zrb as f64) as f32;

    // -1 if positive, 1 if negative.
    let mut xNSign = (-1.0 - xri) as i32 | 1;
    let mut yNSign = (-1.0 - yri) as i32 | 1;
    let mut zNSign = (-1.0 - zri) as i32 | 1;

    // Compute absolute values, using the above as a shortcut. This was faster in my tests for some reason.
    let mut ax0 = xNSign as f32 * -xri;
    let mut ay0 = yNSign as f32 * -yri;
    let mut az0 = zNSign as f32 * -zri;

    // Prime pre-multiplication for hash.
    let mut xrbp = Wrapping(xrb as i64) * Wrapping(PRIME_X);
    let mut yrbp = Wrapping(yrb as i64) * Wrapping(PRIME_Y);
    let mut zrbp = Wrapping(zrb as i64) * Wrapping(PRIME_Z);

    // Loop: Pick an edge on each lattice copy.
    let mut value = 0.0;
    let mut a = (RSQUARED_3D - xri * xri) - (yri * yri + zri * zri);
    for l in 0.. {
        // Closest point on cube.
        if a > 0.0 {
            value += (a * a) * (a * a) * grad3(seed, xrbp, yrbp, zrbp, xri, yri, zri);
        }

        // Second-closest point.
        if ax0 >= ay0 && ax0 >= az0 {
            let mut b = a + ax0 + ax0;
            if b > 1.0 {
                b -= 1.0;
                value += (b * b)
                    * (b * b)
                    * grad3(
                        seed,
                        xrbp - Wrapping(xNSign as i64) * Wrapping(PRIME_X),
                        yrbp,
                        zrbp,
                        xri + xNSign as f32,
                        yri,
                        zri,
                    );
            }
        } else if ay0 > ax0 && ay0 >= az0 {
            let mut b = a + ay0 + ay0;
            if b > 1.0 {
                b -= 1.0;
                value += (b * b)
                    * (b * b)
                    * grad3(
                        seed,
                        xrbp,
                        yrbp - Wrapping(yNSign as i64) * Wrapping(PRIME_Y),
                        zrbp,
                        xri,
                        yri + yNSign as f32,
                        zri,
                    );
            }
        } else {
            let mut b = a + az0 + az0;
            if b > 1.0 {
                b -= 1.0;
                value += (b * b)
                    * (b * b)
                    * grad3(
                        seed,
                        xrbp,
                        yrbp,
                        zrbp - Wrapping(zNSign as i64) * Wrapping(PRIME_Z),
                        xri,
                        yri,
                        zri + zNSign as f32,
                    );
            }
        }

        // Break from loop if we're done, skipping updates below.
        if l == 1 {
            break;
        }

        // Update absolute value.
        ax0 = 0.5 - ax0;
        ay0 = 0.5 - ay0;
        az0 = 0.5 - az0;

        // Update relative coordinate.
        xri = xNSign as f32 * ax0;
        yri = yNSign as f32 * ay0;
        zri = zNSign as f32 * az0;

        // Update falloff.
        a += (0.75 - ax0) - (ay0 + az0);

        // Update prime for hash.
        xrbp += (xNSign as i64 >> 1) & PRIME_X;
        yrbp += (yNSign as i64 >> 1) & PRIME_Y;
        zrbp += (zNSign as i64 >> 1) & PRIME_Z;

        // Update the reverse sign indicators.
        xNSign = -xNSign;
        yNSign = -yNSign;
        zNSign = -zNSign;

        // And finally update the seed for the other lattice copy.
        seed ^= SEED_FLIP_3D;
    }

    value
}

/*
    Utility
*/

fn grad2(seed: Wrapping<i64>, xsvp: Wrapping<i64>, ysvp: Wrapping<i64>, dx: f32, dy: f32) -> f32 {
    let mut hash = seed ^ xsvp ^ ysvp;
    hash *= HASH_MULTIPLIER;
    hash ^= hash.0 >> (64 - N_GRADS_2D_EXPONENT + 1);
    let gi = (hash.0 as i32 & ((N_GRADS_2D - 1) << 1)) as usize;
    let grads = &getGradients().gradients2D;
    grads[gi | 0] * dx + grads[gi | 1] * dy
}

fn grad3(
    seed: Wrapping<i64>,
    xrvp: Wrapping<i64>,
    yrvp: Wrapping<i64>,
    zrvp: Wrapping<i64>,
    dx: f32,
    dy: f32,
    dz: f32,
) -> f32 {
    let mut hash = (seed ^ xrvp) ^ (yrvp ^ zrvp);
    hash *= HASH_MULTIPLIER;
    hash ^= hash.0 >> (64 - N_GRADS_3D_EXPONENT + 2);
    let gi = (hash.0 as i32 & ((N_GRADS_3D - 1) << 2)) as usize;
    let grads = &getGradients().gradients3D;
    grads[gi | 0] * dx + grads[gi | 1] * dy + grads[gi | 2] * dz
}

fn fastFloor(x: f64) -> i32 {
    let xi = x as i32;
    if x < xi as f64 { xi - 1 } else { xi }
}

fn fastRound(x: f64) -> i32 {
    if x < 0.0 {
        (x - 0.5) as i32
    } else {
        (x + 0.5) as i32
    }
}

/*
    gradients
*/

struct Gradients {
    gradients2D: Vec<f32>,
    gradients3D: Vec<f32>,
}

static GRADIENTS: OnceLock<Gradients> = OnceLock::new();

fn getGradients() -> &'static Gradients {
    GRADIENTS.get_or_init(initGradients)
}

fn initGradients() -> Gradients {
    let gradients2D: Vec<_> = GRAD2_SRC
        .into_iter()
        .map(|v| (v / NORMALIZER_2D) as f32)
        .collect::<Vec<_>>() // cache divisions
        .into_iter()
        .cycle()
        .take((N_GRADS_2D * 2) as usize)
        .collect();

    let gradients3D: Vec<_> = GRAD3_SRC
        .into_iter()
        .map(|v| (v / NORMALIZER_3D) as f32)
        .collect::<Vec<_>>() // cache divisions
        .into_iter()
        .cycle()
        .take((N_GRADS_3D * 4) as usize)
        .collect();

    Gradients {
        gradients2D,
        gradients3D,
    }
}

#[rustfmt::skip]
const GRAD2_SRC: &[f64] = &[
     0.38268343236509,   0.923879532511287,
     0.923879532511287,  0.38268343236509,
     0.923879532511287, -0.38268343236509,
     0.38268343236509,  -0.923879532511287,
    -0.38268343236509,  -0.923879532511287,
    -0.923879532511287, -0.38268343236509,
    -0.923879532511287,  0.38268343236509,
    -0.38268343236509,   0.923879532511287,
    //-------------------------------------//
     0.130526192220052,  0.99144486137381,
     0.608761429008721,  0.793353340291235,
     0.793353340291235,  0.608761429008721,
     0.99144486137381,   0.130526192220051,
     0.99144486137381,  -0.130526192220051,
     0.793353340291235, -0.60876142900872,
     0.608761429008721, -0.793353340291235,
     0.130526192220052, -0.99144486137381,
    -0.130526192220052, -0.99144486137381,
    -0.608761429008721, -0.793353340291235,
    -0.793353340291235, -0.608761429008721,
    -0.99144486137381,  -0.130526192220052,
    -0.99144486137381,   0.130526192220051,
    -0.793353340291235,  0.608761429008721,
    -0.608761429008721,  0.793353340291235,
    -0.130526192220052,  0.99144486137381,
];

#[rustfmt::skip]
const GRAD3_SRC: &[f64] = &[
     2.22474487139,       2.22474487139,      -1.0,                 0.0,
     2.22474487139,       2.22474487139,       1.0,                 0.0,
     3.0862664687972017,  1.1721513422464978,  0.0,                 0.0,
     1.1721513422464978,  3.0862664687972017,  0.0,                 0.0,
    -2.22474487139,       2.22474487139,      -1.0,                 0.0,
    -2.22474487139,       2.22474487139,       1.0,                 0.0,
    -1.1721513422464978,  3.0862664687972017,  0.0,                 0.0,
    -3.0862664687972017,  1.1721513422464978,  0.0,                 0.0,
    -1.0,                -2.22474487139,      -2.22474487139,       0.0,
     1.0,                -2.22474487139,      -2.22474487139,       0.0,
     0.0,                -3.0862664687972017, -1.1721513422464978,  0.0,
     0.0,                -1.1721513422464978, -3.0862664687972017,  0.0,
    -1.0,                -2.22474487139,       2.22474487139,       0.0,
     1.0,                -2.22474487139,       2.22474487139,       0.0,
     0.0,                -1.1721513422464978,  3.0862664687972017,  0.0,
     0.0,                -3.0862664687972017,  1.1721513422464978,  0.0,
    //--------------------------------------------------------------------//
    -2.22474487139,      -2.22474487139,      -1.0,                 0.0,
    -2.22474487139,      -2.22474487139,       1.0,                 0.0,
    -3.0862664687972017, -1.1721513422464978,  0.0,                 0.0,
    -1.1721513422464978, -3.0862664687972017,  0.0,                 0.0,
    -2.22474487139,      -1.0,                -2.22474487139,       0.0,
    -2.22474487139,       1.0,                -2.22474487139,       0.0,
    -1.1721513422464978,  0.0,                -3.0862664687972017,  0.0,
    -3.0862664687972017,  0.0,                -1.1721513422464978,  0.0,
    -2.22474487139,      -1.0,                 2.22474487139,       0.0,
    -2.22474487139,       1.0,                 2.22474487139,       0.0,
    -3.0862664687972017,  0.0,                 1.1721513422464978,  0.0,
    -1.1721513422464978,  0.0,                 3.0862664687972017,  0.0,
    -1.0,                 2.22474487139,      -2.22474487139,       0.0,
     1.0,                 2.22474487139,      -2.22474487139,       0.0,
     0.0,                 1.1721513422464978, -3.0862664687972017,  0.0,
     0.0,                 3.0862664687972017, -1.1721513422464978,  0.0,
    -1.0,                 2.22474487139,       2.22474487139,       0.0,
     1.0,                 2.22474487139,       2.22474487139,       0.0,
     0.0,                 3.0862664687972017,  1.1721513422464978,  0.0,
     0.0,                 1.1721513422464978,  3.0862664687972017,  0.0,
     2.22474487139,      -2.22474487139,      -1.0,                 0.0,
     2.22474487139,      -2.22474487139,       1.0,                 0.0,
     1.1721513422464978, -3.0862664687972017,  0.0,                 0.0,
     3.0862664687972017, -1.1721513422464978,  0.0,                 0.0,
     2.22474487139,      -1.0,                -2.22474487139,       0.0,
     2.22474487139,       1.0,                -2.22474487139,       0.0,
     3.0862664687972017,  0.0,                -1.1721513422464978,  0.0,
     1.1721513422464978,  0.0,                -3.0862664687972017,  0.0,
     2.22474487139,      -1.0,                 2.22474487139,       0.0,
     2.22474487139,       1.0,                 2.22474487139,       0.0,
     1.1721513422464978,  0.0,                 3.0862664687972017,  0.0,
     3.0862664687972017,  0.0,                 1.1721513422464978,  0.0,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_noise2_seed_42() {
        let n = OpenSimplex2::new(42);
        assert_eq!(
            [
                n.noise2(0.0, 0.0),
                n.noise2(12.5, 37.25),
                n.noise2(-4.125, 88.0),
                n.noise2(1000.0, -500.0),
                n.noise2(0.001, 0.002),
            ],
            [
                0.0,
                -0.478_892_982_006_073,
                0.453_651_040_792_465_2,
                -0.064_104_489_982_128_14,
                -0.006_101_940_292_865_038,
            ]
        );
    }

    #[test]
    fn golden_noise3_seed_42() {
        let n = OpenSimplex2::new(42);
        assert_eq!(
            [
                n.noise3(0.0, 0.0, 0.0),
                n.noise3(12.5, 37.25, 5.0),
                n.noise3(-4.125, 88.0, -2.0),
                n.noise3(1000.0, -500.0, 100.0),
                n.noise3(0.001, 0.002, 0.003),
            ],
            [
                0.0,
                0.384_284_317_493_438_7,
                0.354_205_250_740_051_27,
                -0.227_477_669_715_881_35,
                -0.004_623_973_276_466_131,
            ]
        );
    }

    #[test]
    fn noise_range_over_samples() {
        let n = OpenSimplex2::new(99);
        for i in 0..100_000 {
            let x = (i % 317) as f64 * 0.13;
            let y = (i % 419) as f64 * 0.17;
            let z = (i % 503) as f64 * 0.11;
            let v2 = n.noise2(x, y);
            let v3 = n.noise3(x, y, z);
            assert!((-1.05..=1.05).contains(&v2), "noise2 out of range: {v2}");
            assert!((-1.05..=1.05).contains(&v3), "noise3 out of range: {v3}");
        }
    }

    #[test]
    fn noise_continuity() {
        let n = OpenSimplex2::new(1);
        let eps = 1e-4;
        for &(x, y, z) in &[(0.5, 0.5, 0.5), (10.0, -3.0, 7.0), (100.0, 200.0, 5.0)] {
            let d2 = (n.noise2(x + eps, y) - n.noise2(x, y)).abs();
            let d3 = (n.noise3(x + eps, y, z) - n.noise3(x, y, z)).abs();
            assert!(d2 < 0.05, "noise2 discontinuity: {d2}");
            assert!(d3 < 0.05, "noise3 discontinuity: {d3}");
        }
    }
}
