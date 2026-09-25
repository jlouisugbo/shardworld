use std::f64::consts::TAU;

use sw_core::{StreamKind, Tick, stream_seed};

use crate::config::WeatherConfig;
use crate::noise::{OpenSimplex2, fbm3};

const FBM_LACUNARITY: f64 = 2.0;
const FBM_GAIN: f64 = 0.5;

const FIELD_HUMIDITY: u64 = 1;
const FIELD_INSTABILITY: u64 = 2;
const FIELD_TEMPERATURE: u64 = 3;
const WIND_PHASES: u64 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WeatherKind {
    Clear,
    Overcast,
    Rain,
    Snow,
    Thunderstorm,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatherSample {
    pub humidity: f64,
    pub instability: f64,
    pub temperature: f64,
    pub kind: WeatherKind,
    pub rain: f64,
    pub thunder: f64,
}

struct Gust {
    omega: f64,
    phi: f64,
    psi: f64,
}

struct Wind {
    base_x: f64,
    base_z: f64,
    gust_amplitude: f64,
    gusts: [Gust; 3],
}

pub struct WeatherModel {
    cfg: WeatherConfig,
    h: OpenSimplex2,
    i: OpenSimplex2,
    t: OpenSimplex2,
    wind: Wind,
}

impl WeatherModel {
    pub fn new(world_seed: u64, cfg: WeatherConfig) -> Self {
        let h = OpenSimplex2::new(field_seed(world_seed, FIELD_HUMIDITY));
        let i = OpenSimplex2::new(field_seed(world_seed, FIELD_INSTABILITY));
        let t = OpenSimplex2::new(field_seed(world_seed, FIELD_TEMPERATURE));
        let wind = Wind::new(world_seed, &cfg);
        Self { cfg, h, i, t, wind }
    }

    pub fn config(&self) -> &WeatherConfig {
        &self.cfg
    }

    pub fn wind_offset(&self, t: Tick) -> (f64, f64) {
        self.wind.offset(t)
    }

    pub fn sample_exact(&self, x: f64, z: f64, t: Tick) -> WeatherSample {
        let (wx, wz) = self.wind_offset(t);
        let time = t.0 as f64 / self.cfg.time_scale_ticks;
        let humidity = normalize01(fbm3(
            &self.h,
            (x - wx) / self.cfg.humidity_scale,
            (z - wz) / self.cfg.humidity_scale,
            time,
            self.cfg.humidity_octaves,
            FBM_LACUNARITY,
            FBM_GAIN,
        ));
        let instability = normalize01(fbm3(
            &self.i,
            (x - wx) / self.cfg.instability_scale,
            (z - wz) / self.cfg.instability_scale,
            time,
            self.cfg.instability_octaves,
            FBM_LACUNARITY,
            FBM_GAIN,
        ));
        let spacing = self.cfg.lattice_spacing_blocks as f64;
        let temperature = self.cfg.temperature_base_c
            + self.cfg.temperature_biome_amplitude
                * self.t.noise2(
                    x / self.cfg.temperature_biome_scale,
                    z / self.cfg.temperature_biome_scale,
                )
            + self.cfg.season_amplitude_c
                * ((TAU * t.0 as f64) / self.cfg.season_period_ticks).sin()
            + self.cfg.day_amplitude_c * ((TAU * t.0 as f64) / self.cfg.day_period_ticks).sin()
            + self.cfg.temperature_noise_c * self.t.noise3(x / spacing, z / spacing, time);
        sample_from_fields(&self.cfg, humidity, instability, temperature)
    }
}

impl Wind {
    fn new(world_seed: u64, cfg: &WeatherConfig) -> Self {
        let theta0 = phase_angle(world_seed, 0);
        let base = cfg.wind_base_speed;
        let gusts = [
            Gust::from_stream(world_seed, cfg, 0),
            Gust::from_stream(world_seed, cfg, 1),
            Gust::from_stream(world_seed, cfg, 2),
        ];
        Self {
            base_x: base * theta0.cos(),
            base_z: base * theta0.sin(),
            gust_amplitude: cfg.wind_gust_amplitude,
            gusts,
        }
    }

    fn offset(&self, t: Tick) -> (f64, f64) {
        let t = t.0 as f64;
        let mut wx = self.base_x * t;
        let mut wz = self.base_z * t;
        let a = self.gust_amplitude;
        for gust in &self.gusts {
            let wt = gust.omega * t;
            wx += a * ((wt + gust.phi).sin() - gust.phi.sin()) / gust.omega;
            wz += a * (-(wt + gust.psi).cos() + gust.psi.cos()) / gust.omega;
        }
        (wx, wz)
    }
}

impl Gust {
    fn from_stream(world_seed: u64, cfg: &WeatherConfig, index: usize) -> Self {
        let period = cfg.wind_periods_ticks[index];
        let omega = TAU / period;
        let phi = phase_angle(world_seed, 1 + index as u64 * 2);
        let psi = phase_angle(world_seed, 2 + index as u64 * 2);
        Self { omega, phi, psi }
    }
}

pub(crate) fn sample_from_fields(
    cfg: &WeatherConfig,
    humidity: f64,
    instability: f64,
    temperature: f64,
) -> WeatherSample {
    let humidity = humidity.clamp(0.0, 1.0);
    let instability = instability.clamp(0.0, 1.0);
    let kind = weather_kind(cfg, humidity, instability, temperature);
    let rain = rain_intensity(cfg, humidity);
    let thunder = if kind == WeatherKind::Thunderstorm {
        rain
    } else {
        0.0
    };
    WeatherSample {
        humidity,
        instability,
        temperature,
        kind,
        rain,
        thunder,
    }
}

fn weather_kind(
    cfg: &WeatherConfig,
    humidity: f64,
    instability: f64,
    temperature: f64,
) -> WeatherKind {
    if humidity < cfg.overcast_humidity {
        WeatherKind::Clear
    } else if humidity < cfg.rain_humidity {
        WeatherKind::Overcast
    } else if instability >= cfg.thunder_instability {
        WeatherKind::Thunderstorm
    } else if temperature < cfg.snow_below_temperature {
        WeatherKind::Snow
    } else {
        WeatherKind::Rain
    }
}

fn rain_intensity(cfg: &WeatherConfig, humidity: f64) -> f64 {
    ((humidity - cfg.rain_humidity) / cfg.rain_span).clamp(0.0, 1.0)
}

fn field_seed(world_seed: u64, field: u64) -> u64 {
    stream_seed(world_seed, Tick(0), StreamKind::Weather, field)
}

fn phase_angle(world_seed: u64, sub_id: u64) -> f64 {
    let bits = stream_seed(
        world_seed,
        Tick(0),
        StreamKind::Weather,
        WIND_PHASES + sub_id,
    );
    (bits as f64 / u64::MAX as f64) * TAU
}

fn normalize01(v: f64) -> f64 {
    ((v + 1.0) / 2.0).clamp(0.0, 1.0)
}
