// Neurone, a UCI chess engine derived from Stockfish.
// Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)
// Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.

//! Bridge to Stockfish's NNUE evaluation (C++ code in the "cpp" folder).
use crate::board::Board;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

static LOADED: OnceLock<()> = OnceLock::new();

extern "C" {
    fn ne_network(filename: *const u16) -> i32;
    fn ne_root(sq: *const u8, stm: u32);
    fn ne_push(ply: u32, mv: u32);
    fn ne_eval(ply: u32) -> i32;
}

/// Loads the network, once per process.
pub fn init(path: &std::path::Path) {
    LOADED.get_or_init(|| {
        let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
        if unsafe { ne_network(wide.as_ptr()) } != 1 {
            println!("info string {} is not a network this version can read", path.display());
            std::process::exit(1);
        }
    });
}
/// Starts again from the position at the root.
#[inline] pub fn root(b: &Board) {
    assert!(LOADED.get().is_some(), "network not loaded");
    unsafe { ne_root(b.sq.as_ptr(), b.stm as u32); }
}
/// Plays move m from ply p (0 for a null move).
#[inline] pub fn push(p: usize, m: u16) { unsafe { ne_push(p as u32, m as u32); } }
/// Output of the network at ply p, for the side to move.
#[inline] pub fn brut(p: usize) -> i32 { unsafe { ne_eval(p as u32) } }
