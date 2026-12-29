fn main() {
    println!("cargo::rustc-check-cfg=cfg(osu_test_failpoints)");
}
