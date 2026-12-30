/*
  Neurone, a UCI chess engine derived from Stockfish.
  Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)

  Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.
*/

// Bridge between the Rust search and Stockfish's NNUE evaluation.
#include <mutex>
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdlib>
#include <cstdio>
#include <cwchar>
#include <cstring>
#include <memory>
#include <filesystem>
#define WIN32_LEAN_AND_MEAN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <type_traits>
#include "nnue/network.h"
#include "nnue/nnue_misc.h"
#include "nnue/nnue_accumulator.h"
#include "attacks.h"
#include "position.h"

namespace Stockfish {
using namespace Attacks;
using namespace Eval::NNUE;

// From here to hash_bytes: copied unchanged from Stockfish (position.cpp and misc.cpp).
inline void add_dirty_threat(DirtyThreats* const dts,
                             bool                putPiece,
                             Piece               pc,
                             Piece               threatened,
                             Square              s,
                             Square              threatenedSq) {
    dts->list.push_back({pc, threatened, s, threatenedSq, putPiece});
}

#ifdef USE_AVX512ICL
// Given a DirtyThreat template and bit offsets to insert the piece type and square, write the threats
// present at the given bitboard.
template<int SqShift, int PcShift>
void write_multiple_dirties(const Position& p,
                            Bitboard        mask,
                            DirtyThreat     dt_template,
                            DirtyThreats*   dts) {
    static_assert(sizeof(DirtyThreat) == 4);

    const __m512i board    = _mm512_loadu_si512(p.piece_array().data());
    const int     dt_count = popcount(mask);
    assert(dt_count <= 16);

    const __m512i template_v = _mm512_set1_epi32(dt_template.raw());
    auto*         write      = dts->list.make_space(dt_count);

    // Extract the list of squares and upconvert to 32 bits. There are never more than 16
    // incoming threats so this is sufficient.
    __m512i threat_squares = _mm512_maskz_compress_epi8(mask, AllSquares);
    threat_squares         = _mm512_cvtepi8_epi32(_mm512_castsi512_si128(threat_squares));

    __m512i threat_pieces =
      _mm512_maskz_permutexvar_epi8(0x1111111111111111ULL, threat_squares, board);

    // Shift the piece and square into place
    threat_squares = _mm512_slli_epi32(threat_squares, SqShift);
    threat_pieces  = _mm512_slli_epi32(threat_pieces, PcShift);

    const __m512i dirties =
      _mm512_ternarylogic_epi32(template_v, threat_squares, threat_pieces, 254 /* A | B | C */);
    _mm512_storeu_si512(write, dirties);
}
#endif

constexpr bool can_slider_threat(Piece pc, Piece slider) {
    return type_of(pc) != QUEEN || type_of(slider) == QUEEN;
}

template<bool ComputeRay>
void Position::update_piece_threats(Piece               pc,
                                    bool                putPiece,
                                    Square              s,
                                    DirtyThreats* const dts,
                                    // Silence spurious warning on GCC 10
                                    [[maybe_unused]] Bitboard noRaysContaining) const {
    const Bitboard occupied         = pieces();
    const auto [bAttacks, rAttacks] = both_attacks_bb(s, occupied);
    const Bitboard  sliderAttacks   = bAttacks | rAttacks;
    const Bitboard  occupiedNoK     = occupied ^ pieces(KING);
    const PieceType pt              = type_of(pc);
    const Bitboard  sliders = (pieces(BISHOP, QUEEN) & bAttacks) | (pieces(ROOK, QUEEN) & rAttacks);

    auto process_sliders = [&](bool addDirectAttacks) {
        Bitboard b = sliders;
        while (b)
        {
            Square sliderSq = pop_lsb(b);
            Piece  slider   = piece_on(sliderSq);

            const Bitboard ray        = ray_pass_bb(sliderSq, s);
            const Bitboard discovered = ray & sliderAttacks & occupiedNoK;

            assert(!more_than_one(discovered));
            if (discovered && (ray & noRaysContaining) != noRaysContaining)
            {
                const Square threatenedSq = lsb(discovered);
                const Piece  threatenedPc = piece_on(threatenedSq);
                if (can_slider_threat(threatenedPc, slider))
                    add_dirty_threat(dts, !putPiece, slider, threatenedPc, sliderSq, threatenedSq);
            }

            if (addDirectAttacks && can_slider_threat(pc, slider))
                add_dirty_threat(dts, putPiece, slider, pc, sliderSq, s);
        }
    };

    // Kings emit no direct threats
    if (pt == KING)
    {
        if constexpr (ComputeRay)
            process_sliders(false);
        return;
    }

    const Bitboard threatTargets = pt == PAWN                 ? pieces(KNIGHT, ROOK)
                                 : pt == BISHOP || pt == ROOK ? pieces(PAWN, KNIGHT, BISHOP, ROOK)
                                                              : occupiedNoK;
    Bitboard       threatened    = (pt == BISHOP  ? bAttacks
                                    : pt == ROOK  ? rAttacks
                                    : pt == QUEEN ? sliderAttacks
                                                  : attacks_bb(pt, s, color_of(pc)))
                        & threatTargets;
    Bitboard incomingThreats = attacks_bb(KNIGHT, s) & pieces(KNIGHT);

    if (pt == KNIGHT || pt == ROOK)
        incomingThreats |= (attacks_bb(PAWN, s, WHITE) & pieces(BLACK, PAWN))
                         | (attacks_bb(PAWN, s, BLACK) & pieces(WHITE, PAWN));

#ifdef USE_AVX512ICL
    write_multiple_dirties<DirtyThreat::ThreatenedSqOffset, DirtyThreat::ThreatenedPcOffset>(
      *this, threatened, {pc, NO_PIECE, s, Square(0), putPiece}, dts);

    const Bitboard directSliders = pt == QUEEN ? sliders & pieces(QUEEN) : sliders;
    write_multiple_dirties<DirtyThreat::PcSqOffset, DirtyThreat::PcOffset>(
      *this, directSliders | incomingThreats, {NO_PIECE, pc, Square(0), s, putPiece}, dts);

    // For ICL, direct threats were written above
    if constexpr (ComputeRay)
        process_sliders(false);
#else
    while (threatened)
    {
        Square threatenedSq = pop_lsb(threatened);
        Piece  threatenedPc = piece_on(threatenedSq);
        assert(threatenedSq != s);
        assert(threatenedPc != NO_PIECE);

        add_dirty_threat(dts, putPiece, pc, threatenedPc, s, threatenedSq);
    }

    if constexpr (ComputeRay)
        process_sliders(true);
    else
        incomingThreats |= pt == QUEEN ? sliders & pieces(QUEEN) : sliders;

    while (incomingThreats)
    {
        Square srcSq = pop_lsb(incomingThreats);
        Piece  srcPc = piece_on(srcSq);
        assert(srcSq != s);
        assert(srcPc != NO_PIECE);

        add_dirty_threat(dts, putPiece, srcPc, pc, srcSq, s);
    }
#endif
}


std::ostream& operator<<(std::ostream& os, SyncCout sc) {

    static std::mutex m;

    if (sc == IO_LOCK)
        m.lock();

    if (sc == IO_UNLOCK)
        m.unlock();

    return os;
}

u64 hash_bytes(const char* data, usize size) {
    const u64 m = 0xc6a4a7935bd1e995ull;
    const int r = 47;

    u64 h = size * m;

    const char* end = data + (size & ~(usize) 7);

    for (const char* p = data; p != end; p += 8)
    {
        u64 k;
        std::memcpy(&k, p, sizeof(k));

        k *= m;
        k ^= k >> r;
        k *= m;

        h ^= k;
        h *= m;
    }

    if (size & 7)
    {
        u64 k = 0;
        for (int i = (size & 7) - 1; i >= 0; i--)
            k = (k << 8) | u8(end[i]);

        h ^= k;
        h *= m;
    }

    h ^= h >> r;
    h *= m;
    h ^= h >> r;

    return h;
}


namespace {
std::unique_ptr<Network> prive;
const Network* model = nullptr;
static_assert(std::is_trivially_copyable_v<Network> && std::is_trivially_destructible_v<Network>);
// One copy of the network in memory for all running engines, compared byte for byte before use. nullptr: keep a private copy.
const Network* partage(const Network& n) {
    const std::size_t taille = sizeof(Network);
    const auto* o = reinterpret_cast<const unsigned char*>(&n);
    unsigned long long h = 1469598103934665603ull;
    for (std::size_t i = 0; i + 8 <= taille; i += 8) { unsigned long long v; std::memcpy(&v, o + i, 8); h = (h ^ v) * 1099511628211ull; h ^= h >> 29; }
    wchar_t nom[96], verrou[96];
    swprintf_s(nom, L"Local\\neurone_reseau_%016llx_%zu", h, taille);
    swprintf_s(verrou, L"Local\\neurone_verrou_%016llx_%zu", h, taille);
    HANDLE m = CreateMutexW(nullptr, FALSE, verrou);
    if (!m) return nullptr;
    const DWORD w = WaitForSingleObject(m, 20000);
    if (w != WAIT_OBJECT_0) { if (w == WAIT_ABANDONED) ReleaseMutex(m); CloseHandle(m); return nullptr; }
    const Network* r = nullptr;
    HANDLE f = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, DWORD(taille >> 32), DWORD(taille), nom);
    const bool neuf = f && GetLastError() != ERROR_ALREADY_EXISTS;
    if (f && neuf) {
        if (void* e = MapViewOfFile(f, FILE_MAP_WRITE, 0, 0, taille)) { std::memcpy(e, &n, taille); UnmapViewOfFile(e); }
    }
    if (f) {
        const void* l = MapViewOfFile(f, FILE_MAP_READ, 0, 0, taille);
        if (l && std::memcmp(l, &n, taille) == 0) { r = static_cast<const Network*>(l); }  // mapping and view kept until the program ends
        else { if (l) UnmapViewOfFile(l); CloseHandle(f); }
    }
    ReleaseMutex(m); CloseHandle(m);
    return r;
}
struct Local {
    std::array<Position, 135> boards{};
    std::array<bool,135> moved{};
    AccumulatorStack stack;
    AccumulatorCaches cache;
    unsigned depth=0;
    Local() : cache(*model) {}

    void rewind(unsigned p) {
        if (p>depth || p>=134) std::abort();
        while(depth>p) if(moved[depth--]) stack.pop();
    }
};
thread_local std::unique_ptr<Local> state;

Piece convert(unsigned char pc) {
    return pc==12 ? NO_PIECE : make_piece(Color(pc/6), PieceType(pc%6+1));
}
void root(Position& dst,const unsigned char* sq,unsigned stm) {
    dst.board.fill(NO_PIECE);
    dst.byTypeBB.fill(0);
    dst.byColorBB.fill(0);
    std::fill_n(dst.pieceCount,PIECE_NB,0);
    dst.sideToMove=Color(stm);
    for(int i=0;i<64;++i)
        if(sq[i]!=12) dst.put_piece(convert(sq[i]),Square(i));
}
void duplicate(Position& next,const Position& src) {
    next.board=src.board;
    next.byTypeBB=src.byTypeBB;
    next.byColorBB=src.byColorBB;
    std::memcpy(next.pieceCount,src.pieceCount,sizeof(next.pieceCount));
    next.sideToMove=~src.sideToMove;
}
}

extern "C" int ne_network(const wchar_t* filename) {
    try {

        auto n=std::make_unique<Network>();
        EvalFile file{};
        n->load_external({},std::filesystem::path(filename),file);
        if (!file.current) return -1;
        if (const Network* p = partage(*n)) { model = p; prive.reset(); }
        else { prive = std::move(n); model = prive.get(); }
        return 1;
    } catch(...) { return -2; }
}

extern "C" void ne_root(const unsigned char* sq,unsigned stm) {
    if (!model) std::abort();
    if (!state) state=std::make_unique<Local>();
    state->depth=0;
    state->stack.reset();
    root(state->boards[0],sq,stm);
}

extern "C" void ne_push(unsigned p,unsigned m) {
    Local& a=*state;
    a.rewind(p);
    Position& b=a.boards[p+1];
    duplicate(b,a.boards[p]);
    a.depth=p+1;
    a.moved[p+1]=m!=0;
    if (!m) return;
    auto& x=a.stack.push(a.boards[p]);
    auto& d=x.dirtyPiece;
    auto* thr=&x.dirtyThreats;
    auto& pairs=x.dirtyPawnPairs;
    for(Color c:{WHITE,BLACK}) pairs.before[c]=b.pieces(c,PAWN);

    const Square from=Square(m&63),to=Square((m>>6)&63);
    const unsigned flag=m>>12;
    const Piece pc=b.piece_on(from);
    const Color us=color_of(pc);
    d.pc=pc;d.from=from;d.to=to;
    d.add_sq=d.remove_sq=SQ_NONE;
    d.add_pc=d.remove_pc=NO_PIECE;
    if (flag==2 || flag==3) {
        const Square rf=Square(int(from)+(flag==2 ? 3 : -4));
        const Square rt=Square(int(from)+(flag==2 ? 1 : -1));
        d.add_pc=d.remove_pc=b.piece_on(rf);
        d.remove_sq=rf; d.add_sq=rt;
        b.move_piece(from,to,thr);
        b.move_piece(rf,rt,thr);
    } else {
        const bool ep=(flag==5);
        const Square captured=ep ? Square(int(to)^(8)) : to;
        const Piece old=b.piece_on(captured);
        if (old!=NO_PIECE) {
            d.remove_pc=old; d.remove_sq=captured;
            if (ep) b.remove_piece(captured,thr);
        }
        const Piece replacement=flag>=8 ? make_piece(us,PieceType((flag&3)+2)) : pc;
        if (flag>=8) {d.to=SQ_NONE;d.add_sq=to;d.add_pc=replacement;}
        if (old!=NO_PIECE && !ep) {
            b.remove_piece(from,thr);
            b.swap_piece(to,replacement,thr);
        } else if(flag>=8) {
            b.remove_piece(from,thr);b.put_piece(replacement,to,thr);
        } else b.move_piece(from,to,thr);
    }
    for(Color c:{WHITE,BLACK}) pairs.after[c]=b.pieces(c,PAWN);
}

int raw(const Position& pos, AccumulatorStack& stack, AccumulatorCaches& cache) {
    return int(model->evaluate(pos,stack,cache));
}
extern "C" int ne_eval(unsigned p) {
    Local& a=*state;
    a.rewind(p);
    return raw(a.boards[p],a.stack,a.cache);
}
}
