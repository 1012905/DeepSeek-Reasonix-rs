use super::*;

#[test]
fn probe_compound() {
    let cls = bash_analysis().approval_class("go test ./legacy && rm -rf /tmp/x");
    println!("class compound => {:?}", cls);
    let cls1 = bash_analysis().approval_class("go test ./legacy");
    println!("class seg1 => {:?}", cls1);
    let cls2 = bash_analysis().approval_class("rm -rf /tmp/x");
    println!("class seg2 => {:?}", cls2);
    let split =
        reasonix_core::shellparse_analysis::split_top_level("go test ./legacy && rm -rf /tmp/x");
    println!("split => {:?}", split.clone().map(|x| x.0.clone()));
    let (argv, m) = reasonix_core::shellparse::static_fields("go test ./legacy && rm -rf /tmp/x");
    println!("static_fields compound => argv={argv:?} m={m:?}");
    let base = bash_colon_prefix_base("go test *")
        .or_else(|| legacy_bash_space_star_prefix_base("go test *"));
    println!("prefix base => {:?}", base);
    if let Some(b) = base.clone() {
        println!(
            "bash_prefix_matches => {}",
            bash_prefix_matches(&b, "go test ./legacy && rm -rf /tmp/x")
        );
    }
    let m2 = rule_matches_string(
        "Bash(go test *)",
        "bash",
        "go test ./legacy && rm -rf /tmp/x",
    );
    println!("match => {}", m2);
}
