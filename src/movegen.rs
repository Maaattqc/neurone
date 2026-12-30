// Neurone, a UCI chess engine derived from Stockfish.
// Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)
// Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.

//! Geometry, position information, legal move generation, static exchange evaluation and move sorting.
//! Stockfish's logic (GPLv3) rewritten on top of Neurone's board.
use crate::board::*;
use std::sync::OnceLock;

pub const VAL: [i32; 13] = [208, 781, 825, 1276, 2538, 0, 208, 781, 825, 1276, 2538, 0, 0];

pub struct Geo { pub ligne: [[u64; 64]; 64], pub entre: [[u64; 64]; 64] }
static GEO: OnceLock<Box<Geo>> = OnceLock::new();
pub fn geo() -> &'static Geo {
    GEO.get_or_init(|| {
        let mut g = Box::new(Geo { ligne: [[0; 64]; 64], entre: [[0; 64]; 64] });
        for a in 0..64usize { for b in 0..64usize {
            if a == b { continue; }
            let (ab, bb) = (1u64 << a, 1u64 << b);
            for att in [rook_att as fn(usize, u64) -> u64, bishop_att] {
                if att(a, 0) & bb != 0 {
                    g.ligne[a][b] = (att(a, 0) & att(b, 0)) | ab | bb;
                    g.entre[a][b] = att(a, bb) & att(b, ab);
                }
            }
        } }
        g
    })
}

pub struct Info {
    pub chk: u64,
    pub roi: [usize; 2],
    pub blk: [u64; 2],  // pieces of either side that shield king c from a slider
    pub clou: [u64; 2], // pieces of side c that pin an enemy piece
    pub ech: [u64; 6],  // squares from which each piece type checks the enemy king
    pub thr: [u64; 4],  // squares attacked by the opponent: pawns, + minor pieces, + rooks, all
}

#[inline] pub fn echecs(b: &Board) -> u64 { b.attackers(b.king_sq(b.stm), 1 - b.stm, b.all()) }

pub fn info(b: &Board, g: &Geo, chk: u64) -> Info {
    let all = b.all();
    let roi = [b.king_sq(0), b.king_sq(1)];
    let (mut blk, mut clou) = ([0u64; 2], [0u64; 2]);
    for c in 0..2 {
        let (k, o) = (roi[c], (1 - c) * 6);
        let mut sn = (rook_att(k, 0) & (b.bb[o + R] | b.bb[o + Q])) | (bishop_att(k, 0) & (b.bb[o + B] | b.bb[o + Q]));
        let occ = all ^ sn;
        while sn != 0 {
            let s = sn.trailing_zeros() as usize;
            sn &= sn - 1;
            let x = g.entre[k][s] & occ;
            if x != 0 && x & (x - 1) == 0 {
                blk[c] |= x;
                if x & b.occ[c] != 0 { clou[1 - c] |= 1 << s; }
            }
        }
    }
    let (them, k) = (1 - b.stm, roi[1 - b.stm]);
    let (bq, rq) = (bishop_att(k, all), rook_att(k, all));
    let ech = [pawn_att(them, k), knight_att(k), bq, rq, bq | rq, 0];
    let t = b.threats_tiers(them);
    let mut q = b.bb[them * 6 + Q];
    let mut tous = t[2] | king_att(k);
    while q != 0 { let s = q.trailing_zeros() as usize; q &= q - 1; tous |= bishop_att(s, all) | rook_att(s, all); }
    Info { chk, roi, blk, clou, ech, thr: [t[0], t[1], t[2], tous] }
}

/// Capture, en passant or queen promotion.
#[inline] pub fn tactique(m: Move) -> bool { is_capture(m) || (is_promo(m) && promo_type(m) == Q) }

// Move in the low 16 bits, score in the high 32 bits.
pub struct Liste { pub v: [i64; 256], pub n: usize }
impl Liste {
    #[inline] pub fn new() -> Liste { let mut l = std::mem::MaybeUninit::<Liste>::uninit(); unsafe { std::ptr::addr_of_mut!((*l.as_mut_ptr()).n).write(0); l.assume_init() } }
    #[inline] fn p(&mut self, f: usize, t: usize, fl: u16) { self.v[self.n] = mv(f, t, fl) as i64; self.n += 1; }
}
#[inline] pub fn coup(x: i64) -> Move { x as u16 }
#[inline] pub fn note(x: i64) -> i32 { (x >> 32) as i32 }
#[inline] pub fn avec(m: Move, v: i32) -> i64 { ((v as i64) << 32) | m as i64 }

pub const CAP: u8 = 0;
pub const CALME: u8 = 1;
pub const FUITE: u8 = 2;

fn ep_legal(b: &Board, i: &Info, f: usize, t: usize) -> bool {
    let (us, them) = (b.stm, 1 - b.stm);
    let cs = if us == 0 { t - 8 } else { t + 8 };
    let occ = (b.all() ^ (1u64 << f) ^ (1u64 << cs)) | (1u64 << t);
    let (k, o) = (i.roi[us], them * 6);
    i.chk & !(1u64 << cs) & (b.bb[o + P] | b.bb[o + N]) == 0
        && rook_att(k, occ) & (b.bb[o + R] | b.bb[o + Q]) == 0
        && bishop_att(k, occ) & (b.bb[o + B] | b.bb[o + Q]) == 0
}

#[inline] fn roque(b: &Board, i: &Info, grand: bool) -> bool {
    let d = if b.stm == 0 { 0 } else { 56 };
    let droit = 1u8 << (b.stm * 2 + grand as usize);
    let (vide, sur) = if grand { (0x0Eu64, 0x1Cu64) } else { (0x60, 0x70) };
    b.castle & droit != 0 && b.all() & (vide << d) == 0 && i.thr[3] & (sur << d) == 0
}

#[inline] fn attaque(pt: usize, s: usize, all: u64) -> u64 {
    match pt { N => knight_att(s), B => bishop_att(s, all), R => rook_att(s, all), Q => bishop_att(s, all) | rook_att(s, all), _ => king_att(s) }
}

/// Adds the legal moves of the requested kind to l. CAP and CALME assume that the king is not in check.
pub fn generer<const G: u8>(b: &Board, g: &Geo, i: &Info, l: &mut Liste) {
    let (us, them) = (b.stm, 1 - b.stm);
    let (own, opp, all, o) = (b.occ[us], b.occ[them], b.all(), us * 6);
    let k = i.roi[us];
    let mut masque = match G { CAP => opp, CALME => !all, _ => 0 };
    let simple = G != FUITE || i.chk & (i.chk - 1) == 0;
    if G == FUITE && simple { masque = g.entre[k][i.chk.trailing_zeros() as usize] | i.chk; }
    if simple {
        let pris = i.blk[us] & own;
        let (up, dep, prom): (i32, usize, usize) = if us == 0 { (8, 1, 6) } else { (-8, 6, 1) };
        let mut x = b.bb[o + P];
        while x != 0 {
            let f = x.trailing_zeros() as usize;
            x &= x - 1;
            let mut ok = if pris >> f & 1 != 0 { g.ligne[k][f] } else { !0 };
            if G == FUITE { ok &= masque; }
            let t = (f as i32 + up) as usize;
            let pr = f >> 3 == prom;
            if all >> t & 1 == 0 {
                if pr {
                    if ok >> t & 1 != 0 {
                        if G != CALME { l.p(f, t, 11); }
                        if G != CAP { l.p(f, t, 10); l.p(f, t, 9); l.p(f, t, 8); }
                    }
                } else if G != CAP {
                    if ok >> t & 1 != 0 { l.p(f, t, 0); }
                    let t2 = (t as i32 + up) as usize;
                    if f >> 3 == dep && all >> t2 & 1 == 0 && ok >> t2 & 1 != 0 { l.p(f, t2, 1); }
                }
            }
            if G != CALME {
                let mut c = pawn_att(us, f) & opp & ok;
                while c != 0 {
                    let t = c.trailing_zeros() as usize;
                    c &= c - 1;
                    if pr { l.p(f, t, 15); l.p(f, t, 14); l.p(f, t, 13); l.p(f, t, 12); } else { l.p(f, t, 4); }
                }
                if b.ep != NO_SQ && pawn_att(us, f) >> b.ep & 1 != 0 && ep_legal(b, i, f, b.ep as usize) { l.p(f, b.ep as usize, 5); }
            }
        }
        for pt in N..=Q {
            let mut x = b.bb[o + pt];
            while x != 0 {
                let f = x.trailing_zeros() as usize;
                x &= x - 1;
                let mut a = attaque(pt, f, all) & masque;
                if pris >> f & 1 != 0 { a &= g.ligne[k][f]; }
                while a != 0 {
                    let t = a.trailing_zeros() as usize;
                    a &= a - 1;
                    l.p(f, t, ((opp >> t & 1) << 2) as u16);
                }
            }
        }
    }
    let mut a = king_att(k) & if G == FUITE { !own } else { masque & !i.thr[3] };
    while a != 0 {
        let t = a.trailing_zeros() as usize;
        a &= a - 1;
        if G == FUITE && b.attackers(t, them, all ^ (1u64 << k)) != 0 { continue; }
        l.p(k, t, ((opp >> t & 1) << 2) as u16);
    }
    if G == CALME {
        if roque(b, i, false) { l.p(k, k + 2, 2); }
        if roque(b, i, true) { l.p(k, k - 2, 3); }
    }
}

/// True if m is legal here (a move from the table may be nonsense, since its key is partial).
pub fn legal(b: &Board, g: &Geo, i: &Info, m: Move) -> bool {
    let (f, t, fl) = (from_sq(m), to_sq(m), flag(m));
    let (us, them, all) = (b.stm, 1 - b.stm, b.all());
    let pc = b.sq[f] as usize;
    if m == 0 || pc == EMPTY as usize || pc / 6 != us || b.occ[us] >> t & 1 != 0 { return false; }
    let (pt, k) = (pc % 6, i.roi[us]);
    if fl == 2 || fl == 3 { return pt == K && i.chk == 0 && t == if fl == 2 { f + 2 } else { f.wrapping_sub(2) } && roque(b, i, fl == 3); }
    if fl == 5 { return pt == P && b.ep as usize == t && pawn_att(us, f) >> t & 1 != 0 && ep_legal(b, i, f, t); }
    let cap = b.occ[them] >> t & 1 != 0;
    if (fl & 4 != 0) != cap { return false; }
    if pt == P {
        if fl == 6 || fl == 7 || (fl & 8 != 0) != (t >> 3 == if us == 0 { 7 } else { 0 }) { return false; }
        if cap { if pawn_att(us, f) >> t & 1 == 0 { return false; } }
        else {
            let up: i32 = if us == 0 { 8 } else { -8 };
            let t1 = f as i32 + up;
            if fl == 1 { if f >> 3 != if us == 0 { 1 } else { 6 } || t as i32 != t1 + up || all >> t1 & 1 != 0 { return false; } }
            else if t as i32 != t1 { return false; }
        }
    } else {
        if fl & !4 != 0 || attaque(pt, f, all) >> t & 1 == 0 { return false; }
        if pt == K { return b.attackers(t, them, all ^ (1u64 << f)) == 0; }
    }
    if i.blk[us] >> f & 1 != 0 && g.ligne[k][f] >> t & 1 == 0 { return false; }
    i.chk == 0 || (i.chk & (i.chk - 1) == 0 && (g.entre[k][i.chk.trailing_zeros() as usize] | i.chk) >> t & 1 != 0)
}

pub fn donne_echec(b: &Board, g: &Geo, i: &Info, m: Move) -> bool {
    let (f, t, fl) = (from_sq(m), to_sq(m), flag(m));
    let (us, them) = (b.stm, 1 - b.stm);
    if i.ech[b.sq[f] as usize % 6] >> t & 1 != 0 { return true; }
    let k = i.roi[them];
    if i.blk[them] >> f & 1 != 0 { return g.ligne[f][t] >> k & 1 == 0 || fl == 2 || fl == 3; }
    if fl == 0 || fl == 1 || fl == 4 { return false; }
    if fl & 8 != 0 { return attaque(promo_type(m), t, b.all() ^ (1u64 << f)) >> k & 1 != 0; }
    if fl == 5 {
        let cs = if us == 0 { t - 8 } else { t + 8 };
        let occ = (b.all() ^ (1u64 << f) ^ (1u64 << cs)) | (1u64 << t);
        let o = us * 6;
        return rook_att(k, occ) & (b.bb[o + R] | b.bb[o + Q]) != 0 || bishop_att(k, occ) & (b.bb[o + B] | b.bb[o + Q]) != 0;
    }
    i.ech[R] >> (if fl == 2 { f + 1 } else { f - 1 }) & 1 != 0
}

/// Static exchange at least equal to the threshold, taking pinned pieces into account.
pub fn see(b: &Board, i: &Info, m: Move, seuil: i32) -> bool {
    let fl = flag(m);
    if fl & 8 != 0 || fl == 5 || fl == 2 || fl == 3 { return 0 >= seuil; }
    let (f, t) = (from_sq(m), to_sq(m));
    let mut sw = VAL[b.sq[t] as usize] - seuil;
    if sw < 0 { return false; }
    sw = VAL[b.sq[f] as usize] - sw;
    if sw <= 0 { return true; }
    let mut occ = b.all() ^ (1u64 << f) ^ (1u64 << t);
    let diag = b.bb[B] | b.bb[Q] | b.bb[6 + B] | b.bb[6 + Q];
    let orth = b.bb[R] | b.bb[Q] | b.bb[6 + R] | b.bb[6 + Q];
    let mut att = (pawn_att(1, t) & b.bb[P]) | (pawn_att(0, t) & b.bb[6 + P]) | (knight_att(t) & (b.bb[N] | b.bb[6 + N])) | (king_att(t) & (b.bb[K] | b.bb[6 + K]))
        | (bishop_att(t, occ) & diag) | (rook_att(t, occ) & orth);
    let mut c = b.stm;
    let mut res = 1;
    loop {
        c ^= 1;
        att &= occ;
        let mut mine = att & b.occ[c];
        if mine == 0 { break; }
        if i.clou[c ^ 1] & occ != 0 {
            mine &= !i.blk[c];
            if mine == 0 { break; }
        }
        res ^= 1;
        let mut pt = P;
        while pt < K && mine & b.bb[c * 6 + pt] == 0 { pt += 1; }
        if pt == K { return if att & !b.occ[c] != 0 { res ^ 1 != 0 } else { res != 0 }; }
        sw = VAL[pt] - sw;
        if sw < res { break; }
        let x = mine & b.bb[c * 6 + pt];
        occ ^= x & x.wrapping_neg();
        if pt == P || pt == B || pt == Q { att |= bishop_att(t, occ) & diag; }
        if pt == R || pt == Q { att |= rook_att(t, occ) & orth; }
    }
    res != 0
}

/// Stable sort, best score first, of the moves scored at least `limite`. The others stay behind, in no particular order.
pub fn trier(v: &mut [i64], limite: i32) {
    if v.len() > 3 && v.len() <= 64 { unsafe { trier_rangs(v, limite) } } else { trier_insere(v, limite) }
}
#[repr(align(32))] struct Aligne<T>(T);
static AVANT: Aligne<[i32; 136]> = { let mut a = [0i32; 136]; let mut i = 0; while i < 64 { a[i] = -1; i += 1; } Aligne(a) };
/// The place of a move is the number of better moves, plus the equal ones before it: eight comparisons at a time, no branches.
unsafe fn trier_rangs(v: &mut [i64], limite: i32) {
    use std::arch::x86_64::*;
    let mut notes = std::mem::MaybeUninit::<Aligne<[i32; 72]>>::uninit();
    let mut gardes = std::mem::MaybeUninit::<[i64; 72]>::uninit();
    let (pn, pg, pv) = (notes.as_mut_ptr() as *mut i32, gardes.as_mut_ptr() as *mut i64, v.as_mut_ptr());
    let mut k = 0usize;
    for p in 0..v.len() {
        let x = *pv.add(p);
        let ok = note(x) >= limite;
        *pn.add(k) = note(x);
        *pg.add(k) = x;
        *pv.add(p) = if ok { *pv.add(k) } else { x };
        k += ok as usize;
    }
    _mm256_storeu_si256(pn.add(k) as *mut __m256i, _mm256_set1_epi32(i32::MIN));
    for i in 0..k {
        let x = _mm256_set1_epi32(*pn.add(i));
        let av = AVANT.0.as_ptr().add(64 - i);
        let (mut r, mut j) = (0usize, 0usize);
        while j < k {
            let seuil = _mm256_add_epi32(x, _mm256_loadu_si256(av.add(j) as *const __m256i));
            let sup = _mm256_cmpgt_epi32(_mm256_load_si256(pn.add(j) as *const __m256i), seuil);
            r += _mm256_movemask_ps(_mm256_castsi256_ps(sup)).count_ones() as usize;
            j += 8;
        }
        *pv.add(r) = *pg.add(i);
    }
}
fn trier_insere(v: &mut [i64], limite: i32) {
    let mut fin = 0;
    for p in 0..v.len() {
        let x = v[p];
        if note(x) >= limite {
            v[p] = v[fin];
            let mut q = fin;
            while q > 0 && note(v[q - 1]) < note(x) { v[q] = v[q - 1]; q -= 1; }
            v[q] = x;
            fin += 1;
        }
    }
}

#[cfg(test)]
/// Test: same legal moves as the simple generator, legality of all 65,536 codes, checks given.
pub fn verifier(b: &Board, d: u32, n: &mut [u64; 4]) {
    let g = geo();
    let chk = echecs(b);
    let i = info(b, g, chk);
    let mut l = Liste::new();
    if chk != 0 { generer::<FUITE>(b, g, &i, &mut l); } else { generer::<CAP>(b, g, &i, &mut l); let k = l.n; generer::<CALME>(b, g, &i, &mut l);
        for (j, &x) in l.v[..l.n].iter().enumerate() { assert_eq!(j < k, tactique(coup(x)) || flag(coup(x)) >= 12, "kind"); } }
    let mut a: Vec<Move> = l.v[..l.n].iter().map(|&x| coup(x)).collect();
    let mut o = MoveList::new();
    b.gen(&mut o, false);
    let mut z: Vec<Move> = o.m[..o.n].iter().copied().filter(|&m| b.make(m).is_some()).collect();
    a.sort();
    z.sort();
    assert_eq!(a, z, "different legal moves");
    if n[0] % 61 == 0 { for m in 0..=65535u16 { assert_eq!(legal(b, g, &i, m), a.binary_search(&m).is_ok(), "legality of code {m}"); } n[2] += 1; }
    n[0] += 1;
    for &m in &a {
        let nb = b.joue(m);
        n[1] += 1;
        assert_eq!(nb.hash, nb.compute_hash());
        assert_eq!(donne_echec(b, g, &i, m), nb.in_check(), "check given by {}", Board::move_to_uci(m));
        n[3] += nb.in_check() as u64;
        if d > 1 { verifier(&nb, d - 1, n); }
    }
}
