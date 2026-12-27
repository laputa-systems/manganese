//! Count the deepest parent chain in one immutable style projection. A missing
//! bound means the renderer must refuse the job, including on a cycle.

pub(super) fn depth(slots: usize, parent: impl Fn(usize) -> Option<usize>) -> Option<u32> {
    const VISITING: u32 = u32::MAX;
    let mut depths = Vec::new();
    depths.try_reserve_exact(slots).ok()?;
    depths.resize(slots, 0u32);
    let mut deepest = 0;
    for start in 0..slots {
        if depths[start] != 0 {
            continue;
        }
        let mut cursor = Some(start);
        let mut distance = 0u32;
        while let Some(slot) = cursor {
            let known = depths.get_mut(slot)?;
            match *known {
                VISITING => return None,
                0 => {
                    *known = VISITING;
                    distance = distance.checked_add(1)?;
                    cursor = parent(slot);
                }
                prefix => {
                    distance = distance.checked_add(prefix)?;
                    break;
                }
            }
        }
        if distance == VISITING {
            return None;
        }
        deepest = deepest.max(distance);
        cursor = Some(start);
        while let Some(slot) = cursor {
            let known = depths.get_mut(slot)?;
            if *known != VISITING {
                break;
            }
            *known = distance;
            distance = distance.checked_sub(1)?;
            cursor = parent(slot);
        }
    }
    Some(deepest)
}

#[cfg(test)]
mod tests {
    use super::depth;

    #[test]
    fn siblings_do_not_add_stack_frames() {
        assert_eq!(depth(0, |_| None), Some(0));
        assert_eq!(depth(100_001, |i| (i != 42).then_some(42)), Some(2));
        assert_eq!(depth(100_001, |i| (i < 100_000).then_some(i + 1)), Some(100_001));
        assert_eq!(depth(100_001, |i| i.checked_sub(1)), Some(100_001));
        let parents = [Some(3), Some(0), None, Some(4), None, Some(0), Some(1)];
        assert_eq!(depth(parents.len(), |i| parents[i]), Some(5));
    }

    #[test]
    fn malformed_parent_chains_never_yield_a_bound() {
        assert_eq!(depth(1, Some), None);
        assert_eq!(depth(3, |i| Some([1, 2, 1][i])), None);
        assert_eq!(depth(1, |_| Some(1)), None);
        assert_eq!(depth(usize::MAX, |_| None), None);
    }
}
