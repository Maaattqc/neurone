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

// Modified for Neurone, December 2026: faster list of changed threats, same evaluations.

//Definition of input features FullThreats of NNUE evaluation function

#include "full_threats.h"

#include <array>
#include <cstdint>
#include <initializer_list>

#include "../../attacks.h"
#include "../../bitboard.h"
#include "../../misc.h"
#include "../../position.h"
#include "../../types.h"
#include "../nnue_common.h"

namespace Stockfish::Eval::NNUE::Features {

struct alignas(64) ThreatLUTs {
    // [attacker][attacked][from < to]
    std::array<std::array<std::array<u32, 2>, PIECE_NB>, PIECE_NB> lut1{};
    // [pt][from][to]
    std::array<std::array<std::array<u16, SQUARE_NB>, SQUARE_NB>, PIECE_TYPE_NB> lut2{};
};

constexpr std::array<Piece, 12> AllPieces = {
  W_PAWN, W_KNIGHT, W_BISHOP, W_ROOK, W_QUEEN, W_KING,
  B_PAWN, B_KNIGHT, B_BISHOP, B_ROOK, B_QUEEN, B_KING,
};

constexpr auto init_threat_luts() {
    ThreatLUTs                     tables{};
    std::array<u16, PIECE_TYPE_NB> offsets{};

    for (PieceType pt : {PAWN, KNIGHT, BISHOP, ROOK, QUEEN, KING})
    {
        u16 offset = 0;
        for (Square from = SQ_A1; from <= SQ_H8; ++from)
        {
            // Pawns attack downward for lower targets, upward for higher ones
            const Bitboard below = Attacks::attacks_bb(pt, from, BLACK);
            const Bitboard above = Attacks::attacks_bb(pt, from, WHITE);
            auto&          row   = tables.lut2[pt][from];

            for (Square to = SQ_A1; to <= SQ_H8; ++to)
                row[to] =
                  offset + constexpr_popcount(((1ULL << to) - 1) & (to < from ? below : above));

            if (pt != PAWN || (from >= SQ_A2 && from <= SQ_H7))
                offset += constexpr_popcount(above);
        }

        offsets[pt] = offset;
    }

    IndexType cumulativeOffset = 0;
    for (Piece attacker : AllPieces)
    {
        const PieceType attackerType          = type_of(attacker);
        const IndexType cumulativePieceOffset = offsets[attackerType];
        const IndexType validTargets          = numValidTargets[attacker];

        for (Piece attacked : AllPieces)
        {
            bool      enemy        = (attacker ^ attacked) == 8;
            PieceType attackedType = type_of(attacked);

            int  map           = FullThreats::map[attackerType - 1][attackedType - 1];
            bool semi_excluded = attackerType == attackedType && (enemy || attackerType != PAWN);
            IndexType feature =
              cumulativeOffset
              + (color_of(attacked) * (validTargets / 2) + map) * cumulativePieceOffset;

            bool excluded                      = map < 0;
            tables.lut1[attacker][attacked][0] = excluded ? FullThreats::Dimensions : feature;
            tables.lut1[attacker][attacked][1] =
              excluded || semi_excluded ? FullThreats::Dimensions : feature;
        }

        cumulativeOffset += validTargets * cumulativePieceOffset;
    }

    return tables;
}

constexpr ThreatLUTs threat_luts = init_threat_luts();

// Index of a feature for a given king position and another piece on some square
sf_always_inline IndexType FullThreats::make_index(
  Color perspective, Piece attacker, Square from, Square to, Piece attacked, Square ksq) {
    const u8 orientation   = OrientTBL[ksq] ^ (56 * perspective);
    unsigned from_oriented = u8(from) ^ orientation;
    unsigned to_oriented   = u8(to) ^ orientation;

    const u8 swap              = 8 * perspective;
    unsigned attacker_oriented = attacker ^ swap;
    unsigned attacked_oriented = attacked ^ swap;

    return threat_luts.lut1[attacker_oriented][attacked_oriented][from_oriented < to_oriented]
         + threat_luts.lut2[type_of(attacker)][from_oriented][to_oriented];
}

// Get a list of indices for active features in ascending order

void FullThreats::append_active_indices(Color perspective, const Position& pos, IndexList& active) {
    const Square   ksq                = pos.square<KING>(perspective);
    const Bitboard occupied           = pos.pieces();
    const Bitboard pawnTargets        = pos.pieces(KNIGHT, ROOK);
    const Bitboard minorSliderTargets = pos.pieces(PAWN, KNIGHT, BISHOP, ROOK);
    const Bitboard queenTargets       = pos.pieces(PAWN, KNIGHT, BISHOP, ROOK, QUEEN);

    auto process_pawn_attacks = [&](Color c, Direction attkDir) {
        const Bitboard cPawns  = pos.pieces(c, PAWN);
        Bitboard       attacks = shift(cPawns, attkDir) & pawnTargets;
        while (attacks)
        {
            Square    to       = pop_lsb(attacks);
            Square    from     = to - attkDir;
            Piece     attacked = pos.piece_on(to);
            Piece     attacker = make_piece(c, PAWN);
            IndexType index    = make_index(perspective, attacker, from, to, attacked, ksq);
            active.push_back_if_lt(index, Dimensions);
        }
    };

    process_pawn_attacks(WHITE, NORTH_EAST);
    process_pawn_attacks(WHITE, NORTH_WEST);

    process_pawn_attacks(BLACK, SOUTH_WEST);
    process_pawn_attacks(BLACK, SOUTH_EAST);

    for (Color c : {WHITE, BLACK})
    {
        for (PieceType pt = KNIGHT; pt < KING; ++pt)
        {
            Piece    attacker = make_piece(c, pt);
            Bitboard bb       = pos.pieces(c, pt);
            Bitboard targets  = pt == KNIGHT || pt == QUEEN ? queenTargets : minorSliderTargets;
            while (bb)
            {
                Square   from    = pop_lsb(bb);
                Bitboard attacks = Attacks::attacks_bb(pt, from, occupied) & targets;
                while (attacks)
                {
                    Square    to       = pop_lsb(attacks);
                    Piece     attacked = pos.piece_on(to);
                    IndexType index    = make_index(perspective, attacker, from, to, attacked, ksq);
                    active.push_back_if_lt(index, Dimensions);
                }
            }
        }
    }
}

// Get a list of indices for recently changed features

void FullThreats::append_changed_indices(Color                   perspective,
                                         Square                  ksq,
                                         const DiffType&         diff,
                                         IndexList&              removed,
                                         IndexList&              added,
                                         const ThreatWeightType* prefetchBase,
                                         IndexType               prefetchStride) {
    const unsigned orient    = OrientTBL[ksq] ^ (56 * perspective);
    const unsigned pair_swap = 0x88 * perspective;
    const auto*    lut1_flat = &threat_luts.lut1[0][0];

    for (const auto& dirty : diff.list)
    {
        const u32      raw   = dirty.raw();
        const unsigned from  = u8(raw) ^ orient;
        const unsigned to    = u8(raw >> 8) ^ orient;
        const unsigned pair  = u8(raw >> 16);
        const auto&    plut2 = threat_luts.lut2[(pair >> 4) & 7];

        const IndexType index = lut1_flat[pair ^ pair_swap][from < to] + plut2[from][to];

        if (prefetchBase)
            prefetch<PrefetchRw::READ, PrefetchLoc::LOW>(reinterpret_cast<const void*>(
              reinterpret_cast<uintptr_t>(prefetchBase) + uintptr_t(index) * prefetchStride));

        if (raw >> 31)
            added.push_back_if_lt(index, Dimensions);
        else
            removed.push_back_if_lt(index, Dimensions);
    }
}

void FullThreats::append_changed_indices_both(Square                  white_ksq,
                                              Square                  black_ksq,
                                              const DiffType&         diff,
                                              IndexList&              white_removed,
                                              IndexList&              white_added,
                                              IndexList&              black_removed,
                                              IndexList&              black_added,
                                              const ThreatWeightType* prefetchBase,
                                              IndexType               prefetchStride) {
    const unsigned w_orient  = OrientTBL[white_ksq];
    const unsigned b_orient  = OrientTBL[black_ksq] ^ 56;
    const auto*    lut1_flat = &threat_luts.lut1[0][0];

    for (const auto& dirty : diff.list)
    {
        const u32      raw   = dirty.raw();
        const unsigned from  = u8(raw);
        const unsigned to    = u8(raw >> 8);
        const unsigned pair  = u8(raw >> 16);
        const auto&    plut2 = threat_luts.lut2[(pair >> 4) & 7];

        const unsigned  w_from      = from ^ w_orient;
        const unsigned  w_to        = to ^ w_orient;
        const IndexType white_index = lut1_flat[pair][w_from < w_to] + plut2[w_from][w_to];

        const unsigned  b_from      = from ^ b_orient;
        const unsigned  b_to        = to ^ b_orient;
        const IndexType black_index = lut1_flat[pair ^ 0x88][b_from < b_to] + plut2[b_from][b_to];

        if (prefetchBase)
        {
            prefetch<PrefetchRw::READ, PrefetchLoc::LOW>(reinterpret_cast<const void*>(
              reinterpret_cast<uintptr_t>(prefetchBase) + uintptr_t(white_index) * prefetchStride));
            prefetch<PrefetchRw::READ, PrefetchLoc::LOW>(reinterpret_cast<const void*>(
              reinterpret_cast<uintptr_t>(prefetchBase) + uintptr_t(black_index) * prefetchStride));
        }

        if (raw >> 31)
        {
            white_added.push_back_if_lt(white_index, Dimensions);
            black_added.push_back_if_lt(black_index, Dimensions);
        }
        else
        {
            white_removed.push_back_if_lt(white_index, Dimensions);
            black_removed.push_back_if_lt(black_index, Dimensions);
        }
    }
}


namespace {

// Blocks of four rows, seen by White: 4 * threat + 2 * ((attacker on the east side) ^ (odd threat)) + (black attacker); for Black, ^ 1.
// The two tables hold four times this number, in two parts; bit 1 of the sum is set when there is nothing to count.
struct Tables {
    alignas(64) std::array<u32, PIECE_NB * PIECE_NB> pieces{};                     // [attacked][attacker]
    alignas(64) std::array<u16, PIECE_TYPE_NB * SQUARE_NB * SQUARE_NB> cases{};    // [attacker type][from][to], seen by its own side
    u16 avant[PIECE_TYPE_NB][SQUARE_NB]{};                                        // threats of the squares on files a to d before this one
};

const Tables tables = [] {
    Tables t{};
    for (PieceType pt : {PAWN, KNIGHT, BISHOP, ROOK, QUEEN})
    {
        int n = 0;
        for (Square s = SQ_A1; s <= SQ_H8; ++s)
        {
            t.avant[pt][s] = u16(n);
            if (file_of(s) < FILE_E && (pt != PAWN || (s >= SQ_A2 && s <= SQ_H7)))
                n += constexpr_popcount(Attacks::attacks_bb(pt, s, WHITE));
        }
        for (int f = 0; f < 64; ++f)
        {
            const int   m = (f & 7) >= 4;
            const auto& l = threat_luts.lut2[pt][f ^ (7 * m)];
            for (int a = 0; a < 64; ++a)
            {
                const int k = t.avant[pt][f ^ (7 * m)] + int(l[a ^ (7 * m)]) - int(l[0]);
                t.cases[(pt * 64 + f) * 64 + a] = u16(4 * (4 * k + 2 * (m ^ (k & 1))) + (f < a));
            }
        }
    }
    for (Piece x : AllPieces)
        for (Piece y : AllPieces)
        {
            const int   c        = 8 * color_of(x);
            const auto& l        = threat_luts.lut1[x ^ c][y ^ c];
            const bool  mutuelle = l[0] != l[1], ennemie = color_of(x) != color_of(y);
            const bool  rien     = l[0] == FullThreats::Dimensions || (mutuelle && ennemie && c);
            t.pieces[y * PIECE_NB + x] = rien ? 2 : 4 * (2 * l[0] + (c != 0)) + (mutuelle && !ennemie);
        }
    return t;
}();

// Bits of a threat, lowest first: 6 to, 6 from, 4 attacker, 4 attacked.
sf_always_inline u32 numero(u32 x) {
    return tables.cases[(x ^ ((x >> 15 & 1) * (56 << 6 | 56))) & 0x7fff] + tables.pieces[u8(x >> 12)];
}
sf_always_inline u32 miroir(Square ksq) { return OrientTBL[ksq] * (1 << 6 | 1); }

}  // namespace

// For each row, the relation of the network file that it holds.
std::vector<u16> FullThreats::relations() {
    std::vector<u16> v(Dimensions, u16(0xFFFF));
    for (Piece x : AllPieces)
        for (Piece y : AllPieces)
        {
            const PieceType pt = type_of(x);
            if (map[pt - 1][type_of(y) - 1] < 0)
                continue;
            const int c = 8 * color_of(x), o = 56 * color_of(x);
            for (Square f = pt == PAWN ? SQ_A2 : SQ_A1; f <= (pt == PAWN ? SQ_H7 : SQ_H8); ++f)
                for (Bitboard b = Attacks::attacks_bb(pt, f, color_of(x)); b;)
                {
                    const Square a = pop_lsb(b);
                    const u32    n = (tables.cases[(pt * 64 + (int(f) ^ o)) * 64 + (int(a) ^ o)] & ~3u)
                                + 4 * (2 * threat_luts.lut1[x ^ c][y ^ c][0] + (c != 0));
                    IndexType r = make_index(WHITE, x, f, a, y, SQ_H1);
                    if (r >= Dimensions)
                        r = make_index(WHITE, y, a, f, x, SQ_H1);
                    v[n / 4] = u16(r);
                }
        }
    return v;
}

void FullThreats::rangees_actives(Color camp, const Position& pos, const ThreatWeightType* poids, Rangees& l) {
    const u32      m    = miroir(pos.square<KING>(camp));
    const Bitboard occ  = pos.pieces();
    const i8**     plus = l.plus;
    const auto     une  = [&](Square f, Square a) {
        const u32 n = numero((u32(pos.piece_on(a)) << 16 | u32(pos.piece_on(f)) << 12 | u32(f) << 6 | u32(a)) ^ m);
        *plus = Rangees::de(poids, n / 4 ^ u32(camp));
        plus += ~n >> 1 & 1;
    };
    const auto pions = [&](Color c, Direction d) {
        for (Bitboard b = shift(pos.pieces(c, PAWN), d) & pos.pieces(KNIGHT, ROOK); b;)
        {
            const Square a = pop_lsb(b);
            une(a - d, a);
        }
    };
    pions(WHITE, NORTH_EAST);
    pions(WHITE, NORTH_WEST);
    pions(BLACK, SOUTH_WEST);
    pions(BLACK, SOUTH_EAST);
    const Bitboard cibles = pos.pieces(PAWN, KNIGHT, BISHOP, ROOK);
    for (PieceType pt : {KNIGHT, BISHOP, ROOK, QUEEN})
    {
        const Bitboard c = cibles | (pt == KNIGHT || pt == QUEEN ? pos.pieces(QUEEN) : 0);
        for (Bitboard q = pos.pieces(pt); q;)
        {
            const Square f = pop_lsb(q);
            for (Bitboard b = Attacks::attacks_bb(pt, f, occ) & c; b;)
                une(f, pop_lsb(b));
        }
    }
    l.plus = plus;
}

// Changes of two moves where the second one takes, on square "ou", the piece the first one put there. Its threats and those against it cancel out: they are not written.
void FullThreats::rangees_deux(Color camp, Square ksq, const DiffType& un, const DiffType& deux, Piece prise, Square ou, const ThreatWeightType* poids, Rangees& l) {
    const u32  m = miroir(ksq), attaquant = u32(prise) << 12 | u32(ou) << 6, attaquee = u32(prise) << 16 | u32(ou);
    const i8** moins = l.moins;
    const i8** plus  = l.plus;
    const i8*  avant = poids;
    for (const DiffType* q : {&un, &deux})
        for (const auto& d : q->list)
        {
            const u32   y = d.raw(), x = y ^ m;
            const usize garde = usize((y & 0xFFC0) != attaquant) & usize((y & 0xF003F) != attaquee);
            const u32   n = numero(x);
            const i8*   p = Rangees::de(poids, n / 4 ^ u32(camp));
            const usize ajout = x >> 31, compte = ~n >> 1 & garde;
            avant = compte ? p : avant;
            RANGEES_AVANCE(avant)
            moins[-1] = p;
            *plus     = p;
            plus += compte & ajout;
            moins -= compte & ~ajout;
        }
    l.moins = moins;
    l.plus  = plus;
}

void FullThreats::rangees_changees(Color camp, Square ksq, const DiffType& diff, const ThreatWeightType* poids, Rangees& l, bool inverse) {
    const u32  m     = miroir(ksq) | u32(inverse) << 31;
    const i8** moins = l.moins;
    const i8** plus  = l.plus;
    for (const auto& d : diff.list)
    {
        const u32   x = d.raw() ^ m;
        const u32   n = numero(x);
        const i8*   p = Rangees::de(poids, n / 4 ^ u32(camp));
        const usize ajout = x >> 31, compte = ~n >> 1 & 1;
        RANGEES_AVANCE(p)
        moins[-1] = p;
        *plus     = p;
        plus += compte & ajout;
        moins -= compte & ~ajout;
    }
    l.moins = moins;
    l.plus  = plus;
}

}  // namespace Stockfish::Eval::NNUE::Features
