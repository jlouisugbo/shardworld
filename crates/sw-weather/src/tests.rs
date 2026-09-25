use sw_core::{ChunkRect, Layout, LayoutKind, ShardId, Tick};

use crate::config::WeatherConfig;
use crate::{WeatherLattice, WeatherModel};

fn tiny_layout() -> Layout {
    Layout::new(LayoutKind::Grid, 96, 32, 3, 3, 0)
}

fn default_layout() -> Layout {
    Layout::new(LayoutKind::Grid, 288, 96, 3, 3, 0)
}

fn test_config() -> WeatherConfig {
    WeatherConfig::from_default_toml()
}

fn storm_config() -> WeatherConfig {
    let mut cfg = test_config();
    cfg.time_scale_ticks = 1.0e12;
    cfg
}

#[test]
fn shared_points_identical_tiny_and_default() {
    let cfg = test_config();
    let model = WeatherModel::new(1, cfg);
    for layout in [tiny_layout(), default_layout()] {
        let s0 = layout.rect(ShardId(0));
        let s1 = layout.rect(ShardId(1));
        for t in [Tick(0), Tick(20), Tick(100), Tick(999), Tick(2000)] {
            let l0 = WeatherLattice::for_area(&model, s0, t);
            let l1 = WeatherLattice::for_area(&model, s1, t);
            let overlap = overlap_rect(s0, s1);
            for i in lattice_i_range(&overlap, model.config().lattice_spacing_blocks) {
                for j in lattice_j_range(&overlap, model.config().lattice_spacing_blocks) {
                    if l0.covers_lattice_point(i, j) && l1.covers_lattice_point(i, j) {
                        assert_eq!(
                            l0.lattice_point(i, j),
                            l1.lattice_point(i, j),
                            "layout={:?} tick={} i={} j={}",
                            layout.kind(),
                            t.0,
                            i,
                            j
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn rain_continuous_across_seam_e31() {
    let layout = tiny_layout();
    let model = WeatherModel::new(1, test_config());
    let s0 = layout.rect(ShardId(0));
    let s1 = layout.rect(ShardId(1));
    for tick in (0..2000).step_by(20) {
        let t = Tick(tick);
        let mut l0 = WeatherLattice::for_area(&model, s0, t);
        let mut l1 = WeatherLattice::for_area(&model, s1, t);
        for z in (0..1536).step_by(7) {
            let z = z as f64;
            let rain0 = l0.at(&model, 512.0 - 1e-6, z).rain;
            let rain1 = l1.at(&model, 512.0, z).rain;
            assert!(
                (rain0 - rain1).abs() < 0.01,
                "tick={tick} z={z}: rain0={rain0} rain1={rain1}"
            );
        }
    }
}

#[test]
fn storms_move_with_wind() {
    let model = WeatherModel::new(7, storm_config());
    let t = Tick(5_000);
    let t2 = Tick(5_100);
    let (wx1, wz1) = model.wind_offset(t);
    let (wx2, wz2) = model.wind_offset(t2);
    let dwx = wx2 - wx1;
    let dwz = wz2 - wz1;

    let mut sum_xy = 0.0;
    let mut sum_x2 = 0.0;
    let mut sum_y2 = 0.0;
    for ix in 0..20 {
        for iz in 0..20 {
            let x = ix as f64 * 100.0;
            let z = iz as f64 * 100.0;
            let h1 = model.sample_exact(x, z, t).humidity;
            let h2 = model.sample_exact(x + dwx, z + dwz, t2).humidity;
            sum_xy += h1 * h2;
            sum_x2 += h1 * h1;
            sum_y2 += h2 * h2;
        }
    }
    let correlation = sum_xy / (sum_x2 * sum_y2).sqrt();
    assert!(correlation > 0.9, "correlation={correlation}");
}

#[test]
fn default_toml_weather_section_loads() {
    let cfg = test_config();
    assert_eq!(cfg.humidity_octaves, 4);
    assert_eq!(cfg.lattice_spacing_blocks, 64);
    assert_eq!(cfg.lattice_refresh_ticks, 20);
}

fn overlap_rect(a: ChunkRect, b: ChunkRect) -> ChunkRect {
    a.intersect(b)
}

fn lattice_i_range(rect: &ChunkRect, spacing: i32) -> std::ops::RangeInclusive<i32> {
    let bx0 = rect.x0 * sw_core::CHUNK_SIZE;
    let bx1 = rect.x1 * sw_core::CHUNK_SIZE - 1;
    let i_min = bx0.div_euclid(spacing);
    let i_max = bx1.div_euclid(spacing);
    i_min..=i_max
}

fn lattice_j_range(rect: &ChunkRect, spacing: i32) -> std::ops::RangeInclusive<i32> {
    let bz0 = rect.z0 * sw_core::CHUNK_SIZE;
    let bz1 = rect.z1 * sw_core::CHUNK_SIZE - 1;
    let j_min = bz0.div_euclid(spacing);
    let j_max = bz1.div_euclid(spacing);
    j_min..=j_max
}
