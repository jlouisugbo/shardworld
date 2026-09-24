#[allow(clippy::disallowed_types)]
pub fn iterate_hash_map() -> u64 {
    let mut m = std::collections::HashMap::new();
    m.insert(1_u64, 2_u64);
    m.iter().map(|(k, v)| k + v).sum()
}

pub fn for_loop_over_hash_map(m: &std::collections::HashMap<u64, u64>) -> u64 {
    let mut s = 0;
    for (k, v) in m {
        s += k + v;
    }
    s
}
