//! A file read across steps.
//!
//! On wasm the FS provider is `fetch()`-backed: `OPEN` and `READ` answer
//! `RETRY` while the bytes are on their way, and only the end of the
//! file answers 0. A reader that took any answer `<= 0` as the end would
//! read a fetched file as empty or cut short. This one keeps the file
//! open across steps: `read` gives each chunk the provider has to its
//! consumer and answers `Pending` on `RETRY`, and the caller calls again
//! next step with the same path, its own state where it left it. A file
//! the node keeps readable (an asset, a Linux file) is read whole in one
//! call, as before.
//!
//! Self-contained beside `abi` (`fluxor_abi`).

use super::abi::contracts::storage::fs;
use super::abi::kernel_abi::answer;
use super::abi::SyscallTable;

/// The longest path opened.
const PATH_MAX: usize = 1024;

/// What a read has come to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Got {
    /// Bytes still on their way: call again next step.
    Pending,
    /// The file is whole: this many bytes were given to the consumer.
    Done(usize),
    /// The consumer refused a chunk (the file does not fit).
    Over,
    /// The file cannot be opened or read.
    Failed,
}

/// One file being read; the caller reads one file at a time.
pub struct StepRead {
    /// The open file's handle plus one (0: none), so a zeroed reader (an
    /// instance's state starts zeroed) holds no file.
    h: i32,
    /// Bytes given to the consumer so far.
    len: usize,
    /// The path's hash while a read is under way (0: none).
    key: u64,
}

impl Default for StepRead {
    fn default() -> StepRead {
        StepRead::new()
    }
}

fn hash(path: &[u8]) -> u64 {
    path.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| {
        (h ^ c as u64).wrapping_mul(0x0100_0000_01b3)
    }) | 1
}

impl StepRead {
    pub const fn new() -> StepRead {
        StepRead {
            h: 0,
            len: 0,
            key: 0,
        }
    }

    /// Whether the next `read` of `path` starts it afresh (none of it has
    /// been given to a consumer): the caller's own state for it starts
    /// then.
    pub fn fresh(&self, path: &[u8]) -> bool {
        self.key != hash(path) || (self.h == 0 && self.len == 0)
    }

    fn close(&mut self, sys: &SyscallTable) {
        if self.h > 0 {
            unsafe {
                (sys.provider_call)(
                    self.h - 1,
                    fs::CLOSE,
                    core::ptr::null_mut(),
                    0,
                    core::ptr::null_mut(),
                    0,
                )
            };
        }
        self.h = 0;
        self.len = 0;
        self.key = 0;
    }

    /// Give up the read under way, if any.
    pub fn cancel(&mut self, sys: &SyscallTable) {
        self.close(sys);
    }

    /// Read the file at `path` on, into `chunk` a piece at a time, each
    /// given to `take` with its offset in the file; `take` answers false
    /// when it cannot hold it. At most `limit` bytes are read: a file
    /// that reaches it is `Done(limit)`.
    pub fn read(
        &mut self,
        sys: &SyscallTable,
        path: &[u8],
        chunk: &mut [u8],
        limit: usize,
        mut take: impl FnMut(usize, &[u8]) -> bool,
    ) -> Got {
        let key = hash(path);
        if self.key != key {
            // Another file: the one under way (a compile started over) is
            // given up.
            self.close(sys);
            self.key = key;
        }
        if self.h == 0 {
            let mut p = [0u8; PATH_MAX];
            let n = path.len().min(PATH_MAX);
            p[..n].copy_from_slice(&path[..n]);
            let fd = unsafe {
                (sys.provider_call)(-1, fs::OPEN, p.as_mut_ptr(), n, core::ptr::null_mut(), 0)
            };
            if fd == answer::RETRY {
                return Got::Pending;
            }
            if fd < 0 {
                self.close(sys);
                return Got::Failed;
            }
            self.h = fd + 1;
            self.len = 0;
        }
        loop {
            if self.len >= limit {
                let n = self.len;
                self.close(sys);
                return Got::Done(n);
            }
            let want = (limit - self.len).min(chunk.len());
            let r = unsafe {
                (sys.provider_call)(
                    self.h - 1,
                    fs::READ,
                    core::ptr::null_mut(),
                    0,
                    chunk.as_mut_ptr(),
                    want,
                )
            };
            if r == answer::RETRY {
                return Got::Pending;
            }
            if r < 0 {
                self.close(sys);
                return Got::Failed;
            }
            if r == 0 {
                let n = self.len;
                self.close(sys);
                return Got::Done(n);
            }
            let r = (r as usize).min(want);
            if !take(self.len, &chunk[..r]) {
                self.close(sys);
                return Got::Over;
            }
            self.len += r;
        }
    }
}
