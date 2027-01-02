use bincode::enc::write::SizeWriter;

use crate::envelope::Envelope;
use crate::msg::Msg;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct KindStats {
    pub count: [u64; 12],
    pub bytes: [u64; 12],
}

impl KindStats {
    pub fn add_envelope(&mut self, env: &Envelope) {
        for msg in &env.msgs {
            let rank = msg.kind_rank();
            let idx = (rank - 1) as usize;
            self.count[idx] += 1;
            self.bytes[idx] += encoded_len(msg);
        }
    }
}

fn encoded_len(msg: &Msg) -> u64 {
    let mut size = SizeWriter::default();
    bincode::serde::encode_into_writer(msg, &mut size, bincode::config::standard())
        .expect("message types encode infallibly into a counter");
    size.bytes_written as u64
}
