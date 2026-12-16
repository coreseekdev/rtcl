//! UAX #29 grapheme cluster segmentation — a verbatim port of tcl 9.1's
//! vendored utf8proc engine (`utf8proc.c` `grapheme_break_simple` /
//! `grapheme_break_extended`, consumed by `tclGrapheme.c`'s walkers).
//!
//! The state machine carries `(boundclass | icb << 8)`; `0` seeds from the
//! first pair exactly as the C does (START-class codepoints don't exist in
//! the property table, so a legitimately-zero state never follows the first
//! pair).

use crate::grapheme_tables::{bc, class_of, icb};

/// (boundclass, icb, is_mark) per codepoint.
#[inline]
pub fn classes(cp: u32) -> (u8, u8, bool) {
    let c = class_of(cp);
    (c & 0x1F, (c >> 5) & 0x3, c & 0x80 != 0)
}

/// GB1-GB999 (utf8proc.c:261-289), verbatim.
fn grapheme_break_simple(lbc: u8, tbc: u8) -> bool {
    if lbc == bc::START {
        true // GB1
    } else if lbc == bc::CR && tbc == bc::LF {
        false // GB3
    } else if lbc >= bc::CR && lbc <= bc::CONTROL {
        true // GB4
    } else if tbc >= bc::CR && tbc <= bc::CONTROL {
        true // GB5
    } else if lbc == bc::L && (tbc == bc::L || tbc == bc::V || tbc == bc::LV || tbc == bc::LVT) {
        false // GB6
    } else if (lbc == bc::LV || lbc == bc::V) && (tbc == bc::V || tbc == bc::T) {
        false // GB7
    } else if (lbc == bc::LVT || lbc == bc::T) && tbc == bc::T {
        false // GB8
    } else if tbc == bc::EXTEND || tbc == bc::ZWJ || tbc == bc::SPACINGMARK || lbc == bc::PREPEND {
        false // GB9 / GB9a / GB9b
    } else if lbc == bc::E_ZWG && tbc == bc::EXTENDED_PICTOGRAPHIC {
        false // GB11 (with the E_ZWG state folded below)
    } else {
        !(lbc == bc::REGIONAL_INDICATOR && tbc == bc::REGIONAL_INDICATOR) // GB12/13, GB999
    }
}

/// `grapheme_break_extended` (utf8proc.c:291-343), verbatim — GB9c InCB
/// bookkeeping, GB12/13 RI pairing, GB11 emoji+ZWJ state fold. `state`
/// carries `(boundclass | icb << 8)`; `0` seeds from the first pair.
pub fn grapheme_break_state(state: &mut u16, lbc: u8, licb: u8, tbc: u8, ticb: u8) -> bool {
    let (mut state_bc, mut state_icb) = if *state == 0 {
        (
            (lbc) as u16,
            if licb == icb::LINKER {
                icb::LINKER as u16
            } else {
                icb::NONE as u16
            },
        )
    } else {
        (*state & 0xff, *state >> 8)
    };

    let break_permitted = grapheme_break_simple(state_bc as u8, tbc)
        && !(state_icb == icb::LINKER as u16 && ticb == icb::CONSONANT); // GB9c

    // GB9c: InCB=Linker state persists through InCB=Extend followers.
    if ticb == icb::LINKER {
        state_icb = icb::LINKER as u16;
    } else if !(ticb == icb::EXTEND && state_icb == icb::LINKER as u16) {
        state_icb = icb::NONE as u16;
    }

    // GB12/13: after two RIs force a break (fold the second RI to OTHER).
    if state_bc == tbc as u16 && tbc == bc::REGIONAL_INDICATOR {
        state_bc = bc::OTHER as u16;
    } else if state_bc == bc::EXTENDED_PICTOGRAPHIC as u16 {
        if tbc == bc::EXTEND {
            state_bc = bc::EXTENDED_PICTOGRAPHIC as u16; // fold EXTEND into emoji
        } else if tbc == bc::ZWJ {
            state_bc = bc::E_ZWG as u16; // record emoji+ZWJ combo
        } else {
            state_bc = tbc as u16;
        }
    } else {
        state_bc = tbc as u16;
    }

    *state = state_bc | (state_icb << 8);
    break_permitted
}

/// `GraphemeNext` (tclGrapheme.c:206-222): length in chars of the cluster
/// starting at `start` (`chars` sliced from it).
pub fn cluster_len_at(chars: &[char], start: usize) -> usize {
    debug_assert!(start < chars.len());
    let mut state: u16 = 0;
    let mut i = start + 1;
    while i < chars.len() {
        let (lbc, licb, _) = classes(chars[i - 1] as u32);
        let (tbc, ticb, _) = classes(chars[i] as u32);
        if grapheme_break_state(&mut state, lbc, licb, tbc, ticb) {
            break;
        }
        i += 1;
    }
    i - start
}

/// Cluster start char-indices (`[0, ...]`) — `GraphemeLength`'s walk.
pub fn cluster_starts(chars: &[char]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        starts.push(i);
        i += cluster_len_at(chars, i);
    }
    starts
}

/// `IsPossibleContinuation` (tclGrapheme.c:127-148): postcore / hangul
/// pieces.
fn is_possible_continuation(cp: u32) -> bool {
    let (b, _, _) = classes(cp);
    matches!(
        b,
        bc::EXTEND | bc::SPACINGMARK | bc::ZWJ | bc::L | bc::V | bc::T | bc::LV | bc::LVT
    )
}

/// `IsPossiblePrefix` (tclGrapheme.c:168-190): precore — PREPEND / ZWJ /
/// RI / Mn / Mc / Me.
fn is_possible_prefix(cp: u32) -> bool {
    let (b, _, is_mark) = classes(cp);
    b == bc::PREPEND || b == bc::ZWJ || b == bc::REGIONAL_INDICATOR || is_mark
}

/// `GraphemePrev` (tclGrapheme.c:234-281): the last cluster strictly before
/// char index `end` — backscan to a safe point (`\r\n` pairs, postcore
/// continuations, prefix cores) then forward re-scan, because the backward
/// heuristic may overshoot.
pub fn prev_cluster_start(chars: &[char], end: usize) -> usize {
    debug_assert!(end > 0 && end <= chars.len());
    let mut i = end - 1;
    while i > 0
        && ((chars[i] == '\n' && chars[i - 1] == '\r')
            || is_possible_continuation(chars[i] as u32)
            || is_possible_prefix(chars[i - 1] as u32))
    {
        i -= 1;
    }
    // Forward re-scan from the safe point.
    let mut gr = i;
    while gr < end {
        let next = gr + cluster_len_at(chars, gr);
        if next >= end {
            break;
        }
        gr = next;
    }
    gr
}
