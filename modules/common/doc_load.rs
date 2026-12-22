//! Loading a document image: in place where the node image keeps it
//! readable (`program:<slot>`, a microcontroller's flash), else through the
//! FS contract.
//!
//! The image is named by a path: a file on Linux, `asset://<name>` in the
//! browser, where the bundle's asset bank serves it. A browser read can
//! report "not yet" (`RETRY`) while the bytes arrive, which wakes the
//! reader when they have: loading is a poll, called on each step until the
//! image is whole or has failed.

use super::abi::contracts::storage::fs;
use super::abi::kernel_abi::answer;
use super::abi::SyscallTable;
use super::draw::fixed;

pub const MAX_PATH: usize = 160;
const CHUNK: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Load {
    /// Still reading.
    Pending,
    /// The image is whole: this many bytes.
    Done(usize),
    /// No path, the file could not be opened, or it does not fit (`buf`
    /// then holds its start).
    Failed,
}

#[repr(C)]
pub struct Loader {
    pub path: [u8; MAX_PATH],
    pub path_len: usize,
    fd: i32,
    len: usize,
    state: u8,
}

const ST_IDLE: u8 = 0;
const ST_READING: u8 = 1;
const ST_DONE: u8 = 2;
const ST_FAILED: u8 = 3;

impl Loader {
    /// Set the path from a param's bytes.
    pub fn set_path(&mut self, p: &[u8]) {
        let n = p.len().min(MAX_PATH);
        fixed::put(&mut self.path, 0, fixed::at(p, ..n));
        self.path_len = n;
        self.fd = -1;
    }

    /// Read on into `buf`. Call until it is not `Pending`.
    pub fn poll(&mut self, sys: &SyscallTable, buf: &mut [u8]) -> Load {
        match self.state {
            ST_DONE => return Load::Done(self.len),
            ST_FAILED => return Load::Failed,
            _ => {}
        }
        if self.path_len == 0 {
            self.state = ST_FAILED;
            return Load::Failed;
        }
        if self.state == ST_IDLE {
            // An image the node image keeps readable (a program of the
            // instance, flash on a microcontroller): copied as it is.
            let path = fixed::at(&self.path, ..self.path_len);
            match unsafe { fluxor_rt::asset::open(sys, path) } {
                Ok(fluxor_rt::asset::Asset::InPlace(bytes)) => {
                    for (d, b) in buf.iter_mut().zip(bytes) {
                        *d = *b;
                    }
                    if bytes.len() > buf.len() {
                        self.state = ST_FAILED;
                        return Load::Failed;
                    }
                    self.len = bytes.len();
                    self.state = ST_DONE;
                    return Load::Done(self.len);
                }
                Ok(fluxor_rt::asset::Asset::Fs(_)) => {}
                _ => {
                    self.state = ST_FAILED;
                    return Load::Failed;
                }
            }
            let mut p = [0u8; MAX_PATH];
            fixed::put(&mut p, 0, fixed::at(&self.path, ..self.path_len));
            let fd = unsafe {
                (sys.provider_call)(
                    -1,
                    fs::OPEN,
                    p.as_mut_ptr(),
                    self.path_len,
                    core::ptr::null_mut(),
                    0,
                )
            };
            if pending(fd) {
                return Load::Pending;
            }
            if fd < 0 {
                self.state = ST_FAILED;
                return Load::Failed;
            }
            self.fd = fd;
            self.len = 0;
            self.state = ST_READING;
        }
        loop {
            if self.len >= buf.len() {
                // Full: anything more means the image does not fit.
                let mut probe = 0u8;
                let r = unsafe {
                    (sys.provider_call)(self.fd, fs::READ, core::ptr::null_mut(), 0, &mut probe, 1)
                };
                if pending(r) {
                    return Load::Pending;
                }
                return self.finish(sys, r == 0);
            }
            let want = (buf.len() - self.len).min(CHUNK);
            let r = unsafe {
                (sys.provider_call)(
                    self.fd,
                    fs::READ,
                    core::ptr::null_mut(),
                    0,
                    buf.as_mut_ptr().add(self.len),
                    want,
                )
            };
            if pending(r) {
                return Load::Pending;
            }
            if r < 0 {
                return self.finish(sys, false);
            }
            if r == 0 {
                return self.finish(sys, self.len > 0);
            }
            self.len += r as usize;
        }
    }

    fn finish(&mut self, sys: &SyscallTable, ok: bool) -> Load {
        unsafe {
            (sys.provider_call)(
                self.fd,
                fs::CLOSE,
                core::ptr::null_mut(),
                0,
                core::ptr::null_mut(),
                0,
            )
        };
        self.fd = -1;
        if ok {
            self.state = ST_DONE;
            Load::Done(self.len)
        } else {
            self.state = ST_FAILED;
            Load::Failed
        }
    }
}

/// Whether an FS answer is "not yet": the provider wakes the caller when
/// it has moved.
fn pending(r: i32) -> bool {
    r == answer::RETRY || r == answer::BUSY || r == answer::IN_PROGRESS
}
