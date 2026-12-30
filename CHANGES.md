# What differs from Stockfish

Starting point: Stockfish development version [`84eda064146c63fa3b75464ad423d6bffce4d659`](https://github.com/official-stockfish/Stockfish/commit/84eda064146c63fa3b75464ad423d6bffce4d659), 13 December 2026. All changes below were made in December 2026.

## Search (`src/search.rs`, `src/movegen.rs`)

The search was rewritten from C++ to Rust. Twelve changes were added. Ideas taken elsewhere were written again for this code, and none of them is a sure gain alone: they were kept together, after one match at 10 s + 0.1 s (+7.7 Elo [+1.8, +13.6] in 2,345 games, stopped when it was won, so probably a little too high). At 60 s + 0.6 s, the gains of the last week of tuning are not confirmed (+2.1 [−3.1, +7.3] in 2,000 games).

| Change | Idea from |
|:--|:--|
| Main history split according to whether the destination square is attacked | Viren6, "v5" branch of Stockfish |
| Less reduction while many pieces remain | Viren6, "v5" |
| Less reduction before pruning at PV, cut and ttPv nodes | Viren6, "v5" |
| No minor piece correction history | Viren6, "v5" |
| ProbCut depth depends on the quiescence score | Viren6, "v5" |
| ProbCut only at cut nodes, or when the evaluation already reaches its threshold | Minic |
| Reverse futility pruning in check, with the score of the table | PlentyChess |
| Rarer triple extension for a quiet move at a ttPv cut node | namahanna, on Fishtest |
| Promotions are never removed by the pruning of losing captures | Avalanche |
| No null move while a piece is attacked by a lesser piece | Neurone, close to an idea of Berserk |
| Quiet moves reduced less when they leave a square attacked by a lesser piece, more when they go to one | Neurone |
| Quiet king moves reduced more while the opponent has a queen | Neurone |

Other differences:

- About 90 constants of the search were tuned again with SPSA.
- Hash keys and the order of moves with equal scores are different, so node counts are not those of Stockfish.
- A position with bare kings, or with a single knight or bishop, is scored as a draw at once.
- Not present: MultiPV, pondering, tablebases, Chess960, node counts of helper threads.

## Speed, with the same moves

| Change | Idea from |
|:--|:--|
| Network updated two rows of weights at a time, with rows used together stored side by side | Neurone |
| Next slice of each row requested from memory in advance | Stockfish, 27 December 2026 |
| Two moves updated at once when the second one takes the piece that just moved | Viren6, 26 December 2026 |
| Table entry of a move requested before the move is played | Viren6, 28 December 2026 |
| Moves sorted by counting, eight comparisons at a time | Stockfish |
| Histories read without bounds checks, entry of the table move requested earlier | Neurone |
| One copy of the network in memory for all running engines, compared byte for byte before use | Neurone, after Stockfish |

The public repository official-rsi/rsi-chess, which explains several of these ideas one by one, was a useful guide.

## Files of Stockfish

`cpp/stockfish/` holds the files needed for the evaluation. Each modified file says so at the top.

| Modified file | What changed |
|:--|:--|
| `nnue/features/full_threats.cpp` | Faster list of changed threats, same evaluations |
| `nnue/features/full_threats.h` | Declarations for full_threats.cpp |
| `nnue/features/pp_3wide.cpp` | Faster list of changed pawn pairs, same evaluations |
| `nnue/features/pp_3wide.h` | Declarations for pp_3wide.cpp |
| `nnue/nnue_accumulator.cpp` | Faster accumulator updates, same evaluations |
| `nnue/nnue_common.h` | Lists of weight rows added |
| `nnue/nnue_feature_transformer.h` | Weights reordered when the network is loaded |
| `position.h` | Members made public for the bridge |
| `types.h` | Different bit layout of DirtyThreat |

The other files in that folder are unchanged. `cpp/bridge.cpp` was written for Neurone, but the functions between `add_dirty_threat` and `hash_bytes` are copied from Stockfish's `position.cpp` and `misc.cpp`. `cpp/stockfish/incbin/incbin.h` is by Dale Weiler and comes with Stockfish.
