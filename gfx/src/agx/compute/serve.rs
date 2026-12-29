//! What a program asks of its worker (`abi/gpuipc.rs`), done with a [`Worker`]. The same for `gpud`, for the tests and for the
//! fuzzer: requests come from a program that may want harm, so nothing in them is believed.
use super::{Error, Use, Worker};
use crate::agx::{shader, venus::device::Host};
use alloc::vec::Vec;
#[path = "../../../../abi/gpuipc.rs"]
pub mod ipc;
use ipc::{Answer, Ask};

/// The memory shared with the program, [`ipc::DATA_BYTES`] long. The program may change it at any time, so it is copied once and
/// looked at then.
pub trait Shared {
    /// The first `n` bytes; `n` is within bounds.
    fn take(&self, n: usize) -> Vec<u8>;
    fn give(&mut self, b: &[u8]);
}
fn taken(m: &impl Shared, n: u32) -> Result<Vec<u8>, Error> { let n = n as usize; if n <= ipc::DATA_BYTES { Ok(m.take(n)) } else { Err(Error::Range) } }

/// Does what `q` asks for, with what came behind it in the message, and says how it went.
pub fn serve<H: Host>(w: &mut Worker<H>, q: &Ask, more: &[u8], m: &mut impl Shared) -> Answer {
    let answer = |state, a, b| Answer { nr: q.nr, state, a, b };
    match done(w, q, more, m) {
        Ok((a, b)) => answer(ipc::DONE, a, b),
        Err(Error::Unknown | Error::Range) => answer(ipc::WRONG, 0, 0),
        Err(Error::Limit | Error::Shader(shader::Error::Limit | shader::Error::Allocation)) => answer(ipc::LIMIT, 0, 0),
        Err(Error::Shader(shader::Error::Unsupported { word, .. } | shader::Error::Invalid { word, .. })) => answer(ipc::SHADER, u32::try_from(word).unwrap_or(u32::MAX), 0),
        Err(Error::Shader(_) | Error::Unsupported) => answer(ipc::SHADER, 0, 0),
        Err(Error::Binding { set, binding }) => answer(ipc::BINDING, set, binding),
        Err(Error::Endless) => answer(ipc::ENDLESS, 0, 0),
        Err(Error::Lost) => answer(ipc::LOST, 0, 0),
    }
}

fn done<H: Host>(w: &mut Worker<H>, q: &Ask, more: &[u8], m: &mut impl Shared) -> Result<(u32, u32), Error> {
    let id = |id| (id, 0);
    match q.op {
        ipc::ABOUT => Ok((if w.device().is_some() { ipc::ON_DEVICE } else { ipc::ON_PROCESSOR }, u32::try_from(w.limits().bytes).unwrap_or(u32::MAX))),
        ipc::BUFFER => w.buffer(q.a.into(), match q.b { ipc::UNIFORM => Use::Uniform, ipc::STORAGE => Use::Storage, _ => return Err(Error::Unknown) }).map(id),
        ipc::DROP => w.drop(q.a).map(|()| (0, 0)),
        ipc::WRITE => { let d = taken(m, q.c)?; w.write(q.a, q.b.into(), &d).map(|()| (0, 0)) }
        ipc::READ => {
            if q.c as usize > ipc::DATA_BYTES { return Err(Error::Range); }
            let mut d = alloc::vec![0; q.c as usize];
            w.read(q.a, q.b.into(), &mut d)?;
            m.give(&d);
            Ok((0, 0))
        }
        ipc::COMPUTE => { let d = taken(m, q.a)?; w.pipeline(&d, core::str::from_utf8(more).map_err(|_| Error::Range)?).map(id) }
        ipc::GROUP => {
            if q.b as usize > ipc::BINDINGS { return Err(Error::Range); }
            let d = taken(m, q.b * 12)?;
            let with: Vec<_> = d.chunks_exact(12).filter_map(ipc::words::<3>).map(|w| (w[0], w[1], w[2])).collect();
            w.group(q.a, &with).map(id)
        }
        ipc::RUN => w.run(q.a, more, [q.b, q.c, q.d]).map(|()| (0, 0)),
        _ => Err(Error::Unknown),
    }
}
