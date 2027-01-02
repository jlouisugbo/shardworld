use crate::envelope::Envelope;
use crate::msg::Msg;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApplyKey {
    pub rank: u8,
    pub source: u32,
    pub seq: u64,
    pub index: u32,
}

/// Flatten envelopes into `(key, &Msg)`, sorted by key. Never depends on arrival order.
pub fn sort_for_apply<'a>(envs: &'a [Envelope], out: &mut Vec<(ApplyKey, &'a Msg)>) {
    out.clear();
    for env in envs {
        let source = env.from.numeric();
        for (index, msg) in env.msgs.iter().enumerate() {
            out.push((
                ApplyKey {
                    rank: msg.kind_rank(),
                    source,
                    seq: env.seq,
                    index: index as u32,
                },
                msg,
            ));
        }
    }
    out.sort_by_key(|(k, _)| *k);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ActorId;
    use crate::msg::Control;
    use sw_core::{EntityId, ShardId, Tick};
    use sw_world::DVec3;

    fn env(from: ActorId, seq: u64, msgs: Vec<Msg>) -> Envelope {
        Envelope {
            from,
            to: ActorId::Coordinator,
            tick: 1,
            seq,
            msgs,
        }
    }

    fn cosmetic(kind: u16) -> Msg {
        Msg::Cosmetic {
            pos: DVec3::ZERO,
            kind,
        }
    }

    fn permutations(n: usize) -> Vec<Vec<usize>> {
        if n == 0 {
            return vec![Vec::new()];
        }
        permutations(n - 1)
            .into_iter()
            .flat_map(|p| {
                (0..n).map(move |at| {
                    let mut q = p.clone();
                    q.insert(at, n - 1);
                    q
                })
            })
            .collect()
    }

    #[test]
    fn sort_order_rank_then_source_then_seq_then_index() {
        let shard1 = ActorId::Shard(ShardId(1));
        let shard3 = ActorId::Shard(ShardId(3));
        let done = || Msg::Control(Control::TickDone(Tick(1)));
        let directory = Msg::DirectoryUpdate {
            entity: EntityId::new(ShardId(1), 1).unwrap(),
            owner: ShardId(2),
            effective: Tick(1),
        };
        let envelopes = [
            env(shard3, 1, vec![cosmetic(30), cosmetic(31), done()]),
            env(
                ActorId::Coordinator,
                1,
                vec![cosmetic(90), directory.clone(), done()],
            ),
            env(shard1, 8, vec![cosmetic(12)]),
            env(shard1, 7, vec![cosmetic(11), cosmetic(10), done()]),
        ];
        let key = |rank, source, seq, index| ApplyKey {
            rank,
            source,
            seq,
            index,
        };
        let expected = [
            (key(1, 10_000, 1, 1), directory),
            (key(11, 1_001, 7, 0), cosmetic(11)),
            (key(11, 1_001, 7, 1), cosmetic(10)),
            (key(11, 1_001, 8, 0), cosmetic(12)),
            (key(11, 1_003, 1, 0), cosmetic(30)),
            (key(11, 1_003, 1, 1), cosmetic(31)),
            (key(11, 10_000, 1, 0), cosmetic(90)),
            (key(12, 1_001, 7, 2), done()),
            (key(12, 1_003, 1, 2), done()),
            (key(12, 10_000, 1, 2), done()),
        ];

        for order in permutations(envelopes.len()) {
            let input: Vec<Envelope> = order.iter().map(|&i| envelopes[i].clone()).collect();
            let mut out = Vec::new();
            sort_for_apply(&input, &mut out);
            let got: Vec<(ApplyKey, Msg)> = out.into_iter().map(|(k, m)| (k, m.clone())).collect();
            assert_eq!(got, expected, "input order {order:?}");
        }
    }
}
