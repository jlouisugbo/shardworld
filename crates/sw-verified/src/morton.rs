//! Morton (Z-order) keys: `x` in the even bits, `z` in the odd bits, both sign-bit biased.

use vstd::prelude::*;

verus! {

const SIGN_BIT: u32 = 0x8000_0000;

/// Maps `i32` order onto `u32` order, so keys sort the same way for negative coordinates.
pub open spec fn biased(v: i32) -> u32 {
    (v as u32) ^ 0x8000_0000
}

/// Bit `i` of `x` is bit `2i` of `key`, and bit `i` of `z` is bit `2i + 1`.
pub open spec fn interleaves(x: u32, z: u32, key: u64) -> bool {
    forall|i: u64|
        i < 32 ==> {
            &&& #[trigger] ((x as u64 >> i) & 1) == (key >> mul(2, i)) & 1
            &&& (z as u64 >> i) & 1 == (key >> add(mul(2, i), 1)) & 1
        }
}

pub fn encode(x: i32, z: i32) -> (key: u64)
    ensures
        interleaves(biased(x), biased(z), key),
{
    let bx = (x as u32) ^ SIGN_BIT;
    let bz = (z as u32) ^ SIGN_BIT;
    let even = spread(bx);
    let odd = spread(bz);
    let key = even | (odd << 1);
    proof {
        lemma_join(bx, bz, even, odd, key);
    }
    key
}

pub fn decode(key: u64) -> (pos: (i32, i32))
    ensures
        interleaves(biased(pos.0), biased(pos.1), key),
{
    let ux = unspread(key);
    let uz = unspread(key >> 1);
    let x = (ux ^ SIGN_BIT) as i32;
    let z = (uz ^ SIGN_BIT) as i32;
    proof {
        assert(biased(x) == ux) by {
            assert((((ux ^ 0x8000_0000) as i32) as u32) ^ 0x8000_0000 == ux) by (bit_vector);
        }
        assert(biased(z) == uz) by {
            assert((((uz ^ 0x8000_0000) as i32) as u32) ^ 0x8000_0000 == uz) by (bit_vector);
        }
        lemma_split(ux, uz, key);
    }
    (x, z)
}

/// A key has one position, so `decode(encode(p)) == p`.
pub proof fn lemma_key_determines_position(x1: i32, z1: i32, x2: i32, z2: i32, key: u64)
    requires
        interleaves(biased(x1), biased(z1), key),
        interleaves(biased(x2), biased(z2), key),
    ensures
        x1 == x2,
        z1 == z2,
{
    let (a1, b1, a2, b2) = (biased(x1), biased(z1), biased(x2), biased(z2));
    assert forall|i: u64| i < 32 implies #[trigger] ((a1 as u64 >> i) & 1) == (a2 as u64 >> i) & 1
        && (b1 as u64 >> i) & 1 == (b2 as u64 >> i) & 1 by {
        assert((a1 as u64 >> i) & 1 == (key >> mul(2, i)) & 1);
        assert((a2 as u64 >> i) & 1 == (key >> mul(2, i)) & 1);
    }
    assert(a1 == a2 && b1 == b2) by (bit_vector)
        requires
            forall|i: u64|
                i < 32 ==> #[trigger] ((a1 as u64 >> i) & 1) == (a2 as u64 >> i) & 1 && (b1 as u64
                    >> i) & 1 == (b2 as u64 >> i) & 1,
    ;
    lemma_biased_injective(x1, x2);
    lemma_biased_injective(z1, z2);
}

/// A position has one key, so `encode(decode(k)) == k`.
pub proof fn lemma_position_determines_key(x: u32, z: u32, k1: u64, k2: u64)
    requires
        interleaves(x, z, k1),
        interleaves(x, z, k2),
    ensures
        k1 == k2,
{
    assert forall|i: u64| i < 32 implies #[trigger] ((k1 >> mul(2, i)) & 1) == (k2 >> mul(2, i)) & 1
        && (k1 >> add(mul(2, i), 1)) & 1 == (k2 >> add(mul(2, i), 1)) & 1 by {
        assert((x as u64 >> i) & 1 == (k1 >> mul(2, i)) & 1);
    }
    assert(k1 == k2) by (bit_vector)
        requires
            forall|i: u64|
                i < 32 ==> #[trigger] ((k1 >> mul(2, i)) & 1) == (k2 >> mul(2, i)) & 1 && (k1
                    >> add(mul(2, i), 1)) & 1 == (k2 >> add(mul(2, i), 1)) & 1,
    ;
}

/// Checks that both round trips follow from the contracts of `encode` and `decode` alone.
#[allow(dead_code, unused_variables)]
fn round_trips(x: i32, z: i32, key: u64) {
    let there = encode(x, z);
    let back = decode(there);
    proof {
        lemma_key_determines_position(x, z, back.0, back.1, there);
    }
    assert(back == (x, z));

    let pos = decode(key);
    let again = encode(pos.0, pos.1);
    proof {
        lemma_position_determines_key(biased(pos.0), biased(pos.1), key, again);
    }
    assert(again == key);
}

proof fn lemma_biased_injective(a: i32, b: i32)
    requires
        biased(a) == biased(b),
    ensures
        a == b,
{
    assert(a == b) by (bit_vector)
        requires
            (a as u32) ^ 0x8000_0000 == (b as u32) ^ 0x8000_0000,
    ;
}

spec fn is_spread(v: u32, s: u64) -> bool {
    &&& s & 0xAAAA_AAAA_AAAA_AAAA == 0
    &&& forall|i: u64| i < 32 ==> #[trigger] ((v as u64 >> i) & 1) == (s >> mul(2, i)) & 1
}

fn spread(v: u32) -> (s: u64)
    ensures
        is_spread(v, s),
{
    let a = v as u64;
    let b = (a | (a << 16)) & 0x0000_FFFF_0000_FFFF;
    let c = (b | (b << 8)) & 0x00FF_00FF_00FF_00FF;
    let d = (c | (c << 4)) & 0x0F0F_0F0F_0F0F_0F0F;
    let e = (d | (d << 2)) & 0x3333_3333_3333_3333;
    let s = (e | (e << 1)) & 0x5555_5555_5555_5555;
    assert(s & 0xAAAA_AAAA_AAAA_AAAA == 0 && forall|i: u64|
        i < 32 ==> #[trigger] ((v as u64 >> i) & 1) == (s >> mul(2, i)) & 1) by (bit_vector)
        requires
            a == v as u64,
            b == (a | (a << 16)) & 0x0000_FFFF_0000_FFFF,
            c == (b | (b << 8)) & 0x00FF_00FF_00FF_00FF,
            d == (c | (c << 4)) & 0x0F0F_0F0F_0F0F_0F0F,
            e == (d | (d << 2)) & 0x3333_3333_3333_3333,
            s == (e | (e << 1)) & 0x5555_5555_5555_5555,
    ;
    s
}

/// Collects the even bits of `key`.
fn unspread(key: u64) -> (v: u32)
    ensures
        forall|i: u64| i < 32 ==> #[trigger] ((v as u64 >> i) & 1) == (key >> mul(2, i)) & 1,
{
    let a = key & 0x5555_5555_5555_5555;
    let b = (a | (a >> 1)) & 0x3333_3333_3333_3333;
    let c = (b | (b >> 2)) & 0x0F0F_0F0F_0F0F_0F0F;
    let d = (c | (c >> 4)) & 0x00FF_00FF_00FF_00FF;
    let e = (d | (d >> 8)) & 0x0000_FFFF_0000_FFFF;
    let f = (e | (e >> 16)) & 0x0000_0000_FFFF_FFFF;
    assert(f <= 0xFFFF_FFFF && forall|i: u64|
        i < 32 ==> #[trigger] ((f as u32 as u64 >> i) & 1) == (key >> mul(2, i)) & 1) by (bit_vector)
        requires
            a == key & 0x5555_5555_5555_5555,
            b == (a | (a >> 1)) & 0x3333_3333_3333_3333,
            c == (b | (b >> 2)) & 0x0F0F_0F0F_0F0F_0F0F,
            d == (c | (c >> 4)) & 0x00FF_00FF_00FF_00FF,
            e == (d | (d >> 8)) & 0x0000_FFFF_0000_FFFF,
            f == (e | (e >> 16)) & 0x0000_0000_FFFF_FFFF,
    ;
    f as u32
}

proof fn lemma_join(x: u32, z: u32, even: u64, odd: u64, key: u64)
    requires
        is_spread(x, even),
        is_spread(z, odd),
        key == even | (odd << 1),
    ensures
        interleaves(x, z, key),
{
    assert forall|i: u64| i < 32 implies #[trigger] ((x as u64 >> i) & 1) == (key >> mul(2, i)) & 1
        && (z as u64 >> i) & 1 == (key >> add(mul(2, i), 1)) & 1 by {
        assert((z as u64 >> i) & 1 == (odd >> mul(2, i)) & 1);
        assert((key >> mul(2, i)) & 1 == (even >> mul(2, i)) & 1 && (key >> add(mul(2, i), 1)) & 1
            == (odd >> mul(2, i)) & 1) by (bit_vector)
            requires
                i < 32,
                even & 0xAAAA_AAAA_AAAA_AAAA == 0,
                odd & 0xAAAA_AAAA_AAAA_AAAA == 0,
                key == even | (odd << 1),
        ;
    }
}

proof fn lemma_split(x: u32, z: u32, key: u64)
    requires
        forall|i: u64| i < 32 ==> #[trigger] ((x as u64 >> i) & 1) == (key >> mul(2, i)) & 1,
        forall|i: u64| i < 32 ==> #[trigger] ((z as u64 >> i) & 1) == ((key >> 1) >> mul(2, i)) & 1,
    ensures
        interleaves(x, z, key),
{
    assert forall|i: u64| i < 32 implies #[trigger] ((x as u64 >> i) & 1) == (key >> mul(2, i)) & 1
        && (z as u64 >> i) & 1 == (key >> add(mul(2, i), 1)) & 1 by {
        assert((z as u64 >> i) & 1 == ((key >> 1) >> mul(2, i)) & 1);
        assert((key >> 1) >> mul(2, i) == key >> add(mul(2, i), 1)) by (bit_vector)
            requires
                i < 32,
        ;
    }
}

} // verus!
