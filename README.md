<p align="center"><img src="docs/img/banner.svg" alt="Neurone, a UCI chess engine in Rust, derived from Stockfish" width="100%"></p>

<p align="center">
  <a href="#results">Results</a> ·
  <a href="#where-it-comes-from">Origin</a> ·
  <a href="#install">Install</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="#limits">Limits</a> ·
  <a href="CHANGES.md">Changes</a> ·
  <a href="README.fr.md">Français</a>
</p>

**Neurone is a chess engine written in Rust and derived from [Stockfish](https://github.com/official-stockfish/Stockfish).** Its search is Stockfish's search rewritten in Rust, with twelve changes and constants tuned again. Its evaluation is Stockfish's own C++ code, made faster, with an official Stockfish network. It speaks UCI, so it works in the usual chess programs.

At the CCRL blitz time control (2 min + 1 s), it scored **+16 Elo [+7, +25]** against Stockfish 19 on our machine. That does not prove it is stronger than today's Stockfish: [see why below](#results). No rating list has tested Neurone yet.

## Results

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/img/results-dark.svg">
    <img src="docs/img/results-light.svg" alt="Elo difference against Stockfish 19: +31 at 5 s + 0.05 s, +25 at 10 s + 0.1 s, +20 at 60 s + 0.6 s, +16 at 2 min + 1 s, +9 at 40 moves in 15 min" width="880">
  </picture>
</p>

| Time control | Threads | Games | Wins / draws / losses | Elo [95% interval] | Version |
|:--|:-:|--:|:-:|:--|:--|
| 5 s + 0.05 s | 1 | 1,600 | 478 / 788 / 334 | **+31** [+23, +39] | before 1.0 |
| 5 s + 0.05 s | 4 | 1,000 | 289 / 505 / 206 | **+29** [+20, +38] | before 1.0 |
| 10 s + 0.1 s | 1 | 3,200 | four matches | **+25** [+20, +30] | four versions before 1.0 |
| 60 s + 0.6 s | 1 | 600 | 161 / 312 / 127 | **+20** [+9, +31] | before 1.0 |
| 2 min + 1 s | 1 | 610 | 152 / 334 / 124 | **+16** [+7, +25] | last one before 1.0 |
| 40 moves in 15 min | 1 | 300 | 71 / 166 / 63 | **+9** [−2, +20] | 1.0 |

> [!IMPORTANT]
> **These numbers do not show that our changes beat Stockfish's own progress.** Neurone starts from the Stockfish development version of 13 December 2026, which was already stronger than Stockfish 19. [Fishtest](https://tests.stockfishchess.org/) measured +42.0 ± 1.3 Elo over Stockfish 19 for the development version of 20 December, at 60 s + 0.6 s and with another opening book. We have never measured Neurone against a development version. Part of the lead, or all of it, may come from Stockfish itself.

Three more things to know when reading the table:

- **Slow games are not settled.** At 40 moves in 15 minutes, the interval includes zero.
- **The 2 min + 1 s match was cleaned.** Out of 800 games, we removed every pair played while the computer was too busy (22 games had been lost on time, 18 of them by Stockfish). With all 800 games, the result is +18 [+9, +27].
- **It is one computer and one opening book.** Intel Core i7-14700F, up to 22 games at a time, each opening played with both colours, same hash size for both engines, games stopped as soon as the result was clear. Independent tests are welcome.

## Where it comes from

| Part | Origin |
|:--|:--|
| Search, Rust | Rewritten from Stockfish's development version [`84eda06`](https://github.com/official-stockfish/Stockfish/commit/84eda064146c63fa3b75464ad423d6bffce4d659) |
| Evaluation, C++ | Stockfish's own code, modified to run faster with the same results |
| Neural network | `nn-f12a5c2e781c.nnue`, an official Stockfish network ([CC0](https://github.com/official-stockfish/networks)) |
| Board, UCI, threads, Rust | Written for Neurone |
| Twelve search changes | Most of them seen in other engines or in Stockfish tests, [each one credited](CHANGES.md) |

The rewrite was checked against the original: without our changes, and with Stockfish's hash keys and move order, the Rust search gives Stockfish's official signature, **2,447,458 nodes**, to the node.

Neurone was directed by [Maaattqc](https://github.com/Maaattqc). The code and the tests were written by Claude, an AI model made by Anthropic.

## Install

You need 64-bit Windows and a processor with AVX2 and BMI2 (Intel Haswell from 2013, AMD Zen 3 from 2020, or later).

1. Get the program: download it from the [releases](../../releases), or [build it](#build-from-source). Take the `vnni` file for an Intel Core of the 12th generation or later or an AMD Zen 5, and the `avx2` file for the others.
2. Download the network, 138 MB, from Stockfish's site and put it **next to the program**:

   ```powershell
   Invoke-WebRequest https://tests.stockfishchess.org/api/nn/nn-f12a5c2e781c.nnue -OutFile nn-f12a5c2e781c.nnue
   ```

3. Add the program as a UCI engine in your chess program.

The file name holds the start of its SHA-256, so you can check the download: `(Get-FileHash nn-f12a5c2e781c.nnue).Hash` must start with `F12A5C2E781C`.

| UCI option | Default | Range |
|:--|:-:|:-:|
| `Hash` (MB) | 64 | 1 to 4096 |
| `Threads` | 1 | 1 to 64 |

## Build from source

You need [Rust](https://rustup.rs/) and the Visual Studio C++ build tools. There are no other dependencies. Put the network in a `nets` folder at the root of the project, then:

```powershell
cargo build --release
.\target\release\neurone.exe bench 12
```

`bench` must print exactly these node counts, on any machine:

| Depth | 12 | 14 | 15 | 16 |
|:--|--:|--:|--:|--:|
| Nodes | 105,013 | 350,502 | 796,481 | 1,358,419 |

For the fastest program, use the profile-guided build: it compiles once, records how the search runs, then compiles again.

```powershell
rustup component add llvm-tools
powershell -ExecutionPolicy Bypass -File tools\pgo.ps1
```

On an Intel Core of the 12th generation or later, or an AMD Zen 5, add `-Vnni`: on our i7-14700F, that program is about 5% faster than the simple build. `cargo test --release` checks the move generator.

## Limits

- Windows only for now. The evaluation is loaded through Windows functions and compiled with MSVC.
- No MultiPV, pondering, endgame tablebases or Chess960.
- The time kept in reserve for each move is fixed at 10 ms. On a slow connection, give the engine a little less time.
- With several threads, the node count shown is that of the main thread only.

## Contributing

Bug reports, results of matches and ports to Linux or macOS are welcome. For a change to the search, please add the result of a match with its confidence interval. [docs/CODE.md](docs/CODE.md) describes the files and explains the French names used in the code.

## License and thanks

Neurone is free software under the [GNU General Public License, version 3](LICENSE), or any later version, like Stockfish. [CHANGES.md](CHANGES.md) lists what differs from Stockfish.

This engine exists because of the work of the [Stockfish authors](cpp/stockfish/AUTHORS), of the people who run Fishtest, of the [Leela Chess Zero](https://lczero.org/) project, whose data trains the networks, and of the authors of the engines named in [CHANGES.md](CHANGES.md). Neurone is not affiliated with them.
