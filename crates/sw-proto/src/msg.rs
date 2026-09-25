use serde::{Deserialize, Serialize};
use sw_core::Tick;

/// Minimal message set for P4-T1a/T2/T3. The full catalog is added in P4-T1b.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Msg {
    Control(Control),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Control {
    TickDone(Tick),
    Ping { nonce: u64, sent_ns: u64 },
    Pong { nonce: u64, sent_ns: u64 },
}

impl Msg {
    pub fn kind_rank(&self) -> u8 {
        match self {
            Self::Control(_) => 12,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Control(_) => "Control",
        }
    }
}
