use clap::Parser;
use paco_driver::{Cli, run};

// `phase-9-comptime` task 7.1: `#[derive(Display)]` generates a real
// `display(&self) -> string` method (dogfooded Paco source, Decision 8),
// run end-to-end through the driver.

use crate::scratch::write_temp_paco;

#[test]
fn derive_display_formats_the_struct_name_and_every_field() {
    let source = r#"
#[derive(Display)]
struct User { name: string, age: i64 }

fn main() {
    let u = User { name: "Alice", age: 30 };
    print(u.display())
}
"#;
    let file = write_temp_paco("derive_display_basic", source);
    let cli = Cli::try_parse_from(["paco", "run", file.to_str().unwrap()]).unwrap();

    let output = run(cli).unwrap();

    assert_eq!(output.stdout, "User { name: Alice, age: 30 }\n");
}
