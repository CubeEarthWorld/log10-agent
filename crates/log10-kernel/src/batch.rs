//! Splits one response's calls into concurrent batches by declared access (§3.6).

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Exclusive,
    Spawn,
}

/// The access of a call to the built-in cell tools. Unknown tools are `Exclusive` (the safe barrier).
pub fn access(name: &str) -> Access {
    match name {
        "read" | "grep" | "glob" => Access::Read,
        "edit" | "write" => Access::Write,
        _ => Access::Exclusive,
    }
}

/// Consecutive Read/Spawn calls form one batch; each Write/Exclusive is its own barrier.
pub fn plan(calls: &[Access]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, a) in calls.iter().enumerate() {
        if matches!(a, Access::Write | Access::Exclusive) {
            if start < i {
                out.push(start..i);
            }
            out.push(i..i + 1);
            start = i + 1;
        }
    }
    if start < calls.len() {
        out.push(start..calls.len());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn arb_access() -> impl Strategy<Value = Access> {
        prop_oneof![
            Just(Access::Read),
            Just(Access::Write),
            Just(Access::Exclusive),
            Just(Access::Spawn)
        ]
    }

    #[test]
    fn access_maps_tools() {
        assert_eq!(access("grep"), Access::Read);
        assert_eq!(access("edit"), Access::Write);
        assert_eq!(access("bash"), Access::Exclusive);
    }

    proptest! {
        #[test]
        fn ranges_partition_in_order(calls in prop::collection::vec(arb_access(), 0..30)) {
            let ranges = plan(&calls);
            let mut next = 0;
            let mut prev_barrier = true;
            for r in &ranges {
                prop_assert_eq!(r.start, next);
                prop_assert!(r.end > r.start);
                let barrier = calls[r.clone()].iter().any(|a| matches!(a, Access::Write | Access::Exclusive));
                prop_assert!(!barrier || r.len() == 1);
                // Maximal: two concurrent batches are never adjacent.
                prop_assert!(barrier || prev_barrier);
                prev_barrier = barrier;
                next = r.end;
            }
            prop_assert_eq!(next, calls.len());
        }
    }

    #[test]
    fn example() {
        use Access::*;
        assert_eq!(
            plan(&[Read, Spawn, Write, Write, Read, Exclusive, Read]),
            vec![0..2, 2..3, 3..4, 4..5, 5..6, 6..7]
        );
    }
}
