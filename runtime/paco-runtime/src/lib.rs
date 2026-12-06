//! Paco runtime: M:N task scheduler and channels.

mod abandon;
mod blocking;
mod channel;
mod float;
mod io;
mod join;
mod locals;
mod scheduler;
pub mod sort;
mod stdout;
mod sync;
mod task;
pub mod text;

pub use abandon::{Isolated, Suspend, abandon, isolate, take_abandoned};
pub use channel::{Receiver, RecvError, SendError, Sender, channel};
pub use float::{FLOAT_CODE_F32, FLOAT_CODE_F64, float_from_f64, float_to_f64, format_float, format_float_code};
#[cfg(unix)]
pub use io::Interest;
pub use io::Source;
pub use join::{JoinHandle, TaskPanic, spawn};
pub use locals::{
    Release, current_generator, innermost_recording, replace_current_generator, start_recording, stop_recording,
};
pub use scheduler::Runtime;
pub use stdout::{flush_stdout, write_line};
pub use task::yield_now;
