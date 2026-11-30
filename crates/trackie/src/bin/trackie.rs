#![expect(
    unused_crate_dependencies,
    reason = "this entry point delegates the package's GUI dependencies to its library"
)]

fn main() -> anyhow::Result<()> {
    trackie::run()
}
