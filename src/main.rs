// Neurone, a UCI chess engine derived from Stockfish.
// Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)
// Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.

//! Neurone: UCI loop, threads, clock and small command line tools.
mod board;
mod movegen;
mod nnue;
mod search;

use board::*;
use search::*;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
const NET: &str = "nn-f12a5c2e781c.nnue";

enum Cmd { Ready, Go(Board, Vec<u64>, Limits, Arc<AtomicBool>), NewGame, Hash(usize), Threads(usize), Quit }

// ---------- Helper threads: kept from one move to the next ----------
enum Order { Go(Board, Vec<u64>, u8, Arc<AtomicBool>), Table(Arc<Tt>), Clear }
type Answer = (Move, i32, i32, u64);
struct Helper { tx: mpsc::Sender<Order>, rx: mpsc::Receiver<Answer>, thread: Option<std::thread::JoinHandle<()>> }
impl Helper {
    fn new(mut x: Search) -> Helper {
        let (tx, orders) = mpsc::channel::<Order>();
        let (out, rx) = mpsc::channel::<Answer>();
        let thread = std::thread::spawn(move || for o in orders {
            let r = match o {
                Order::Go(b, h, gen, stop) => {
                    x.stop = stop; x.hist = h; x.gen = gen;
                    let r = x.go(&b, &Limits { soft_ms: 0, hard_ms: 0, depth: 0, nodes: 0, infinite: true });
                    (r.0, r.1, x.moyenne(), x.nodes)
                }
                Order::Table(t) => { x.tt = t; (0, 0, 0, 0) }
                Order::Clear => { x.clear_local(); (0, 0, 0, 0) }
            };
            if out.send(r).is_err() { break; }
        });
        Helper { tx, rx, thread: Some(thread) }
    }
    fn wait(&self) -> Answer { self.rx.recv().expect("helper thread stopped") }
}
impl Drop for Helper { fn drop(&mut self) { let (t, _) = mpsc::channel(); self.tx = t; if let Some(f) = self.thread.take() { f.join().ok(); } } }
fn all(a: &[Helper], f: impl Fn() -> Order) { for x in a { x.tx.send(f()).ok(); } for x in a { x.wait(); } }

/// The network is looked for next to the program, then in a "nets" folder near it or in the current folder.
fn find_net() -> PathBuf {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) { dirs.extend([d.clone(), d.join("nets"), d.join("../nets")]); }
    dirs.extend([PathBuf::from("."), PathBuf::from("nets")]);
    dirs.into_iter().map(|d| d.join(NET)).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(NET))
}

fn load_net(path: &std::path::Path) {
    if !path.is_file() {
        println!("info string network file {} not found: put {NET} next to the program, or start it with --net <file> (see README)", path.display());
        std::process::exit(1);
    }
    nnue::init(path);
    println!("info string network {} loaded", path.display());
}

fn parse_position(toks: &[&str]) -> (Board, Vec<u64>) {
    let mut i = 1;
    let mut b = if toks.get(1) == Some(&"fen") {
        let end = toks.iter().position(|&t| t == "moves").unwrap_or(toks.len());
        i = end;
        Board::from_fen(&toks[2..end].join(" ")).unwrap_or_else(|| Board::from_fen(START).unwrap())
    } else {
        i += 1;
        Board::from_fen(START).unwrap()
    };
    let mut hist = Vec::new();
    if toks.get(i) == Some(&"moves") {
        for u in &toks[i + 1..] {
            match b.parse_uci(u).and_then(|m| b.make(m)) {
                Some(nb) => { hist.push(b.hash); b = nb; }
                None => break,
            }
        }
    }
    (b, hist)
}

fn parse_go(toks: &[&str], stm: usize, ply: i64, adj0: &mut f64) -> Limits {
    let get = |k: &str| toks.iter().position(|&t| t == k).and_then(|i| toks.get(i + 1)).and_then(|v| v.parse::<i64>().ok());
    let mut lim = Limits { soft_ms: 0, hard_ms: 0, depth: 0, nodes: 0, infinite: toks.contains(&"infinite") };
    if let Some(d) = get("depth") { lim.depth = d as i32; }
    if let Some(n) = get("nodes") { lim.nodes = n as u64; }
    if let Some(mt) = get("movetime") { lim.hard_ms = mt.max(1) as u64; lim.soft_ms = lim.hard_ms; }
    let (t, inc) = if stm == 0 { (get("wtime"), get("winc")) } else { (get("btime"), get("binc")) };
    if let Some(t) = t {
        // Time allocation of Stockfish (timeman.cpp), with a fixed move overhead of 10 ms
        let (t, inc) = (t.max(1) as f64, inc.unwrap_or(0) as f64);
        let adv = (if stm == 0 { get("btime") } else { get("wtime") }).unwrap_or(0) as f64;
        let mtg = get("movestogo").filter(|&m| m > 0);
        let mh = match mtg { Some(m) => m.min(50) as f64, None if t < 1000. => (t * 0.05).floor(), None => 50. };
        let tl = (t + inc * (mh - 1.) - 10. * (2. + mh)).max(1.);
        let ply = ply.max(0) as f64;
        let (mut os, ms) = if mtg.is_none() {
            if *adj0 < 0.0 { *adj0 = 0.3272 * tl.log10() - 0.4141; }
            let lg = (t / 1000.).log10();
            let oc = (0.0029869 + 0.00033554 * lg).min(0.004905);
            let mc = (3.3744 + 3.0608 * lg).max(3.1441);
            ((0.012112 + (ply + 3.22713).powf(0.46866) * oc).min(0.19404 * t / tl) * *adj0, (mc + ply / 12.352).min(6.873))
        } else { (((0.88 + ply / 116.4) / mh).min(0.88 * t / tl), 1.3 + 0.11 * mh) };
        if mtg != Some(1) && adv > 0. { os *= 1. + 0.9 * ((t - adv) / (1. + t + adv)).min(0.); }
        let opt = (os * tl).max(1.);
        lim.soft_ms = opt as u64;
        lim.hard_ms = (0.8097 * t - 10.).min(ms * opt).max(opt.min(0.8097 * t)).max(1.) as u64;
        if lim.hard_ms == lim.soft_ms { lim.hard_ms += 1; }
    }
    lim
}

/// Fixed-depth search of six positions, one thread. The node count is the signature of the version.
fn bench(depth: i32) {
    let fens = [
        START,
        "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
        "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1",
        "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8",
        "r4rk1/1pp1qppp/p1np1n2/2b1p1B1/2B1P1b1/P1NP1N2/1PP1QPPP/R4RK1 w - - 0 10",
    ];
    let mut s = Search::new(16, Arc::new(AtomicBool::new(false)));
    s.silent = true;
    let t = std::time::Instant::now();
    let mut nodes = 0;
    for f in fens {
        s.clear();
        s.hist.clear();
        let b = Board::from_fen(f).unwrap();
        let (m, sc) = s.go(&b, &Limits { soft_ms: 0, hard_ms: 0, depth, nodes: 0, infinite: false });
        println!("{f} -> {} {sc}", Board::move_to_uci(m));
        nodes += s.nodes;
    }
    let ms = t.elapsed().as_millis().max(1) as u64;
    println!("{nodes} nodes {ms} ms {} nps", nodes * 1000 / ms);
}

fn main() {
    board::init();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut net = find_net();
    if let Some(i) = args.iter().position(|a| a == "--net") {
        if i + 1 >= args.len() { eprintln!("--net needs a file"); std::process::exit(2); }
        net = PathBuf::from(args.remove(i + 1));
        args.remove(i);
    }
    match args.first().map(|s| s.as_str()) {
        None => uci(net),
        Some("bench") => { load_net(&net); bench(args.get(1).and_then(|x| x.parse().ok()).unwrap_or(12)); }
        Some("eval") => {
            let Some(b) = Board::from_fen(&args[1..].join(" ")) else { eprintln!("eval needs a FEN"); std::process::exit(2) };
            load_net(&net);
            let (raw, v) = Search::new(1, Arc::new(AtomicBool::new(false))).eval_nue(&b);
            println!("network output {raw}, evaluation {v} (internal units, side to move)");
        }
        Some("perft") => {
            let b = Board::from_fen(&args.get(2..).map(|x| x.join(" ")).unwrap_or_default()).unwrap_or_else(|| Board::from_fen(START).unwrap());
            let t = std::time::Instant::now();
            println!("{} ({} ms)", b.perft(args.get(1).and_then(|x| x.parse().ok()).unwrap_or(5)), t.elapsed().as_millis());
        }
        Some(_) => { eprintln!("usage: neurone [--net FILE] [bench [DEPTH] | eval FEN | perft DEPTH [FEN]]"); std::process::exit(2); }
    }
}

fn uci(net: PathBuf) {
    let mut stop = Arc::new(AtomicBool::new(true));
    let (tx, rx) = mpsc::channel::<Cmd>();
    let stop2 = stop.clone();
    let worker = std::thread::spawn(move || {
        let mut s = Search::new(64, stop2.clone());
        let mut helpers: Vec<Helper> = Vec::new(); // Lazy SMP: shared table, each helper keeps its own histories
        load_net(&net);
        loop {
            match rx.recv() {
                Ok(Cmd::Go(b, h, lim, current)) => {
                    s.stop = current.clone();
                    s.equipe(helpers.len() + 1);
                    for x in &helpers { x.tx.send(Order::Go(b, h.clone(), s.gen, current.clone())).ok(); }
                    s.hist = h;
                    let r = s.go(&b, &lim);
                    current.store(true, Ordering::Relaxed);
                    let mut res = vec![(r.0, r.1, s.moyenne())];
                    for x in &helpers { let r = x.wait(); res.push((r.0, r.1, r.2)); }
                    let k = search::smp_pick(&res);
                    if k > 0 { s.retient(res[k].1, res[k].2); }
                    let m = res[k].0;
                    println!("bestmove {}", if m == 0 { "0000".into() } else { Board::move_to_uci(m) });
                    io::stdout().flush().ok();
                }
                Ok(Cmd::Ready) => { println!("readyok"); io::stdout().flush().ok(); }
                Ok(Cmd::NewGame) => { s.clear(); all(&helpers, || Order::Clear); }
                Ok(Cmd::Hash(mb)) => { all(&helpers, || Order::Table(Tt::new(1))); s.resize_tt(mb); all(&helpers, || Order::Table(s.tt.clone())); }
                Ok(Cmd::Threads(n)) => {
                    helpers.clear(); s.fils(n);
                    helpers = (1..n.max(1)).map(|i| {
                        let mut x = Search::new(1, stop2.clone());
                        x.tt = s.tt.clone(); x.silent = true; x.idx = i;
                        Helper::new(x)
                    }).collect();
                }
                Ok(Cmd::Quit) | Err(_) => break,
            }
        }
    });

    let mut board = Board::from_fen(START).unwrap();
    let mut hist: Vec<u64> = Vec::new();
    let mut adj0: f64 = -1.0;
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let toks: Vec<&str> = line.split_whitespace().collect();
        match toks.first().copied() {
            Some("uci") => {
                println!("id name Neurone {}\nid author the Neurone and Stockfish developers (see AUTHORS file)", env!("CARGO_PKG_VERSION"));
                println!("option name Hash type spin default 64 min 1 max 4096");
                println!("option name Threads type spin default 1 min 1 max 64");
                println!("uciok");
            }
            Some("isready") => {
                if stop.load(Ordering::Relaxed) { if tx.send(Cmd::Ready).is_err() { break; } } else { println!("readyok"); }
            }
            Some("ucinewgame") => { adj0 = -1.0; tx.send(Cmd::NewGame).ok(); }
            Some("setoption") => {
                let name = toks.iter().position(|&t| t == "name").and_then(|i| toks.get(i + 1)).copied().unwrap_or("");
                let val = toks.iter().position(|&t| t == "value").and_then(|i| toks.get(i + 1)).and_then(|v| v.parse::<usize>().ok());
                match (name.to_ascii_lowercase().as_str(), val) {
                    ("hash", Some(v)) => { tx.send(Cmd::Hash(v.clamp(1, 4096))).ok(); }
                    ("threads", Some(v)) => { tx.send(Cmd::Threads(v.clamp(1, 64))).ok(); }
                    _ => println!("info string unknown option or value: {line}"),
                }
            }
            Some("position") => { let (b, h) = parse_position(&toks); board = b; hist = h; }
            Some("go") => {
                // Each search keeps its own stop signal, even if the next one arrives before "bestmove".
                stop.store(true, Ordering::Relaxed);
                stop = Arc::new(AtomicBool::new(false));
                tx.send(Cmd::Go(board, hist.clone(), parse_go(&toks, board.stm, 2 * (board.full as i64 - 1) + board.stm as i64, &mut adj0), stop.clone())).ok();
            }
            Some("stop") => stop.store(true, Ordering::Relaxed),
            Some("quit") => break,
            _ => {}
        }
        io::stdout().flush().ok();
    }
    stop.store(true, Ordering::Relaxed);
    tx.send(Cmd::Quit).ok();
    worker.join().ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The tables are plain statics: tests run in parallel and must fill them only once.
    fn init() { static ONCE: std::sync::Once = std::sync::Once::new(); ONCE.call_once(board::init); }
    #[test]
    fn perft_counts() {
        init();
        for (fen, d, n) in [
            (START, 4, 197_281u64),
            ("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1", 3, 97_862),
            ("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1", 5, 674_624),
            ("r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1", 4, 422_333),
            ("rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8", 3, 62_379),
        ] { assert_eq!(Board::from_fen(fen).unwrap().perft(d), n, "{fen}"); }
    }
    #[test]
    fn legal_generator_matches_the_simple_one() {
        init();
        let mut n = [0u64; 4];
        for fen in [START, "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1", "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1",
            "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1", "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8"] {
            movegen::verifier(&Board::from_fen(fen).unwrap(), 4, &mut n);
        }
        assert_eq!(n[0], 185_939); // positions down to 3 plies from the five roots, from the published perft results
    }
}
