// Neurone, a UCI chess engine derived from Stockfish.
// Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)
// Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.

// Bitboards, simple move generation and playing moves (copy-make).
// Squares: a1 = 0 ... h8 = 63. Pieces: colour * 6 + type (P N B R Q K), 12 = empty.
#![allow(static_mut_refs)]
use std::arch::x86_64::_pext_u64;

pub const P: usize = 0;
pub const N: usize = 1;
pub const B: usize = 2;
pub const R: usize = 3;
pub const Q: usize = 4;
pub const K: usize = 5;
pub const EMPTY: u8 = 12;
pub const NO_SQ: u8 = 64;

// 16-bit move: from | to << 6 | type << 12.
// Types: 0 quiet, 1 double push, 2 short castling, 3 long castling, 4 capture, 5 en passant,
// 8..11 promotion (N B R Q), 12..15 promotion with capture.
pub type Move = u16;
#[inline] pub fn mv(from: usize, to: usize, flag: u16) -> Move { from as u16 | (to as u16) << 6 | flag << 12 }
#[inline] pub fn from_sq(m: Move) -> usize { (m & 63) as usize }
#[inline] pub fn to_sq(m: Move) -> usize { ((m >> 6) & 63) as usize }
#[inline] pub fn flag(m: Move) -> u16 { m >> 12 }
#[inline] pub fn is_capture(m: Move) -> bool { m >> 12 & 4 != 0 }
#[inline] pub fn is_promo(m: Move) -> bool { m >> 12 & 8 != 0 }
#[inline] pub fn promo_type(m: Move) -> usize { ((m >> 12) & 3) as usize + 1 }

static mut KNIGHT: [u64; 64] = [0; 64];
static mut KING: [u64; 64] = [0; 64];
static mut PAWN_ATT: [[u64; 64]; 2] = [[0; 64]; 2];
static mut R_MASK: [u64; 64] = [0; 64];
static mut B_MASK: [u64; 64] = [0; 64];
static mut R_OFF: [usize; 64] = [0; 64];
static mut B_OFF: [usize; 64] = [0; 64];
static mut SLIDE: [u64; 107648] = [0; 107648];
static mut Z_PIECE: [[u64; 64]; 12] = [[0; 64]; 12];
static mut Z_SIDE: u64 = 0;
#[inline(always)] pub fn cle_trait() -> u64 { unsafe { Z_SIDE } }
static mut Z_CASTLE: [u64; 16] = [0; 16];
static mut Z_EP: [u64; 8] = [0; 8];
static mut CASTLE_MASK: [u8; 64] = [15; 64];

const RDIR: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
const BDIR: [(i32, i32); 4] = [(1, 1), (1, -1), (-1, 1), (-1, -1)];

fn ray(sq: usize, occ: u64, dirs: &[(i32, i32)], mask_only: bool) -> u64 {
    let (f0, r0) = ((sq & 7) as i32, (sq >> 3) as i32);
    let mut a = 0u64;
    for &(df, dr) in dirs {
        let (mut f, mut r) = (f0 + df, r0 + dr);
        while (0..8).contains(&f) && (0..8).contains(&r) {
            if mask_only && !((0..8).contains(&(f + df)) && (0..8).contains(&(r + dr))) { break; }
            let s = (r * 8 + f) as usize;
            a |= 1 << s;
            if occ >> s & 1 == 1 { break; }
            f += df;
            r += dr;
        }
    }
    a
}

pub fn init() {
    unsafe {
        let leap = |sq: usize, d: &[(i32, i32)]| -> u64 {
            let (f0, r0) = ((sq & 7) as i32, (sq >> 3) as i32);
            let mut a = 0u64;
            for &(df, dr) in d {
                let (f, r) = (f0 + df, r0 + dr);
                if (0..8).contains(&f) && (0..8).contains(&r) { a |= 1 << (r * 8 + f); }
            }
            a
        };
        let kn = [(1, 2), (2, 1), (2, -1), (1, -2), (-1, -2), (-2, -1), (-2, 1), (-1, 2)];
        let kg = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
        let mut off = 0usize;
        for sq in 0..64 {
            KNIGHT[sq] = leap(sq, &kn);
            KING[sq] = leap(sq, &kg);
            PAWN_ATT[0][sq] = leap(sq, &[(-1, 1), (1, 1)]);
            PAWN_ATT[1][sq] = leap(sq, &[(-1, -1), (1, -1)]);
            for (dirs, mask, offs) in [(&RDIR, &mut R_MASK, &mut R_OFF), (&BDIR, &mut B_MASK, &mut B_OFF)] {
                let m = ray(sq, 0, dirs, true);
                mask[sq] = m;
                offs[sq] = off;
                let mut sub = 0u64;
                loop {
                    SLIDE[off + _pext_u64(sub, m) as usize] = ray(sq, sub, dirs, false);
                    sub = sub.wrapping_sub(m) & m;
                    if sub == 0 { break; }
                }
                off += 1 << m.count_ones();
            }
        }
        let mut s = 0x9E3779B97F4A7C15u64;
        let mut rnd = || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
        for p in 0..12 { for q in 0..64 { Z_PIECE[p][q] = rnd(); } }
        Z_SIDE = rnd();
        for c in 0..16 { Z_CASTLE[c] = rnd(); }
        for f in 0..8 { Z_EP[f] = rnd(); }
        CASTLE_MASK[4] = !3 & 15;
        CASTLE_MASK[0] = !2 & 15;
        CASTLE_MASK[7] = !1 & 15;
        CASTLE_MASK[60] = !12 & 15;
        CASTLE_MASK[56] = !8 & 15;
        CASTLE_MASK[63] = !4 & 15;
    }
    init_cuckoo();
}

// Cuckoo tables (as in Stockfish, to see repetitions early): keys of piece moves, which are reversible.
static mut CK_KEY: [u64; 8192] = [0; 8192];
static mut CK_SQ: [(u8, u8); 8192] = [(0, 0); 8192];
#[inline] fn ck1(k: u64) -> usize { (k & 0x1fff) as usize }
#[inline] fn ck2(k: u64) -> usize { ((k >> 16) & 0x1fff) as usize }
fn init_cuckoo() {
    unsafe {
        for pc in 0..12 {
            let t = pc % 6;
            if t == P { continue; }
            for s1 in 0..64usize {
                for s2 in (s1 + 1)..64usize {
                    let att = match t { N => knight_att(s1), B => bishop_att(s1, 0), R => rook_att(s1, 0), Q => bishop_att(s1, 0) | rook_att(s1, 0), _ => king_att(s1) };
                    if att & (1u64 << s2) == 0 { continue; }
                    let mut key = Z_PIECE[pc][s1] ^ Z_PIECE[pc][s2] ^ Z_SIDE;
                    let mut sq = (s1 as u8, s2 as u8);
                    let mut i = ck1(key);
                    loop {
                        let (tk, ts) = (CK_KEY[i], CK_SQ[i]);
                        CK_KEY[i] = key; CK_SQ[i] = sq;
                        key = tk; sq = ts;
                        if key == 0 { break; }
                        i = if i == ck1(key) { ck2(key) } else { ck1(key) };
                    }
                }
            }
        }
    }
}

#[inline] pub fn knight_att(sq: usize) -> u64 { unsafe { *KNIGHT.get_unchecked(sq) } }
#[inline] pub fn king_att(sq: usize) -> u64 { unsafe { *KING.get_unchecked(sq) } }
#[inline] pub fn pawn_att(c: usize, sq: usize) -> u64 { unsafe { *PAWN_ATT.get_unchecked(c).get_unchecked(sq) } }
#[inline] pub fn rook_att(sq: usize, occ: u64) -> u64 {
    unsafe { *SLIDE.get_unchecked(R_OFF[sq] + _pext_u64(occ, R_MASK[sq]) as usize) }
}
#[inline] pub fn bishop_att(sq: usize, occ: u64) -> u64 {
    unsafe { *SLIDE.get_unchecked(B_OFF[sq] + _pext_u64(occ, B_MASK[sq]) as usize) }
}

#[derive(Clone, Copy)]
pub struct Board {
    pub bb: [u64; 12],
    pub occ: [u64; 2],
    pub sq: [u8; 64],
    pub stm: usize,
    pub castle: u8,
    pub ep: u8,
    pub half: u16,
    pub full: u16,
    pub hash: u64,
}

pub struct MoveList { pub m: [Move; 256], pub n: usize }
impl MoveList {
    pub fn new() -> Self { MoveList { m: [0; 256], n: 0 } }
    #[inline] fn push(&mut self, m: Move) { self.m[self.n] = m; self.n += 1; }
}

impl Board {
    pub fn from_fen(fen: &str) -> Option<Board> {
        let mut b = Board { bb: [0; 12], occ: [0; 2], sq: [EMPTY; 64], stm: 0, castle: 0, ep: NO_SQ, half: 0, full: 1, hash: 0 };
        let f: Vec<&str> = fen.split_whitespace().collect();
        if f.len() < 4 { return None; }
        let (mut r, mut c) = (7i32, 0i32);
        for ch in f[0].chars() {
            match ch {
                '/' => { r -= 1; c = 0; }
                '1'..='8' => c += ch as i32 - '0' as i32,
                _ => {
                    let t = "pnbrqk".find(ch.to_ascii_lowercase())?;
                    let col = if ch.is_ascii_uppercase() { 0 } else { 1 };
                    if !(0..8).contains(&r) || !(0..8).contains(&c) { return None; }
                    b.put(col * 6 + t, (r * 8 + c) as usize);
                    c += 1;
                }
            }
        }
        b.stm = if f[1] == "b" { 1 } else { 0 };
        for ch in f[2].chars() {
            b.castle |= match ch { 'K' => 1, 'Q' => 2, 'k' => 4, 'q' => 8, _ => 0 };
        }
        if f[3] != "-" {
            let by = f[3].as_bytes();
            if by.len() == 2 { b.ep = (by[0] - b'a') + 8 * (by[1] - b'1'); }
        }
        if f.len() > 4 { b.half = f[4].parse().unwrap_or(0); }
        if f.len() > 5 { b.full = f[5].parse().unwrap_or(1); }
        b.hash = b.compute_hash();
        Some(b)
    }

    pub fn compute_hash(&self) -> u64 {
        unsafe {
            let mut h = 0;
            for s in 0..64 { if self.sq[s] != EMPTY { h ^= Z_PIECE[self.sq[s] as usize][s]; } }
            if self.stm == 1 { h ^= Z_SIDE; }
            h ^= Z_CASTLE[self.castle as usize];
            if self.ep != NO_SQ { h ^= Z_EP[(self.ep & 7) as usize]; }
            h
        }
    }

    #[inline] fn put(&mut self, pc: usize, s: usize) {
        self.bb[pc] |= 1 << s;
        self.occ[pc / 6] |= 1 << s;
        self.sq[s] = pc as u8;
        self.hash ^= unsafe { Z_PIECE[pc][s] };
    }
    #[inline] fn remove(&mut self, pc: usize, s: usize) {
        self.bb[pc] &= !(1 << s);
        self.occ[pc / 6] &= !(1 << s);
        self.sq[s] = EMPTY;
        self.hash ^= unsafe { Z_PIECE[pc][s] };
    }

    #[inline] pub fn all(&self) -> u64 { self.occ[0] | self.occ[1] }
    #[inline] pub fn king_sq(&self, c: usize) -> usize { self.bb[c * 6 + K].trailing_zeros() as usize }

    #[inline] pub fn attackers(&self, s: usize, by: usize, occ: u64) -> u64 {
        let o = by * 6;
        (pawn_att(1 - by, s) & self.bb[o + P])
            | (knight_att(s) & self.bb[o + N])
            | (king_att(s) & self.bb[o + K])
            | (bishop_att(s, occ) & (self.bb[o + B] | self.bb[o + Q]))
            | (rook_att(s, occ) & (self.bb[o + R] | self.bb[o + Q]))
    }
    // Attacks of side "by" in three steps: pawns; pawns + minor pieces; pawns + minor pieces + rooks
    pub fn threats_tiers(&self, by: usize) -> [u64; 3] {
        let (o, occ) = (by * 6, self.all());
        let mut t = 0u64;
        let it = |mut x: u64, f: &mut dyn FnMut(usize)| while x != 0 { let s = x.trailing_zeros() as usize; x &= x - 1; f(s); };
        it(self.bb[o + P], &mut |s| t |= pawn_att(by, s));
        let t1 = t;
        it(self.bb[o + N], &mut |s| t |= knight_att(s));
        it(self.bb[o + B], &mut |s| t |= bishop_att(s, occ));
        let t2 = t;
        it(self.bb[o + R], &mut |s| t |= rook_att(s, occ));
        [t1, t2, t]
    }
    #[inline] pub fn attacked(&self, s: usize, by: usize) -> bool { self.attackers(s, by, self.all()) != 0 }
    #[cfg(test)] pub fn in_check(&self) -> bool { self.attacked(self.king_sq(self.stm), 1 - self.stm) }

    // Pieces of side c other than pawns and king.
    pub fn has_pieces(&self, c: usize) -> bool {
        let o = c * 6;
        (self.bb[o + N] | self.bb[o + B] | self.bb[o + R] | self.bb[o + Q]) != 0
    }

    // Pseudo-legal moves. noisy: captures and queen promotions only.
    pub fn gen(&self, list: &mut MoveList, noisy: bool) {
        let us = self.stm;
        let them = 1 - us;
        let own = self.occ[us];
        let opp = self.occ[them];
        let all = own | opp;
        let o = us * 6;
        // Pawns
        let mut pawns = self.bb[o + P];
        let (up, start_rank, promo_rank): (i32, usize, usize) = if us == 0 { (8, 1, 6) } else { (-8, 6, 1) };
        while pawns != 0 {
            let from = pawns.trailing_zeros() as usize;
            pawns &= pawns - 1;
            let fwd = (from as i32 + up) as usize;
            let promo = from >> 3 == promo_rank;
            if all >> fwd & 1 == 0 {
                if promo {
                    list.push(mv(from, fwd, 11));
                    if !noisy { for f in 8..11 { list.push(mv(from, fwd, f)); } }
                } else if !noisy {
                    list.push(mv(from, fwd, 0));
                    let fwd2 = (fwd as i32 + up) as usize;
                    if from >> 3 == start_rank && all >> fwd2 & 1 == 0 { list.push(mv(from, fwd2, 1)); }
                }
            }
            let mut caps = pawn_att(us, from) & opp;
            while caps != 0 {
                let to = caps.trailing_zeros() as usize;
                caps &= caps - 1;
                if promo {
                    list.push(mv(from, to, 15));
                    if !noisy { for f in 12..15 { list.push(mv(from, to, f)); } }
                } else {
                    list.push(mv(from, to, 4));
                }
            }
            if self.ep != NO_SQ && pawn_att(us, from) >> self.ep & 1 == 1 {
                list.push(mv(from, self.ep as usize, 5));
            }
        }
        // Pieces
        let targets = if noisy { opp } else { !own };
        for pt in N..=K {
            let mut pcs = self.bb[o + pt];
            while pcs != 0 {
                let from = pcs.trailing_zeros() as usize;
                pcs &= pcs - 1;
                let att = match pt {
                    N => knight_att(from),
                    B => bishop_att(from, all),
                    R => rook_att(from, all),
                    Q => bishop_att(from, all) | rook_att(from, all),
                    _ => king_att(from),
                };
                let mut t = att & targets;
                while t != 0 {
                    let to = t.trailing_zeros() as usize;
                    t &= t - 1;
                    list.push(mv(from, to, if opp >> to & 1 == 1 { 4 } else { 0 }));
                }
            }
        }
        // Castling
        if !noisy {
            if us == 0 {
                if self.castle & 1 != 0 && all & 0x60 == 0 && !self.attacked(4, 1) && !self.attacked(5, 1) { list.push(mv(4, 6, 2)); }
                if self.castle & 2 != 0 && all & 0x0E == 0 && !self.attacked(4, 1) && !self.attacked(3, 1) { list.push(mv(4, 2, 3)); }
            } else {
                if self.castle & 4 != 0 && all & (0x60 << 56) == 0 && !self.attacked(60, 0) && !self.attacked(61, 0) { list.push(mv(60, 62, 2)); }
                if self.castle & 8 != 0 && all & (0x0E << 56) == 0 && !self.attacked(60, 0) && !self.attacked(59, 0) { list.push(mv(60, 58, 3)); }
            }
        }
    }

    // Captured piece (EMPTY if none) and its square.
    #[inline] pub fn captured(&self, m: Move) -> (u8, usize) {
        if !is_capture(m) { return (EMPTY, 0); }
        let to = to_sq(m);
        if flag(m) == 5 {
            let s = if self.stm == 0 { to - 8 } else { to + 8 };
            (self.sq[s], s)
        } else {
            (self.sq[to], to)
        }
    }

    // Plays a pseudo-legal move. None if the king stays in check.
    pub fn make(&self, m: Move) -> Option<Board> {
        let b = self.joue(m);
        if b.attacked(b.king_sq(self.stm), 1 - self.stm) { return None; }
        Some(b)
    }
    // Plays a move already known to be legal.
    pub fn joue(&self, m: Move) -> Board {
        let mut b = *self;
        let (from, to, fl) = (from_sq(m), to_sq(m), flag(m));
        let us = self.stm;
        let pc = self.sq[from] as usize;
        b.half += 1;
        unsafe {
            if b.ep != NO_SQ { b.hash ^= Z_EP[(b.ep & 7) as usize]; b.ep = NO_SQ; }
            if is_capture(m) {
                let (cap, cs) = self.captured(m);
                b.remove(cap as usize, cs);
                b.half = 0;
            }
            b.remove(pc, from);
            b.put(if is_promo(m) { us * 6 + promo_type(m) } else { pc }, to);
            if pc % 6 == P {
                b.half = 0;
                if fl == 1 && self.ep_sf(from, to) { b.ep = ((from + to) / 2) as u8; b.hash ^= Z_EP[from & 7]; }
            }
            if fl == 2 { b.remove(us * 6 + R, from + 3); b.put(us * 6 + R, from + 1); }
            if fl == 3 { b.remove(us * 6 + R, from - 4); b.put(us * 6 + R, from - 1); }
            b.hash ^= Z_CASTLE[b.castle as usize];
            b.castle &= CASTLE_MASK[from] & CASTLE_MASK[to];
            b.hash ^= Z_CASTLE[b.castle as usize];
            b.stm = 1 - us;
            b.hash ^= Z_SIDE;
        }
        if us == 1 { b.full += 1; }
        b
    }

    // True if diff (current key ^ past key) is a piece move whose intermediate squares are empty here.
    pub fn cuckoo(&self, diff: u64) -> bool {
        unsafe {
            let mut i = ck1(diff);
            if CK_KEY[i] != diff { i = ck2(diff); if CK_KEY[i] != diff { return false; } }
            let (s1, s2) = (CK_SQ[i].0 as usize, CK_SQ[i].1 as usize);
            let (f1, r1, f2, r2) = ((s1 & 7) as i32, (s1 >> 3) as i32, (s2 & 7) as i32, (s2 >> 3) as i32);
            let bt = if f1 == f2 || r1 == r2 { rook_att(s1, 1u64 << s2) & rook_att(s2, 1u64 << s1) }
                else if (f1 - f2).abs() == (r1 - r2).abs() { bishop_att(s1, 1u64 << s2) & bishop_att(s2, 1u64 << s1) }
                else { 0 };
            bt & self.all() == 0
        }
    }

    fn ep_sf(&self, from: usize, to: usize) -> bool {
        let (us, e) = (self.stm, (from + to) / 2); let mut x = pawn_att(us, e) & self.bb[(1 - us) * 6 + P];
        if x == 0 { return false; }
        let k = self.king_sq(1 - us); let o = us * 6;
        while x != 0 { let f = x.trailing_zeros() as usize; x &= x - 1;
            let occ = (self.all() ^ 1u64 << from ^ 1u64 << f) | 1u64 << e;  // pawn played then taken, capturing pawn now on e
            if rook_att(k, occ) & (self.bb[o + R] | self.bb[o + Q]) == 0 && bishop_att(k, occ) & (self.bb[o + B] | self.bb[o + Q]) == 0 && knight_att(k) & self.bb[o + N] == 0 { return true; } }
        false
    }

    /// Key after an ordinary move, without playing it. Only used to prefetch memory: a wrong key (promotion, castling, en passant) changes no move.
    #[inline] pub fn cle_apres(&self, m: Move) -> u64 {
        let (f, t) = (from_sq(m), to_sq(m));
        let (p, x) = (self.sq[f] as usize, self.sq[t] as usize);
        if p >= 12 { return self.hash; }
        unsafe {
            let mut h = self.hash ^ Z_SIDE ^ Z_PIECE[p][f] ^ Z_PIECE[p][t];
            if x < 12 { h ^= Z_PIECE[x][t]; }
            if self.ep != NO_SQ { h ^= Z_EP[(self.ep & 7) as usize]; }
            let n = self.castle & CASTLE_MASK[f] & CASTLE_MASK[t];
            if n != self.castle { h ^= Z_CASTLE[self.castle as usize] ^ Z_CASTLE[n as usize]; }
            h
        }
    }

    pub fn make_null(&self) -> Board {
        let mut b = *self;
        unsafe {
            if b.ep != NO_SQ { b.hash ^= Z_EP[(b.ep & 7) as usize]; b.ep = NO_SQ; }
            b.stm = 1 - b.stm;
            b.hash ^= Z_SIDE;
        }
        b
    }

    pub fn move_to_uci(m: Move) -> String {
        let s = |q: usize| format!("{}{}", (b'a' + (q & 7) as u8) as char, (b'1' + (q >> 3) as u8) as char);
        let mut out = s(from_sq(m)) + &s(to_sq(m));
        if is_promo(m) { out.push(['n', 'b', 'r', 'q'][promo_type(m) - 1]); }
        out
    }

    pub fn parse_uci(&self, u: &str) -> Option<Move> {
        let mut l = MoveList::new();
        self.gen(&mut l, false);
        l.m[..l.n].iter().copied().find(|&m| Board::move_to_uci(m) == u)
    }

    pub fn perft(&self, d: u32) -> u64 {
        let mut l = MoveList::new();
        self.gen(&mut l, false);
        let mut n = 0;
        for &m in &l.m[..l.n] {
            if let Some(b) = self.make(m) { n += if d <= 1 { 1 } else { b.perft(d - 1) }; }
        }
        n
    }

    // Simple insufficient material: bare kings, or a single knight or bishop.
    pub fn insufficient(&self) -> bool {
        let pawns_heavy = self.bb[P] | self.bb[6 + P] | self.bb[R] | self.bb[6 + R] | self.bb[Q] | self.bb[6 + Q];
        if pawns_heavy != 0 { return false; }
        let minors = (self.bb[N] | self.bb[6 + N] | self.bb[B] | self.bb[6 + B]).count_ones();
        minors <= 1
    }
}
