// Neurone, a UCI chess engine derived from Stockfish.
// Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)
// Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.

//! Search of Neurone: Stockfish's search (development version 84eda064, GPLv3) rewritten in Rust, plus our own changes (see CHANGES.md).
//! Names are in French. A short glossary is in docs/CODE.md.
use crate::board::*;
use crate::movegen::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Instant;

pub const MAX_PLY: usize = 128;
const MATE: i32 = 32000;
const INF: i32 = 32001;
const NONE: i32 = 32002;
const WIN: i32 = 31507; // beyond this: proven win (mate)
const O: usize = 7; // stack offset: we read up to 7 plies before the root

#[inline] fn decisif(v: i32) -> bool { v.abs() >= WIN }
#[inline] fn perdu(v: i32) -> bool { v <= -WIN }
#[inline] fn gagne(v: i32) -> bool { v >= WIN }

// ---------- Transposition table: clusters of 3 entries in 32 bytes ----------
const D_NONE: i32 = -3;
const D_UNS: i32 = -2; // evaluation only
const HAUT: u8 = 1;    // upper bound
const BAS: u8 = 2;     // lower bound
const EXACT: u8 = 3;
const CLE: u64 = (1 << 21) - 1;

#[repr(align(32))]
struct Grappe([AtomicU64; 4]); // [21-bit keys, entry 0, entry 1, entry 2]
/// Memory shared by the threads: simultaneous reads and writes are allowed, like Stockfish's relaxed counters.
struct Part<T> { p: *mut T, n: usize }
impl<T> Clone for Part<T> { fn clone(&self) -> Self { *self } }
impl<T> Copy for Part<T> {}
unsafe impl<T> Send for Part<T> {}
impl<T> std::ops::Deref for Part<T> { type Target = [T]; #[inline(always)] fn deref(&self) -> &[T] { unsafe { std::slice::from_raw_parts(self.p, self.n) } } }
impl<T> std::ops::DerefMut for Part<T> { #[inline(always)] fn deref_mut(&mut self) -> &mut [T] { unsafe { std::slice::from_raw_parts_mut(self.p, self.n) } } }
/// Reads without bounds checks: indices come from pieces, squares and plies that are already bounded. Checked when debug assertions are on.
trait Place<T> { type R: ?Sized; unsafe fn lis<'a>(self, p: *const T, n: usize) -> &'a Self::R; unsafe fn ecris<'a>(self, p: *mut T, n: usize) -> &'a mut Self::R; }
impl<T> Place<T> for usize { type R = T;
    #[inline(always)] unsafe fn lis<'a>(self, p: *const T, n: usize) -> &'a T { debug_assert!(self < n); &*p.add(self) }
    #[inline(always)] unsafe fn ecris<'a>(self, p: *mut T, n: usize) -> &'a mut T { debug_assert!(self < n); &mut *p.add(self) } }
impl<T> Place<T> for std::ops::RangeFrom<usize> { type R = [T];
    #[inline(always)] unsafe fn lis<'a>(self, p: *const T, n: usize) -> &'a [T] { &std::slice::from_raw_parts(p, n)[self.start..] }
    #[inline(always)] unsafe fn ecris<'a>(self, p: *mut T, n: usize) -> &'a mut [T] { &mut std::slice::from_raw_parts_mut(p, n)[self.start..] } }
impl<T, I: Place<T>> std::ops::Index<I> for Part<T> { type Output = I::R; #[inline(always)] fn index(&self, i: I) -> &I::R { unsafe { i.lis(self.p, self.n) } } }
impl<T, I: Place<T>> std::ops::IndexMut<I> for Part<T> { #[inline(always)] fn index_mut(&mut self, i: I) -> &mut I::R { unsafe { i.ecris(self.p, self.n) } } }
struct Libre<T>(Vec<T>);
impl<T> std::ops::Deref for Libre<T> { type Target = [T]; #[inline(always)] fn deref(&self) -> &[T] { &self.0 } }
impl<T> std::ops::DerefMut for Libre<T> { #[inline(always)] fn deref_mut(&mut self) -> &mut [T] { &mut self.0 } }
impl<T, I: Place<T>> std::ops::Index<I> for Libre<T> { type Output = I::R; #[inline(always)] fn index(&self, i: I) -> &I::R { unsafe { i.lis(self.0.as_ptr(), self.0.len()) } } }
impl<T, I: Place<T>> std::ops::IndexMut<I> for Libre<T> { #[inline(always)] fn index_mut(&mut self, i: I) -> &mut I::R { unsafe { i.ecris(self.0.as_mut_ptr(), self.0.len()) } } }
struct Fixe<T, const N: usize>([T; N]);
impl<T, const N: usize> std::ops::Index<usize> for Fixe<T, N> { type Output = T; #[inline(always)] fn index(&self, i: usize) -> &T { debug_assert!(i < N); unsafe { self.0.get_unchecked(i) } } }
impl<T, const N: usize> std::ops::IndexMut<usize> for Fixe<T, N> { #[inline(always)] fn index_mut(&mut self, i: usize) -> &mut T { debug_assert!(i < N); unsafe { self.0.get_unchecked_mut(i) } } }
fn reserve<T: Clone + Default>(n: usize) -> Part<T> { let b = vec![T::default(); n].into_boxed_slice(); Part { p: Box::into_raw(b) as *mut T, n } }
fn rend<T>(x: &Part<T>) { unsafe { drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(x.p, x.n))); } }
pub struct Tt { p: *mut Grappe, n: usize, chg: AtomicU64, plus: AtomicBool, cont: Part<i16>, ph: Part<i16>, corr: Part<[i16; 5]>, pub xb: u32 }
pub static XB: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0); // log2 of the number of threads, rounded up
unsafe impl Send for Tt {}
unsafe impl Sync for Tt {}
#[derive(Clone, Copy)]
struct Lu { hit: bool, mv: Move, val: i32, ev: i32, d: i32, b: u8, pv: bool, g: usize, i: usize }

impl Tt {
    fn plan(n: usize) -> std::alloc::Layout { std::alloc::Layout::from_size_align(n * 32, 1 << 21).unwrap() }
    pub fn new(mb: usize) -> Arc<Tt> {
        let xb = XB.load(Relaxed);
        let n = mb.max(1) * 1024 * 1024 / 32;
        let p = unsafe { std::alloc::alloc_zeroed(Self::plan(n)) } as *mut Grappe;
        assert!(!p.is_null(), "hash table memory");
        Arc::new(Tt { p, n, chg: AtomicU64::new(0), plus: AtomicBool::new(true), cont: reserve(4 * RANG * LIG), ph: reserve((NPH << xb) * LIG), corr: reserve(NCORR << xb), xb })
    }
    pub fn clear(&self) { for i in 0..self.n { for x in &self.g(i).0 { x.store(0, Relaxed); } } }
    #[inline] fn g(&self, i: usize) -> &Grappe { unsafe { &*self.p.add(i) } }
    #[inline] fn idx(&self, k: u64) -> usize { ((k as u128 * self.n as u128) >> 64) as usize }
    #[inline] fn prefetch(&self, k: u64) {
        unsafe { std::arch::x86_64::_mm_prefetch(self.p.add(self.idx(k)) as *const i8, std::arch::x86_64::_MM_HINT_T0); }
    }
    #[inline] fn age(e: u64, gen: u8) -> i32 { (gen.wrapping_sub((e >> 8) as u8) & 31) as i32 }
    fn probe(&self, k: u64, gen: u8) -> Lu {
        let gi = self.idx(k);
        let c = self.g(gi);
        let ks = c.0[0].load(Relaxed);
        for i in 0..3 {
            if (ks >> (21 * i) ^ k) & CLE == 0 {
                let e = c.0[i + 1].load(Relaxed);
                if e as u8 == 0 { return Lu { hit: false, mv: 0, val: NONE, ev: NONE, d: D_NONE, b: 0, pv: false, g: gi, i }; }
                return Lu { hit: true, mv: (e >> 16) as u16, val: (e >> 32) as u16 as i16 as i32, ev: (e >> 48) as u16 as i16 as i32,
                    d: D_NONE + (e as u8) as i32, b: (e >> 13) as u8 & 3, pv: e >> 15 & 1 != 0, g: gi, i };
            }
        }
        let (mut r, mut rv) = (0, i32::MAX);
        for i in 0..3 {
            let e = c.0[i + 1].load(Relaxed);
            let v = (e as u8) as i32 - 8 * Self::age(e, gen);
            if v < rv { rv = v; r = i; }
        }
        Lu { hit: false, mv: 0, val: NONE, ev: NONE, d: D_NONE, b: 0, pv: false, g: gi, i: r }
    }
    #[inline] fn write(&self, l: &Lu, k: u64, v: i32, pv: bool, b: u8, d: i32, m: Move, ev: i32, gen: u8) {
        let c = self.g(l.g);
        let sh = 21 * l.i;
        let ks = c.0[0].load(Relaxed);
        let diff = (ks >> sh ^ k) & CLE;
        let mut e = c.0[l.i + 1].load(Relaxed);
        if m != 0 || diff != 0 { e = e & !(0xffff << 16) | (m as u64) << 16; }
        let d8 = (e as u8) as i32;
        if b == EXACT || diff != 0 || d - D_NONE + 2 * pv as i32 > d8 - 4 || Self::age(e, gen) != 0 {
            c.0[0].store(ks ^ diff << sh, Relaxed);
            e = e & (0xffff << 16) | (d - D_NONE) as u8 as u64 | ((gen | b << 5 | (pv as u8) << 7) as u64) << 8
                | (v as i16 as u16 as u64) << 32 | (ev as i16 as u16 as u64) << 48;
        } else if d8 + D_NONE >= 5 && (e >> 13) as u8 & 3 != EXACT {
            let v = (e >> 32) as u16 as i16 as i32;
            if v.abs() < INF && decisif(v) { e = e & !0xff | (d8 - 1).max(0) as u64; }
        }
        c.0[l.i + 1].store(e, Relaxed);
    }
    fn penalise(&self, l: &Lu) {
        let c = &self.g(l.g).0[l.i + 1];
        let e = c.load(Relaxed);
        c.store(e & !0xff | ((e as u8) as i32 - 1).max(0) as u64, Relaxed);
    }
}
impl Drop for Tt { fn drop(&mut self) { rend(&self.cont); rend(&self.ph); rend(&self.corr); unsafe { std::alloc::dealloc(self.p as *mut u8, Self::plan(self.n)); } } }

#[inline] fn vers_tt(v: i32, ply: usize) -> i32 { if gagne(v) { v + ply as i32 } else if perdu(v) { v - ply as i32 } else { v } }
#[inline] fn de_tt(v: i32, ply: usize, r50: i32) -> i32 {
    if v == NONE { return NONE; }
    if gagne(v) { return if MATE - v > 100 - r50 { WIN - 1 } else { v - ply as i32 }; }
    if perdu(v) { return if MATE + v > 100 - r50 { 1 - WIN } else { v + ply as i32 }; }
    v
}
// The table key changes when the 50-move rule gets close.
#[inline] fn cle50(b: &Board) -> u64 {
    if b.half < 14 { b.hash } else { b.hash ^ (((b.half as u64 - 14) / 8 + 1).wrapping_mul(0x9E3779B97F4A7C15) << 1) }
}

#[inline] fn cle50_apres(b: &Board, m: Move) -> u64 {
    let h = b.cle_apres(m);
    if b.half < 13 || is_capture(m) || b.sq[from_sq(m)] as usize % 6 == P { h } else { h ^ (((b.half as u64 - 13) / 8 + 1).wrapping_mul(0x9E3779B97F4A7C15) << 1) }
}

// ---------- Histories ----------
#[inline(always)] fn ihist(m: Move) -> usize { (if m >> 12 == 1 { m & 0xfff } else { m }) as usize }
/// Destination square for the histories: when castling, the rook's square, like Stockfish.
#[inline(always)] fn arr(m: Move) -> usize { let t = to_sq(m); if m >> 13 == 1 { if m >> 12 == 2 { t + 1 } else { t - 2 } } else { t } }
const LIG: usize = 768;            // [piece][square]
const RANG: usize = 832;           // same with the piece "none"
const NUL: usize = 768;            // row of the piece "none"
const NPH: usize = 8192;
const NCORR: usize = 131072;
#[inline(always)] fn maj(e: &mut i16, bonus: i32, d: i32) {
    let (b, v) = (bonus.clamp(-d, d), *e as i32);
    *e = (v + b - v * b.abs() / d) as i16;
}
#[derive(Clone, Copy, Default)]
struct Cles { p: usize, w: usize, n: usize, ph: usize }
#[inline(always)] fn im(c: usize, a: usize, m: Move) -> usize { ((c * 2 + a) << 16) + ihist(m) }
fn cles(b: &Board, xb: u32) -> Cles {
    const M: [u64; 6] = [0x9E3779B97F4A7C15, 0xC2B2AE3D27D4EB4F, 0x165667B19E3779F9, 0xD6E8FEB86659FD93, 0xFF51AFD7ED558CCD, 0xC4CEB9FE1A85EC53];
    let f = |x: u64, i: usize| { let y = x.wrapping_mul(M[i]); y ^ y >> 32 };
    let t = b.stm as u64;
    let pions = f(b.bb[P], 0) ^ f(b.bb[6 + P], 1);
    let camp = |o: usize| f(b.bb[o + N], 0) ^ f(b.bb[o + B], 1) ^ f(b.bb[o + R], 2) ^ f(b.bb[o + Q], 3) ^ f(b.bb[o + K], 4);
    let r = |k: u64, s: u64| ((k ^ t * M[5]).wrapping_mul(M[s as usize]) >> (47 - xb)) as usize;
    Cles { p: r(pions, 0), w: r(camp(0), 2), n: r(camp(6), 3), ph: ((pions.wrapping_mul(M[4]) >> (47 - xb)) as usize >> 4) * LIG }
}

#[derive(Clone, Copy)]
struct Ss { cont: usize, cc: usize, cape: usize, mv: Move, excl: Move, pris: u8, ev: i32, stat: i32, mc: i32, chk: bool, ttpv: bool, hit: bool,
    suit: bool, coup: i32, red: i32, nfh: i32, nul: u16, att: usize, thr: u64 }
const SS0: Ss = Ss { cont: NUL * LIG, cc: NUL * LIG, cape: 0, mv: 0, excl: 0, pris: EMPTY, ev: NONE, stat: 0, mc: 0, chk: false, ttpv: false, hit: false,
    suit: false, coup: 0, red: 0, nfh: 0, nul: 0, att: 0, thr: 0 };

struct Rm { mv: Move, sc: i32, prev: i32, avg: i32, mss: i64, eff: u64, pv: Vec<Move>, ppv: Vec<Move> }

// ---------- Move picker ----------
const E_TT: u8 = 0; const E_INIT: u8 = 1; const E_CAP: u8 = 2; const E_CALME: u8 = 3; const E_MAUV: u8 = 4;
const E_QS: u8 = 5; const E_FUITE: u8 = 6; const E_PC: u8 = 7;
struct Choix { l: Liste, cur: usize, fin: usize, mauv: usize, mauvcap: usize, et: u8, prem: u8, tt: Move, d: i32, seuil: i32, saute: bool }
impl Choix {
    #[inline] fn new(prem: u8, tt: Move, d: i32, seuil: i32) -> Choix {
        Choix { l: Liste::new(), cur: 0, fin: 0, mauv: 0, mauvcap: 0, et: if tt != 0 { E_TT } else { E_INIT }, prem, tt, d, seuil, saute: false }
    }
    #[inline] fn sans_calmes(&mut self) {
        self.saute = true;
        if self.et == E_MAUV || self.et == E_CALME { self.mauv = self.mauvcap; self.fin = self.mauv; }
    }
}

pub struct Limits { pub soft_ms: u64, pub hard_ms: u64, pub depth: i32, pub nodes: u64, pub infinite: bool }

pub struct Search {
    pub tt: Arc<Tt>,
    pub hist: Vec<u64>,
    pub nodes: u64,
    pub stop: Arc<AtomicBool>,
    pub silent: bool,
    pub done_depth: i32,
    pub gen: u8,
    pub idx: usize, // thread number: odd threads reduce one ply less after a null move
    g: &'static Geo,
    pend: [u16; MAX_PLY + 2],
    fait: usize,
    brut: Vec<u64>, // raw network outputs, by position
    kk: Fixe<Cles, { MAX_PLY + 2 }>, st: Fixe<Ss, { MAX_PLY + 12 }>,
    main: Libre<i16>, bas: Libre<i16>, cap: Libre<i16>, cont: Part<i16>, ph: Part<i16>, cc: Libre<i16>, corr: Part<[i16; 5]>,
    ttmh: i16,
    pv: Vec<[Move; MAX_PLY + 2]>, pvn: [usize; MAX_PLY + 2],
    rm: Vec<Rm>, suite: Vec<Move>,
    red: [i32; 256],
    rd: i32, nmpmin: usize, mat: bool, chg: f64,
    stopped: bool, appels: i32, start: Instant, hard_ms: u64, node_limit: u64,
    pub nf: usize, p_sc: i32, p_avg: i32, p_tr: f64,
}

impl Search {
    pub fn new(mb: usize, stop: Arc<AtomicBool>) -> Search {
        let mut red = [0; 256];
        for i in 1..256 { red[i] = (2872. / 128. * (i as f64).ln()) as i32; }
        let tt = Tt::new(mb);
        let (cont, ph, corr) = (tt.cont, tt.ph, tt.corr);
        let mut s = Search {
            tt, hist: Vec::with_capacity(1024), nodes: 0, stop, silent: false, done_depth: 0, gen: 0, idx: 0, g: geo(),
            pend: [0; MAX_PLY + 2], fait: 0, brut: vec![0; 131072], kk: Fixe([Cles::default(); MAX_PLY + 2]), st: Fixe([SS0; MAX_PLY + 12]),
            main: Libre(vec![0; 4 * 65536]), bas: Libre(vec![0; 5 * 65536]), cap: Libre(vec![0; LIG * 16]), cont, ph,
            cc: Libre(vec![0; RANG * LIG]), corr, ttmh: 0,
            pv: vec![[0; MAX_PLY + 2]; MAX_PLY + 2], pvn: [0; MAX_PLY + 2], rm: Vec::new(), suite: Vec::new(), red,
            rd: 0, nmpmin: 0, mat: false, chg: 0., stopped: false, appels: 0, start: Instant::now(), hard_ms: 0, node_limit: 0,
            nf: 1, p_sc: INF, p_avg: INF, p_tr: 0.85,
        };
        s.clear_local();
        s
    }
    pub fn fils(&mut self, n: usize) { XB.store(n.max(1).next_power_of_two().trailing_zeros(), Relaxed); let mb = self.tt.n * 32 >> 20; self.resize_tt(mb); }
    pub fn resize_tt(&mut self, mb: usize) { self.tt = Tt::new(1); self.tt = Tt::new(mb); self.clear_local(); }
    pub fn clear(&mut self) { self.tt.clear(); self.clear_local(); }
    fn attache(&mut self) { self.cont = self.tt.cont; self.ph = self.tt.ph; self.corr = self.tt.corr; }
    pub fn moyenne(&self) -> i32 { self.p_avg }
    pub fn retient(&mut self, sc: i32, avg: i32) { self.p_sc = sc; self.p_avg = avg; }
    pub fn equipe(&mut self, n: usize) { self.nf = n; self.tt.chg.store(0, Relaxed); self.tt.plus.store(true, Relaxed); }
    pub fn clear_local(&mut self) {
        self.attache();
        self.gen = 0;
        self.brut.fill(0);
        self.main.fill(-5); self.cap.fill(-731); self.cont.fill(-553); self.ph.fill(-1292); self.cc.fill(5); self.corr.fill([-5; 5]);
        self.ttmh = -40;
        self.p_sc = INF; self.p_avg = INF; self.p_tr = 0.85;
    }

    // ---------- Evaluation ----------
    fn eval(&mut self, b: &Board, ply: usize) -> i32 {
        let i = b.hash as usize & 131071;
        let tag = b.hash & !0xffff;
        let e = self.brut[i];
        let n = if e != 0 && e & !0xffff == tag { (e & 0xffff) as i32 - 32768 } else {
            for j in self.fait..ply { crate::nnue::push(j, self.pend[j + 1]); }
            self.fait = ply;
            let v = crate::nnue::brut(ply).clamp(-32000, 32000);
            self.brut[i] = tag | (v + 32768) as u64;
            v
        };
        let c = |t: usize| (b.bb[t] | b.bb[6 + t]).count_ones() as i32;
        let mat = 521 * c(P) + 781 * c(N) + 825 * c(B) + 1276 * c(R) + 2538 * c(Q);
        let v = n + (mat as i64 * n as i64 / 80900) as i32;
        (v - v * b.half as i32 / 189).clamp(1 - WIN, WIN - 1)
    }
    pub fn eval_nue(&mut self, b: &Board) -> (i32, i32) {
        crate::nnue::root(b);
        self.fait = 0;
        self.brut.fill(0);
        (crate::nnue::brut(0), self.eval(b, 0))
    }
    #[inline] fn correction(&self, b: &Board, s: usize, k: &Cles) -> i32 {
        let dame = (b.bb[Q] | b.bb[6 + Q] != 0) as usize;
        let c = &self.corr;
        let base = 13464 * c[k.p][dame] as i32 + 12904 * (c[k.w][3] as i32 + c[k.n][4] as i32);
        let m = self.st[s - 1].mv;
        base + if m != 0 {
            let x = b.sq[arr(m)] as usize * 64 + arr(m);
            8427 * self.cc[self.st[s - 2].cc + x] as i32 + 8053 * self.cc[self.st[s - 4].cc + x] as i32 + 5731 * self.cc[self.st[s - 6].cc + x] as i32
        } else { 76511 }
    }
    fn maj_corr(&mut self, b: &Board, s: usize, k: &Cles, bonus: i32) {
        let dame = (b.bb[Q] | b.bb[6 + Q] != 0) as usize;
        maj(&mut self.corr[k.p][dame], bonus, 1024);
        maj(&mut self.corr[k.w][3], bonus * 179 / 128, 1024);
        maj(&mut self.corr[k.n][4], bonus * 179 / 128, 1024);
        let m = self.st[s - 1].mv;
        if m != 0 {
            let x = b.sq[arr(m)] as usize * 64 + arr(m);
            for (j, w) in [(2, 124), (4, 70), (6, 32)] { let r = self.st[s - j].cc + x; maj(&mut self.cc[r], bonus * w / 128, 1024); }
        }
    }

    // ---------- History updates ----------
    fn maj_cont(&mut self, s: usize, x: usize, bonus: i32) {
        if x >= LIG { return; }
        const MUL: [i32; 6] = [95, 98, 113, 108, 123, 119];
        let mut pos = 0;
        for (j, w) in [(1, 511), (2, 345), (3, 151), (4, 257), (6, 203)] {
            if self.st[s].chk && j > 2 { break; }
            if self.st[s - j].mv != 0 {
                let r = self.st[s - j].cont + x;
                if self.cont[r] > 0 { pos += 1; }
                maj(&mut self.cont[r], bonus * w / 65536 * MUL[pos] + (bonus * w % 65536) * MUL[pos] / 65536 + 73 * (j < 2) as i32, 30000);
            }
        }
    }
    fn maj_calme(&mut self, b: &Board, s: usize, k: &Cles, m: Move, bonus: i32) {
        let a = (self.st[s].thr >> to_sq(m) & 1) as usize;
        maj(&mut self.main[im(b.stm, a, m)], bonus, 7183);
        if s - O < 5 { maj(&mut self.bas[(s - O) * 65536 + ihist(m)], bonus * 734 / 1024, 7183); }
        let x = b.sq[from_sq(m)] as usize * 64 + arr(m);
        self.maj_cont(s, x, bonus * 795 / 1024);
        maj(&mut self.ph[k.ph + x], bonus * if bonus > -5 { 1056 } else { 423 } / 1024, 8192);
    }
    #[inline] fn icap(b: &Board, i: &Info, m: Move) -> usize {
        let t = to_sq(m);
        let v = b.sq[t];
        ((b.sq[from_sq(m)] as usize * 64 + t) * 2 + (i.thr[3] >> t & 1) as usize) * 8 + if v == EMPTY { 0 } else { v as usize % 6 + 1 }
    }

    // ---------- Moves ----------
    fn suivant(&self, c: &mut Choix, b: &Board, i: &Info, s: usize, k: &Cles) -> Move {
        loop {
            match c.et {
                E_TT => { c.et = E_INIT; return c.tt; }
                E_INIT => {
                    c.l.n = 0;
                    if c.prem == E_FUITE {
                        generer::<FUITE>(b, self.g, i, &mut c.l);
                        let ch = &self.cont[self.st[s - 1].cont..][..LIG];
                        for x in &mut c.l.v[..c.l.n] {
                            let m = coup(*x);
                            *x = avec(m, if tactique(m) { VAL[b.sq[to_sq(m)] as usize] + (1 << 28) }
                                else { self.main[im(b.stm, (i.thr[3] >> to_sq(m) & 1) as usize, m)] as i32 + ch[b.sq[from_sq(m)] as usize * 64 + to_sq(m)] as i32 });
                        }
                    } else {
                        generer::<CAP>(b, self.g, i, &mut c.l);
                        for x in &mut c.l.v[..c.l.n] { let m = coup(*x); *x = avec(m, self.cap[Self::icap(b, i, m)] as i32 + 7 * VAL[b.sq[to_sq(m)] as usize]); }
                    }
                    c.cur = 0; c.mauv = 0; c.fin = c.l.n;
                    trier(&mut c.l.v[..c.fin], i32::MIN);
                    c.et = c.prem;
                }
                E_CAP => {
                    while c.cur < c.fin {
                        let x = c.l.v[c.cur];
                        c.cur += 1;
                        if coup(x) == c.tt { continue; }
                        if see(b, i, coup(x), -note(x) / 19) { return coup(x); }
                        c.l.v[c.mauv] = x; c.mauv += 1;
                    }
                    c.mauvcap = c.mauv;
                    if !c.saute {
                        c.cur = c.mauv; c.l.n = c.mauv;
                        self.noter_calmes(c, b, i, s, k);
                        c.fin = c.l.n;
                        trier(&mut c.l.v[c.cur..c.fin], -3560 * c.d);
                        c.et = E_CALME;
                    } else { c.cur = 0; c.fin = c.mauv; c.et = E_MAUV; }
                }
                E_CALME => {
                    if !c.saute { while c.cur < c.fin {
                        let x = c.l.v[c.cur];
                        c.cur += 1;
                        if coup(x) == c.tt { continue; }
                        if note(x) > -13655 { return coup(x); }
                        c.l.v[c.mauv] = x; c.mauv += 1;
                    } }
                    c.cur = 0; c.fin = c.mauv; c.et = E_MAUV;
                }
                E_PC => {
                    while c.cur < c.fin { let m = coup(c.l.v[c.cur]); c.cur += 1; if m != c.tt && see(b, i, m, c.seuil) { return m; } }
                    return 0;
                }
                _ => {
                    while c.cur < c.fin { let m = coup(c.l.v[c.cur]); c.cur += 1; if m != c.tt { return m; } }
                    return 0;
                }
            }
        }
    }
    fn noter_calmes(&self, c: &mut Choix, b: &Board, i: &Info, s: usize, k: &Cles) {
        let deb = c.l.n;
        generer::<CALME>(b, self.g, i, &mut c.l);
        let mh = &self.main[b.stm * 131072..][..131072];
        let ph = &self.ph[k.ph..][..LIG];
        let ch = |j: usize| &self.cont[self.st[s - j].cont..][..LIG];
        let (c0, c1, c2, c3, c5) = (ch(1), ch(2), ch(3), ch(4), ch(6));
        let ply = s - O;
        let moins = [0, i.thr[0], i.thr[0], i.thr[1], i.thr[2], 0];
        for x in &mut c.l.v[deb..c.l.n] {
            let m = coup(*x);
            let (f, t) = (from_sq(m), to_sq(m));
            let pc = b.sq[f] as usize;
            let (pt, y) = (pc % 6, pc * 64 + arr(m));
            let mut v = 2 * mh[((i.thr[3] >> t & 1) as usize) << 16 | ihist(m)] as i32 + 2 * ph[y] as i32 + c0[y] as i32 + c1[y] as i32 + c2[y] as i32 + c3[y] as i32 + c5[y] as i32;
            v += VAL[pt] * 20 * ((moins[pt] >> f & 1) as i32 - (moins[pt] >> t & 1) as i32);
            if ply < 5 { v += 8 * self.bas[ply * 65536 + ihist(m)] as i32 / (1 + ply as i32); }
            if i.ech[pt] >> t & 1 != 0 && see(b, i, m, -75) { v += 16362; }
            *x = avec(m, v);
        }
    }

    // ---------- Playing moves, draws, clock ----------
    #[inline] fn avance(&mut self, b: &Board, ply: usize, m: Move, tac: bool) -> Board {
        let avant = cle50_apres(b, m);
        self.tt.prefetch(avant);
        let nb = b.joue(m);
        self.nodes += 1;
        let juste = cle50(&nb);
        if juste != avant { self.tt.prefetch(juste); }
        unsafe { std::arch::x86_64::_mm_prefetch(self.brut.as_ptr().add(nb.hash as usize & 131071) as *const i8, std::arch::x86_64::_MM_HINT_T0); }
        let q = cles(&nb, self.tt.xb);
        unsafe {
            use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
            for j in [q.p, q.w, q.n] { _mm_prefetch(self.corr.as_ptr().add(j) as *const i8, _MM_HINT_T0); }
            let y = nb.sq[arr(m)] as usize * 64 + arr(m);
            for j in [1, 3, 5] { _mm_prefetch(self.cc.as_ptr().add(self.st[ply + O - j].cc + y) as *const i8, _MM_HINT_T0); }
        }
        self.kk[ply + 1] = q;
        self.fait = self.fait.min(ply);
        self.pend[ply + 1] = m;
        self.hist.push(b.hash);
        let x = b.sq[from_sq(m)] as usize * 64 + arr(m);
        let nul = self.st[ply + O].nul + 1;
        let e = &mut self.st[ply + O];
        e.mv = m; e.pris = b.captured(m).0;
        e.cont = ((e.chk as usize * 2 + tac as usize) * RANG + x) * LIG;
        e.cc = x * LIG;
        self.st[ply + O + 1].nul = nul;
        nb
    }
    #[inline] fn nulle(&self) -> i32 { (self.nodes & 2) as i32 - 1 }
    #[inline] fn fenetre(&self, b: &Board, ply: usize) -> usize { (b.half.min(self.st[ply + O].nul) as usize).min(self.hist.len()) }
    fn est_nulle(&self, b: &Board, ply: usize, chk: u64) -> bool {
        if b.half > 99 && (chk == 0 || self.a_un_coup(b, chk)) { return true; }
        if b.insufficient() { return true; }
        let (n, w) = (self.hist.len(), self.fenetre(b, ply));
        let (mut i, mut deja) = (4, false);
        while i <= w {
            if self.hist[n - i] == b.hash { if i < ply || deja { return true; } deja = true; }
            i += 2;
        }
        false
    }
    fn a_un_coup(&self, b: &Board, chk: u64) -> bool {
        let i = info(b, self.g, chk);
        let mut l = Liste::new();
        if chk != 0 { generer::<FUITE>(b, self.g, &i, &mut l); } else { generer::<CAP>(b, self.g, &i, &mut l); generer::<CALME>(b, self.g, &i, &mut l); }
        l.n > 0
    }
    // A reversible move leads back to a position already seen.
    fn repetition_proche(&self, b: &Board, ply: usize) -> bool {
        let (n, w) = (self.hist.len(), self.fenetre(b, ply));
        if w < 3 { return false; }
        // The opponent's moves must cancel out, otherwise the difference is not a move of the side to move.
        let trait_ = cle_trait();
        let mut autre = b.hash ^ self.hist[n - 1] ^ trait_;
        let mut i = 3;
        while i <= w {
            let h = self.hist[n - i];
            autre ^= self.hist[n - i + 1] ^ h ^ trait_;
            if autre == 0 && b.cuckoo(b.hash ^ h) {
                if ply > i { return true; }
                let mut j = i + 4;
                while j <= w { if self.hist[n - j] == h { return true; } j += 2; }
            }
            i += 2;
        }
        false
    }
    #[inline] fn horloge(&mut self) {
        self.appels -= 1;
        if self.appels > 0 { return; }
        self.appels = if self.node_limit > 0 { 512i32.min(self.node_limit as i32 / 1024).max(1) } else { 512 };
        if self.stop.load(Relaxed) || (self.hard_ms > 0 && self.start.elapsed().as_millis() as u64 >= self.hard_ms)
            || (self.node_limit > 0 && self.nodes >= self.node_limit) { self.stopped = true; }
    }

    // ---------- Main search ----------
    fn cherche<const PV: bool>(&mut self, b: &Board, ply: usize, mut alpha: i32, mut beta: i32, mut depth: i32, cut: bool) -> i32 {
        let root = PV && ply == 0;
        let tous = !(PV || cut);
        if depth <= 0 { return self.calme::<PV>(b, ply, alpha, beta); }
        depth = depth.min(MAX_PLY as i32 - 1);
        if !root && alpha < 0 && self.repetition_proche(b, ply) { alpha = self.nulle(); if alpha >= beta { return alpha; } }
        let s = ply + O;
        let chk = echecs(b);
        let en_echec = chk != 0;
        self.st[s].chk = en_echec;
        let pcap = self.st[s - 1].pris != EMPTY;
        let us = b.stm;
        self.st[s].mc = 0;
        let mut best = -INF;
        self.st[s].suit = root || (self.st[s - 1].suit && ply - 1 < self.suite.len() && self.st[s - 1].mv == self.suite[ply - 1]);
        self.horloge();
        if !root {
            if self.stopped || ply >= MAX_PLY || self.est_nulle(b, ply, chk) {
                return if ply >= MAX_PLY && !en_echec { self.eval(b, ply) } else { self.nulle() };
            }
            alpha = alpha.max(ply as i32 - MATE);
            beta = beta.min(MATE - ply as i32 - 1);
            if alpha >= beta { return alpha; }
        }
        let pm = self.st[s - 1].mv; // move that led here, 0 for a null move or the root
        let px = if pm != 0 { b.sq[arr(pm)] as usize * 64 + arr(pm) } else { 0 };
        let pred = self.st[s - 1].red;
        self.st[s - 1].red = 0;
        self.st[s].stat = 0;
        self.st[s + 2].coup = 0;
        self.st[s + 1].nfh = 0;
        let k = self.kk[ply];
        let cv = self.correction(b, s, &k);

        // Transposition table
        let excl = self.st[s].excl;
        let cle = cle50(b);
        let mut t = self.tt.probe(cle, self.gen);
        self.st[s].hit = t.hit;
        if root { t.mv = self.rm[0].mv; }
        else if t.mv != 0 && b.sq[from_sq(t.mv)] as usize / 6 != us { t.mv = 0; }
        t.val = de_tt(t.val, ply, b.half as i32);
        if excl == 0 { self.st[s].ttpv = PV || t.pv; }
        let ttcap = t.mv != 0 && tactique(t.mv);

        // Static evaluation
        let mut ue = NONE;
        let mut eval;
        if en_echec { eval = self.st[s - 2].ev; self.st[s].ev = eval; }
        else if excl != 0 { eval = self.st[s].ev; ue = eval; }
        else {
            ue = if t.hit && t.ev != NONE { t.ev } else { self.eval(b, ply) };
            eval = (ue + cv / 131072).clamp(1 - WIN, WIN - 1);
            self.st[s].ev = eval;
            if t.hit {
                if t.val != NONE && t.b & if t.val > eval { BAS } else { HAUT } != 0 { eval = t.val; }
            } else { self.tt.write(&t, cle, NONE, self.st[s].ttpv, 0, D_UNS, 0, ue, self.gen); }
        }
        let sev = self.st[s].ev;
        let pev = self.st[s - 1].ev;
        let dif = if pev != NONE && sev != NONE { pev + sev } else { 0 };
        let mut mieux = sev > self.st[s - 2].ev;
        let pire_adv = dif > 0;
        if pred >= 3 && !pire_adv { depth += 1; }
        if pred >= 2 && depth >= 2 && dif > 166 { depth -= 1; }

        // Transposition table cutoff
        if !PV && excl == 0 && t.val != NONE && t.d > depth - (t.val <= beta) as i32 {
            if t.b & if t.val >= beta { BAS } else { HAUT } != 0 && (cut == (t.val >= beta) || depth > 4) {
                if t.mv != 0 && t.val >= beta {
                    if !ttcap { self.st[s].thr = (b.attacked(to_sq(t.mv), 1 - us) as u64) << to_sq(t.mv); self.maj_calme(b, s, &k, t.mv, 142 * depth); }
                    if pm != 0 && self.st[s - 1].mc < 5 && !pcap { self.maj_cont(s - 1, px, -2240); }
                }
                if b.half < 96 {
                    if depth >= 7 && t.mv != 0 && !decisif(t.val) && legal(b, self.g, &info(b, self.g, chk), t.mv) {
                        let nb = b.joue(t.mv);
                        let nt = self.tt.probe(cle50(&nb), self.gen);
                        let nv = de_tt(nt.val, ply, nb.half as i32);
                        if nv == NONE || (t.val >= beta) == (-nv >= beta) { return t.val; }
                    } else { return t.val; }
                }
            } else if depth > 5 && t.b & if t.val >= beta { BAS } else { HAUT } == 0 { self.tt.penalise(&t); }
        }

        if t.mv != 0 { self.tt.prefetch(cle50_apres(b, t.mv)); }
        let mut io = if t.mv != 0 || en_echec { Some(info(b, self.g, chk)) } else { None };
        if t.mv != 0 && !root && !legal(b, self.g, io.as_ref().unwrap(), t.mv) { t.mv = 0; }
        let ttcap = t.mv != 0 && tactique(t.mv);
        let o = us * 6;
        let npm = 781 * b.bb[o + N].count_ones() as i32 + 825 * b.bb[o + B].count_ones() as i32 + 1276 * b.bb[o + R].count_ones() as i32 + 2538 * b.bb[o + Q].count_ones() as i32;

        if en_echec && !PV && excl == 0 && depth < 9 && t.b & BAS != 0 && t.val != NONE && !decisif(t.val) && !decisif(beta) && t.val - 80 * depth - 60 >= beta { return (t.val + beta) / 2; }
        if !en_echec {
            // The change in evaluation judges the previous quiet move
            if pm != 0 && !self.st[s - 1].chk && !pcap {
                let e = (-dif).clamp(-191, 177) + 60;
                maj(&mut self.main[im(1 - us, self.st[s - 1].att, pm)], e * 10, 7183);
                if !t.hit && px < LIG && b.sq[to_sq(pm)] as usize % 6 != P && !is_promo(pm) { maj(&mut self.ph[k.ph + px], e * 14, 8192); }
            }
            if tous && eval < alpha - 318 * depth && !self.mat { return self.calme::<false>(b, ply, alpha, beta); }
            // Reverse futility pruning
            if !self.st[s].ttpv && depth < if self.mat { 6 } else { 19 } && eval >= beta && (t.mv == 0 || ttcap) && !perdu(beta) && !gagne(eval) {
                let mul = (44 + depth * 4).min(85) - 21 * !t.hit as i32;
                let marge = mul * depth - (2469 * mieux as i32 + 289 * pire_adv as i32) * mul / 1024 + cv.abs() / 189113;
                if eval - marge >= beta { return (702 * beta + 322 * eval) / 1024; }
            }
            // Null move
            if cut && sev + 50 * self.st[s].nfh >= beta - 17 * depth - 50 * mieux as i32 + 320 && { let z = b.threats_tiers(1 - us); (z[0] & (b.bb[us * 6 + N] | b.bb[us * 6 + B])) | (z[1] & b.bb[us * 6 + R]) | (z[2] & b.bb[us * 6 + Q]) == 0 } && excl == 0 && npm != 0 && ply >= self.nmpmin && beta >= -2028 {
                let mut r = 7 + depth / 3 + ((sev - beta) / 251).clamp(0, ply as i32 / 2) - (self.idx & 1) as i32;
                if self.mat { r -= r / 2; }
                let nb = b.make_null();
                self.kk[ply + 1] = cles(&nb, self.tt.xb);
                self.tt.prefetch(cle50(&nb));
                self.fait = self.fait.min(ply);
                self.pend[ply + 1] = 0;
                self.hist.push(b.hash);
                let e = &mut self.st[s];
                e.mv = 0; e.pris = EMPTY; e.cont = NUL * LIG; e.cc = NUL * LIG;
                self.st[s + 1].nul = 0;
                let v = -self.cherche::<false>(&nb, ply + 1, -beta, -beta + 1, depth - r, false);
                self.hist.pop();
                if self.stopped { return 0; }
                if v >= beta && !gagne(v) {
                    if self.nmpmin != 0 || depth < 16 { self.st[s].nfh += 1; return v; }
                    self.nmpmin = ply + (3 * (depth - r) / 4).max(0) as usize;
                    let w = self.cherche::<false>(b, ply, beta - 1, beta, depth - r, false);
                    self.nmpmin = 0;
                    if self.stopped { return 0; }
                    if w >= beta { self.st[s].nfh += 1; return v; }
                } else if v < beta && v >= beta - 57 && depth >= 2 { depth -= 1; }
            }
            mieux |= sev >= beta;
            if !self.st[s].suit && !tous && depth >= 6 && t.mv == 0 { depth -= 1; }
            if io.is_none() { io = Some(info(b, self.g, chk)); }
            let i = io.as_ref().unwrap();
            // ProbCut
            let pb = beta + 244 - 64 * mieux as i32;
            if depth >= 3 && (cut || sev >= pb) && !decisif(beta) && !(t.val != NONE && t.val < pb) {
                let seuil = pb - sev;
                let ttm = if ttcap { t.mv } else { 0 };
                let mut c = Choix::new(E_PC, ttm, 0, seuil);
                let pd0 = (depth - if mieux { 5 } else { 3 }).max(0);
                loop {
                    let m = self.suivant(&mut c, b, &i, s, &k);
                    if m == 0 { break; }
                    if m == excl { continue; }
                    self.st[s].cape = Self::icap(b, &i, m);
                    self.st[s].att = (i.thr[3] >> to_sq(m) & 1) as usize;
                    let nb = self.avance(b, ply, m, true);
                    let mut v = -self.calme::<false>(&nb, ply + 1, -pb, -pb + 1);
                    let rr = ((v - pb) / 330).clamp(0, pd0);
                    let mut pd = pd0 - rr;
                    if v >= pb && pd > 0 {
                        let ab = (pb + 185 * rr).min(INF);
                        v = -self.cherche::<false>(&nb, ply + 1, -ab, -ab + 1, pd, !cut);
                        if v < ab && rr > 0 && !self.stopped { pd = pd0; v = -self.cherche::<false>(&nb, ply + 1, -pb, -pb + 1, pd, !cut); }
                    }
                    self.hist.pop();
                    if self.stopped { return 0; }
                    if v >= pb {
                        self.tt.write(&t, cle, vers_tt(v, ply), self.st[s].ttpv, BAS, pd + 1, m, ue, self.gen);
                        if !decisif(v) { return v - (pb - beta); }
                    }
                }
            }
        }
        // Small ProbCut
        let pb = beta + 424;
        if t.b & BAS != 0 && t.d >= depth - 4 && t.val != NONE && t.val >= pb && !decisif(beta) && !decisif(t.val) && !self.mat { return pb; }

        let i = io.unwrap();
        self.st[s].thr = i.thr[3];
        let mut c = Choix::new(if en_echec { E_FUITE } else { E_CAP }, t.mv, depth, 0);
        let (mut caps, mut nc, mut cal, mut nq) = ([0 as Move; 32], 0, [0 as Move; 32], 0);
        let mut bm: Move = 0;
        let mut v = best;
        let mut mc = 0i32;
        let (r0, r1) = (self.st[s - 1].cont, self.st[s - 2].cont);
        loop {
            let m = self.suivant(&mut c, b, &i, s, &k);
            if m == 0 { break; }
            if m == excl { continue; }
            mc += 1;
            self.st[s].mc = mc;
            if PV { self.pvn[ply + 1] = 0; }
            let mut ext = 0;
            let tac = tactique(m);
            let pc = b.sq[from_sq(m)] as usize;
            let x = pc * 64 + arr(m);
            let echec = donne_echec(b, self.g, &i, m);
            let mut nd = depth - 1;
            let ttpv = self.st[s].ttpv;
            let mut r = { let q = self.red[depth as usize] * self.red[mc.min(255) as usize]; q + !mieux as i32 * q * 191 / 512 + 975 };
            if PV { r -= 693; }
            if cut { r -= 128; }
            if ttpv { r += 929; }

            // Pruning near the leaves
            if !root && npm != 0 && !perdu(best) {
                if mc >= (3 + depth * depth) / (2 - mieux as i32) { c.sans_calmes(); }
                let mut ld = nd - r / 1024;
                if tac || echec {
                    let ch = self.cap[Self::icap(b, &i, m)] as i32;
                    if !echec && ld < 8 && sev + 252 + 230 * ld + VAL[b.sq[to_sq(m)] as usize] + 117 * ch / 1024 <= alpha { continue; }
                    let marge = 185 * depth + ch * 33 / 1024;
                    if (alpha >= 0 || npm != VAL[pc]) && !is_promo(m) && !see(b, &i, m, -marge) { continue; }
                } else if !self.st[s].suit || !PV {
                    let mut h = (981 * self.cont[r0 + x] as i32 + 863 * self.cont[r1 + x] as i32 + 999 * self.ph[k.ph + x] as i32) / 1024;
                    if h < -4654 * depth { continue; }
                    h += 60 * self.main[im(us, (i.thr[3] >> to_sq(m) & 1) as usize, m)] as i32 / 32;
                    let q = depth.min(16);
                    ld += h / (3232 + 6 * (q - 9) * (q - 8));
                    let fv = sev + 109 * ld + 90 * (sev > alpha) as i32 + 143;
                    if !en_echec && ld < 12 && fv <= alpha {
                        if best <= fv && !gagne(fv) { best = fv; }
                        continue;
                    }
                    ld = ld.max(0);
                    if !see(b, &i, m, -26 * ld * ld) { continue; }
                }
            }

            // Singular extensions
            if !root && m == t.mv && excl == 0 && depth >= 6 + ttpv as i32 && t.val != NONE && !decisif(t.val) && t.b & BAS != 0
                && t.d >= depth - 3 && !self.tourne_en_rond(b, s, m) && !self.mat {
                let sb = t.val - (914 * depth + 1014 * (ttpv && !PV) as i32 * depth) / 1024;
                self.st[s].excl = m;
                v = self.cherche::<false>(b, ply, sb - 1, sb, nd / 2, cut);
                self.st[s].excl = 0;
                if self.stopped { return 0; }
                if v < sb {
                    let (adj, loin) = (cv.abs() / 201447, (ply as i32 > self.rd) as i32);
                    let dm = -2 + 193 * PV as i32 - 178 * !ttcap as i32 - adj - 383 * self.ttmh as i32 / 32768 - loin * 37;
                    let tm = 67 + 284 * PV as i32 - 195 * !ttcap as i32 + 75 * self.st[s].ttpv as i32 - adj - loin * 42 + 104 * (!PV && !ttcap && cut && t.pv && depth >= 11) as i32;
                    ext = 1 + (v < sb - dm) as i32 + (v < sb - tm) as i32;
                    depth += 1;
                } else if v >= beta && !decisif(v) {
                    maj(&mut self.ttmh, -396 - 102 * depth, 8192);
                    if !en_echec && v > sev { let bo = ((v - sev) * 704 / 1024).clamp(-256, 256); self.maj_corr(b, s, &k, 1098 * bo / 1024); }
                    return v;
                } else if t.val >= beta || cut { ext = -3; }
            }

            let ttpv = self.st[s].ttpv; // the singular search may have changed it
            let n0 = self.nodes;
            if tac { self.st[s].cape = Self::icap(b, &i, m); }
            self.st[s].att = (i.thr[3] >> to_sq(m) & 1) as usize;
            let nb = self.avance(b, ply, m, tac);
            nd += ext;

            // Late move reductions
            if PV || depth > 1 {
                if ttpv { r -= 2961 + PV as i32 * 949 + (t.val != NONE && t.val > alpha) as i32 * 853 + (t.d >= depth) as i32 * (828 + cut as i32 * 945); }
                r += 707 - mc * 71 - cv.abs() / 24463;
                if cut { r += 3917 + 1096 * (t.mv == 0) as i32; }
                if ttcap { r += 1030; }
                let cc = self.st[s + 1].coup;
                if cc > 1 { r += 234 + 1099 * (cc > 2) as i32 + 1135 * tous as i32; } else if m == t.mv { r -= 2068; }
                let stat = if tac { (973 * VAL[self.st[s].pris as usize] + 124 * self.cap[self.st[s].cape] as i32) / 128 }
                    else { (2171 * self.main[im(us, (i.thr[3] >> to_sq(m) & 1) as usize, m)] as i32 + 1181 * self.cont[r0 + x] as i32 + 1018 * self.cont[r1 + x] as i32) / 1024 };
                self.st[s].stat = stat;
                r -= stat * 428 / 4096;
                if !tac && mc > 1 && !en_echec && pc % 6 == K && b.bb[(1 - us) * 6 + Q] != 0 && (from_sq(m) as i32 - to_sq(m) as i32).abs() != 2 { r += 700; }
                let pt = pc % 6; if !tac && pt != P && pt != K { let z = [0, i.thr[0], i.thr[0], i.thr[1], i.thr[2]][pt]; r += 500 * ((z >> to_sq(m) & 1) as i32 - (z >> from_sq(m) & 1) as i32); }
                r -= 30 * (nb.all().count_ones() as i32 - 17);
                if !tac && !decisif(alpha) { r += 3 * (alpha - eval).clamp(-64, 96); }
                if tous { r += (r as i64 * 268 / (256 * depth as i64 + 286)) as i32; }
                if self.mat && r > 0 { r += if echec { -r } else { r } / 4; }
            }
            if depth >= 2 && mc > 1 {
                let d = 1i32.max(nd + (-r / 1024).min(if (ply as i32) < 2 * self.rd { 2 } else { 0 })) + PV as i32;
                self.st[s].red = nd - d;
                v = -self.cherche::<false>(&nb, ply + 1, -(alpha + 1), -alpha, d, true);
                self.st[s].red = 0;
                if v > alpha && !self.stopped {
                    nd += (d < nd && v > best + 60) as i32 - (v < best + 8) as i32;
                    if nd > d { v = -self.cherche::<false>(&nb, ply + 1, -(alpha + 1), -alpha, nd, !cut); }
                    self.maj_cont(s, x, 1392);
                }
            } else if !PV || mc > 1 {
                if t.mv == 0 { r += 1283; }
                v = -self.cherche::<false>(&nb, ply + 1, -(alpha + 1), -alpha, nd - (r > 5048) as i32 - (r > 5188 && nd > 2) as i32, !cut);
            }
            if PV && (mc == 1 || v > alpha) {
                self.pvn[ply + 1] = 0;
                if root || (m == t.mv && ((t.val != NONE && decisif(t.val) && t.d > 0) || t.d > 1)) { nd = nd.max(1); }
                v = -self.cherche::<true>(&nb, ply + 1, -beta, -alpha, nd, false);
            }
            self.hist.pop();
            if self.stopped { return 0; }

            if root {
                let n = self.nodes - n0;
                let j = self.rm.iter().position(|q| q.mv == m).unwrap();
                let rm = &mut self.rm[j];
                let avant = rm.eff.max(1);
                rm.eff += n;
                let w = (64 * n / (2 * n + 3 * avant)).clamp(12, 24) as i32;
                let w2 = w.min(16) as i64;
                rm.avg = if rm.avg == -INF { v } else { (v * w + rm.avg * (32 - w)) / 32 };
                let c2 = v as i64 * v.abs() as i64;
                rm.mss = if rm.mss == i64::MIN { c2 } else { (c2 * w2 + rm.mss * (32 - w2)) / 32 };
                if mc == 1 || v > alpha {
                    rm.sc = v;
                    rm.pv.clear();
                    rm.pv.push(m);
                    rm.pv.extend_from_slice(&self.pv[1][..self.pvn[1]]);
                    if mc > 1 { self.chg += 1.; if self.idx > 0 { self.tt.chg.fetch_add(1, Relaxed); } }
                } else { rm.sc = -INF; }
            }

            let inc = (v == best && ply as i32 + 2 >= self.rd && self.nodes & 14 == 0 && !gagne(v.abs() + 1)) as i32;
            if v + inc > best {
                best = v;
                if v + inc > alpha {
                    bm = m;
                    if PV && !root {
                        let n = self.pvn[ply + 1].min(MAX_PLY - ply);
                        let (a, z) = self.pv.split_at_mut(ply + 1);
                        a[ply][0] = m;
                        a[ply][1..n + 1].copy_from_slice(&z[0][..n]);
                        self.pvn[ply] = n + 1;
                    }
                    if v >= beta { self.st[s].coup += (ext < 2 || PV) as i32; break; }
                    if depth > 3 && depth < 12 && !decisif(v) { depth -= 3; }
                    alpha = v;
                }
            }
            if m != bm && mc <= 32 { if tac { caps[nc] = m; nc += 1; } else { cal[nq] = m; nq += 1; } }
        }

        if best >= beta && !decisif(best) && !decisif(alpha) { best = (best * depth + beta) / (depth + 1); }
        if mc == 0 { best = if excl != 0 { alpha } else if en_echec { ply as i32 - MATE } else { 0 }; }
        else if bm != 0 {
            // Histories of the best move and of the moves already tried
            let dd = depth + (!en_echec && sev <= best) as i32;
            let mut bo = (126 * dd - 85).min(1361) + 385 * (bm == t.mv) as i32 + 38 * self.st[s - 1].stat / 1024;
            let ma = (907 * dd - 236).min(2144);
            bo += (bo * (nq + nc) as i32).div_euclid(256);
            if !tactique(bm) {
                self.maj_calme(b, s, &k, bm, bo * 930 / 1024);
                let mut a = ma * 1165 / 1024;
                for &q in &cal[..nq] { a = a * 936 / 1024; self.maj_calme(b, s, &k, q, -a); }
            } else { maj(&mut self.cap[Self::icap(b, &i, bm)], bo * 1336 / 1024, 10692); }
            if pm != 0 && self.st[s - 1].mc == 1 + self.st[s - 1].hit as i32 && !pcap { self.maj_cont(s - 1, px, -ma * 737 / 1024); }
            for &q in &caps[..nc] { maj(&mut self.cap[Self::icap(b, &i, q)], -ma * 1275 / 1024, 10692); }
            if !PV { maj(&mut self.ttmh, if bm == t.mv { 948 } else { -786 }, 8192); }
        } else if pm != 0 && !pcap {
            // The previous quiet move held: bonus
            let q = &self.st[s - 1];
            let mut e = -235 - q.stat / 109 + (59 * depth).min(431) + 200 * (q.mc > 8) as i32;
            e += 152 * (!en_echec && best <= sev - 111) as i32;
            e += 153 * (!q.chk && best <= -q.ev - 64) as i32;
            let bo = (148 * depth - 83).min(1217) * e.max(0);
            self.maj_cont(s - 1, px, bo / 16384 * 286 + bo % 16384 * 286 / 16384);
            maj(&mut self.main[im(1 - us, self.st[s - 1].att, pm)], bo / 32768 * 212 + bo % 32768 * 212 / 32768, 7183);
            if px < LIG && b.sq[to_sq(pm)] as usize % 6 != P && !is_promo(pm) { maj(&mut self.ph[k.ph + px], bo / 8192 * 329 + bo % 8192 * 329 / 8192, 8192); }
        } else if pm != 0 { let j = self.st[s - 1].cape; maj(&mut self.cap[j], 847, 10692); }

        if best <= alpha { self.st[s].ttpv |= self.st[s - 1].ttpv; }
        if excl == 0 {
            let bd = if best >= beta { BAS } else if PV && bm != 0 { EXACT } else { HAUT };
            self.tt.write(&t, cle, vers_tt(best, ply), self.st[s].ttpv, bd, if mc != 0 { depth } else { (depth + 6).min(MAX_PLY as i32 - 1) }, bm, ue, self.gen);
        }
        if !en_echec && !(bm != 0 && is_capture(bm)) && (best > sev) == (bm != 0) {
            let bo = ((best - sev) * depth * if bm != 0 { 12 } else { 19 } / 128).clamp(-256, 256);
            self.maj_corr(b, s, &k, 1057 * bo / 1024);
        }
        best
    }

    fn tourne_en_rond(&self, b: &Board, s: usize, m: Move) -> bool {
        if tactique(m) || b.half < 10 || self.fenetre(b, s - O) < 6 || s - O < 20 { return false; }
        let (a, z) = (self.st[s - 2].mv, self.st[s - 4].mv);
        from_sq(m) == to_sq(a) && from_sq(a) == to_sq(z)
    }

    // ---------- Quiescence search ----------
    fn calme<const PV: bool>(&mut self, b: &Board, ply: usize, mut alpha: i32, beta: i32) -> i32 {
        if alpha < 0 && self.repetition_proche(b, ply) { alpha = self.nulle(); if alpha >= beta { return alpha; } }
        let s = ply + O;
        if PV { self.pvn[ply] = 0; }
        let chk = echecs(b);
        let en_echec = chk != 0;
        self.st[s].chk = en_echec;
        if ply >= MAX_PLY || self.est_nulle(b, ply, chk) { return if ply >= MAX_PLY && !en_echec { self.eval(b, ply) } else { 0 }; }
        let cle = cle50(b);
        let mut t = self.tt.probe(cle, self.gen);
        self.st[s].hit = t.hit;
        t.val = de_tt(t.val, ply, b.half as i32);
        if !PV && t.d >= 0 && t.val != NONE && t.b & if t.val >= beta { BAS } else { HAUT } != 0 { return t.val; }
        let k = self.kk[ply];
        let mut ue = NONE;
        let (mut best, mut base) = (-INF, -INF);
        if !en_echec {
            let cv = self.correction(b, s, &k);
            ue = if t.hit && t.ev != NONE { t.ev } else { self.eval(b, ply) };
            let sev = (ue + cv / 131072).clamp(1 - WIN, WIN - 1);
            self.st[s].ev = sev;
            best = sev;
            if t.hit && t.val != NONE && !decisif(t.val) && t.b & if t.val > best { BAS } else { HAUT } != 0 { best = t.val; }
            if best >= beta {
                best = (478 * best + 546 * beta) / 1024;
                if !t.hit { self.tt.write(&t, cle, NONE, false, BAS, D_UNS, 0, ue, self.gen); }
                return best;
            }
            alpha = alpha.max(best);
            base = sev + 303;
        }
        if t.mv != 0 { self.tt.prefetch(cle50_apres(b, t.mv)); }
        let i = info(b, self.g, chk);
        let ttm = if t.mv != 0 && legal(b, self.g, &i, t.mv) { t.mv } else { 0 };
        let pm = self.st[s - 1].mv;
        let prev = if pm != 0 { to_sq(pm) } else { 64 };
        let mut c = Choix::new(if en_echec { E_FUITE } else { E_QS }, ttm, 0, 0);
        let mut bm = 0;
        let mut mc = 0;
        loop {
            let m = self.suivant(&mut c, b, &i, s, &k);
            if m == 0 { break; }
            let tac = tactique(m);
            mc += 1;
            if !perdu(best) {
                if to_sq(m) != prev && !perdu(base) && !donne_echec(b, self.g, &i, m) {
                    if mc > 2 { continue; }
                    let fv = base + VAL[b.sq[to_sq(m)] as usize];
                    if fv <= alpha { best = best.max(fv); continue; }
                    if !see(b, &i, m, alpha - base) { best = best.max(alpha.min(base)); continue; }
                }
                if !tac || !see(b, &i, m, -74) { continue; }
            }
            if tac { self.st[s].cape = Self::icap(b, &i, m); }
            self.st[s].att = (i.thr[3] >> to_sq(m) & 1) as usize;
            let nb = self.avance(b, ply, m, tac);
            let v = -self.calme::<PV>(&nb, ply + 1, -beta, -alpha);
            self.hist.pop();
            if v > best {
                best = v;
                if v > alpha {
                    bm = m;
                    if PV {
                        let n = self.pvn[ply + 1].min(MAX_PLY - ply);
                        let (a, z) = self.pv.split_at_mut(ply + 1);
                        a[ply][0] = m;
                        a[ply][1..n + 1].copy_from_slice(&z[0][..n]);
                        self.pvn[ply] = n + 1;
                    }
                    if v < beta { alpha = v; } else { break; }
                }
            }
        }
        if mc == 0 {
            if en_echec { return ply as i32 - MATE; }
            let (o, pr) = (b.stm * 6, self.st[s - 1].pris);
            let av = if b.stm == 0 { b.bb[o + P] << 8 } else { b.bb[o + P] >> 8 };
            if av & !b.all() == 0 && !b.has_pieces(b.stm) && pr != EMPTY && pr % 6 >= N as u8 && !self.a_un_coup(b, 0) { best = 0; }
        }
        if !decisif(best) && best > beta { best = (482 * best + 542 * beta) / 1024; }
        self.tt.write(&t, cle, vers_tt(best, ply), t.pv, if best >= beta { BAS } else { HAUT }, 0, bm, ue, self.gen);
        best
    }

    // ---------- Iterative deepening ----------
    pub fn go(&mut self, root: &Board, lim: &Limits) -> (Move, i32) {
        self.attache();
        self.start = Instant::now();
        self.nodes = 0; self.stopped = false; self.appels = 0; self.done_depth = 0; self.nmpmin = 0; self.chg = 0.; self.rd = 0; self.mat = false;
        self.hard_ms = if lim.infinite { 0 } else { lim.hard_ms };
        self.node_limit = lim.nodes;
        self.gen = (self.gen + 1) & 31;
        crate::nnue::root(root);
        self.fait = 0;
        self.st = Fixe([SS0; MAX_PLY + 12]);
        self.kk[0] = cles(root, self.tt.xb);
        self.st[O].nul = self.hist.len().min(1000) as u16;
        let chk = echecs(root);
        let i = info(root, self.g, chk);
        let mut l = Liste::new();
        if chk != 0 { generer::<FUITE>(root, self.g, &i, &mut l); } else { generer::<CAP>(root, self.g, &i, &mut l); generer::<CALME>(root, self.g, &i, &mut l); }
        self.rm = l.v[..l.n].iter().map(|&x| Rm { mv: coup(x), sc: -INF, prev: -INF, avg: -INF, mss: i64::MIN, eff: 0, pv: vec![coup(x)], ppv: vec![coup(x)] }).collect();
        if self.rm.is_empty() {
            if !self.silent { println!("info depth 0 score {} nodes 0 nps 0 time 0", if chk != 0 { "mate 0" } else { "cp 0" }); }
            return (0, if chk != 0 { -MATE } else { 0 });
        }
        self.bas.fill(105);
        for h in self.main.iter_mut() { *h = (*h as i32 * 720 / 1024) as i16; }
        let mut iter = [if self.p_sc == INF { 0 } else { self.p_sc }; 4];
        let (mut ii, mut encore, mut plus) = (0, 0, true);
        let (mut lpv, mut ld, mut lsc) = (Vec::<Move>::new(), 0, -INF);
        let (mut tr, mut tot) = (1f64, 0f64);
        let maxd = if lim.depth > 0 { lim.depth } else { MAX_PLY as i32 - 1 };
        while self.rd + 1 < MAX_PLY as i32 && self.rd < maxd && !self.stopped {
            self.rd += 1;
            for r in &mut self.rm { r.prev = r.sc; r.ppv.clone_from(&r.pv); }
            if self.idx > 0 { plus = self.tt.plus.load(Relaxed); }
            if !plus { encore += 1; }
            self.suite.clone_from(&self.rm[0].ppv);
            let m0 = if self.rm[0].mss == i64::MIN { INF as i64 * INF as i64 } else { self.rm[0].mss.abs() };
            let mut delta = 5 + (self.idx % 8) as i32 + (m0 / 11172) as i32;
            let avg = self.rm[0].avg;
            let mut alpha = (avg - delta).max(-INF);
            let mut beta = (avg + delta).min(INF);
            self.mat = self.rm[0].prev != -INF && self.rm[0].prev.abs() >= 750 + 220000 / (self.rd * self.rd);
            let mut haut = 0;
            loop {
                let d = 1i32.max(self.rd - haut - 3 * (encore + 1) / 4);
                let v = self.cherche::<true>(root, 0, alpha, beta, d, false);
                self.rm.sort_by(|a, z| z.sc.cmp(&a.sc).then(z.prev.cmp(&a.prev)));
                if self.stopped { break; }
                if v <= alpha { beta = alpha; alpha = (v - delta).max(-INF); haut = 0; }
                else if v >= beta { alpha = (beta - delta).max(alpha); beta = (v + delta).min(INF); haut += 1; }
                else { break; }
                delta += 49 * delta / 128;
            }
            let oubli = lsc != -INF && decisif(lsc) && self.rm[0].sc.abs() < lsc.abs();
            if !self.stopped {
                if lpv.is_empty() || lpv[0] != self.rm[0].mv { ld = self.rd; }
                if !oubli { lpv.clone_from(&self.rm[0].pv); lsc = self.rm[0].sc; }
                self.done_depth = self.rd;
            }
            if (self.stopped && perdu(self.rm[0].sc) && self.rm[0].sc != -INF) || (self.rm[0].sc != -INF && oubli) {
                if let Some(j) = lpv.first().and_then(|&m| self.rm.iter().position(|r| r.mv == m)) {
                    let mut r = self.rm.remove(j);
                    r.sc = lsc; r.pv.clone_from(&lpv);
                    self.rm.insert(0, r);
                }
            }
            if !self.silent && !self.stopped { self.affiche(); }
            if lim.soft_ms > 0 && lim.soft_ms != lim.hard_ms && !lim.infinite && !self.stopped {
                let sc = self.rm[0].sc;
                let eff = (self.rm[0].eff * 100000 / self.nodes.max(1)) as f64;
                let chute = ((11.48 + 2.30 * (self.p_avg - sc) as f64 + 1.1 * (iter[ii] - sc) as f64) / 100.).clamp(0.576, 1.728);
                tr = (0.639 + (1.712 - 0.639) * ((self.rd - ld) as f64 - 4.96) / (18.79 - 4.96)).clamp(0.629, 1.544);
                let red = (1.468 + self.p_tr) / (2.284 * tr);
                tot = tot / 2. + (self.chg + self.tt.chg.swap(0, Relaxed) as f64) / self.nf as f64;
                self.chg = 0.;
                let inst = 1.077 + 2.229 * tot;
                let ef = (0.969 + (0.714 - 0.969) * (eff - 75800.) / (104510. - 75800.)).clamp(0.693, 0.838);
                let mut total = lim.soft_ms as f64 * chute * red * inst * ef;
                if self.rm.len() == 1 { total = total.min(500.); }
                let ms = self.start.elapsed().as_secs_f64() * 1000.;
                if ms > total.min(lim.hard_ms as f64) || sc >= MATE - 3 || sc == 2 - MATE { break; }
                plus = ms <= total * 0.5;
                self.tt.plus.store(plus, Relaxed);
            }
            iter[ii] = self.rm[0].sc;
            ii = (ii + 1) & 3;
        }
        self.p_tr = tr;
        self.p_sc = self.rm[0].sc; self.p_avg = self.rm[0].avg;
        (self.rm[0].mv, self.rm[0].sc)
    }

    fn affiche(&self) {
        let (r, ms) = (&self.rm[0], self.start.elapsed().as_millis() as u64);
        let sc = if decisif(r.sc) { let n = (MATE - r.sc.abs() + 1) / 2; format!("mate {}", if r.sc > 0 { n } else { -n }) }
            else { format!("cp {}", r.sc * 33 / 100) }; // fixed scale, not Stockfish's win-rate model
        let pv: Vec<String> = r.pv.iter().map(|&m| Board::move_to_uci(m)).collect();
        println!("info depth {} score {sc} nodes {} nps {} time {ms} pv {}", self.rd, self.nodes, self.nodes * 1000 / ms.max(1), pv.join(" "));
    }
}

/// Several threads: weighted vote between their best moves.
pub fn smp_pick(res: &[(Move, i32, i32)]) -> usize {
    let ok = |r: &(Move, i32, i32)| r.0 != 0 && r.1 > -INF && r.1 < INF;
    let Some(mut b) = res.iter().position(ok) else { return 0 };
    let bas = res.iter().filter(|r| ok(r)).map(|r| r.1).min().unwrap();
    let voix = |m: Move| res.iter().filter(|r| ok(r) && r.0 == m).map(|r| (r.1 - bas + 14) as i64).sum::<i64>();
    for (j, r) in res.iter().enumerate() {
        if !ok(r) { continue; }
        if decisif(res[b].1) { if decisif(r.1) && r.1.abs() > res[b].1.abs() { b = j; } }
        else if decisif(r.1) || (!perdu(r.1) && voix(r.0) > voix(res[b].0)) { b = j; }
    }
    b
}
