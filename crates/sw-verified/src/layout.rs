//! How a square world of chunks is divided between shards.

use vstd::prelude::*;

verus! {

pub const MAX_SHARDS: u32 = 256;

#[derive(Clone, Copy)]
pub enum Pattern {
    /// Rows of `per_row` equal squares.
    Grid,
    /// Like `Grid`, but odd rows are shifted right by `offset` chunks. An odd row therefore has
    /// `per_row + 1` shards: a narrow one at each end and full squares between them.
    Brick { offset: i32 },
}

/// Half-open rectangle of chunks.
#[derive(Clone, Copy)]
pub struct Rect {
    pub x0: i32,
    pub z0: i32,
    pub x1: i32,
    pub z1: i32,
}

impl Rect {
    pub open spec fn has(self, x: int, z: int) -> bool {
        self.x0 <= x < self.x1 && self.z0 <= z < self.z1
    }
}

/// A valid division of the world. Shards are numbered row by row, left to right.
pub struct Partition {
    pattern: Pattern,
    shard_chunks: i32,
    per_row: i32,
}

impl Partition {
    /// Side of the world in chunks. The world is `per_row` shards wide and `per_row` rows tall.
    pub closed spec fn world(&self) -> int {
        self.per_row * self.shard_chunks
    }

    pub closed spec fn count(&self) -> int {
        self.row_start(self.per_row as int)
    }

    /// The area owned by shard `id`.
    pub closed spec fn area(&self, id: int) -> Rect {
        let (row, col) = self.cell(id);
        let s = self.shard_chunks as int;
        let (x0, x1) = match self.pattern {
            Pattern::Brick { offset } if row % 2 == 1 => (
                if col == 0 { 0 } else { offset + (col - 1) * s },
                if col == self.per_row { self.world() } else { offset + col * s },
            ),
            _ => (col * s, (col + 1) * s),
        };
        Rect { x0: x0 as i32, z0: (row * s) as i32, x1: x1 as i32, z1: ((row + 1) * s) as i32 }
    }

    spec fn valid(&self) -> bool {
        &&& 0 < self.shard_chunks
        &&& 0 < self.per_row
        &&& self.per_row * self.shard_chunks <= i32::MAX
        &&& self.row_start(self.per_row as int) <= MAX_SHARDS
        &&& self.per_row <= MAX_SHARDS
        &&& self.pattern matches Pattern::Brick { offset } ==> 0 < offset < self.shard_chunks
    }

    #[verifier::type_invariant]
    spec fn inv(self) -> bool {
        self.valid()
    }

    spec fn shifted(&self, row: int) -> bool {
        self.pattern is Brick && row % 2 == 1
    }

    spec fn cols(&self, row: int) -> int {
        if self.shifted(row) { self.per_row + 1 } else { self.per_row as int }
    }

    /// Number of the first shard in `row`.
    spec fn row_start(&self, row: int) -> int {
        match self.pattern {
            Pattern::Grid => row * self.per_row,
            Pattern::Brick { .. } => (row / 2) * (2 * self.per_row + 1) + (row % 2) * self.per_row,
        }
    }

    /// Row and column of shard `id`.
    spec fn cell(&self, id: int) -> (int, int) {
        let n = self.per_row as int;
        match self.pattern {
            Pattern::Grid => (id / n, id % n),
            Pattern::Brick { .. } => {
                let pair = id / (2 * n + 1);
                let rest = id % (2 * n + 1);
                if rest < n { (2 * pair, rest) } else { (2 * pair + 1, rest - n) }
            },
        }
    }

    spec fn col_at(&self, row: int, x: int) -> int {
        match self.pattern {
            Pattern::Brick { offset } if row % 2 == 1 => if x < offset {
                0
            } else {
                (x - offset) / self.shard_chunks as int + 1
            },
            _ => x / self.shard_chunks as int,
        }
    }

    spec fn owner(&self, x: int, z: int) -> int {
        let row = z / self.shard_chunks as int;
        self.row_start(row) + self.col_at(row, x)
    }

    pub open spec fn in_world(&self, x: int, z: int) -> bool {
        0 <= x < self.world() && 0 <= z < self.world()
    }

    /// `None` unless the sizes describe at most `MAX_SHARDS` shards that exactly tile the world.
    pub fn new(pattern: Pattern, world_chunks: i32, shard_chunks: i32, per_row: i32) -> (r: Option<Self>)
        ensures
            r matches Some(p) ==> p.world() == world_chunks && 0 < p.count() <= MAX_SHARDS,
    {
        if shard_chunks <= 0 || per_row <= 0 || per_row > MAX_SHARDS as i32 {
            return None;
        }
        match pattern {
            Pattern::Brick { offset } if offset <= 0 || offset >= shard_chunks => return None,
            Pattern::Brick { .. } | Pattern::Grid => {},
        }
        proof {
            assert(0 < per_row * shard_chunks <= 256 * i32::MAX) by (nonlinear_arith)
                requires
                    0 < per_row <= 256,
                    0 < shard_chunks <= i32::MAX,
            ;
        }
        if per_row as i64 * shard_chunks as i64 != world_chunks as i64 {
            return None;
        }
        if Self::first_in_row(pattern, per_row, per_row) > MAX_SHARDS as i32 {
            return None;
        }
        let p = Partition { pattern, shard_chunks, per_row };
        assert(0 < p.count()) by (nonlinear_arith)
            requires
                p.per_row == per_row,
                per_row > 0,
                p.count() == (match p.pattern {
                    Pattern::Grid => per_row * per_row,
                    Pattern::Brick { .. } => (per_row as int / 2) * (2 * per_row + 1) + (per_row
                        as int % 2) * per_row,
                }),
        ;
        Some(p)
    }

    pub fn shard_count(&self) -> (n: u32)
        ensures
            n == self.count(),
    {
        proof {
            use_type_invariant(self);
            self.lemma_row_start_nonneg(self.per_row as int);
        }
        Self::first_in_row(self.pattern, self.per_row, self.per_row) as u32
    }

    /// The owner of a chunk. Every chunk in the world has exactly one.
    pub fn shard_at(&self, x: i32, z: i32) -> (r: Option<u32>)
        ensures
            r is Some <==> self.in_world(x as int, z as int),
            r matches Some(id) ==> {
                &&& id < self.count()
                &&& self.area(id as int).has(x as int, z as int)
                &&& forall|other: int|
                    0 <= other < self.count() && #[trigger] self.area(other).has(x as int, z as int)
                        ==> other == id
            },
    {
        proof {
            use_type_invariant(self);
        }
        let world = self.per_row * self.shard_chunks;
        if x < 0 || z < 0 || x >= world || z >= world {
            return None;
        }
        proof {
            self.lemma_owner(x as int, z as int);
        }
        let row = z / self.shard_chunks;
        let col = match self.pattern {
            Pattern::Brick { offset } if row % 2 == 1 => if x < offset {
                0
            } else {
                (x - offset) / self.shard_chunks + 1
            },
            _ => x / self.shard_chunks,
        };
        Some((Self::first_in_row(self.pattern, self.per_row, row) + col) as u32)
    }

    /// The area of a shard, or `None` if there is no such shard.
    pub fn rect(&self, id: u32) -> (r: Option<Rect>)
        ensures
            r is Some <==> id < self.count(),
            r matches Some(rect) ==> {
                &&& rect == self.area(id as int)
                &&& 0 <= rect.x0 < rect.x1 <= self.world() <= i32::MAX
                &&& 0 <= rect.z0 < rect.z1 <= self.world()
            },
    {
        if id >= self.shard_count() {
            return None;
        }
        proof {
            use_type_invariant(self);
            self.lemma_cell(id as int);
            let (row, col) = self.cell(id as int);
            self.lemma_bounds(row, col);
        }
        let s = self.shard_chunks;
        let (row, col) = self.cell_at(id);
        let (x0, x1) = match self.pattern {
            Pattern::Brick { offset } if row % 2 == 1 => (
                if col == 0 { 0 } else { offset + (col - 1) * s },
                if col == self.per_row { self.per_row * s } else { offset + col * s },
            ),
            _ => (col * s, (col + 1) * s),
        };
        Some(Rect { x0, z0: row * s, x1, z1: (row + 1) * s })
    }

    /// Separate from `rect`, and with one clause per component, because the solver otherwise fails
    /// under some random seeds.
    fn cell_at(&self, id: u32) -> (r: (i32, i32))
        requires
            id < self.count(),
        ensures
            r.0 == self.cell(id as int).0,
            r.1 == self.cell(id as int).1,
    {
        proof {
            use_type_invariant(self);
            self.lemma_cell(id as int);
        }
        let (n, id) = (self.per_row, id as i32);
        match self.pattern {
            Pattern::Grid => (id / n, id % n),
            Pattern::Brick { .. } => {
                let w = 2 * n + 1;
                let pair = id / w;
                let rest = id % w;
                assert(w == 2 * self.per_row as int + 1);
                assert(pair == id as int / (2 * self.per_row as int + 1));
                assert(rest == id as int % (2 * self.per_row as int + 1));
                if rest < n {
                    (2 * pair, rest)
                } else {
                    (2 * pair + 1, rest - n)
                }
            },
        }
    }

    fn first_in_row(pattern: Pattern, per_row: i32, row: i32) -> (start: i32)
        requires
            0 < per_row <= MAX_SHARDS,
            0 <= row <= per_row,
        ensures
            start == (Partition { pattern, per_row, shard_chunks: 1 }).row_start(row as int),
            0 <= start,
    {
        proof {
            assert(0 <= row * per_row <= 256 * 256) by (nonlinear_arith)
                requires
                    0 <= row <= per_row <= 256,
            ;
            assert(0 <= (row as int / 2) * (2 * per_row + 1) <= 128 * 513) by (nonlinear_arith)
                requires
                    0 <= row <= per_row <= 256,
            ;
            assert(0 <= (row as int % 2) * per_row <= 256) by (nonlinear_arith)
                requires
                    0 <= row <= per_row <= 256,
            ;
        }
        match pattern {
            Pattern::Grid => row * per_row,
            Pattern::Brick { .. } => (row / 2) * (2 * per_row + 1) + (row % 2) * per_row,
        }
    }

    proof fn lemma_row_start_nonneg(&self, row: int)
        requires
            self.valid(),
            0 <= row,
        ensures
            0 <= self.row_start(row),
    {
        let n = self.per_row as int;
        assert(0 <= row * n && 0 <= (row / 2) * (2 * n + 1) && 0 <= (row % 2) * n)
            by (nonlinear_arith)
            requires
                0 <= row,
                0 < n,
        ;
    }

    /// Each row starts where the previous one ends.
    proof fn lemma_next_row(&self, row: int)
        requires
            0 <= row,
        ensures
            self.row_start(row + 1) == self.row_start(row) + self.cols(row),
    {
        let n = self.per_row as int;
        assert((row + 1) * n == row * n + n) by (nonlinear_arith);
        if row % 2 == 0 {
            assert((row + 1) / 2 == row / 2 && (row + 1) % 2 == 1);
        } else {
            assert((row + 1) / 2 == row / 2 + 1 && (row + 1) % 2 == 0);
            assert((row / 2 + 1) * (2 * n + 1) == (row / 2) * (2 * n + 1) + 2 * n + 1)
                by (nonlinear_arith);
        }
    }

    proof fn lemma_row_start_monotonic(&self, a: int, b: int)
        requires
            self.valid(),
            0 <= a <= b,
        ensures
            self.row_start(a) <= self.row_start(b),
        decreases b - a,
    {
        if a < b {
            self.lemma_row_start_monotonic(a, b - 1);
            self.lemma_next_row(b - 1);
        }
    }

    /// `cell` undoes the numbering.
    proof fn lemma_cell_of(&self, row: int, col: int)
        requires
            self.valid(),
            0 <= row,
            0 <= col < self.cols(row),
        ensures
            self.cell(self.row_start(row) + col) == (row, col),
    {
        let n = self.per_row as int;
        match self.pattern {
            Pattern::Grid => {
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(row * n + col, n, row, col);
            },
            Pattern::Brick { .. } => {
                let w = 2 * n + 1;
                let rest = (row % 2) * n + col;
                assert((row % 2) * n == if row % 2 == 1 { n } else { 0 });
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(
                    (row / 2) * w + rest,
                    w,
                    row / 2,
                    rest,
                );
            },
        }
    }

    /// Every shard number has a cell inside the world.
    proof fn lemma_cell(&self, id: int)
        requires
            self.valid(),
            0 <= id < self.count(),
        ensures
            ({
                let (row, col) = self.cell(id);
                &&& 0 <= row < self.per_row
                &&& 0 <= col < self.cols(row)
                &&& self.row_start(row) + col == id
            }),
    {
        let n = self.per_row as int;
        let (row, col) = self.cell(id);
        match self.pattern {
            Pattern::Grid => {
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod(id, n);
                assert(n * (id / n) == (id / n) * n) by (nonlinear_arith);
                assert(0 <= id / n) by (nonlinear_arith)
                    requires
                        0 <= id,
                        0 < n,
                ;
            },
            Pattern::Brick { .. } => {
                let w = 2 * n + 1;
                vstd::arithmetic::div_mod::lemma_fundamental_div_mod(id, w);
                assert(w * (id / w) == (id / w) * w) by (nonlinear_arith);
                assert(0 <= id / w) by (nonlinear_arith)
                    requires
                        0 <= id,
                        0 < w,
                ;
                assert((row % 2) * n == if row % 2 == 1 { n } else { 0 });
            },
        }
        if row >= n {
            self.lemma_row_start_monotonic(n, row);
        }
    }

    /// Products that bound the coordinates of a cell.
    proof fn lemma_bounds(&self, row: int, col: int)
        requires
            self.valid(),
            0 <= row < self.per_row,
            0 <= col < self.cols(row),
        ensures
            0 <= row * self.shard_chunks < (row + 1) * self.shard_chunks <= self.world(),
            col < self.per_row ==> 0 <= col * self.shard_chunks < (col + 1) * self.shard_chunks
                == col * self.shard_chunks + self.shard_chunks <= self.world(),
            col > 0 ==> 0 <= (col - 1) * self.shard_chunks == col * self.shard_chunks
                - self.shard_chunks <= self.world() - self.shard_chunks,
    {
        let (n, s) = (self.per_row as int, self.shard_chunks as int);
        assert(0 <= row * s < (row + 1) * s <= n * s) by (nonlinear_arith)
            requires
                0 <= row < n,
                0 < s,
        ;
        if col < n {
            assert(0 <= col * s < (col + 1) * s == col * s + s <= n * s) by (nonlinear_arith)
                requires
                    0 <= col < n,
                    0 < s,
            ;
        }
        if col > 0 {
            assert(0 <= (col - 1) * s == col * s - s <= n * s - s) by (nonlinear_arith)
                requires
                    0 < col <= n,
                    0 < s,
            ;
        }
    }

    /// A shard's area holds exactly the chunks whose row and column are its own.
    proof fn lemma_area(&self, id: int, x: int, z: int)
        requires
            self.valid(),
            0 <= id < self.count(),
            self.in_world(x, z),
        ensures
            self.area(id).has(x, z) <==> self.cell(id) == (
                z / self.shard_chunks as int,
                self.col_at(z / self.shard_chunks as int, x),
            ),
    {
        self.lemma_cell(id);
        let (row, col) = self.cell(id);
        self.lemma_bounds(row, col);
        let s = self.shard_chunks as int;
        lemma_slot(z, s, row);
        match self.pattern {
            Pattern::Brick { offset } if row % 2 == 1 => {
                if x >= offset {
                    lemma_quotient_bounds(x - offset, s, self.per_row as int);
                    lemma_slot(x - offset, s, col - 1);
                }
            },
            _ => lemma_slot(x, s, col),
        }
    }

    proof fn lemma_owner(&self, x: int, z: int)
        requires
            self.valid(),
            self.in_world(x, z),
        ensures
            0 <= z / (self.shard_chunks as int) < self.per_row,
            0 <= self.col_at(z / self.shard_chunks as int, x) <= self.per_row,
            0 <= self.owner(x, z) < self.count(),
            self.area(self.owner(x, z)).has(x, z),
            forall|other: int|
                0 <= other < self.count() && #[trigger] self.area(other).has(x, z) ==> other
                    == self.owner(x, z),
    {
        let (n, s) = (self.per_row as int, self.shard_chunks as int);
        let row = z / s;
        let col = self.col_at(row, x);
        lemma_quotient_bounds(z, s, n);
        lemma_quotient_bounds(x, s, n);
        if let Pattern::Brick { offset } = self.pattern {
            if row % 2 == 1 && x >= offset {
                lemma_quotient_bounds(x - offset, s, n);
            }
        }
        let id = self.row_start(row) + col;
        self.lemma_row_start_nonneg(row);
        self.lemma_next_row(row);
        self.lemma_row_start_monotonic(row + 1, n);
        self.lemma_cell_of(row, col);
        self.lemma_area(id, x, z);
        assert forall|other: int|
            0 <= other < self.count() && #[trigger] self.area(other).has(x, z) implies other
            == id by {
            self.lemma_area(other, x, z);
            self.lemma_cell(other);
        }
    }
}

/// `v` is in the `i`th run of length `s` exactly when `v / s == i`.
proof fn lemma_slot(v: int, s: int, i: int)
    requires
        0 < s,
    ensures
        i * s <= v < (i + 1) * s <==> v / s == i,
{
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(v, s);
    assert(s * (v / s) == (v / s) * s) by (nonlinear_arith);
    assert((i + 1) * s == i * s + s) by (nonlinear_arith);
    if i * s <= v < (i + 1) * s {
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(v, s, i, v - i * s);
    }
}

proof fn lemma_quotient_bounds(v: int, s: int, n: int)
    requires
        0 < s,
        0 <= v < n * s,
    ensures
        0 <= v / s < n,
{
    assert(0 <= v / s < n) by (nonlinear_arith)
        requires
            0 < s,
            0 <= v < n * s,
    ;
}

} // verus!
