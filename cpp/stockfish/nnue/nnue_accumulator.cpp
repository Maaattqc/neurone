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

// Modified for Neurone, December 2026: faster accumulator updates, same evaluations.

#include "nnue_accumulator.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <new>
#include <type_traits>  // IWYU pragma: keep

#include "../bitboard.h"
#include "../misc.h"
#include "../position.h"
#include "../types.h"
#include "nnue_architecture.h"
#include "nnue_common.h"
#include "nnue_feature_transformer.h"  // IWYU pragma: keep
#include "simd.h"

namespace Stockfish::Eval::NNUE {

using namespace SIMD;

namespace {

template<bool Forward>
void update_accumulator_incremental(Color                     perspective,
                                    const FeatureTransformer& featureTransformer,
                                    const Square              ksq,
                                    int                       psqBlock,
                                    AccumulatorState&         target_state,
                                    const AccumulatorState&   computed);

void update_accumulator_incremental_both(const FeatureTransformer& featureTransformer,
                                         Square                    white_ksq,
                                         Square                    black_ksq,
                                         int                       whiteBlock,
                                         int                       blackBlock,
                                         AccumulatorState&         target_state,
                                         const AccumulatorState&   computed);

void update_accumulator_refresh_cache(Color                     perspective,
                                      const FeatureTransformer& featureTransformer,
                                      const Position&           pos,
                                      AccumulatorState&         accumulatorState,
                                      AccumulatorCaches&        cache);

// Does the second move take the piece the first one just played? The accumulator in between is rarely needed later; it is computed only then.
sf_always_inline bool prise_aussitot(const AccumulatorState& un, const AccumulatorState& deux) {
    return un.dirtyPiece.to != SQ_NONE && un.dirtyPiece.to == deux.dirtyPiece.remove_sq;
}
void deux_coups(Color camp, const FeatureTransformer& ft, Square ksq, int bloc, AccumulatorState& cible, const AccumulatorState& milieu, const AccumulatorState& connu);
void deux_coups_deux_camps(const FeatureTransformer& ft, Square roi_b, Square roi_n, int bloc_b, int bloc_n, AccumulatorState& cible, const AccumulatorState& milieu, const AccumulatorState& connu);

}

const AccumulatorState& AccumulatorStack::latest() const noexcept { return accumulators[size - 1]; }

AccumulatorState& AccumulatorStack::mut_latest() noexcept { return accumulators[size - 1]; }

void AccumulatorStack::reset() noexcept {
    accumulators[0].dirtyPiece = {};
    new (&accumulators[0].dirtyThreats) DirtyThreats;
    new (&accumulators[0].dirtyPawnPairs) DirtyPawnPairs;
    accumulators[0].computed.fill(false);
    size = 1;
}

Dirties& AccumulatorStack::push(const Position& pos) noexcept {
    assert(size < MaxSize);
    auto& st = accumulators[size];
    st.computed.fill(false);
    st.blockBefore = PSQFeatureSet::block_state(pos);
    new (&st.dirtyThreats) DirtyThreats;
    new (&st.dirtyPawnPairs) DirtyPawnPairs;
    size++;
    return st;
}

void AccumulatorStack::pop() noexcept {
    assert(size > 1);
    size--;
}

void AccumulatorStack::evaluate(const Position&           pos,
                                const FeatureTransformer& featureTransformer,
                                // Silence spurious warning on GCC 10
                                [[maybe_unused]] AccumulatorCaches& cache) noexcept {
    const usize last_white = find_last_usable_accumulator(WHITE, pos);
    const usize last_black = find_last_usable_accumulator(BLACK, pos);

    if (accumulators[last_white].computed[WHITE] && accumulators[last_black].computed[BLACK])
        forward_update_incremental_both(pos, featureTransformer, last_white, last_black);
    else
    {
        evaluate_side(WHITE, pos, featureTransformer, cache, last_white);
        evaluate_side(BLACK, pos, featureTransformer, cache, last_black);
    }
}

void AccumulatorStack::evaluate_side(Color                     perspective,
                                     const Position&           pos,
                                     const FeatureTransformer& featureTransformer,
                                     AccumulatorCaches&        cache,
                                     usize                     last_usable_accum) noexcept {

    if (accumulators[last_usable_accum].computed[perspective]
        || try_hybrid_update(perspective, pos, featureTransformer, cache, last_usable_accum))
        forward_update_incremental(perspective, pos, featureTransformer, last_usable_accum);

    else
    {
        update_accumulator_refresh_cache(perspective, featureTransformer, pos, mut_latest(), cache);
        backward_update_incremental(perspective, pos, featureTransformer, last_usable_accum);
    }
}

// Find the earliest usable accumulator, this can either be a computed accumulator or the accumulator
// state just after a change that requires full refresh.
usize AccumulatorStack::find_last_usable_accumulator(Color           perspective,
                                                     const Position& pos) const noexcept {
    return find_last_usable_accumulator(perspective, PSQFeatureSet::block(pos, perspective),
                                        size - 1);
}

usize AccumulatorStack::find_last_usable_accumulator(Color perspective,
                                                     int   psqBlock,
                                                     usize idx) const noexcept {

    // All traversed states must use the same block.
    for (usize curr_idx = idx; curr_idx > 0; curr_idx--)
    {
        if (accumulators[curr_idx].computed[perspective])
            return curr_idx;

        const auto& dirtyPiece = accumulators[curr_idx].dirtyPiece;
        const int   before     = accumulators[curr_idx].blockBefore[perspective];

        // Threat feature set refreshes require a king move across the center, i.e.,
        // a subset of halfka refreshes
        if (PSQFeatureSet::requires_refresh(dirtyPiece, perspective, before, psqBlock))
            return curr_idx;
    }

    return 0;
}

void AccumulatorStack::forward_update_incremental(Color                     perspective,
                                                  const Position&           pos,
                                                  const FeatureTransformer& featureTransformer,
                                                  const usize               begin) noexcept {

    forward_update_incremental(perspective, pos.square<KING>(perspective),
                               PSQFeatureSet::block(pos, perspective), featureTransformer, begin,
                               size);

    assert(latest().computed[perspective]);
}

void AccumulatorStack::forward_update_incremental(Color                     perspective,
                                                  Square                    ksq,
                                                  int                       psqBlock,
                                                  const FeatureTransformer& featureTransformer,
                                                  const usize               begin,
                                                  const usize               end) noexcept {

    assert(begin < accumulators.size());
    assert(end <= size);
    assert(accumulators[begin].computed[perspective]);

    for (usize next = begin + 1; next < end; next++)
        if (next + 1 < end && prise_aussitot(accumulators[next], accumulators[next + 1]))
        {
            deux_coups(perspective, featureTransformer, ksq, psqBlock, accumulators[next + 1], accumulators[next], accumulators[next - 1]);
            ++next;
        }
        else
            update_accumulator_incremental<true>(perspective, featureTransformer, ksq, psqBlock,
                                             accumulators[next], accumulators[next - 1]);
}

void AccumulatorStack::backward_update_incremental(Color                     perspective,
                                                   const Position&           pos,
                                                   const FeatureTransformer& featureTransformer,
                                                   const usize               end) noexcept {

    assert(end < accumulators.size());
    assert(end < size);
    assert(latest().computed[perspective]);

    const Square ksq      = pos.square<KING>(perspective);
    const int    psqBlock = PSQFeatureSet::block(pos, perspective);

    for (i64 next = i64(size) - 2; next >= i64(end); next--)
        update_accumulator_incremental<false>(perspective, featureTransformer, ksq, psqBlock,
                                              accumulators[next], accumulators[next + 1]);

    assert(accumulators[end].computed[perspective]);
}

void AccumulatorStack::forward_update_incremental_both(const Position&           pos,
                                                       const FeatureTransformer& featureTransformer,
                                                       usize                     white_begin,
                                                       usize black_begin) noexcept {

    assert(white_begin < size);
    assert(black_begin < size);
    assert(accumulators[white_begin].computed[WHITE]);
    assert(accumulators[black_begin].computed[BLACK]);

    const Square white_ksq    = pos.square<KING>(WHITE);
    const Square black_ksq    = pos.square<KING>(BLACK);
    const int    whiteBlock   = PSQFeatureSet::block(pos, WHITE);
    const int    blackBlock   = PSQFeatureSet::block(pos, BLACK);
    const usize  shared_begin = std::max(white_begin, black_begin);

    // Catch up the lagging perspective, then traverse the common suffix once.
    for (usize next = white_begin + 1; next <= shared_begin; ++next)
        update_accumulator_incremental<true>(WHITE, featureTransformer, white_ksq, whiteBlock,
                                             accumulators[next], accumulators[next - 1]);
    for (usize next = black_begin + 1; next <= shared_begin; ++next)
        update_accumulator_incremental<true>(BLACK, featureTransformer, black_ksq, blackBlock,
                                             accumulators[next], accumulators[next - 1]);

    for (usize next = shared_begin + 1; next < size; ++next)
        if (next + 1 < size && prise_aussitot(accumulators[next], accumulators[next + 1]))
        {
            deux_coups_deux_camps(featureTransformer, white_ksq, black_ksq, whiteBlock, blackBlock, accumulators[next + 1], accumulators[next], accumulators[next - 1]);
            ++next;
        }
        else
            update_accumulator_incremental_both(featureTransformer, white_ksq, black_ksq, whiteBlock,
                                            blackBlock, accumulators[next], accumulators[next - 1]);

    assert(latest().computed[WHITE]);
    assert(latest().computed[BLACK]);
}

namespace {

constexpr IndexType Dimensions = FeatureTransformer::OutputDimensions;

#ifdef USE_RVV

struct Tiling {
    static constexpr int NumRegs = 1;
};

using Tile = vint16m8_t;

sf_always_inline Tile load_tile(IndexType j, const i16* data) {
    usize vl = __riscv_vsetvl_e16m8(Dimensions - j);
    return __riscv_vle16_v_i16m8(data + j, vl);
}

sf_always_inline void store_tile(IndexType j, i16* dest, Tile acc) {
    usize vl = __riscv_vsetvl_e16m8(Dimensions - j);
    __riscv_vse16_v_i16m8(dest + j, acc, vl);
}

sf_always_inline void increment_index(IndexType& j) { j += __riscv_vsetvl_e16m8(Dimensions - j); }

template<int sign>
sf_always_inline Tile apply(IndexType j, Tile acc, const i16* data) {
    static_assert(sign == +1 || sign == -1);
    usize      vl       = __riscv_vsetvl_e16m8(Dimensions - j);
    vint16m8_t data_vec = __riscv_vle16_v_i16m8(data, vl);
    if constexpr (sign == +1)
        acc = __riscv_vadd_vv_i16m8(acc, data_vec, vl);
    else
        acc = __riscv_vsub_vv_i16m8(acc, data_vec, vl);
    return acc;
}

template<int sign>
sf_always_inline Tile apply_feature_single(IndexType j, Tile acc, const i8* data) {
    static_assert(sign == +1 || sign == -1);
    usize     vl         = __riscv_vsetvl_e16m8(Dimensions - j);
    vint8m4_t weight_vec = __riscv_vle8_v_i8m4(data, vl);
    if constexpr (sign == +1)
        acc = __riscv_vwadd_wv_i16m8(acc, weight_vec, vl);
    else
        acc = __riscv_vwsub_wv_i16m8(acc, weight_vec, vl);
    return acc;
}

#else  // VECTOR or non VECTOR

    #ifdef VECTOR

using Tiling = SIMDTiling<Dimensions, Dimensions>;

    #else

// Treat scalar impl as degenerate size-1 vector
struct Tiling {
    static constexpr int NumRegs    = 1;
    static constexpr int TileHeight = 1;
};

using vec_t    = i16;
using vec_i8_t = i8;

        #define vec_add_16(a, b) ((a) + (b))
        #define vec_sub_16(a, b) ((a) - (b))
        #define vec_convert_8_16(a) (i16(a))

    #endif

struct Tile {
    vec_t inner[Tiling::NumRegs];
    auto& operator[](int i) { return inner[i]; }
};

sf_always_inline Tile load_tile(IndexType j, const i16* data) {
    Tile  acc;
    auto* column = reinterpret_cast<const vec_t*>(&data[j]);
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; ++k)
        acc[k] = column[k];
    return acc;
}

sf_always_inline void store_tile(IndexType j, i16* dest, Tile acc) {
    auto* column = reinterpret_cast<vec_t*>(&dest[j]);
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; ++k)
        column[k] = acc[k];
}

sf_always_inline void increment_index(IndexType& j) { j += Tiling::TileHeight; }

template<int sign>
sf_always_inline Tile apply([[maybe_unused]] IndexType j, Tile acc, const i16* data) {
    const auto* column = reinterpret_cast<const vec_t*>(data);
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; ++k)
        if constexpr (sign == +1)
            acc[k] = vec_add_16(acc[k], column[k]);
        else
            acc[k] = vec_sub_16(acc[k], column[k]);
    return acc;
}

// The tile loops below walk all changed weight rows together, one tile at a time,
// and the hardware prefetcher doesn't keep up with that many rows. Prefetch the
// next tile of a row while its current tile is being added. On a row's last tile
// this hits the next row, which is harmless since prefetches never fault. Rows of
// only two tiles (AVX-512) get no lead time from this and are faster without it,
// and so are AMD Zen 1/2, which only get builds without pext.
    #if defined(USE_PEXT)
sf_always_inline void prefetch_next_tile(const i8* data) {
    if constexpr (Dimensions / Tiling::TileHeight > 2)
        for (IndexType k = 0; k < Tiling::TileHeight; k += CacheLineSize)
            prefetch(data + Tiling::TileHeight + k);
}
    #else
[[maybe_unused]] void prefetch_next_tile(const i8*) {}
    #endif

template<int sign>
sf_always_inline Tile apply_feature_single([[maybe_unused]] IndexType j, Tile acc, const i8* data) {
    static_assert(sign == +1 || sign == -1);
    [[maybe_unused]] auto* column = reinterpret_cast<const vec_i8_t*>(data);
    #ifdef USE_NEON
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; k += 2)
    {
        if constexpr (sign == +1)
        {
            acc[k]     = vaddw_s8(acc[k], vget_low_s8(column[k / 2]));
            acc[k + 1] = vaddw_high_s8(acc[k + 1], column[k / 2]);
        }
        else
        {
            acc[k]     = vsubw_s8(acc[k], vget_low_s8(column[k / 2]));
            acc[k + 1] = vsubw_high_s8(acc[k + 1], column[k / 2]);
        }
    }
    #elif defined(USE_LSX) && !defined(USE_LASX)
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; k += 2)
    {
        if constexpr (sign == +1)
        {
            const __m128i weight = __lsx_vld(reinterpret_cast<const void*>(&column[k]), 0);
            acc[k]               = vec_add_16(acc[k], __lsx_vsllwil_h_b(weight, 0));
            acc[k + 1]           = vec_add_16(acc[k + 1], __lsx_vexth_h_b(weight));
        }
        else
        {
            const __m128i weight = __lsx_vld(reinterpret_cast<const void*>(&column[k]), 0);
            acc[k]               = vec_sub_16(acc[k], __lsx_vsllwil_h_b(weight, 0));
            acc[k + 1]           = vec_sub_16(acc[k + 1], __lsx_vexth_h_b(weight));
        }
    }
    #elif defined(USE_AVX2) && !defined(USE_PAIRED_WIDENING_ADD)
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; ++k)
        if constexpr (sign == +1)
            acc[k] = vec_add_16(acc[k], vec_convert_8_16(column[k]));
        else
            acc[k] = vec_sub_16(acc[k], vec_convert_8_16(column[k]));
    #elif defined(USE_PAIRED_WIDENING_ADD) \
      || (defined(USE_SSE2) && !defined(__wasm__) && !defined(__VSX__))
    static_assert(Tiling::NumRegs % 2 == 0);
    prefetch_next_tile(data);
    const vec_t zero = vec_zero();
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; k += 2)
    {
        const vec_t weight = vec_load(reinterpret_cast<const vec_t*>(data) + k / 2);
        #if defined(USE_PAIRED_WIDENING_ADD)
        const vec_t lo = vec_srai_16(vec_unpacklo_8(zero, weight), 8);
        const vec_t hi = vec_srai_16(vec_unpackhi_8(zero, weight), 8);
        #else
        // Plain SSE2: one compare gives the sign bytes for both halves
        const vec_t signs = _mm_cmpgt_epi8(zero, weight);
        const vec_t lo    = vec_unpacklo_8(weight, signs);
        const vec_t hi    = vec_unpackhi_8(weight, signs);
        #endif
        if constexpr (sign == +1)
        {
            acc[k]     = vec_add_16(acc[k], lo);
            acc[k + 1] = vec_add_16(acc[k + 1], hi);
        }
        else
        {
            acc[k]     = vec_sub_16(acc[k], lo);
            acc[k + 1] = vec_sub_16(acc[k + 1], hi);
        }
    }
    #else
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; ++k)
        if constexpr (sign == +1)
            acc[k] = vec_add_16(acc[k], vec_convert_8_16(column[k]));
        else
            acc[k] = vec_sub_16(acc[k], vec_convert_8_16(column[k]));
    #endif
    return acc;
}

    #if defined(USE_PAIRED_WIDENING_ADD)

template<int sign>
sf_always_inline Tile apply_feature_pair(Tile acc, const i8* data0, const i8* data1) {
    static_assert(sign == +1 || sign == -1);
    static_assert(Tiling::NumRegs % 2 == 0);
    prefetch_next_tile(data0);
    prefetch_next_tile(data1);
    const vec_t ones = vec_set_8(1);
    UNROLLED_FOR (IndexType k = 0; k < Tiling::NumRegs; k += 2)
    {
        const vec_t w0 = vec_load(reinterpret_cast<const vec_t*>(data0) + k / 2);
        const vec_t w1 = vec_load(reinterpret_cast<const vec_t*>(data1) + k / 2);
        const vec_t lo = vec_maddubs_16(ones, vec_unpacklo_8(w0, w1));
        const vec_t hi = vec_maddubs_16(ones, vec_unpackhi_8(w0, w1));
        if constexpr (sign == +1)
        {
            acc[k]     = vec_add_16(acc[k], lo);
            acc[k + 1] = vec_add_16(acc[k + 1], hi);
        }
        else
        {
            acc[k]     = vec_sub_16(acc[k], lo);
            acc[k + 1] = vec_sub_16(acc[k + 1], hi);
        }
    }
    return acc;
}

// acc += add - sub in one maddubs per half. Bias both rows to u8 so maddubs' unsigned
// operand is valid; the bias cancels and |add - sub| <= 255 can't saturate.
sf_always_inline Tile apply_feature_diff(Tile acc, const i8* add, const i8* sub) {
    static_assert(Tiling::NumRegs % 2 == 0);
    prefetch_next_tile(add);
    prefetch_next_tile(sub);
    const vec_t bias  = vec_set_8(-128);
    const vec_t signs = vec_set_16(-255);  // i8 pairs (+1, -1)
        #if defined(__clang__)
            #pragma clang loop unroll(full)
        #elif defined(__GNUC__)
            #pragma GCC unroll(Tiling::NumRegs / 2)
        #endif
    for (IndexType k = 0; k < Tiling::NumRegs; k += 2)
    {
        const vec_t ua = vec_xor(vec_load(reinterpret_cast<const vec_t*>(add) + k / 2), bias);
        const vec_t us = vec_xor(vec_load(reinterpret_cast<const vec_t*>(sub) + k / 2), bias);
        acc[k]         = vec_add_16(acc[k], vec_maddubs_16(vec_unpacklo_8(ua, us), signs));
        acc[k + 1]     = vec_add_16(acc[k + 1], vec_maddubs_16(vec_unpackhi_8(ua, us), signs));
    }
    return acc;
}

    #endif

#endif


// All updates go through here: first the rows to subtract, then the rows to add, two at a time.
// Eight registers named one by one: otherwise MSVC keeps an array of registers in memory.
#define RANGEES_HUIT(M) M(0, a0, a1) M(1, a2, a3) M(2, a4, a5) M(3, a6, a7)
#define RANGEES_CHARGE(k, x, y) x = _mm256_load_si256(d + 2 * k), y = _mm256_load_si256(d + 2 * k + 1);
#define RANGEES_ECRIT(k, x, y) _mm256_store_si256(v + 2 * k, x); _mm256_store_si256(v + 2 * k + 1, y);
#define RANGEES_DEUX(k, op, x, y) { \
    const __m256i u = _mm256_load_si256(p + k), w = _mm256_load_si256(q + k); \
    x = op(x, _mm256_maddubs_epi16(uns, _mm256_unpacklo_epi8(u, w))); \
    y = op(y, _mm256_maddubs_epi16(uns, _mm256_unpackhi_epi8(u, w))); }
#define RANGEES_MOINS(k, x, y) RANGEES_DEUX(k, _mm256_sub_epi16, x, y)
#define RANGEES_PLUS(k, x, y) RANGEES_DEUX(k, _mm256_add_epi16, x, y)
// p subtracted and q added: both made positive (the offset cancels out), then a single multiplication by (-1, 1).
#define RANGEES_MELEE(k, x, y) { \
    const __m256i u = _mm256_xor_si256(_mm256_load_si256(p + k), haut), w = _mm256_xor_si256(_mm256_load_si256(q + k), haut); \
    x = _mm256_add_epi16(x, _mm256_maddubs_epi16(_mm256_unpacklo_epi8(u, w), signes)); \
    y = _mm256_add_epi16(y, _mm256_maddubs_epi16(_mm256_unpackhi_epi8(u, w), signes)); }
#define RANGEES_SEULE(k, op, x, y) { \
    const __m256i u = _mm256_load_si256(p + k); \
    x = op(x, _mm256_srai_epi16(_mm256_unpacklo_epi8(u, u), 8)); \
    y = op(y, _mm256_srai_epi16(_mm256_unpackhi_epi8(u, u), 8)); }
#define RANGEES_SEULE_MOINS(k, x, y) RANGEES_SEULE(k, _mm256_sub_epi16, x, y)
#define RANGEES_SEULE_PLUS(k, x, y) RANGEES_SEULE(k, _mm256_add_epi16, x, y)

__declspec(noinline) void applique(const i16* de, i16* vers, const Rangees& l) {
    static_assert(Dimensions == 1024 && sizeof(vec_t) == 32);
    const i8* const* const r      = l.moins;
    const int              s      = int(&l.r[Rangees::Max] - r), a = int(l.plus - &l.r[Rangees::Max]);
    const int              melee  = s & a & 1;
    const i8* const* const fs     = r + (s & ~1);
    const i8* const* const deb    = r + s + melee;
    const i8* const* const fin    = l.plus;
    const i8* const* const fa     = deb + ((a - melee) & ~1);
    const __m256i          uns    = _mm256_set1_epi8(1), haut = _mm256_set1_epi8(-128), signes = _mm256_set1_epi16(0x01FF);
    for (usize j = 0; j < 1024; j += 128)
    {
        const __m256i* const d = reinterpret_cast<const __m256i*>(de + j);
        __m256i* const       v = reinterpret_cast<__m256i*>(vers + j);
        const usize          suite = j < 1024 - 128 ? j + 128 : j;  // next slice of the same rows; nothing more on the last one
        __m256i              a0, a1, a2, a3, a4, a5, a6, a7;
        RANGEES_HUIT(RANGEES_CHARGE)
        const i8* const* i = r;
        for (; i < fs; i += 2)
        {
            prefetch(i[0] + suite + 0); prefetch(i[0] + suite + 64); prefetch(i[1] + suite + 0); prefetch(i[1] + suite + 64);
            const __m256i *p = reinterpret_cast<const __m256i*>(i[0] + j), *q = reinterpret_cast<const __m256i*>(i[1] + j);
            RANGEES_HUIT(RANGEES_MOINS)
        }
        if (melee)
        {
            prefetch(i[0] + suite + 0); prefetch(i[0] + suite + 64); prefetch(i[1] + suite + 0); prefetch(i[1] + suite + 64);
            const __m256i *p = reinterpret_cast<const __m256i*>(i[0] + j), *q = reinterpret_cast<const __m256i*>(i[1] + j);
            RANGEES_HUIT(RANGEES_MELEE)
        }
        else if (s & 1)
        {
            prefetch(i[0] + suite + 0); prefetch(i[0] + suite + 64);
            const __m256i* p = reinterpret_cast<const __m256i*>(i[0] + j);
            RANGEES_HUIT(RANGEES_SEULE_MOINS)
        }
        for (i = deb; i < fa; i += 2)
        {
            prefetch(i[0] + suite + 0); prefetch(i[0] + suite + 64); prefetch(i[1] + suite + 0); prefetch(i[1] + suite + 64);
            const __m256i *p = reinterpret_cast<const __m256i*>(i[0] + j), *q = reinterpret_cast<const __m256i*>(i[1] + j);
            RANGEES_HUIT(RANGEES_PLUS)
        }
        if (i < fin)
        {
            prefetch(i[0] + suite + 0); prefetch(i[0] + suite + 64);
            const __m256i* p = reinterpret_cast<const __m256i*>(i[0] + j);
            RANGEES_HUIT(RANGEES_SEULE_PLUS)
        }
        RANGEES_HUIT(RANGEES_ECRIT)
    }
}

sf_always_inline void rangees_pieces(Color camp, Square ksq, const DirtyPiece& d, const WeightType* poids, Rangees& l, bool inverse) {
    const auto p = [&](Square s, Piece pc) { return Rangees::de(poids, PSQFeatureSet::make_index(camp, s, pc, ksq)); };
    if (inverse)
    {
        *l.plus++ = p(d.from, d.pc);
        if (d.to != SQ_NONE) *--l.moins = p(d.to, d.pc);
        if (d.remove_sq != SQ_NONE) *l.plus++ = p(d.remove_sq, d.remove_pc);
        if (d.add_sq != SQ_NONE) *--l.moins = p(d.add_sq, d.add_pc);
        return;
    }
    *--l.moins = p(d.from, d.pc);
    if (d.to != SQ_NONE) *l.plus++ = p(d.to, d.pc);
    if (d.remove_sq != SQ_NONE) *--l.moins = p(d.remove_sq, d.remove_pc);
    if (d.add_sq != SQ_NONE) *l.plus++ = p(d.add_sq, d.add_pc);
}

template<bool Forward>
void update_accumulator_incremental(Color camp, const FeatureTransformer& ft, const Square ksq, int bloc, AccumulatorState& cible, const AccumulatorState& connu) {
    const AccumulatorState& e     = Forward ? cible : connu;
    const auto*             poids = &ft.threatAndPpWeights[0];
    Rangees                 l;
    ThreatFeatureSet::rangees_changees(camp, ksq, e.dirtyThreats, poids, l, !Forward);
    PairFeatureSet::rangees_changees(camp, ksq, e.dirtyPawnPairs, poids, l, !Forward);
    rangees_pieces(camp, ksq, e.dirtyPiece, ft.psq_weights(bloc), l, !Forward);
    applique(connu.accumulation[camp].data(), cible.accumulation[camp].data(), l);
    cible.computed[camp] = true;
}

// The side that just moved goes first: most changed threats are its own, and their row is the first of the block.
void update_accumulator_incremental_both(const FeatureTransformer& ft, Square roi_b, Square roi_n, int bloc_b, int bloc_n, AccumulatorState& cible, const AccumulatorState& connu) {
    const Square roi[2]  = {roi_b, roi_n};
    const int    bloc[2] = {bloc_b, bloc_n};
    const auto*  poids   = &ft.threatAndPpWeights[0];
    const Color  un = color_of(cible.dirtyPiece.pc), deux = ~un;
    Rangees      l;
    ThreatFeatureSet::rangees_changees(un, roi[un], cible.dirtyThreats, poids, l, false);
    PairFeatureSet::rangees_changees(un, roi[un], cible.dirtyPawnPairs, poids, l, false);
    const i8 **moins = l.moins, **plus = l.plus;
    rangees_pieces(un, roi[un], cible.dirtyPiece, ft.psq_weights(bloc[un]), l, false);
    applique(connu.accumulation[un].data(), cible.accumulation[un].data(), l);
    // The same threats seen by the other side: neighbouring row of the same block.
    const usize autre = usize(OrientTBL[roi_b] == OrientTBL[roi_n] ? 1 : 3) * Rangees::Taille;
    for (const i8** p = moins; p < plus; ++p)
        *p = poids + (usize(*p - poids) ^ autre);
    l.moins = moins;
    l.plus  = plus;
    rangees_pieces(deux, roi[deux], cible.dirtyPiece, ft.psq_weights(bloc[deux]), l, false);
    applique(connu.accumulation[deux].data(), cible.accumulation[deux].data(), l);
    cible.computed[WHITE] = cible.computed[BLACK] = true;
}

// Rows of two moves together: the captured piece leaves its original square and never arrives.
struct DeuxCoups {
    DirtyPiece     un, deux;
    DirtyPawnPairs paires;
    DeuxCoups(const AccumulatorState& a, const AccumulatorState& b) : un(a.dirtyPiece), deux(b.dirtyPiece) {
        un.to          = SQ_NONE;
        deux.remove_sq = SQ_NONE;
        for (Color c : {WHITE, BLACK})
        {
            paires.before[c] = a.dirtyPawnPairs.before[c];
            paires.after[c]  = b.dirtyPawnPairs.after[c];
        }
    }
};
__declspec(noinline) void deux_coups(Color camp, const FeatureTransformer& ft, Square ksq, int bloc, AccumulatorState& cible, const AccumulatorState& milieu, const AccumulatorState& connu) {
    const DeuxCoups c(milieu, cible);
    const auto*     poids = &ft.threatAndPpWeights[0];
    Rangees         l;
    ThreatFeatureSet::rangees_deux(camp, ksq, milieu.dirtyThreats, cible.dirtyThreats, c.un.pc, milieu.dirtyPiece.to, poids, l);
    PairFeatureSet::rangees_changees(camp, ksq, c.paires, poids, l, false);
    rangees_pieces(camp, ksq, c.un, ft.psq_weights(bloc), l, false);
    rangees_pieces(camp, ksq, c.deux, ft.psq_weights(bloc), l, false);
    applique(connu.accumulation[camp].data(), cible.accumulation[camp].data(), l);
    cible.computed[camp] = true;
}
__declspec(noinline) void deux_coups_deux_camps(const FeatureTransformer& ft, Square roi_b, Square roi_n, int bloc_b, int bloc_n, AccumulatorState& cible, const AccumulatorState& milieu, const AccumulatorState& connu) {
    const DeuxCoups c(milieu, cible);
    const Square    roi[2]  = {roi_b, roi_n};
    const int       bloc[2] = {bloc_b, bloc_n};
    const auto*     poids   = &ft.threatAndPpWeights[0];
    const Color     un = color_of(c.deux.pc), deux = ~un;
    Rangees         l;
    ThreatFeatureSet::rangees_deux(un, roi[un], milieu.dirtyThreats, cible.dirtyThreats, c.un.pc, milieu.dirtyPiece.to, poids, l);
    PairFeatureSet::rangees_changees(un, roi[un], c.paires, poids, l, false);
    const i8 **moins = l.moins, **plus = l.plus;
    rangees_pieces(un, roi[un], c.un, ft.psq_weights(bloc[un]), l, false);
    rangees_pieces(un, roi[un], c.deux, ft.psq_weights(bloc[un]), l, false);
    applique(connu.accumulation[un].data(), cible.accumulation[un].data(), l);
    const usize autre = usize(OrientTBL[roi_b] == OrientTBL[roi_n] ? 1 : 3) * Rangees::Taille;
    for (const i8** p = moins; p < plus; ++p)
        *p = poids + (usize(*p - poids) ^ autre);
    l.moins = moins;
    l.plus  = plus;
    rangees_pieces(deux, roi[deux], c.un, ft.psq_weights(bloc[deux]), l, false);
    rangees_pieces(deux, roi[deux], c.deux, ft.psq_weights(bloc[deux]), l, false);
    applique(connu.accumulation[deux].data(), cible.accumulation[deux].data(), l);
    cible.computed[WHITE] = cible.computed[BLACK] = true;
}

// Updates the "pieces" part of a cache entry.
void applique_pieces(i16* acc, const WeightType* poids, const PSQFeatureSet::IndexList& moins, const PSQFeatureSet::IndexList& plus) {
    if (moins.size() + plus.size() == 0)
        return;
    Rangees l;
    for (const auto i : moins) *--l.moins = Rangees::de(poids, i);
    for (const auto i : plus) *l.plus++ = Rangees::de(poids, i);
    applique(acc, acc, l);
}

Bitboard get_changed_pieces(const std::array<Piece, SQUARE_NB>& oldPieces,
                            const std::array<Piece, SQUARE_NB>& newPieces) {
#if defined(USE_AVX2)
    static_assert(sizeof(Piece) == 1);
    Bitboard sameBB = 0;

    for (int i = 0; i < 64; i += 32)
    {
        const __m256i old_v = _mm256_loadu_si256(reinterpret_cast<const __m256i*>(&oldPieces[i]));
        const __m256i new_v = _mm256_loadu_si256(reinterpret_cast<const __m256i*>(&newPieces[i]));
        const __m256i cmpEqual  = _mm256_cmpeq_epi8(old_v, new_v);
        const u32     equalMask = _mm256_movemask_epi8(cmpEqual);
        sameBB |= static_cast<Bitboard>(equalMask) << i;
    }
    return ~sameBB;
#elif defined(USE_LASX)
    static_assert(sizeof(Piece) == 1);

    Bitboard changed = 0;

    for (int i = 0; i < 64; i += 32)
    {
        const __m256i old_v = __lasx_xvld(reinterpret_cast<const void*>(&oldPieces[i]), 0);
        const __m256i new_v = __lasx_xvld(reinterpret_cast<const void*>(&newPieces[i]), 0);
        const __m256i diff  = __lasx_xvxor_v(old_v, new_v);
        const __m256i mask  = __lasx_xvmsknz_b(diff);
        const auto    lo    = __lasx_xvpickve2gr_d(mask, 0);
        const auto    hi    = __lasx_xvpickve2gr_d(mask, 2);

        changed |= (static_cast<Bitboard>(lo) | (static_cast<Bitboard>(hi) << 16)) << i;
    }

    return changed;
#elif defined(USE_LSX)
    static_assert(sizeof(Piece) == 1);

    Bitboard changed = 0;

    for (int i = 0; i < 64; i += 16)
    {
        const __m128i old_v = __lsx_vld(reinterpret_cast<const void*>(&oldPieces[i]), 0);
        const __m128i new_v = __lsx_vld(reinterpret_cast<const void*>(&newPieces[i]), 0);
        const __m128i diff  = __lsx_vxor_v(old_v, new_v);
        const __m128i mask  = __lsx_vmsknz_b(diff);

        changed |= static_cast<Bitboard>(__lsx_vpickve2gr_d(mask, 0)) << i;
    }

    return changed;
#elif defined(USE_NEON)
    uint8x16x4_t old_v = vld4q_u8(reinterpret_cast<const u8*>(oldPieces.data()));
    uint8x16x4_t new_v = vld4q_u8(reinterpret_cast<const u8*>(newPieces.data()));
    auto         cmp   = [=](const int i) { return vceqq_u8(old_v.val[i], new_v.val[i]); };

    uint8x16_t cmp0_1 = vsriq_n_u8(cmp(1), cmp(0), 1);
    uint8x16_t cmp2_3 = vsriq_n_u8(cmp(3), cmp(2), 1);
    uint8x16_t merged = vsriq_n_u8(cmp2_3, cmp0_1, 2);
    merged            = vsriq_n_u8(merged, merged, 4);
    uint8x8_t sameBB  = vshrn_n_u16(vreinterpretq_u16_u8(merged), 4);

    return ~vget_lane_u64(vreinterpret_u64_u8(sameBB), 0);
#elif defined(USE_SSE2)
    Bitboard sameBB = 0;

    for (int i = 0; i < 64; i += 16)
    {
        const __m128i old_v = _mm_loadu_si128(reinterpret_cast<const __m128i*>(&oldPieces[i]));
        const __m128i new_v = _mm_loadu_si128(reinterpret_cast<const __m128i*>(&newPieces[i]));
        const __m128i same  = _mm_cmpeq_epi8(old_v, new_v);

        sameBB |= static_cast<Bitboard>(_mm_movemask_epi8(same)) << i;
    }

    return ~sameBB;
#elif defined(USE_RVV)

    #define IMPL(mx, bx) \
        return __riscv_vmv_x_s_u64m1_u64(__riscv_vreinterpret_v_u8m1_u64m1( \
          __riscv_vreinterpret_v_b##bx##_u8m1(__riscv_vmsne_vv_i8m##mx##_b##bx( \
            __riscv_vle8_v_i8m##mx(reinterpret_cast<const i8*>(oldPieces.data()), 64), \
            __riscv_vle8_v_i8m##mx(reinterpret_cast<const i8*>(newPieces.data()), 64), 64))))


    usize vl = __riscv_vsetvlmax_e8m1();
    if (vl >= 64)
        IMPL(1, 8);
    else if (vl == 32)
        IMPL(2, 4);
    else
        IMPL(4, 2);

    #undef IMPL

#else
    Bitboard changed = 0;

    for (Square sq = SQUARE_ZERO; sq < SQUARE_NB; ++sq)
        changed |= static_cast<Bitboard>(oldPieces[sq] != newPieces[sq]) << sq;

    return changed;
#endif
}

// Append the PSQ feature indices that differ between two piece arrays, given
// the bitboards of the pieces present before and after the change.
sf_always_inline void append_changed_psq_indices(Color                               perspective,
                                                 Square                              ksq,
                                                 const std::array<Piece, SQUARE_NB>& oldPieces,
                                                 Bitboard                            oldBB,
                                                 const std::array<Piece, SQUARE_NB>& newPieces,
                                                 Bitboard                            newBB,
                                                 PSQFeatureSet::IndexList&           removed,
                                                 PSQFeatureSet::IndexList&           added) {
    const Bitboard changedBB = get_changed_pieces(oldPieces, newPieces);
    const Bitboard removedBB = changedBB & oldBB;
    const Bitboard addedBB   = changedBB & newBB;

#if defined(USE_AVX512ICL)
    PSQFeatureSet::write_indices(oldPieces, newPieces, removedBB, addedBB, perspective, ksq,
                                 removed, added);
#else
    Bitboard r = removedBB;
    while (r)
    {
        const Square sq = pop_lsb(r);
        removed.push_back(PSQFeatureSet::make_index(perspective, sq, oldPieces[sq], ksq));
    }

    Bitboard a = addedBB;
    while (a)
    {
        const Square sq = pop_lsb(a);
        added.push_back(PSQFeatureSet::make_index(perspective, sq, newPieces[sq], ksq));
    }
#endif
}

void undo_dirty_piece(const DirtyPiece&             dirtyPiece,
                      std::array<Piece, SQUARE_NB>& pieces,
                      Bitboard&                     pieceBB) {
    if (dirtyPiece.to != SQ_NONE)
    {
        pieces[dirtyPiece.to] = NO_PIECE;
        pieceBB &= ~square_bb(dirtyPiece.to);
    }

    if (dirtyPiece.add_sq != SQ_NONE)
    {
        pieces[dirtyPiece.add_sq] = NO_PIECE;
        pieceBB &= ~square_bb(dirtyPiece.add_sq);
    }

    if (dirtyPiece.remove_sq != SQ_NONE)
    {
        pieces[dirtyPiece.remove_sq] = dirtyPiece.remove_pc;
        pieceBB |= square_bb(dirtyPiece.remove_sq);
    }

    pieces[dirtyPiece.from] = dirtyPiece.pc;
    pieceBB |= square_bb(dirtyPiece.from);
}

// HalfKA data comes from the Finny table entry, while the threats are built
// from the active threat features
void update_accumulator_refresh_cache(Color                     perspective,
                                      const FeatureTransformer& featureTransformer,
                                      const Position&           pos,
                                      AccumulatorState&         accumulator,
                                      AccumulatorCaches&        cache) {

    const int                psqBlock   = PSQFeatureSet::block(pos, perspective);
    const Square             ksq        = pos.square<KING>(perspective);
    auto&                    entry      = cache[psqBlock][ksq][perspective];
    const auto*              psqWeights = featureTransformer.psq_weights(psqBlock);
    PSQFeatureSet::IndexList removed, added;

    append_changed_psq_indices(perspective, ksq, entry.pieces, entry.pieceBB, pos.piece_array(),
                               pos.pieces(), removed, added);

    entry.pieceBB = pos.pieces();
    entry.pieces  = pos.piece_array();

    applique_pieces(entry.accumulation.data(), psqWeights, removed, added);
    const auto* poids = &featureTransformer.threatAndPpWeights[0];
    Rangees     l;
    ThreatFeatureSet::rangees_actives(perspective, pos, poids, l);
    PairFeatureSet::rangees_actives(perspective, pos, poids, l);
    applique(entry.accumulation.data(), accumulator.accumulation[perspective].data(), l);
    accumulator.computed[perspective] = true;
}

}

// Updates accumulator for a king move or a block change, and also updates the
// accumulator cache for the old and new king position and block.
bool AccumulatorStack::try_hybrid_update(Color                     perspective,
                                         const Position&           pos,
                                         const FeatureTransformer& featureTransformer,
                                         AccumulatorCaches&        cache,
                                         usize                     idx) noexcept {

    constexpr int MIN_PC_COUNT_HYBRID = 15;

    if (idx == 0 || pos.count<ALL_PIECES>() < MIN_PC_COUNT_HYBRID)
        return false;

    auto&       target     = accumulators[idx];
    const auto& dirtyPiece = target.dirtyPiece;

    const Square ksq      = pos.square<KING>(perspective);
    const int    psqBlock = PSQFeatureSet::block(pos, perspective);
    const Square oldKsq   = dirtyPiece.pc == make_piece(perspective, KING) ? dirtyPiece.from : ksq;
    const int    oldBlock = target.blockBefore[perspective];

    if (((int(oldKsq) ^ int(ksq)) & FILE_E) || (oldKsq == ksq && oldBlock == psqBlock))
        return false;

    if (!accumulators[idx - 1].computed[perspective])
    {
        const usize begin = find_last_usable_accumulator(perspective, oldBlock, idx - 1);

        if (!accumulators[begin].computed[perspective])
            return false;

        forward_update_incremental(perspective, oldKsq, oldBlock, featureTransformer, begin, idx);
    }

    auto     pieces  = pos.piece_array();
    Bitboard pieceBB = pos.pieces();

    for (usize i = size - 1; i > idx; --i)
        undo_dirty_piece(accumulators[i].dirtyPiece, pieces, pieceBB);

    assert(accumulators[idx - 1].computed[perspective]);
    assert(!target.computed[perspective]);

    auto     previousPieces  = pieces;  // copies 64 bytes!
    Bitboard previousPieceBB = pieceBB;
    undo_dirty_piece(dirtyPiece, previousPieces, previousPieceBB);

    auto&       oldEntry      = cache[oldBlock][oldKsq][perspective];
    auto&       newEntry      = cache[psqBlock][ksq][perspective];
    const auto* oldPsqWeights = featureTransformer.psq_weights(oldBlock);
    const auto* psqWeights    = featureTransformer.psq_weights(psqBlock);

    // "Remove" means we need to remove them from the cache entry,
    // "Add" means add them to the entry to get the accumulator we want
    PSQFeatureSet::IndexList oldRemove, oldAdd, newRemove, newAdd;

    append_changed_psq_indices(perspective, oldKsq, oldEntry.pieces, oldEntry.pieceBB,
                               previousPieces, previousPieceBB, oldRemove, oldAdd);
    append_changed_psq_indices(perspective, ksq, newEntry.pieces, newEntry.pieceBB, pieces, pieceBB,
                               newRemove, newAdd);

    applique_pieces(oldEntry.accumulation.data(), oldPsqWeights, oldRemove, oldAdd);
    oldEntry.pieces  = previousPieces;
    oldEntry.pieceBB = previousPieceBB;
    applique_pieces(newEntry.accumulation.data(), psqWeights, newRemove, newAdd);

    const auto* poids = &featureTransformer.threatAndPpWeights[0];
    Rangees     l;
    ThreatFeatureSet::rangees_changees(perspective, ksq, target.dirtyThreats, poids, l, false);
    PairFeatureSet::rangees_changees(perspective, ksq, target.dirtyPawnPairs, poids, l, false);
    auto& toAcc = target.accumulation[perspective];
    applique(accumulators[idx - 1].accumulation[perspective].data(), toAcc.data(), l);
    // The "pieces" part of the old king square is replaced by that of the new one.
    for (IndexType j = 0; j < Dimensions; increment_index(j))
        store_tile(j, toAcc.data(), apply<-1>(j, apply<+1>(j, load_tile(j, toAcc.data()), &newEntry.accumulation[j]), &oldEntry.accumulation[j]));

    newEntry.pieces  = pieces;
    newEntry.pieceBB = pieceBB;

    target.computed[perspective] = true;

    return true;
}

}
