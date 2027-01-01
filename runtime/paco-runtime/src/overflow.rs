//! Reports a stack overflow in a task or in `main`, which would otherwise
//! end the process with a bare signal, and ends the process.

use std::cell::Cell;
use std::io::Write;

use crate::locals::Locals;
use crate::stack::StackFrame;

thread_local! {
    /// The locals of a thread with a [`ThreadGuard`], null on any other. It has
    /// no destructor and no lazy initialization, so the handler may read it.
    static LOCALS: Cell<*const Locals> = const { Cell::new(std::ptr::null()) };
}

/// Lets the thread that created it report an overflow of the tasks it runs,
/// until dropped.
pub struct ThreadGuard {
    _platform: platform::ThreadGuard,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl ThreadGuard {
    #[must_use = "dropping the guard ends the reporting"]
    pub fn install() -> Self {
        LOCALS.with(|cell| cell.set(crate::locals::address()));
        Self { _platform: platform::ThreadGuard::install(), _not_send: std::marker::PhantomData }
    }
}

impl Drop for ThreadGuard {
    fn drop(&mut self) {
        LOCALS.with(|cell| cell.set(std::ptr::null()));
    }
}

/// The stack of the task this thread is running, if it `matches`. Safe to
/// call from a signal handler.
fn running_stack(matches: impl Fn(&StackFrame) -> bool) -> Option<StackFrame> {
    let locals = LOCALS.with(Cell::get);
    if locals.is_null() {
        return None;
    }
    // SAFETY: a non-null `LOCALS` points to this thread's own locals, alive
    // until the thread ends, after its guard is dropped. The code this
    // interrupted may have them mutably borrowed, so only the field is read,
    // through a raw pointer; it is a single word, written whole.
    let stack = unsafe { std::ptr::read_volatile(&raw const (*locals).stack) };
    // SAFETY: a non-null `stack` is in the `TaskEntry` the worker holds.
    unsafe { stack.as_ref() }.copied().filter(matches)
}

/// Whose stack overflowed.
#[derive(Clone, Copy)]
enum Overflowed {
    /// A task, whose size the program chose or not.
    Task {
        chosen: bool,
    },
    Main,
}

/// The message, built without allocating: the thread that overflowed may hold
/// the allocator's lock.
fn with_message(overflowed: Overflowed, size: usize, write: impl FnOnce(&[u8])) {
    let mut buffer = [0u8; 160];
    let mut rest = &mut buffer[..];
    let (place, remedy) = match overflowed {
        Overflowed::Task { chosen: false } => ("a task", "raise it with PACO_TASK_STACK"),
        Overflowed::Task { chosen: true } => ("a task", "raise the size given to task::with_stack"),
        Overflowed::Main => ("main", "recurse in a task, with a stack chosen by task::with_stack"),
    };
    let _ = writeln!(rest, "fatal: stack overflow in {place} (stack size {size} bytes); {remedy}");
    let unused = rest.len();
    write(&buffer[..buffer.len() - unused]);
}

#[cfg(all(test, windows))]
pub(crate) use platform::HANDLER_STACK;
pub(crate) use platform::{page_size, reserve_handler_stack};

/// Has the calling thread, the process's main one, report an overflow of its
/// stack as a task does.
pub fn watch_main_thread() {
    platform::watch_main_thread();
}

#[cfg(unix)]
mod platform {
    use std::sync::OnceLock;

    use corosensei::stack::{DefaultStack, Stack};

    const SIGNALS: [libc::c_int; 2] = [libc::SIGSEGV, libc::SIGBUS];
    /// What each of `SIGNALS` did before.
    static PREVIOUS: [OnceLock<libc::sigaction>; 2] = [OnceLock::new(), OnceLock::new()];

    pub(crate) fn page_size() -> usize {
        // SAFETY: `sysconf` only reads its argument.
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
    }

    /// The handler has a stack of its own, so a task's needs no room for it.
    pub(crate) fn reserve_handler_stack() {}

    /// Where the main thread's stack ends and how large it may grow.
    struct MainStack {
        limit: usize,
        size: usize,
    }

    static MAIN: OnceLock<MainStack> = OnceLock::new();

    /// How far from the end of the main thread's stack a fault still counts as
    /// an overflow of it: the system grows it on demand, so its end is where
    /// it stops growing, and a large frame may reach past that.
    const MAIN_REACH: usize = 1024 * 1024;

    pub(super) fn watch_main_thread() {
        let Some(stack) = main_stack() else { return };
        if MAIN.set(stack).is_ok() {
            // The handler's stack lasts as long as the main thread.
            std::mem::forget(ThreadGuard::install());
        }
    }

    /// The stack ends where the limit of the process lets it grow to, below
    /// its top, which is where the kernel put the name of the executable.
    /// `pthread_getattr_np` would read `/proc/self/maps`: there may be no
    /// `/proc`, and `qemu-x86_64` on an ARM host faults on that read.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn main_stack() -> Option<MainStack> {
        // SAFETY: `getauxval` only reads what the kernel gave the process, and
        // a zeroed `rlimit` is a valid out-parameter.
        let (name, read, rlimit) = unsafe {
            let mut rlimit: libc::rlimit = std::mem::zeroed();
            let read = libc::getrlimit(libc::RLIMIT_STACK, &mut rlimit);
            (libc::getauxval(libc::AT_EXECFN) as usize, read, rlimit)
        };
        // Without a limit, the stack ends only when memory does.
        if name == 0 || read != 0 || rlimit.rlim_cur == libc::RLIM_INFINITY {
            return None;
        }
        let size = usize::try_from(rlimit.rlim_cur).ok()?;
        let top = name.checked_next_multiple_of(page_size())?;
        Some(MainStack { limit: top.checked_sub(size)?, size })
    }

    #[cfg(target_vendor = "apple")]
    fn main_stack() -> Option<MainStack> {
        // SAFETY: both only read what the system knows of the calling thread.
        let (base, size) = unsafe {
            let thread = libc::pthread_self();
            (libc::pthread_get_stackaddr_np(thread) as usize, libc::pthread_get_stacksize_np(thread))
        };
        Some(MainStack { limit: base.checked_sub(size)?, size })
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    fn main_stack() -> Option<MainStack> {
        None
    }

    /// The stack the handler runs on, since the thread's own has no room left.
    pub(super) struct ThreadGuard(Option<DefaultStack>);

    impl ThreadGuard {
        pub(super) fn install() -> Self {
            static HANDLER: std::sync::Once = std::sync::Once::new();
            HANDLER.call_once(install_handler);

            // SAFETY: a zeroed `stack_t` is a valid out-parameter, and a null
            // first argument only queries.
            let current = unsafe {
                let mut current: libc::stack_t = std::mem::zeroed();
                libc::sigaltstack(std::ptr::null(), &mut current);
                current
            };
            // AddressSanitizer gives each thread one, and frees it itself.
            if current.ss_flags & libc::SS_DISABLE == 0 {
                return Self(None);
            }
            let size = handler_stack_size();
            let Ok(stack) = DefaultStack::new(size) else { return Self(None) };
            let ours =
                libc::stack_t { ss_sp: (stack.base().get() - size) as *mut libc::c_void, ss_flags: 0, ss_size: size };
            // SAFETY: `ours` is the writable part of `stack`, above its guard
            // page, which nothing else uses and which outlives its use: `drop`
            // disables it before `stack` is unmapped.
            unsafe { libc::sigaltstack(&ours, std::ptr::null_mut()) };
            Self(Some(stack))
        }
    }

    impl Drop for ThreadGuard {
        fn drop(&mut self) {
            if self.0.is_some() {
                let none =
                    libc::stack_t { ss_sp: std::ptr::null_mut(), ss_flags: libc::SS_DISABLE, ss_size: libc::SIGSTKSZ };
                // SAFETY: disabling the alternate stack needs only `ss_flags`
                // (macOS checks the size too); no handler runs on it now.
                unsafe { libc::sigaltstack(&none, std::ptr::null_mut()) };
            }
        }
    }

    /// Room for the handler and for the registers the kernel saves, whose size
    /// depends on the processor.
    fn handler_stack_size() -> usize {
        const HANDLER: usize = 64 * 1024;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: `getauxval` only reads its argument, and answers 0 for an unknown one.
        let registers = unsafe { libc::getauxval(libc::AT_MINSIGSTKSZ) as usize };
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let registers = 0;
        (HANDLER + registers).next_multiple_of(page_size())
    }

    fn install_handler() {
        for (signal, previous) in SIGNALS.into_iter().zip(&PREVIOUS) {
            // SAFETY: a zeroed `sigaction` is a valid one, filled in below with
            // a handler of the type `SA_SIGINFO` asks for; `signal` is valid.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_fault as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, &action, &mut old) == 0 {
                    let _ = previous.set(old);
                }
            }
        }
    }

    /// Reports the overflow and ends the process, with functions that are safe
    /// in a signal handler.
    fn end(overflowed: super::Overflowed, size: usize) -> ! {
        super::with_message(overflowed, size, |message| {
            // SAFETY: `message` is a live byte slice.
            unsafe { libc::write(libc::STDERR_FILENO, message.as_ptr().cast(), message.len()) };
        });
        // SAFETY: `abort` has no preconditions.
        unsafe { libc::abort() };
    }

    /// Only calls functions that are safe in a signal handler.
    unsafe extern "C" fn on_fault(signal: libc::c_int, info: *mut libc::siginfo_t, _context: *mut libc::c_void) {
        // SAFETY: the kernel passes a valid `siginfo_t`, which for these
        // signals holds the address of the fault.
        let address = unsafe { (*info).si_addr() } as usize;
        let page = page_size();
        if let Some(stack) = super::running_stack(|stack| (stack.limit..stack.limit + page).contains(&address)) {
            end(super::Overflowed::Task { chosen: stack.chosen }, stack.size);
        }
        if let Some(main) = MAIN.get()
            && (main.limit.saturating_sub(MAIN_REACH)..main.limit.saturating_add(MAIN_REACH)).contains(&address)
        {
            end(super::Overflowed::Main, main.size);
        }
        // Another fault: the instruction runs again on return, and does what it did before this handler.
        let index = SIGNALS.iter().position(|&known| known == signal).unwrap_or(0);
        // SAFETY: a zeroed `sigaction` is the default action, and a stored one
        // came from the kernel.
        unsafe {
            let default: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, PREVIOUS[index].get().unwrap_or(&default), std::ptr::null_mut());
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    mod tests {
        #[test]
        fn the_main_stack_ends_where_the_kernel_mapped_it() {
            let Some(main) = super::main_stack() else { return };
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
            let stack = maps.lines().find(|line| line.ends_with("[stack]")).unwrap();
            let end = usize::from_str_radix(stack.split([' ', '-']).nth(1).unwrap(), 16).unwrap();
            let top = main.limit + main.size;
            assert!(top.abs_diff(end) <= super::page_size(), "top {top:#x}, mapped to {end:#x}");
        }
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::Foundation::EXCEPTION_STACK_OVERFLOW;
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThreadId, GetCurrentThreadStackLimits, SetThreadStackGuarantee, TerminateProcess,
    };

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    /// What the handler may use of the stack that overflowed. One page, what a
    /// stack has by default, is not enough on every processor: the system saves
    /// the registers there before it calls the handler.
    pub(crate) const HANDLER_STACK: u32 = 0x5000;

    pub(crate) fn page_size() -> usize {
        // SAFETY: a zeroed `SYSTEM_INFO` is a valid out-parameter.
        unsafe {
            let mut info: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&mut info);
            info.dwPageSize as usize
        }
    }

    /// Has the stacks this thread creates from now on keep `HANDLER_STACK`
    /// bytes for the handler: corosensei gives each one the guarantee of the
    /// thread that creates it, which need not be the one that runs it.
    pub(crate) fn reserve_handler_stack() {
        let mut size = HANDLER_STACK;
        // SAFETY: `size` is a valid in-out parameter.
        unsafe { SetThreadStackGuarantee(&mut size) };
    }

    /// The main thread and the size of its stack.
    static MAIN: std::sync::OnceLock<(u32, usize)> = std::sync::OnceLock::new();

    pub(super) fn watch_main_thread() {
        let (mut limit, mut base) = (0, 0);
        // SAFETY: both are valid out-parameters, and `GetCurrentThreadId` has
        // no preconditions.
        let thread = unsafe {
            GetCurrentThreadStackLimits(&mut limit, &mut base);
            GetCurrentThreadId()
        };
        if MAIN.set((thread, base - limit)).is_ok() {
            reserve_handler_stack();
            ThreadGuard::install();
        }
    }

    pub(super) struct ThreadGuard;

    impl ThreadGuard {
        pub(super) fn install() -> Self {
            static HANDLER: std::sync::Once = std::sync::Once::new();
            HANDLER.call_once(|| {
                // SAFETY: `on_exception` has the signature the system calls,
                // and is never unloaded.
                unsafe { AddVectoredExceptionHandler(0, Some(on_exception)) };
            });
            Self
        }
    }

    unsafe extern "system" fn on_exception(exception: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes valid pointers to the exception's record.
        let code = unsafe { (*(*exception).ExceptionRecord).ExceptionCode };
        if code != EXCEPTION_STACK_OVERFLOW {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // It runs on the stack that overflowed.
        let here = std::ptr::from_ref(&code) as usize;
        let task = super::running_stack(|stack| (stack.limit..stack.base).contains(&here));
        // SAFETY: `GetCurrentThreadId` has no preconditions.
        let main = || MAIN.get().filter(|(thread, _)| *thread == unsafe { GetCurrentThreadId() });
        let (overflowed, size) = match task {
            Some(stack) => (super::Overflowed::Task { chosen: stack.chosen }, stack.size),
            None => match main() {
                Some(&(_, size)) => (super::Overflowed::Main, size),
                None => return EXCEPTION_CONTINUE_SEARCH,
            },
        };
        super::with_message(overflowed, size, |message| {
            let mut written = 0;
            // SAFETY: `message` is a live byte slice and `written` a valid out-parameter.
            unsafe {
                WriteFile(
                    GetStdHandle(STD_ERROR_HANDLE),
                    message.as_ptr(),
                    message.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
        });
        // SAFETY: the pseudo-handle of the current process is always valid.
        unsafe { TerminateProcess(GetCurrentProcess(), EXCEPTION_STACK_OVERFLOW as u32) };
        EXCEPTION_CONTINUE_SEARCH
    }
}
