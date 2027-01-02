use serde::Deserialize;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct WorldgenExtras {
    #[serde(default)]
    pub towns: Vec<Town>,
    #[serde(default)]
    pub rails: Vec<RailLine>,
}

impl WorldgenExtras {
    pub fn from_toml_str(src: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(src)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Town {
    pub x: i32,
    pub z: i32,
    pub radius: i32,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RailLine {
    pub x0: i32,
    pub z0: i32,
    pub x1: i32,
    pub z1: i32,
}
