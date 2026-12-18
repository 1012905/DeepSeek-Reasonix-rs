//! 示例二进制：没有对外可见性，docgen 输出整棵模块树。

use docgen_example::{Circle, Shape};

mod report;
mod util;

fn main() {
    let circle = Circle::unit();
    println!("{}", util::banner());
    println!("{}", report::describe(circle.name(), circle.radius));
}
