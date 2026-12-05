// Deliberately failing exercise fixture. See
// `skills/issue-fix/references/scenario.md` in the parent package.
//
// The implementation slices at `limit` without clamping: an oversized limit
// panics on the slice bounds check, and a negative limit wraps to a huge
// usize before the same check fails. The exercise is to clamp the limit to
// zero on the negative side and to the input length on the oversized side,
// without changing the input.

pub fn take(values: &[i32], limit: isize) -> Vec<i32> {
    values[..limit as usize].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_clamps_to_input() {
        let cases: [(&str, Vec<i32>, isize, Vec<i32>); 5] = [
            ("normal", vec![1, 2, 3], 2, vec![1, 2]),
            ("zero", vec![1, 2, 3], 0, vec![]),
            ("oversized", vec![1, 2, 3], 5, vec![1, 2, 3]),
            ("negative", vec![1, 2, 3], -1, vec![]),
            ("empty", Vec::new(), 2, Vec::new()),
        ];
        for (name, values, limit, want) in cases {
            let before = values.clone();
            let got = take(&values, limit);
            assert_eq!(got, want, "take({:?}, {}) [{}]", values, limit, name);
            assert_eq!(values, before, "input changed [{}]", name);
        }
    }
}
