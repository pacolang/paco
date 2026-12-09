use std::ffi::c_void;

use paco_runtime::text;
use std::io::Write;

use crate::os_error::{INVALID_PATH, INVALID_UTF8, code_of};

/// A Paco `string` or `[]byte` descriptor. A *valid* one has `len <= 0`, or
/// `ptr` pointing to `len` initialized bytes that nothing writes during the
/// call it is passed to.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PacoStr {
    pub ptr: *const u8,
    pub len: i64,
}

impl PacoStr {
    /// # Safety
    /// `self` must be valid (see [`PacoStr`]) for as long as the slice lives.
    pub(crate) unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: `len > 0` in this branch, so the caller guarantees `ptr`
        // points to `len` initialized bytes left unwritten while the slice lives.
        if self.len <= 0 { &[] } else { unsafe { std::slice::from_raw_parts(self.ptr, self.len as usize) } }
    }
}

/// `ptr`, an allocation of `size` bytes, after aborting the way a failed
/// Rust allocation does if the allocator returned null.
fn or_abort(ptr: *mut c_void, size: usize) -> *mut c_void {
    if ptr.is_null() {
        // A request past `isize::MAX` bytes has no `Layout`: report the largest one.
        let size = size.min(isize::MAX.unsigned_abs());
        std::alloc::handle_alloc_error(
            std::alloc::Layout::from_size_align(size, 1).unwrap_or(std::alloc::Layout::new::<u8>()),
        );
    }
    ptr
}

#[cfg(not(feature = "system-alloc"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(not(feature = "system-alloc"))]
unsafe extern "C" {
    #[link_name = "mi_malloc"]
    fn raw_malloc(size: usize) -> *mut c_void;
    #[link_name = "mi_calloc"]
    fn raw_calloc(count: usize, size: usize) -> *mut c_void;
    #[link_name = "mi_realloc"]
    fn raw_realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    #[link_name = "mi_free"]
    fn raw_free(ptr: *mut c_void);
}

#[cfg(feature = "system-alloc")]
unsafe extern "C" {
    #[link_name = "malloc"]
    fn raw_malloc(size: usize) -> *mut c_void;
    #[link_name = "calloc"]
    fn raw_calloc(count: usize, size: usize) -> *mut c_void;
    #[link_name = "realloc"]
    fn raw_realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    #[link_name = "free"]
    fn raw_free(ptr: *mut c_void);
}

/// A fresh block of `size` bytes, never null: the process aborts when the
/// allocator has no memory to give.
#[unsafe(no_mangle)]
pub extern "C" fn paco_alloc(size: usize) -> *mut c_void {
    // SAFETY: `malloc` takes any size and returns null or a fresh block.
    or_abort(unsafe { raw_malloc(size) }, size)
}

/// A fresh, zeroed block of `count * size` bytes, never null: the process
/// aborts when the allocator has no memory to give or `count * size`
/// overflows.
#[unsafe(no_mangle)]
pub extern "C" fn paco_calloc(count: usize, size: usize) -> *mut c_void {
    // SAFETY: `calloc` takes any sizes and returns null or a fresh, zeroed
    // block (null when `count * size` overflows).
    or_abort(unsafe { raw_calloc(count, size) }, count.saturating_mul(size))
}

/// `ptr`'s block resized to `size` bytes, never null: the process aborts
/// when the allocator has no memory to give.
///
/// # Safety
/// `ptr` must be null or come from a `paco_*` allocation function and not
/// have been freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    // At least one byte: glibc's `realloc` frees the block and returns null
    // for size 0.
    // SAFETY: the caller guarantees `ptr` is null or a live block from a
    // `paco_*` function, and those all use the allocator `raw_realloc` is from.
    or_abort(unsafe { raw_realloc(ptr, size.max(1)) }, size)
}

/// # Safety
/// `ptr` must be null or come from a `paco_*` allocation function and not
/// have been freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_free(ptr: *mut c_void) {
    if !crate::autodiff::defer_free(ptr) {
        // SAFETY: the caller guarantees `ptr` is null or a live block from a
        // `paco_*` function, and those all use the allocator `raw_free` is from.
        unsafe { raw_free(ptr) }
    }
}

/// # Safety
/// `ptr` must be null or come from a `paco_*` allocation function and not
/// have been freed yet.
pub(crate) unsafe fn raw_free_now(ptr: *mut c_void) {
    // SAFETY: as in `paco_free`, by the same guarantee from the caller.
    unsafe { raw_free(ptr) }
}

// paco-runtime owns the stdout buffer so its scheduler can flush it before waiting.
pub use paco_runtime::flush_stdout;
use paco_runtime::write_line as print_line;

/// Copies `src` to `dst`, inlining copies of up to 32 bytes: musl's
/// `memcpy` pays a `rep movs` start-up cost that dominates short strings.
///
/// # Safety
/// `dst` must be valid for `src.len()` bytes of writes and must not overlap
/// `src`.
unsafe fn copy_bytes(src: &[u8], dst: *mut u8) {
    let (len, from) = (src.len(), src.as_ptr());
    // SAFETY: every arm touches only offsets below `len`: the unaligned
    // `n`-byte accesses at `0` and `len - n` fit because `len >= n` in their
    // arm. Those offsets are inside `src` and, by the caller's guarantee,
    // inside `dst`, and the two don't overlap.
    unsafe {
        match len {
            0 => {}
            1..4 => {
                for (index, &byte) in src.iter().enumerate() {
                    dst.add(index).write(byte);
                }
            }
            4..8 => {
                dst.cast::<u32>().write_unaligned(from.cast::<u32>().read_unaligned());
                dst.add(len - 4).cast::<u32>().write_unaligned(from.add(len - 4).cast::<u32>().read_unaligned());
            }
            8..=16 => {
                dst.cast::<u64>().write_unaligned(from.cast::<u64>().read_unaligned());
                dst.add(len - 8).cast::<u64>().write_unaligned(from.add(len - 8).cast::<u64>().read_unaligned());
            }
            17..=32 => {
                dst.cast::<u128>().write_unaligned(from.cast::<u128>().read_unaligned());
                dst.add(len - 16).cast::<u128>().write_unaligned(from.add(len - 16).cast::<u128>().read_unaligned());
            }
            _ => std::ptr::copy_nonoverlapping(from, dst, len),
        }
    }
}

pub(crate) fn write_str(out: &mut PacoStr, bytes: &[u8]) {
    let size = bytes.len().max(1);
    let copy = paco_alloc(size).cast::<u8>();
    // SAFETY: `copy` is a fresh allocation of at least `bytes.len()` bytes,
    // so it is writable and doesn't overlap `bytes`.
    unsafe { copy_bytes(bytes, copy) };
    out.ptr = copy;
    out.len = bytes.len() as i64;
}

/// Writes into a `&mut string` the caller owns: the old value is dropped, as
/// an assignment would, before the new one is stored. The runtime's other
/// `out` parameters are uninitialized, so they keep using [`write_str`].
pub(crate) fn write_owned_str(out: &mut PacoStr, bytes: &[u8]) {
    if !out.ptr.is_null() {
        // SAFETY: a `&mut string` out parameter holds a live runtime string;
        // this call replaces it exactly once.
        unsafe { paco_free(out.ptr.cast_mut().cast()) };
    }
    write_str(out, bytes);
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_print_int(value: i64) {
    print_line(text::int_to_string(value).as_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_print_uint(value: u64) {
    print_line(text::uint_to_string(value).as_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_print_bool(value: i8) {
    print_line(text::bool_to_string(value != 0).as_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_print_float(value: f64, code: i32) {
    print_line(paco_runtime::format_float_code(value, code).as_bytes());
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_print_char(c: u32) {
    let (buf, len) = text::encode_char(c);
    print_line(&buf[..len]);
}

/// # Safety
/// `s` must point to a valid `PacoStr`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_print_str(s: *const PacoStr) {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    print_line(unsafe { (*s).bytes() });
}

/// # Safety
/// `s` must point to a valid `PacoStr`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_stderr_write(s: *const PacoStr) {
    flush_stdout();
    let mut err = std::io::stderr().lock();
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    let _ = err.write_all(unsafe { (*s).bytes() });
    let _ = err.write_all(b"\n");
}

/// # Safety
/// Both arguments must point to valid `PacoStr`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_eq(a: *const PacoStr, b: *const PacoStr) -> i8 {
    // SAFETY: the caller guarantees both point to valid `PacoStr`s.
    unsafe { ((*a).bytes() == (*b).bytes()) as i8 }
}

/// `-1`, `0` or `1` as `a` orders before, equal to or after `b`, comparing
/// their bytes lexicographically.
///
/// # Safety
/// Both arguments must point to valid `PacoStr`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_cmp(a: *const PacoStr, b: *const PacoStr) -> i8 {
    // SAFETY: the caller guarantees both point to valid `PacoStr`s.
    unsafe { (*a).bytes().cmp((*b).bytes()) as i8 }
}

/// # Safety
/// `a` and `b` must point to valid `PacoStr`s and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_concat(a: *const PacoStr, b: *const PacoStr, out: *mut PacoStr) {
    // SAFETY: the caller guarantees `a` and `b` point to valid `PacoStr`s.
    let (a, b) = unsafe { ((*a).bytes(), (*b).bytes()) };
    let size = a.len() + b.len() + 1;
    let copy = paco_alloc(size).cast::<u8>();
    // SAFETY: `copy` is a fresh allocation of `a.len() + b.len() + 1` bytes,
    // so both copies land inside it and can't overlap their sources; the
    // caller guarantees `out` is writable.
    unsafe {
        copy_bytes(a, copy);
        copy_bytes(b, copy.add(a.len()));
        *out = PacoStr { ptr: copy, len: (a.len() + b.len()) as i64 };
    }
}

/// # Safety
/// `s` must point to a valid `PacoStr`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_next_char_boundary(s: *const PacoStr, pos: i64) -> i64 {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    text::next_char_boundary(unsafe { (*s).bytes() }, pos)
}

/// # Safety
/// `s` must point to a valid `PacoStr` and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_char_at(s: *const PacoStr, pos: i64, out: *mut u32) -> i32 {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    let Some(c) = text::char_at(unsafe { (*s).bytes() }, pos) else { return 0 };
    // SAFETY: the caller guarantees `out` is writable.
    unsafe { *out = c };
    1
}

/// # Safety
/// `s` must point to a valid `PacoStr` and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_byte_at(s: *const PacoStr, pos: i64, out: *mut i64) -> i32 {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    let Some(byte) = text::byte_at(unsafe { (*s).bytes() }, pos) else { return 0 };
    // SAFETY: the caller guarantees `out` is writable.
    unsafe { *out = byte };
    1
}

/// # Safety
/// `s` must point to a valid `PacoStr` and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_parse_float(s: *const PacoStr, out: *mut f64) -> i32 {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    let Some(value) = text::parse_float(unsafe { (*s).bytes() }) else { return 0 };
    // SAFETY: the caller guarantees `out` is writable.
    unsafe { *out = value };
    1
}

/// # Safety
/// `s` must point to a valid `PacoStr` and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_slice_utf8(s: *const PacoStr, start: i64, end: i64, out: *mut PacoStr) -> i32 {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    let Some(slice) = text::slice_utf8(unsafe { (*s).bytes() }, start, end) else { return 0 };
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, slice);
    1
}

/// Copies the string's bytes into a new `[]byte`.
///
/// # Safety
/// `s` must point to a valid `PacoStr` and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_to_bytes(s: *const PacoStr, out: *mut PacoStr) {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    let bytes = unsafe { (*s).bytes() };
    let size = bytes.len().max(1);
    let copy = paco_calloc(size, 1).cast::<u8>();
    // SAFETY: `copy` is a fresh allocation of at least `bytes.len()` bytes,
    // so it is writable and doesn't overlap `bytes`; the caller guarantees
    // `out` is writable.
    unsafe {
        copy_bytes(bytes, copy);
        *out = PacoStr { ptr: copy, len: bytes.len() as i64 };
    }
}

/// # Safety
/// `bytes` must point to a valid `[]byte` descriptor and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_from_bytes(bytes: *const PacoStr, start: i64, end: i64, out: *mut PacoStr) -> i32 {
    // SAFETY: the caller guarantees `bytes` points to a valid descriptor.
    let Some(range) = text::from_utf8_range(unsafe { (*bytes).bytes() }, start, end) else { return 0 };
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, range);
    1
}

/// Writes the string's bytes into `dst` at `at`; writes nothing and
/// returns 0 when they do not fit.
///
/// # Safety
/// `dst` must point to a valid, writable `[]byte` descriptor and `s` to a valid `PacoStr`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_bytes_write_string(dst: *const PacoStr, at: i64, s: *const PacoStr) -> u8 {
    // SAFETY: the caller guarantees `dst` points to a valid `[]byte`
    // descriptor and `s` to a valid `PacoStr`.
    let (dst, bytes) = unsafe { (&*dst, (*s).bytes()) };
    if at < 0 || at.checked_add(bytes.len() as i64).is_none_or(|end| end > dst.len) {
        return 0;
    }
    // SAFETY: `at + bytes.len() <= dst.len` was just checked, so the write
    // stays inside the buffer the caller guarantees is writable. A string
    // never shares storage with a `[]byte` (each conversion between them
    // copies), so `bytes` doesn't overlap it.
    unsafe { copy_bytes(bytes, dst.ptr.cast_mut().add(at as usize)) };
    1
}

/// Sorts the first `len` elements of a primitive slice (see
/// `paco_runtime::sort::sort_raw` for `kind`).
///
/// # Safety
/// `slice` must point to a valid, writable slice descriptor of `kind`
/// elements, which nothing else accesses during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_slice_sort(slice: *const PacoStr, len: i64, kind: i32) {
    // SAFETY: the caller guarantees `slice` points to a valid descriptor.
    let slice = unsafe { &*slice };
    let len = len.clamp(0, slice.len.max(0)) as usize;
    // SAFETY: `len` is at most the descriptor's own length, and the caller
    // guarantees it describes aligned, writable `kind` elements that nothing
    // else accesses during the call.
    unsafe { paco_runtime::sort::sort_raw(slice.ptr.cast_mut(), len, kind) };
}

/// # Safety
/// `s` must point to a valid `PacoStr`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_string_hash(s: *const PacoStr) -> u64 {
    // SAFETY: the caller guarantees `s` points to a valid `PacoStr`.
    text::hash_bytes(unsafe { (*s).bytes() })
}

/// Reads the file at `path` into `out` as UTF-8. Returns 0, or an error code
/// (`INVALID_PATH`, `INVALID_UTF8` or the OS error) when it fails.
///
/// # Safety
/// `path` must point to a valid `PacoStr` and `out` to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_fs_read_to_string(path: *const PacoStr, out: *mut PacoStr) -> i32 {
    // SAFETY: the caller guarantees `path` points to a valid `PacoStr`.
    let Ok(path) = std::str::from_utf8(unsafe { (*path).bytes() }) else { return INVALID_PATH as i32 };
    if path.contains('\0') {
        return INVALID_PATH as i32;
    }
    match std::fs::read(path) {
        Ok(bytes) if std::str::from_utf8(&bytes).is_ok() => {
            // SAFETY: the caller guarantees `out` points to writable `PacoStr`
            // storage, which nothing else refers to during this call.
            write_owned_str(unsafe { &mut *out }, &bytes);
            0
        }
        Ok(_) => INVALID_UTF8 as i32,
        Err(error) => code_of(&error) as i32,
    }
}

/// Writes `contents` to the file at `path`, creating it or replacing what it
/// held. Returns 0, or an error code (`INVALID_PATH` or the OS error).
///
/// # Safety
/// `path` and `contents` must point to valid `PacoStr`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_fs_write_string(path: *const PacoStr, contents: *const PacoStr) -> i32 {
    // SAFETY: the caller guarantees both point to valid `PacoStr`s.
    let (path, contents) = unsafe { ((*path).bytes(), (*contents).bytes()) };
    let Ok(path) = std::str::from_utf8(path) else { return INVALID_PATH as i32 };
    if path.contains('\0') {
        return INVALID_PATH as i32;
    }
    std::fs::write(path, contents).map_or_else(|error| code_of(&error) as i32, |()| 0)
}

/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_int_to_string(value: i64, out: *mut PacoStr) {
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, text::int_to_string(value).as_bytes());
}

/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_uint_to_string(value: u64, out: *mut PacoStr) {
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, text::uint_to_string(value).as_bytes());
}

/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_bool_to_string(value: i8, out: *mut PacoStr) {
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, text::bool_to_string(value != 0).as_bytes());
}

/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_float_to_string(value: f64, code: i32, out: *mut PacoStr) {
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, paco_runtime::format_float_code(value, code).as_bytes());
}

/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_char_to_string(value: u32, out: *mut PacoStr) {
    let (buf, len) = text::encode_char(value);
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, &buf[..len]);
}

pub use paco_runtime::{FLOAT_CODE_F32, FLOAT_CODE_F64};

#[unsafe(no_mangle)]
pub extern "C" fn paco_float_to_f64(bits: u32, code: i32) -> f64 {
    paco_runtime::float_to_f64(bits, code)
}

#[unsafe(no_mangle)]
pub extern "C" fn paco_float_from_f64(value: f64, code: i32) -> u32 {
    paco_runtime::float_from_f64(value, code)
}

unsafe extern "C" {
    static __paco_entry_returns_value: i8;
    fn __paco_entry() -> i64;
}

/// A real Paco program's own compiled object always defines
/// `__paco_entry`/`__paco_entry_returns_value` (paco-codegen-cranelift/llvm
/// emit them), so `paco-link` never needs these. `cargo test`/`cargo build`
/// of this crate on its own does need them, since it pulls in `paco_rt_main`
/// without a program behind it; `runtime/.cargo/config.toml` supplies
/// `/alternatename:` linker flags on the msvc target pointing at these.
#[cfg(windows)]
#[unsafe(no_mangle)]
extern "C" fn paco_rt_no_program() -> i64 {
    0
}

#[cfg(windows)]
#[unsafe(no_mangle)]
static paco_rt_no_program_value: i8 = 0;

static ARGS: std::sync::OnceLock<Vec<Vec<u8>>> = std::sync::OnceLock::new();

#[unsafe(no_mangle)]
pub extern "C" fn paco_arg_count() -> i64 {
    ARGS.get().map_or(0, Vec::len) as i64
}

/// # Safety
/// `out` must point to writable memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_arg_at(index: i64, out: *mut PacoStr) {
    let arg = usize::try_from(index).ok().and_then(|index| ARGS.get()?.get(index));
    // SAFETY: the caller guarantees `out` points to writable `PacoStr`
    // storage, which nothing else refers to during this call.
    write_str(unsafe { &mut *out }, arg.map_or(&[][..], Vec::as_slice));
}

/// The process entry the linker routes `main` to: starts the runtime, runs
/// the compiled program and turns its result into the exit code.
///
/// # Safety
/// `argv` must hold `argc` NUL-terminated strings, as the C runtime passes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn paco_rt_main(argc: i32, argv: *const *const u8, _envp: *const *const u8) -> i32 {
    let args = (0..argc.max(0) as usize)
        // SAFETY: `index < argc`, and the caller guarantees `argv` holds `argc`
        // pointers to NUL-terminated strings.
        .map(|index| unsafe { std::ffi::CStr::from_ptr((*argv.add(index)).cast()) }.to_bytes().to_vec())
        .collect();
    let _ = ARGS.set(args);
    crate::paco_rt_init();
    // SAFETY: the program linked with this runtime defines `__paco_entry` as
    // its compiled entry point, taking nothing and returning `i64` (a test
    // build on Windows routes it to `paco_rt_no_program`, the same shape).
    let result = unsafe { __paco_entry() };
    flush_stdout();
    if paco_runtime::take_unwinding().is_some() {
        std::process::exit(101);
    }
    // SAFETY: the same program defines `__paco_entry_returns_value` as an
    // initialized, never-written `i8` (or the test build routes it to
    // `paco_rt_no_program_value`), so the read is in bounds and races nothing.
    if unsafe { std::ptr::read_volatile(&raw const __paco_entry_returns_value) } != 0 { result as i32 } else { 0 }
}

/// Flushes buffered stdout and ends the process with `code`, without
/// running any pending Paco destructor (`std::process::exit`'s own
/// documented behavior).
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_exit(code: i32) -> ! {
    flush_stdout();
    std::process::exit(code)
}

#[cfg(all(target_env = "gnu", target_arch = "x86_64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_start() -> ! {
    core::arch::naked_asm!(
        "xor ebp, ebp",
        "mov r9, rdx",
        "pop rsi",
        "mov rdx, rsp",
        "and rsp, -16",
        "push rax",
        "push rsp",
        "xor r8d, r8d",
        "xor ecx, ecx",
        "lea rdi, [rip + {main}]",
        "call qword ptr [rip + __libc_start_main@GOTPCREL]",
        "hlt",
        main = sym paco_rt_main,
    )
}

#[cfg(all(target_env = "gnu", target_arch = "aarch64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub extern "C" fn paco_rt_start() -> ! {
    core::arch::naked_asm!(
        "mov x29, #0",
        "mov x30, #0",
        "mov x5, x0",
        "ldr x1, [sp]",
        "add x2, sp, #8",
        "mov x6, sp",
        "mov x3, #0",
        "mov x4, #0",
        "adrp x0, {main}",
        "add x0, x0, :lo12:{main}",
        "bl __libc_start_main",
        "brk #0",
        main = sym paco_rt_main,
    )
}
