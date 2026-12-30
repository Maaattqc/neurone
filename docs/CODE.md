# Finding your way in the code

| File | Content |
|:--|:--|
| `src/main.rs` | UCI loop, helper threads, clock, `bench`, `perft`, tests |
| `src/search.rs` | Transposition table, histories, move picker, search |
| `src/movegen.rs` | Legal moves, pins and checks, static exchange evaluation, sorting |
| `src/board.rs` | Bitboards, playing a move, repetition tables |
| `src/nnue.rs` | Rust side of the bridge to the evaluation |
| `cpp/bridge.cpp` | C++ side of the bridge |
| `cpp/stockfish/` | Stockfish's evaluation |
| `build.rs` | Compiles the C++ with MSVC |
| `tools/pgo.ps1` | Profile-guided build |

## Command line

```
neurone                       UCI
neurone bench [DEPTH]         fixed-depth search of six positions, prints the node count
neurone eval FEN              evaluation of a position
neurone perft DEPTH [FEN]     counts the legal positions
--net FILE                    uses this network file, with any of the above
```

Without `--net`, the network is looked for next to the program, then in a `nets` folder near it or in the current folder.

## French names

Neurone was written in French, and many names in the code still are.

| French | English | French | English |
|:--|:--|:--|:--|
| `coup` | move | `note`, `noter` | score, to score |
| `calme` | quiet move | `prise`, `cap` | capture |
| `roi`, `dame` | king, queen | `pions` | pawns |
| `echec`, `ech` | check | `clou` | pin |
| `mat` | mate | `nulle` | draw |
| `cherche` | search | `chute` | falling evaluation (clock) |
| `haut`, `bas` | upper, lower bound | `borne` | bound |
| `seuil`, `marge` | threshold, margin | `fenetre` | window |
| `cle` | key | `trier` | sort |
| `hist`, `suite` | history, continuation | `maj` | update |
| `avant`, `avance` | before, ahead | `fils`, `equipe` | threads, team |
| `trait` | side to move | `horloge` | clock |
