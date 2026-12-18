//! 树行的引导线：按祖先状态与末项标志产出前缀
//!
//! 每层占两列。折叠行用 `├ ` / `└ ` 起首，展开后的续行用 `trunk` 给 `│ ` / 两空格；
//! 祖先层是否还有后续兄弟由 `follows` 给，`true` 画 `│`。宽度必须与缩进一起算，
//! 否则宽字符行尾会被截掉一个引导符号

/// 一层的前缀：`│ ` 或两空格
fn column(follows: bool) -> &'static str {
    if follows { "│ " } else { "  " }
}

/// 折叠行的前缀：祖先列加本级分叉
pub fn guide(follows: &[bool], last: bool) -> String {
    let mut text = String::with_capacity(follows.len() * 2 + 2);
    for follows in follows {
        text.push_str(column(*follows));
    }
    text.push_str(if last { "└ " } else { "├ " });
    text
}

/// 展开体的前缀：祖先列加本级竖线，末项留两空格
pub fn trunk(follows: &[bool], last: bool) -> String {
    let mut text = String::with_capacity(follows.len() * 2 + 2);
    for follows in follows {
        text.push_str(column(*follows));
    }
    text.push_str(column(!last));
    text
}

/// 引导线占的列数：一层两列，含本级
pub fn width(depth: usize) -> u16 {
    u16::try_from(depth).unwrap_or(u16::MAX).saturating_mul(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_level_branches_without_ancestors() {
        assert_eq!(guide(&[], false), "├ ");
        assert_eq!(guide(&[], true), "└ ");
        assert_eq!(width(1), 2);
    }

    #[test]
    fn ancestors_keep_the_spine_alive() {
        assert_eq!(guide(&[true, false], false), "│   ├ ");
        assert_eq!(guide(&[true, true], true), "│ │ └ ");
        assert_eq!(width(3), 6);
    }

    #[test]
    fn guides_measure_exactly_two_columns_per_level() {
        for depth in 1..4 {
            let follows = vec![true; depth - 1];
            for last in [true, false] {
                assert_eq!(crate::text::width(&guide(&follows, last)), width(depth));
                assert_eq!(crate::text::width(&trunk(&follows, last)), width(depth));
            }
        }
    }
}
