//! A document worker (`abi/pdfipc.rs`): a program's side of one. The program brings the document's bytes; `pdfd`, a process of
//! its own, reads and draws it.
use crate::pdfipc::{self as ipc, Answer, Ask, Shared};
use crate::sysabi::{self, Errno};
use crate::{chan_read, chan_wait, chan_write, checked, handle_close, mmap_shm, munmap, syscall};
use core::ptr::{addr_of_mut, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};

/// A worker. It ends when this is dropped.
pub struct Worker { h: u32, mem: *mut u8, nr: u32 }

impl Worker {
    pub fn start() -> Result<Worker, Errno> {
        let r = checked(syscall(sysabi::SYS_HELPER, sysabi::HELPER_PDF, 0))?;
        let (h, id) = (r as u32, (r >> 32) as u32);
        match mmap_shm(id, ipc::PAGES as usize, true, false) {
            Ok(mem) => Ok(Worker { h, mem, nr: 0 }),
            Err(e) => { let _ = handle_close(h); Err(e) }
        }
    }
    /// The handle that has something to read when there is an answer.
    pub fn handle(&self) -> u32 { self.h }

    /// Sends a request (its number is filled in and returned) with a text of at most `TEXT_MAX` bytes. One at a time.
    pub fn ask(&mut self, mut q: Ask, text: &str) -> Result<u32, Errno> {
        if text.len() > ipc::TEXT_MAX { return Err(Errno::TooBig); }
        self.nr += 1;
        q.nr = self.nr;
        let s = self.mem as *mut Shared;
        unsafe { wv(addr_of_mut!((*s).asked), self.nr) };
        fence(Ordering::SeqCst);
        let mut b = [0u8; ipc::ASK + ipc::TEXT_MAX];
        b[..ipc::ASK].copy_from_slice(&q.bytes());
        b[ipc::ASK..ipc::ASK + text.len()].copy_from_slice(text.as_bytes());
        chan_write(self.h, &b[..ipc::ASK + text.len()], &[])?;
        Ok(self.nr)
    }
    /// The answer, if it is there, with the text that goes with it. An error: the worker is gone.
    pub fn answer<'b>(&self, text: &'b mut [u8; ipc::TEXT_MAX]) -> Result<Option<(Answer, &'b str)>, Errno> {
        let mut b = [0u8; ipc::ANSWER + ipc::TEXT_MAX];
        let n = match chan_read(self.h, &mut b, &mut []) { Ok((n, _)) => n, Err(Errno::Again) => return Ok(None), Err(e) => return Err(e) };
        let a = Answer::from(&b[..n]).filter(|a| a.nr == self.nr).ok_or(Errno::Inval)?;
        fence(Ordering::SeqCst);
        let len = n - ipc::ANSWER;
        text[..len].copy_from_slice(&b[ipc::ANSWER..n]);
        Ok(Some((a, core::str::from_utf8(&text[..len]).unwrap_or(""))))
    }
    /// Sends a request and waits for its answer, at most so long. An error: it did not come; the worker is of no more use.
    pub fn wait<'b>(&mut self, q: Ask, say: &str, text: &'b mut [u8; ipc::TEXT_MAX], ms: u64) -> Result<(Answer, &'b str), Errno> {
        self.ask(q, say)?;
        chan_wait(&[self.h], ms)?;
        self.answer(text)?.ok_or(Errno::Again)
    }
    /// Gives up the request that is being worked on.
    pub fn stop(&mut self) {
        let s = self.mem as *mut Shared;
        unsafe { wv(addr_of_mut!((*s).stop), self.nr) };
    }
    /// Copies out of the shared memory, from byte `at` of the data on; false if there is not so much of it.
    pub fn take(&self, at: usize, to: &mut [u8]) -> bool {
        let fits = at.checked_add(to.len()).is_some_and(|end| end <= ipc::DATA_BYTES);
        if fits { unsafe { core::ptr::copy_nonoverlapping(self.mem.add(ipc::DATA_AT + at), to.as_mut_ptr(), to.len()) }; }
        fits
    }
    /// Puts a part of the document there, for `PART`.
    pub fn put(&mut self, at: usize, b: &[u8]) -> bool {
        let fits = at.checked_add(b.len()).is_some_and(|end| end <= ipc::DATA_BYTES);
        if fits { unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.mem.add(ipc::DATA_AT + at), b.len()) }; }
        fits
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
        let _ = handle_close(self.h);
        let _ = munmap(self.mem, ipc::BYTES);
    }
}
