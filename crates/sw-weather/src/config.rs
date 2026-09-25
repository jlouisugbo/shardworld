use serde::Deserialize;

/// `[weather]` section from `config/default.toml`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeatherConfig {
    pub humidity_scale: f64,
    pub humidity_octaves: u32,
    pub instability_scale: f64,
    pub instability_octaves: u32,
    pub time_scale_ticks: f64,
    pub wind_base_speed: f64,
    pub wind_gust_amplitude: f64,
    pub wind_periods_ticks: [f64; 3],
    pub lattice_spacing_blocks: i32,
    pub lattice_refresh_ticks: u64,
    pub overcast_humidity: f64,
    pub rain_humidity: f64,
    pub rain_span: f64,
    pub thunder_instability: f64,
    pub snow_below_temperature: f64,
    pub temperature_base_c: f64,
    pub temperature_biome_amplitude: f64,
    pub temperature_biome_scale: f64,
    pub season_amplitude_c: f64,
    pub season_period_ticks: f64,
    pub day_amplitude_c: f64,
    pub day_period_ticks: f64,
    pub temperature_noise_c: f64,
    pub intensity_max_step: f64,
    pub lightning_base_chance: f64,
    pub lightning_damage: f64,
    pub lightning_radius: f64,
    pub fire_extinguish_chance: f64,
    pub crop_rain_multiplier: f64,
    pub frames: bool,
    pub frame_interval_ticks: u64,
}

impl WeatherConfig {
    /// Load the `[weather]` table from the repo default config (tests and dev).
    pub fn from_default_toml() -> Self {
        let doc: toml::Table =
            toml::from_str(include_str!("../../../config/default.toml")).expect("default config");
        doc.get("weather")
            .cloned()
            .expect("[weather] section")
            .try_into()
            .expect("weather config shape")
    }
}
