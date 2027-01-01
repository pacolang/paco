use clap::Parser;
use paco_driver::run;

use crate::scratch::write_temp_paco;

#[test]
fn build_produces_a_binary_that_runs_and_exits_with_the_program_result() {
    let file = write_temp_paco("valid", "fn main() -> i64 { 7 }");
    let cli = paco_driver::Cli::try_parse_from(["paco", "build", file.to_str().unwrap()]).unwrap();

    let output = run(cli).unwrap();
    assert_eq!(output.stdout, "");
    assert_eq!(output.stderr, "");

    let binary_path = file.with_extension(std::env::consts::EXE_EXTENSION);
    assert!(binary_path.exists(), "expected a binary at {binary_path:?}");

    let status = std::process::Command::new(&binary_path).status().expect("compiled binary should run");
    assert_eq!(status.code(), Some(7));
}

#[test]
fn build_and_clean_never_touch_the_file_they_are_given() {
    const SOURCE: &str = "fn main() {\n    print(1);\n}\n";
    let dir = crate::scratch::dir("source_is_an_output");
    // Each name is one of the paths a build of it writes.
    let program = format!("script{}", std::env::consts::EXE_SUFFIX);
    // Where an executable has an extension, a default build of `x.o` writes none of its
    // files over `x.o`: `-o` below reaches those paths on every system.
    let suffixes: &[&str] = if cfg!(windows) { &[""] } else { &["", ".o", ".llvm.o", ".dwarf"] };
    for suffix in suffixes {
        let name = format!("{program}{suffix}");
        let name = name.as_str();
        let source = dir.join(name);
        std::fs::write(&source, SOURCE).unwrap();
        for command in ["build", "clean"] {
            let cli = paco_driver::Cli::try_parse_from(["paco", command, source.to_str().unwrap()]).unwrap();
            let error = run(cli).expect_err(name);
            assert!(error.contains(name), "{command} {name}: {error}");
            assert_eq!(std::fs::read_to_string(&source).unwrap(), SOURCE, "{command} {name}");
        }
        std::fs::remove_file(&source).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "{name} left a build output");
    }
    // `.0.o` is the object of a group of functions: there are as many as the program needs.
    for suffix in [".o", ".llvm.o", ".0.o", ".dwarf"] {
        let name = format!("{program}{suffix}");
        let (source, output) = (dir.join(&name), dir.join(&program));
        std::fs::write(&source, SOURCE).unwrap();
        let args = ["paco", "build", source.to_str().unwrap(), "-o", output.to_str().unwrap()];
        let error = run(paco_driver::Cli::try_parse_from(args).unwrap()).expect_err(&name);
        assert!(error.contains(&name), "{name}: {error}");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), SOURCE, "{name}");
        std::fs::remove_file(&source).unwrap();
    }
}

#[test]
fn build_does_not_write_over_the_source_through_a_directory_it_has_to_create() {
    const SOURCE: &str = "fn main() {}\n";
    let dir = crate::scratch::dir("source_behind_a_new_directory");
    let source = dir.join("main.paco");
    std::fs::write(&source, SOURCE).unwrap();
    let output = dir.join("new").join("..").join("main.paco");
    let args = ["paco", "build", source.to_str().unwrap(), "-o", output.to_str().unwrap()];
    let error = run(paco_driver::Cli::try_parse_from(args).unwrap()).expect_err("the output is the source");
    assert!(error.contains("main.paco"), "{error}");
    assert_eq!(std::fs::read_to_string(&source).unwrap(), SOURCE);
}

#[test]
fn build_fails_on_a_program_that_fails_checking_and_produces_no_binary() {
    let file = write_temp_paco("ill_typed", "fn main() -> i64 { true }");
    let cli = paco_driver::Cli::try_parse_from(["paco", "build", file.to_str().unwrap()]).unwrap();

    let error = run(cli).unwrap_err();

    assert!(error.contains("PACO-E0302"));
    assert!(error.contains("type mismatch"));
    let binary_path = file.with_extension(std::env::consts::EXE_EXTENSION);
    assert!(!binary_path.exists(), "expected no binary to be produced for a program that fails checking");
}

/// Regression test for a codegen bug found while bringing up `stdlib::collections::Vec<T>`'s
/// compiled path (`generic-function-codegen`): a generic struct's own `[]T` field is a
/// 16-byte `[data_ptr, len]` descriptor, like a nested struct/enum field, not an 8-byte
/// scalar — `store_field`/`read_place` previously fell through to a scalar store/load for
/// `Type::Slice`, writing/reading only the descriptor's own address and leaving its `len`
/// half as uninitialized stack garbage. That corrupted `len` then failed (or, by luck,
/// passed) the next slice-element bounds check nondeterministically. Constructing the
/// slice-holding struct inside a *generic* associated function (as `Vec::new()` does) is
/// exactly the shape that exposed it — a plain, non-generic struct with a `[]T` field could
/// still get lucky with stack contents and not trip the bug.
#[test]
fn build_indexes_a_slice_field_of_a_struct_built_by_a_generic_constructor() {
    let source = r#"
struct Boxed<T> {
    data: []T,
    len: i64,

    fn new() -> Self {
        Boxed { data: slice_of_zeros<T>(4), len: 0 }
    }
}

fn main() {
    let b: Boxed<i64> = Boxed::new();
    print(b.len);
    print(b.data[1])
}
"#;
    let file = write_temp_paco("slice_field_of_generic_struct", source);
    let cli = paco_driver::Cli::try_parse_from(["paco", "build", file.to_str().unwrap()]).unwrap();

    let output = run(cli).unwrap();
    assert_eq!(output.stdout, "");
    assert_eq!(output.stderr, "");

    let binary_path = file.with_extension(std::env::consts::EXE_EXTENSION);
    let result = std::process::Command::new(&binary_path).output().expect("compiled binary should run");
    assert!(result.status.success(), "compiled binary should exit successfully, got status {:?}", result.status);
    assert_eq!(String::from_utf8_lossy(&result.stdout), "0\n0\n");
}

/// Through LLVM, or through Cranelift with a note on stderr in a paco built
/// without the LLVM backend.
#[test]
fn build_release_produces_an_optimized_binary_whose_main_value_is_the_exit_code() {
    let file = write_temp_paco("release", "fn main() -> i64 {\n    print(7);\n    3\n}");
    let cli = paco_driver::Cli::try_parse_from(["paco", "build", "--release", file.to_str().unwrap()]).unwrap();

    let output = run(cli).unwrap();
    let note = if cfg!(feature = "llvm") { "" } else { paco_driver::CRANELIFT_RELEASE_NOTE };
    assert_eq!(output.stderr, note);

    let binary_path = file.with_extension(std::env::consts::EXE_EXTENSION);
    let result = std::process::Command::new(&binary_path).output().expect("compiled binary should run");
    assert_eq!(String::from_utf8_lossy(&result.stdout), "7\n");
    assert_eq!(result.status.code(), Some(3));
}

#[cfg(not(feature = "llvm"))]
#[test]
fn an_explicit_llvm_backend_fails_in_a_paco_built_without_it() {
    let file = write_temp_paco("explicit_llvm", "fn main() {\n    print(7)\n}");
    let cli =
        paco_driver::Cli::try_parse_from(["paco", "build", "--release", "--backend", "llvm", file.to_str().unwrap()])
            .unwrap();

    let error = run(cli).unwrap_err();
    assert!(error.contains("the LLVM backend (`paco build --release`) is not built in"), "{error}");
    assert!(!file.with_extension(std::env::consts::EXE_EXTENSION).exists());
}

/// Links the system's BLAS and passes it slices as pointers. A host without one
/// (`PACO-E0803`) skips it: Linux CI installs it, macOS finds it in the SDK,
/// Windows has none.
#[test]
fn build_links_a_system_library_and_passes_it_slices() {
    let source = r#"
#[link(name = "blas")]
extern "C" {
    fn cblas_dgemm(
        order: i32, transa: i32, transb: i32,
        m: i32, n: i32, k: i32,
        alpha: float,
        a: *const float, lda: i32,
        b: *const float, ldb: i32,
        beta: float,
        c: *mut float, ldc: i32
    );
}

fn main() {
    let mut a: []float = slice_of_zeros<float>(4);
    let mut b: []float = slice_of_zeros<float>(4);
    for i in 0..4 {
        a[i] = (i + 1) as float;
        b[i] = (i + 5) as float;
    }
    let mut c: []float = slice_of_zeros<float>(4);
    let (row_major, no_trans): (i32, i32) = (101, 111);
    unsafe {
        cblas_dgemm(
            row_major, no_trans, no_trans, 2, 2, 2, 1.0,
            slice_as_ptr(&a), 2, slice_as_ptr(&b), 2, 0.0, slice_as_mut_ptr(&mut c), 2
        )
    }
    for i in 0..4 {
        print(c[i]);
    }
}
"#;
    let file = write_temp_paco("system_blas", source);
    let build = std::process::Command::new(env!("CARGO_BIN_EXE_paco"))
        .arg("build")
        .arg(&file)
        .output()
        .expect("paco binary should run");
    if !build.status.success() {
        let stderr = String::from_utf8_lossy(&build.stderr);
        assert!(stderr.contains("PACO-E0803"), "{stderr}");
        eprintln!("skipping: this host has no BLAS: {stderr}");
        return;
    }

    let result = std::process::Command::new(file.with_extension(std::env::consts::EXE_EXTENSION))
        .output()
        .expect("compiled binary should run");
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "19\n22\n43\n50\n");
}

#[test]
fn build_compiles_panic_to_a_located_report() {
    let file = write_temp_paco(
        "panic_abort",
        "fn main() -> i64 {\n    if 1 > 0 {\n        panic(\"boom\")\n    }\n    0\n}\n",
    );
    run(paco_driver::Cli::try_parse_from(["paco", "build", file.to_str().unwrap()]).unwrap()).unwrap();

    let binary_path = file.with_extension(std::env::consts::EXE_EXTENSION);
    let result = std::process::Command::new(&binary_path).output().unwrap();
    assert_eq!(result.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.starts_with(&format!("panic at {}:3:9: boom\n", file.display())), "{stderr}");
}
