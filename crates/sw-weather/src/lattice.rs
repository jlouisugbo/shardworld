use sw_core::{CHUNK_SIZE, ChunkRect, Tick};

use crate::config::WeatherConfig;
use crate::field::{WeatherModel, WeatherSample, sample_from_fields};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LatticeFields {
    humidity: f64,
    instability: f64,
    temperature: f64,
}

pub struct WeatherLattice {
    cfg: WeatherConfig,
    i0: i32,
    j0: i32,
    width: usize,
    height: usize,
    t_ref: Tick,
    samples: Vec<LatticeFields>,
    fallback_count: u64,
}

impl WeatherLattice {
    pub fn for_area(model: &WeatherModel, rect: ChunkRect, t: Tick) -> Self {
        let cfg = model.config().clone();
        let spacing = cfg.lattice_spacing_blocks;
        let margin = 1;
        let bx0 = rect.x0 * CHUNK_SIZE;
        let bx1 = rect.x1 * CHUNK_SIZE - 1;
        let bz0 = rect.z0 * CHUNK_SIZE;
        let bz1 = rect.z1 * CHUNK_SIZE - 1;
        let i_min = bx0.div_euclid(spacing) - margin;
        let i_max = bx1.div_euclid(spacing) + margin;
        let j_min = bz0.div_euclid(spacing) - margin;
        let j_max = bz1.div_euclid(spacing) + margin;
        let width = (i_max - i_min + 1) as usize;
        let height = (j_max - j_min + 1) as usize;
        let t_ref = refresh_tick(t, cfg.lattice_refresh_ticks);
        let mut lattice = Self {
            cfg,
            i0: i_min,
            j0: j_min,
            width,
            height,
            t_ref,
            samples: Vec::with_capacity(width * height),
            fallback_count: 0,
        };
        lattice.refresh(model, t);
        lattice
    }

    pub fn refresh(&mut self, model: &WeatherModel, t: Tick) {
        let t_ref = refresh_tick(t, self.cfg.lattice_refresh_ticks);
        if t_ref == self.t_ref && !self.samples.is_empty() {
            return;
        }
        self.t_ref = t_ref;
        self.samples.clear();
        let spacing = self.cfg.lattice_spacing_blocks as f64;
        for j in 0..self.height {
            for i in 0..self.width {
                let gi = self.i0 + i as i32;
                let gj = self.j0 + j as i32;
                let x = gi as f64 * spacing;
                let z = gj as f64 * spacing;
                let sample = model.sample_exact(x, z, t_ref);
                self.samples.push(LatticeFields {
                    humidity: sample.humidity,
                    instability: sample.instability,
                    temperature: sample.temperature,
                });
            }
        }
    }

    pub fn at(&mut self, model: &WeatherModel, x: f64, z: f64) -> WeatherSample {
        let spacing = self.cfg.lattice_spacing_blocks as f64;
        let fi = x / spacing;
        let fj = z / spacing;
        let i0 = fi.floor() as i32;
        let j0 = fj.floor() as i32;
        let fx = fi - i0 as f64;
        let fz = fj - j0 as f64;
        let corners = [
            self.lookup(i0, j0),
            self.lookup(i0 + 1, j0),
            self.lookup(i0, j0 + 1),
            self.lookup(i0 + 1, j0 + 1),
        ];
        if corners.iter().any(Option::is_none) {
            self.fallback_count += 1;
            return model.sample_exact(x, z, self.t_ref);
        }
        let c00 = corners[0].unwrap();
        let c10 = corners[1].unwrap();
        let c01 = corners[2].unwrap();
        let c11 = corners[3].unwrap();
        let humidity = bilinear(
            fx,
            fz,
            c00.humidity,
            c10.humidity,
            c01.humidity,
            c11.humidity,
        );
        let instability = bilinear(
            fx,
            fz,
            c00.instability,
            c10.instability,
            c01.instability,
            c11.instability,
        );
        let temperature = bilinear(
            fx,
            fz,
            c00.temperature,
            c10.temperature,
            c01.temperature,
            c11.temperature,
        );
        sample_from_fields(&self.cfg, humidity, instability, temperature)
    }

    pub fn t_ref(&self) -> Tick {
        self.t_ref
    }

    pub fn fallback_count(&self) -> u64 {
        self.fallback_count
    }

    #[cfg(test)]
    pub(crate) fn lattice_point(&self, i: i32, j: i32) -> Option<LatticeFields> {
        self.lookup(i, j)
    }

    #[cfg(test)]
    pub(crate) fn covers_lattice_point(&self, i: i32, j: i32) -> bool {
        self.lookup(i, j).is_some()
    }
}

fn refresh_tick(t: Tick, refresh: u64) -> Tick {
    let step = refresh.max(1);
    Tick(t.0 - (t.0 % step))
}

fn bilinear(fx: f64, fz: f64, c00: f64, c10: f64, c01: f64, c11: f64) -> f64 {
    let top = c00 + fx * (c10 - c00);
    let bottom = c01 + fx * (c11 - c01);
    top + fz * (bottom - top)
}

impl WeatherLattice {
    fn lookup(&self, i: i32, j: i32) -> Option<LatticeFields> {
        if i < self.i0 || j < self.j0 {
            return None;
        }
        let li = (i - self.i0) as usize;
        let lj = (j - self.j0) as usize;
        if li >= self.width || lj >= self.height {
            return None;
        }
        Some(self.samples[lj * self.width + li])
    }
}
