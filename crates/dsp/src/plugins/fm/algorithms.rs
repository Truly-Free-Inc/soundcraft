//! The 32 operator routings. Operators are numbered 1..6; a modulator always has a higher number
//! than the operator it modulates, so a voice computes operator 6 first and operator 1 last.
//! Carriers (operators heard directly) modulate nothing. One operator per routing feeds back into
//! itself, by the Feedback amount.

/// One routing: who modulates whom, who is heard, and which operator feeds back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Algorithm {
    /// Bit j of `mods[i]` set: operator j+1 modulates operator i+1.
    pub(crate) mods: [u8; 6],
    /// Bit i set: operator i+1 is a carrier.
    pub(crate) carriers: u8,
    /// 0-based index of the operator with self-feedback.
    pub(crate) feedback: usize,
}

const fn alg(edges: &[(u8, u8)], carriers: &[u8], feedback: u8) -> Algorithm {
    let mut mods = [0u8; 6];
    let mut i = 0;
    while i < edges.len() {
        let (from, to) = edges[i];
        mods[to as usize - 1] |= 1 << (from - 1);
        i += 1;
    }
    let mut c = 0u8;
    let mut i = 0;
    while i < carriers.len() {
        c |= 1 << (carriers[i] - 1);
        i += 1;
    }
    Algorithm { mods, carriers: c, feedback: feedback as usize - 1 }
}

const STACK_2_1_AND_6_TO_3: &[(u8, u8)] = &[(2, 1), (4, 3), (5, 4), (6, 5)];
const TWO_STACKS_OF_3: &[(u8, u8)] = &[(2, 1), (3, 2), (5, 4), (6, 5)];
const THREE_PAIRS: &[(u8, u8)] = &[(2, 1), (4, 3), (6, 5)];
const PAIR_AND_Y: &[(u8, u8)] = &[(2, 1), (4, 3), (5, 3), (6, 5)];
const STACK_3_AND_TWO_INTO_4: &[(u8, u8)] = &[(2, 1), (3, 2), (5, 4), (6, 4)];
const PAIR_AND_THREE_INTO_3: &[(u8, u8)] = &[(2, 1), (4, 3), (5, 3), (6, 3)];
const PAIR_AND_TWO_INTO_4_INTO_3: &[(u8, u8)] = &[(2, 1), (4, 3), (5, 4), (6, 4)];
const THREE_BRANCHES_INTO_1: &[(u8, u8)] = &[(2, 1), (3, 1), (5, 1), (4, 3), (6, 5)];
const THREE_SPLIT_AND_TWO_INTO_4: &[(u8, u8)] = &[(3, 1), (3, 2), (5, 4), (6, 4)];
const PAIR_AND_THREE_INTO_4: &[(u8, u8)] = &[(3, 2), (5, 4), (6, 4)];

pub(crate) static ALGORITHMS: [Algorithm; 32] = [
    alg(STACK_2_1_AND_6_TO_3, &[1, 3], 6),
    alg(STACK_2_1_AND_6_TO_3, &[1, 3], 2),
    alg(TWO_STACKS_OF_3, &[1, 4], 6),
    alg(TWO_STACKS_OF_3, &[1, 4], 4),
    alg(THREE_PAIRS, &[1, 3, 5], 6),
    alg(THREE_PAIRS, &[1, 3, 5], 5),
    alg(PAIR_AND_Y, &[1, 3], 6),
    alg(PAIR_AND_Y, &[1, 3], 4),
    alg(PAIR_AND_Y, &[1, 3], 2),
    alg(STACK_3_AND_TWO_INTO_4, &[1, 4], 3),
    alg(STACK_3_AND_TWO_INTO_4, &[1, 4], 6),
    alg(PAIR_AND_THREE_INTO_3, &[1, 3], 2),
    alg(PAIR_AND_THREE_INTO_3, &[1, 3], 6),
    alg(PAIR_AND_TWO_INTO_4_INTO_3, &[1, 3], 6),
    alg(PAIR_AND_TWO_INTO_4_INTO_3, &[1, 3], 2),
    alg(THREE_BRANCHES_INTO_1, &[1], 6),
    alg(THREE_BRANCHES_INTO_1, &[1], 2),
    alg(&[(2, 1), (3, 1), (4, 1), (5, 4), (6, 5)], &[1], 3),
    alg(&[(2, 1), (3, 2), (6, 4), (6, 5)], &[1, 4, 5], 6),
    alg(THREE_SPLIT_AND_TWO_INTO_4, &[1, 2, 4], 3),
    alg(&[(3, 1), (3, 2), (6, 4), (6, 5)], &[1, 2, 4, 5], 3),
    alg(&[(2, 1), (6, 3), (6, 4), (6, 5)], &[1, 3, 4, 5], 6),
    alg(&[(3, 2), (6, 4), (6, 5)], &[1, 2, 4, 5], 6),
    alg(&[(6, 3), (6, 4), (6, 5)], &[1, 2, 3, 4, 5], 6),
    alg(&[(6, 4), (6, 5)], &[1, 2, 3, 4, 5], 6),
    alg(PAIR_AND_THREE_INTO_4, &[1, 2, 4], 6),
    alg(PAIR_AND_THREE_INTO_4, &[1, 2, 4], 3),
    alg(&[(2, 1), (4, 3), (5, 4)], &[1, 3, 6], 5),
    alg(&[(4, 3), (6, 5)], &[1, 2, 3, 5], 6),
    alg(&[(4, 3), (5, 4)], &[1, 2, 3, 6], 5),
    alg(&[(6, 5)], &[1, 2, 3, 4, 5], 6),
    alg(&[], &[1, 2, 3, 4, 5, 6], 6),
];

pub(crate) const ALGORITHM_LABELS: &[&str] = &[
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15", "16", "17", "18", "19", "20", "21", "22", "23", "24", "25",
    "26", "27", "28", "29", "30", "31", "32",
];

/// Number of routings; the `algorithm` parameter is a 0-based index into them.
pub const ALGORITHM_COUNT: usize = 32;

fn ops_in(mask: u8) -> impl Iterator<Item = usize> {
    (0..6).filter(move |i| mask & (1 << i) != 0).map(|i| i + 1)
}

fn join(ops: impl Iterator<Item = usize>, sep: &str) -> String {
    ops.map(|o| o.to_string()).collect::<Vec<_>>().join(sep)
}

/// A one-line text diagram of routing `number` (1-based), e.g. `out 1+3; 2>1; 4>3; 5>4; 6>5;
/// fb 6`: `a+b>c` means operators a and b modulate c; `out` lists the carriers; `fb` names the
/// operator that feeds back into itself. `None` for a number outside 1..=32.
pub fn algorithm_diagram(number: usize) -> Option<String> {
    let a = ALGORITHMS.get(number.checked_sub(1)?)?;
    let mut parts = vec![format!("out {}", join(ops_in(a.carriers), "+"))];
    for (i, m) in a.mods.iter().enumerate().filter(|(_, m)| **m != 0) {
        parts.push(format!("{}>{}", join(ops_in(*m), "+"), i + 1));
    }
    parts.push(format!("fb {}", a.feedback + 1));
    Some(parts.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_routing_is_a_forest_feeding_its_carriers() {
        assert_eq!(ALGORITHMS.len(), ALGORITHM_COUNT);
        assert_eq!(ALGORITHM_LABELS.len(), ALGORITHM_COUNT);
        for (n, a) in ALGORITHMS.iter().enumerate() {
            assert_ne!(a.carriers, 0, "algorithm {} has no carrier", n + 1);
            assert!(a.feedback < 6);
            for op in 0..6 {
                let modulates = a.mods.iter().any(|m| m & (1 << op) != 0);
                let carrier = a.carriers & (1 << op) != 0;
                assert!(modulates != carrier, "algorithm {}: operator {} must either be heard or modulate", n + 1, op + 1);
                // Only higher-numbered operators modulate, so evaluating 6..1 never reads ahead.
                assert_eq!(a.mods[op] & ((1u8 << (op + 1)) - 1), 0, "algorithm {}: operator {}", n + 1, op + 1);
            }
        }
        let distinct: std::collections::HashSet<_> = ALGORITHMS.iter().map(|a| (a.mods, a.carriers, a.feedback)).collect();
        assert_eq!(distinct.len(), ALGORITHM_COUNT, "no two routings are the same");
    }

    #[test]
    fn diagrams_describe_the_table() {
        assert_eq!(algorithm_diagram(1).as_deref(), Some("out 1+3; 2>1; 4>3; 5>4; 6>5; fb 6"));
        assert_eq!(algorithm_diagram(32).as_deref(), Some("out 1+2+3+4+5+6; fb 6"));
        assert!(algorithm_diagram(0).is_none() && algorithm_diagram(33).is_none());
    }
}
