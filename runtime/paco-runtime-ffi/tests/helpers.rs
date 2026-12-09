#![allow(clippy::approx_constant, clippy::excessive_precision)]

use paco_runtime_ffi::*;

/// Appends `s` and a newline to `out`, then frees `s`.
///
/// # Safety
/// `s` must be a string a `paco_*` function allocated, not freed yet; it is
/// freed here.
unsafe fn show(out: &mut String, s: PacoStr) {
    // SAFETY: the caller guarantees `s` is a live runtime string: `len`
    // readable bytes at `ptr`.
    let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len as usize) };
    out.push_str(std::str::from_utf8(bytes).expect("runtime strings are UTF-8"));
    out.push('\n');
    // SAFETY: the caller guarantees `s.ptr` came from a `paco_*` allocation
    // that nothing frees again.
    unsafe { paco_free(s.ptr.cast_mut().cast()) };
}

fn empty() -> PacoStr {
    PacoStr { ptr: std::ptr::null(), len: 0 }
}

fn str_of(bytes: &[u8]) -> PacoStr {
    PacoStr { ptr: bytes.as_ptr(), len: bytes.len() as i64 }
}

/// C `printf("%.<precision>g")`, including `nan`/`-nan`/`inf` spelling.
fn format_g(value: f64, precision: usize) -> String {
    if value.is_nan() {
        return if value.is_sign_negative() { "-nan" } else { "nan" }.to_string();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-inf" } else { "inf" }.to_string();
    }
    let precision = precision.max(1);
    let scientific = format!("{:.*e}", precision - 1, value);
    let (mantissa, exponent) = scientific.split_once('e').expect("`{:e}` always has an exponent");
    let exponent: i32 = exponent.parse().expect("`{:e}` exponent is an integer");
    let strip = |digits: &str| -> String {
        if digits.contains('.') {
            digits.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            digits.to_string()
        }
    };
    if exponent < -4 || exponent >= precision as i32 {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip(mantissa), exponent.unsigned_abs())
    } else {
        strip(&format!("{:.*}", (precision as i32 - 1 - exponent) as usize, value))
    }
}

#[test]
fn formatting_matches_the_c_runtime_goldens() {
    let floats = [
        0.0,
        -0.0,
        1e-5,
        1e-4,
        1e16,
        1e15,
        123456.0,
        1234567.0,
        0.1 + 0.2,
        f64::NAN,
        -f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1.0,
        -2.5,
        3.14159265358979,
        1e100,
        1e-300,
        5e-324,
        1.7976931348623157e308,
        0.5,
        999999.5,
        9999995.0,
        0.00001234565,
        100000.0,
        2.5e-5,
        123.456,
        -0.000123456789,
        1e21,
        4.9406564584124654e-324,
    ];
    let mut out = String::new();
    for value in floats {
        let mut s = empty();
        // SAFETY: `s` is a writable local, and `show` frees the string the
        // call allocates into it, once.
        unsafe {
            paco_float_to_string(value, FLOAT_CODE_F64, &mut s);
            show(&mut out, s);
        }
    }
    for value in [0, -1, 1, i64::MAX, i64::MIN, 42] {
        let mut s = empty();
        // SAFETY: as for the floats above.
        unsafe {
            paco_int_to_string(value, &mut s);
            show(&mut out, s);
        }
    }
    for code in 0..4 {
        let (limit, step) = if code < 2 { (65536u32, 97) } else { (256, 1) };
        for bits in (0..limit).step_by(step) {
            out.push_str(&format!("{code} {bits} {}\n", format_g(paco_float_to_f64(bits, code), 17)));
        }
        let values = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.1,
            65504.0,
            65520.0,
            1e10,
            -1e10,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            448.0,
            464.0,
            57344.0,
            1e-8,
            6e-8,
            3.0e-5,
            0.3333333,
            2.5,
            -0.75,
            1e-40,
            240.0,
            300.0,
        ];
        for value in values {
            out.push_str(&format!("{code} {} -> {}\n", format_g(value, 17), paco_float_from_f64(value, code)));
        }
    }
    let golden = include_str!("c_formatting.golden");
    for (line, (got, want)) in out.lines().zip(golden.lines()).enumerate() {
        assert_eq!(got, want, "line {}", line + 1);
    }
    assert_eq!(out.lines().count(), golden.lines().count());
}

#[test]
fn string_helpers_follow_utf8_boundaries() {
    let text = "aé€😀".as_bytes();
    let s = str_of(text);
    // SAFETY: every `PacoStr` argument is `str_of` over a live byte string or
    // one the runtime just wrote, every out-pointer is a writable local, and
    // `show` frees each string the runtime allocates once (the failed slice
    // allocates none).
    unsafe {
        let mut pos = 0;
        let mut boundaries = vec![];
        while pos < s.len {
            pos = paco_string_next_char_boundary(&s, pos);
            boundaries.push(pos);
        }
        assert_eq!(boundaries, [1, 3, 6, 10]);
        let mut c = 0;
        assert_eq!(paco_string_char_at(&s, 6, &mut c), 1);
        assert_eq!(c, '😀' as u32);
        assert_eq!(paco_string_char_at(&s, 2, &mut c), 0);
        let mut byte = 0;
        assert_eq!(paco_string_byte_at(&s, 1, &mut byte), 1);
        assert_eq!(byte, 0xC3);
        let mut out = String::new();
        let mut slice = empty();
        assert_eq!(paco_string_slice_utf8(&s, 1, 6, &mut slice), 1);
        show(&mut out, slice);
        assert_eq!(paco_string_slice_utf8(&s, 2, 6, &mut slice), 0);
        let mut joined = empty();
        paco_string_concat(&str_of(b"ab"), &str_of(b"cd"), &mut joined);
        show(&mut out, joined);
        for c in ['x', 'é', '😀'] {
            let mut s = empty();
            paco_char_to_string(c as u32, &mut s);
            show(&mut out, s);
        }
        let mut b = empty();
        paco_bool_to_string(1, &mut b);
        show(&mut out, b);
        assert_eq!(out, "é€\nabcd\nx\né\n😀\ntrue\n");
        assert_eq!(paco_string_eq(&str_of(b"ab"), &str_of(b"ab")), 1);
        assert_eq!(paco_string_eq(&str_of(b"ab"), &str_of(b"ac")), 0);
        assert_eq!(paco_string_cmp(&str_of(b"ab"), &str_of(b"ac")), -1);
        assert_eq!(paco_string_cmp(&str_of(b"ab"), &str_of(b"ab")), 0);
        assert_eq!(paco_string_cmp(&str_of(b"b"), &str_of(b"ab")), 1);
        assert_eq!(paco_string_cmp(&str_of(b"a"), &str_of(b"ab")), -1);
    }
}

/// A directory under the temp directory, removed when dropped: when the test
/// returns and when a panic unwinds through it.
struct ScratchDir(std::path::PathBuf);

impl ScratchDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("paco-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch directory should be creatable");
        ScratchDir(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn read_to_string_rejects_invalid_utf8_and_missing_files() {
    let scratch = ScratchDir::new("helpers");
    let dir = &scratch.0;
    let good = dir.join("good.txt");
    let bad = dir.join("bad.txt");
    std::fs::write(&good, "olá").unwrap();
    std::fs::write(&bad, [0xFF, 0xFE]).unwrap();
    let mut out = empty();
    let path = good.to_str().unwrap().as_bytes();
    // SAFETY: every path is `str_of` over a live byte string, `out` is a
    // writable local, and `show` frees the one string a successful read
    // allocates; failed reads allocate none.
    unsafe {
        assert_eq!(paco_fs_read_to_string(&str_of(path), &mut out), 0);
        let mut text = String::new();
        show(&mut text, out);
        assert_eq!(text, "olá\n");
        assert_eq!(paco_fs_read_to_string(&str_of(bad.to_str().unwrap().as_bytes()), &mut out), -2);
        assert_ne!(paco_fs_read_to_string(&str_of(dir.join("none").to_str().unwrap().as_bytes()), &mut out), 0);
        assert_eq!(paco_fs_read_to_string(&str_of(b"a\0b"), &mut out), -5);
    }
}

#[test]
fn write_string_creates_or_replaces_a_file_and_rejects_bad_paths() {
    let scratch = ScratchDir::new("write");
    let dir = &scratch.0;
    let file = dir.join("out.txt");
    let path = file.to_str().unwrap().as_bytes();
    // SAFETY: every argument is `str_of` over a live byte string.
    unsafe {
        assert_eq!(paco_fs_write_string(&str_of(path), &str_of("first, longer".as_bytes())), 0);
        assert_eq!(paco_fs_write_string(&str_of(path), &str_of("olá".as_bytes())), 0);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "olá");
        let missing = dir.join("none").join("out.txt");
        assert_ne!(paco_fs_write_string(&str_of(missing.to_str().unwrap().as_bytes()), &str_of(b"x")), 0);
        assert_ne!(paco_fs_write_string(&str_of(dir.to_str().unwrap().as_bytes()), &str_of(b"x")), 0);
        assert_eq!(paco_fs_write_string(&str_of(b"a\0b"), &str_of(b"x")), -5);
    }
}

#[test]
fn allocation_functions_allocate_grow_and_free() {
    let p = paco_alloc(16).cast::<u8>();
    assert!(!p.is_null());
    let zeroed = paco_calloc(8, 8).cast::<u64>();
    // SAFETY: `p` is a non-null 16-byte block, which `paco_realloc` takes over
    // and grows, keeping its contents; `zeroed` is 64 zeroed bytes, aligned
    // for `u64` like every `paco_*` block; each block is freed once.
    unsafe {
        p.write_bytes(7, 16);
        let grown = paco_realloc(p.cast(), 4096).cast::<u8>();
        assert_eq!(std::slice::from_raw_parts(grown, 16), [7; 16]);
        assert_eq!(std::slice::from_raw_parts(zeroed, 8), [0; 8]);
        paco_free(grown.cast());
        paco_free(zeroed.cast());
    }
}

/// The abort ends the process, so the test re-runs itself as a child (the
/// pattern `exit.rs` uses) and checks how the child ended.
#[test]
fn calloc_aborts_instead_of_returning_null_when_count_times_size_overflows() {
    let name = "calloc_aborts_instead_of_returning_null_when_count_times_size_overflows";
    if std::env::var_os("PACO_ALLOC_ABORT_CHILD").is_some() {
        let block = paco_calloc(usize::MAX, 2);
        println!("paco_calloc returned {block:?}");
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("PACO_ALLOC_ABORT_CHILD", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "the child returned: {}", String::from_utf8_lossy(&output.stdout));
    assert!(stderr.contains("memory allocation of 9223372036854775807 bytes failed"), "{stderr}");
}

#[test]
fn concat_copies_every_length_exactly() {
    let source: Vec<u8> = (0..80u8).map(|byte| b'a' + byte % 26).collect();
    for len in 0..source.len() {
        let mut joined = empty();
        // SAFETY: both inputs are `str_of` over live byte strings, `joined` is
        // a writable local, and the string written into it, `len` bytes at
        // `ptr`, is read and then freed once.
        unsafe {
            paco_string_concat(&str_of(&source[..len]), &str_of(b"|"), &mut joined);
            let bytes = std::slice::from_raw_parts(joined.ptr, joined.len as usize);
            assert_eq!(&bytes[..len], &source[..len], "length {len}");
            assert_eq!(bytes[len], b'|');
            paco_free(joined.ptr.cast_mut().cast());
        }
    }
}

#[test]
fn byte_helpers_copy_write_and_validate() {
    let text = "héllo";
    let mut bytes = empty();
    // SAFETY: every string argument is `str_of` over a live byte string or
    // `bytes`, the 6-byte buffer the runtime allocates here and nothing else
    // refers to; out-pointers are writable locals; `show` frees the one
    // string `paco_string_from_bytes` allocates (the failed call allocates
    // none), and `bytes` is freed once, last.
    unsafe {
        paco_string_to_bytes(&str_of(text.as_bytes()), &mut bytes);
        assert_eq!(std::slice::from_raw_parts(bytes.ptr, bytes.len as usize), text.as_bytes());

        let mut out = empty();
        assert_eq!(paco_string_from_bytes(&bytes, 0, 6, &mut out), 1);
        let mut shown = String::new();
        show(&mut shown, out);
        assert_eq!(shown, "héllo\n");
        assert_eq!(paco_string_from_bytes(&bytes, 0, 2, &mut out), 0);

        assert_eq!(paco_bytes_write_string(&bytes, 3, &str_of(b"LL")), 1);
        assert_eq!(std::slice::from_raw_parts(bytes.ptr, 6), "héLLo".as_bytes());
        assert_eq!(paco_bytes_write_string(&bytes, 5, &str_of(b"xy")), 0);
        assert_eq!(paco_bytes_write_string(&bytes, -1, &str_of(b"x")), 0);
        assert_eq!(paco_string_hash(&str_of(b"a")), 0xaf63_dc4c_8601_ec8c);
        paco_free(bytes.ptr.cast_mut().cast());
    }
}
