/*
  Stockfish, a UCI chess playing engine derived from Glaurung 2.1
  Copyright (C) 2004-2026 The Stockfish developers (see AUTHORS file)

  Stockfish is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  Stockfish is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

// Modified for Neurone, December 2026: faster list of changed pawn pairs, same evaluations.

#include "pp_3wide.h"

#include <algorithm>
#include <cassert>
#include <cstdint>

#include "../../bitboard.h"
#include "../../misc.h"
#include "../../position.h"
#include "../../types.h"
#include "../nnue_common.h"

namespace Stockfish::Eval::NNUE::Features {

static constexpr IndexType make_pawn_id(Color color, Square square) {
    assert(square >= SQ_A2 && square <= SQ_H7);
    return 48 * int(color) + square - SQ_A2;
}

static constexpr IndexType pp_idx(IndexType a, IndexType b) {
    const IndexType hi = std::max(a, b);
    const IndexType lo = std::min(a, b);
    return hi * (hi - 1) / 2 + lo + PP_3Wide::IndexBase;
}

#ifdef USE_AVX512ICL
static inline __m256i pp_idx_epi16(__m256i a, __m256i b) {
    const __m256i hi   = _mm256_max_epu16(a, b);
    const __m256i lo   = _mm256_min_epu16(a, b);
    const __m256i prod = _mm256_mullo_epi16(hi, _mm256_sub_epi16(hi, _mm256_set1_epi16(1)));
    return _mm256_add_epi16(_mm256_add_epi16(_mm256_srli_epi16(prod, 1), lo),
                            _mm256_set1_epi16(i16(PP_3Wide::IndexBase)));
}
#endif

template<usize N>
static void append_indices_impl(Color perspective,
                                const Square (&ksq)[N],
                                Bitboard updated,
                                Bitboard pawnsW,
                                Bitboard pawnsB,
                                PP_3Wide::IndexList* const (&out)[N],
                                [[maybe_unused]] const ThreatWeightType* prefetchBase,
                                [[maybe_unused]] IndexType               prefetchStride) {
    static_assert(N == 1 || N == 2);

    if (!updated)
        return;

    u8 orientation[N];
    for (usize i = 0; i < N; ++i)
        orientation[i] = OrientTBL[ksq[i]] ^ u8(56 * (perspective ^ i));

#ifdef USE_AVX512ICL
    __m512i ids[N];
    for (usize i = 0; i < N; ++i)
    {
        const Bitboard enemy    = (perspective ^ i) == WHITE ? pawnsB : pawnsW;
        const __m512i  adjusted = _mm512_sub_epi8(
          _mm512_xor_si512(AllSquares, _mm512_set1_epi8(orientation[i])), _mm512_set1_epi8(8));
        ids[i] = _mm512_mask_add_epi8(adjusted, enemy, adjusted, _mm512_set1_epi8(48));
    }
#endif

    // Enumerate changed pawns and their partners once for all requested perspectives.
    const Bitboard unchanged = (pawnsW | pawnsB) & ~updated;
    for (Bitboard u = updated; u;)
    {
        const Square   a        = pop_lsb(u);
        const Bitboard partners = pawn_pair_bb(a) & (unchanged | u);
        if (!partners)
            continue;

#ifdef USE_AVX512ICL
        const int n = popcount(partners);
        assert(n <= 16);

        for (usize i = 0; i < N; ++i)
        {
            const Bitboard enemy = (perspective ^ i) == WHITE ? pawnsB : pawnsW;
            const u16      aId   = u16(((u8(a) ^ orientation[i]) - 8) + ((enemy & a) ? 48 : 0));
            const __m256i  pids  = _mm256_cvtepu8_epi16(
              _mm512_castsi512_si128(_mm512_maskz_compress_epi8(partners, ids[i])));
            const __m256i feats = pp_idx_epi16(_mm256_set1_epi16(aId), pids);
            // Position::set material limits bound refresh lists to 232 entries:
            // 80 + 8 * (16 - P) + 2 * P + P * (P - 1) / 2, for P <= 16 pawns.
            // Updates have at most 96 threats + 120 pairs. Both fit in 256 entries
            // including the 15 extra lanes written by an unmasked store.
            _mm256_storeu_epi16(out[i]->make_space(n), feats);
        }
#else
        const Color aCol = (pawnsB & a) ? BLACK : WHITE;
        IndexType   aId[N];
        for (usize i = 0; i < N; ++i)
            aId[i] = make_pawn_id(Color(aCol ^ perspective ^ i), Square(u8(a) ^ orientation[i]));

        auto push = [&](Square to, Color pairedColor) {
            for (usize i = 0; i < N; ++i)
            {
                const IndexType bId   = make_pawn_id(Color(pairedColor ^ perspective ^ i),
                                                     Square(u8(to) ^ orientation[i]));
                const IndexType index = pp_idx(aId[i], bId);
                if (prefetchBase)
                    prefetch<PrefetchRw::READ, PrefetchLoc::LOW>(
                      reinterpret_cast<const void*>(reinterpret_cast<uintptr_t>(prefetchBase)
                                                    + uintptr_t(index) * prefetchStride));
                out[i]->push_back(index);
            }
        };

        for (Bitboard pb = pawnsB & partners; pb;)
            push(pop_lsb(pb), BLACK);
        for (Bitboard pw = pawnsW & partners; pw;)
            push(pop_lsb(pw), WHITE);
#endif
    }
}

template<usize N>
static void append_changed_indices_impl(Color perspective,
                                        const Square (&ksq)[N],
                                        const PP_3Wide::DiffType& diff,
                                        PP_3Wide::IndexList* const (&removed)[N],
                                        PP_3Wide::IndexList* const (&added)[N],
                                        const ThreatWeightType* prefetchBase,
                                        IndexType               prefetchStride) {
    const Bitboard whiteBefore = diff.before[WHITE];
    const Bitboard blackBefore = diff.before[BLACK];
    const Bitboard whiteAfter  = diff.after[WHITE];
    const Bitboard blackAfter  = diff.after[BLACK];

    if (whiteBefore == whiteAfter && blackBefore == blackAfter)
        return;

    append_indices_impl<N>(perspective, ksq,
                           (whiteAfter & ~whiteBefore) | (blackAfter & ~blackBefore), whiteAfter,
                           blackAfter, added, prefetchBase, prefetchStride);
    append_indices_impl<N>(perspective, ksq,
                           (whiteBefore & ~whiteAfter) | (blackBefore & ~blackAfter), whiteBefore,
                           blackBefore, removed, prefetchBase, prefetchStride);
}

void PP_3Wide::append_active_indices(Color perspective, const Position& pos, IndexList& active) {
    const Bitboard white = pos.pieces(WHITE, PAWN);
    const Bitboard black = pos.pieces(BLACK, PAWN);
    append_indices_impl<1>(perspective, {pos.square<KING>(perspective)}, white | black, white,
                           black, {&active}, nullptr, 0);
}

void PP_3Wide::append_changed_indices(Color                   perspective,
                                      Square                  ksq,
                                      const DiffType&         diff,
                                      IndexList&              removed,
                                      IndexList&              added,
                                      const ThreatWeightType* prefetchBase,
                                      IndexType               prefetchStride) {
    append_changed_indices_impl<1>(perspective, {ksq}, diff, {&removed}, {&added}, prefetchBase,
                                   prefetchStride);
}

void PP_3Wide::append_changed_indices_both(Square                  white_ksq,
                                           Square                  black_ksq,
                                           const DiffType&         diff,
                                           IndexList&              white_removed,
                                           IndexList&              white_added,
                                           IndexList&              black_removed,
                                           IndexList&              black_added,
                                           const ThreatWeightType* prefetchBase,
                                           IndexType               prefetchStride) {
    append_changed_indices_impl<2>(WHITE, {white_ksq, black_ksq}, diff,
                                   {&white_removed, &black_removed}, {&white_added, &black_added},
                                   prefetchBase, prefetchStride);
}


namespace {

// Row number of a pair seen by White when its first pawn is white, ^ 1 if it is black; 0 when there is no pair.
// Squares seen by each pawn's own side. Looking at a pair from either pawn leads to the same content.
struct Paires {
    alignas(64) std::array<u16, 2 * 64 * 64> n{};  // [different colours][pawn][partner]
    IndexType fin = PP_3Wide::IndexBase;
};

const Paires paires = [] {
    Paires t{};
    for (int d : {0, 1})
        for (int a = SQ_A2; a <= SQ_H7; ++a)
            for (int b = SQ_A2; b <= SQ_H7; ++b)
            {
                const int e = (a & 7) - (b & 7);
                if (e < -1 || e > 1 || (a == b && !d) || t.n[(d * 64 + a) * 64 + b])
                    continue;
                const auto met = [&](int x, int y, int k) {
                    u16& q = t.n[(d * 64 + x) * 64 + y];
                    if (!q)
                        q = u16(t.fin + (k ^ (t.fin / 2 & 2)));
                };
                met(a, b, 0);
                met(b, a, d);
                met(a ^ 7, b ^ 7, 2);
                met(b ^ 7, a ^ 7, 2 + d);
                t.fin += 4;
            }
    return t;
}();

template<typename F>
sf_always_inline void chaque_paire(Color camp, Square ksq, Bitboard neufs, Bitboard blancs, Bitboard noirs, F f) {
    const int      m     = OrientTBL[ksq];
    const Bitboard fixes = (blancs | noirs) & ~neufs;
    for (Bitboard u = neufs; u;)
    {
        const Square   a = pop_lsb(u);
        const Bitboard p = pawn_pair_bb(a) & (fixes | u);
        const int      c = (noirs & a) ? 1 : 0;
        const auto     avec = [&](Bitboard b, int d) {
            const u16* q = &paires.n[((c != d) * 64 + (int(a) ^ m ^ (56 * c))) * 64];
            while (b)
                f(IndexType(q[int(pop_lsb(b)) ^ m ^ (56 * d)] ^ c ^ int(camp)));
        };
        avec(noirs & p, 1);
        avec(blancs & p, 0);
    }
}

}  // namespace

std::vector<u16> PP_3Wide::relations() {
    std::vector<u16> v(paires.fin - IndexBase);
    const auto id = [](int c, int s) { return make_pawn_id(Color(c), Square(c ? s ^ 56 : s)); };
    for (int c : {0, 1})
        for (int d : {0, 1})
            for (int a = SQ_A2; a <= SQ_H7; ++a)
                for (int b = SQ_A2; b <= SQ_H7; ++b)
                    if (const int q = paires.n[(d * 64 + a) * 64 + b]; q && !(d && a == (b ^ 56)))
                        for (int m : {0, 1})
                            v[(q ^ c ^ (2 * m)) - IndexBase] = u16(pp_idx(id(c, a ^ (7 * m)), id(c ^ d, b ^ (7 * m))));
    return v;
}

void PP_3Wide::rangees_actives(Color camp, const Position& pos, const ThreatWeightType* poids, Rangees& l) {
    const Bitboard b = pos.pieces(WHITE, PAWN), n = pos.pieces(BLACK, PAWN);
    chaque_paire(camp, pos.square<KING>(camp), b | n, b, n, [&](IndexType i) { *l.plus++ = Rangees::de(poids, i); });
}

void PP_3Wide::rangees_changees(Color camp, Square ksq, const DiffType& diff, const ThreatWeightType* poids, Rangees& l, bool inverse) {
    const auto& x = inverse ? diff.after : diff.before;
    const auto& y = inverse ? diff.before : diff.after;
    if (x[WHITE] == y[WHITE] && x[BLACK] == y[BLACK])
        return;
    const auto va = [&](IndexType i) {
        const i8* p = Rangees::de(poids, i);
        RANGEES_AVANCE(p)
        return p;
    };
    chaque_paire(camp, ksq, (y[WHITE] & ~x[WHITE]) | (y[BLACK] & ~x[BLACK]), y[WHITE], y[BLACK], [&](IndexType i) { *l.plus++ = va(i); });
    chaque_paire(camp, ksq, (x[WHITE] & ~y[WHITE]) | (x[BLACK] & ~y[BLACK]), x[WHITE], x[BLACK], [&](IndexType i) { *--l.moins = va(i); });
}

}  // namespace Stockfish::Eval::NNUE::Features
