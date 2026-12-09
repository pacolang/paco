//! Paco runtime: M:N task scheduler and channels.

mod blocking;
mod channel;
mod float;
mod io;
mod join;
mod locals;
pub mod raw_channel;
mod scheduler;
pub mod sort;
mod stdout;
mod sync;
mod task;
pub mod text;

pub use channel::{Receiver, RecvError, SendError, Sender, channel};
pub use float::{FLOAT_CODE_F32, FLOAT_CODE_F64, float_from_f64, float_to_f64, format_float, format_float_code};
#[cfg(unix)]
pub use io::Interest;
pub use io::Source;
pub use join::{JoinHandle, TaskPanic, spawn};
pub use locals::{
    Release, current_generator, enter_cleanup, innermost_recording, leave_cleanup, paco_rt_unwinding_count,
    replace_current_generator, start_recording, start_unwinding, stop_recording, take_unwinding, unwinding,
};
pub use scheduler::Runtime;
pub use stdout::{flush_stdout, write_line};
pub use task::yield_now;
