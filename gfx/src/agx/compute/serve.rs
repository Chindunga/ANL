//! What a program asks of its worker (`abi/gpuipc.rs`), done with a [`Worker`]. The same for `gpud`, for the tests and for the
//! fuzzer: requests come from a program that may want harm, so nothing in them is believed.
use super::{wire, Error, Use, With, Worker};
use crate::agx::{pipeline, render::Area, shader, venus::device::{Holds, Host}, Format};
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
    /// More memory for whole pictures, `bytes` long: what the kernel calls `nr` is `id` from now on. False: it cannot be had.
    fn lend(&mut self, _id: u32, _nr: u32, _bytes: usize) -> bool { false }
    /// That memory, only to write into.
    fn lent(&mut self, _id: u32) -> Option<&mut [u8]> { None }
    /// Lets go of it. False: there is none of this number.
    fn unlend(&mut self, _id: u32) -> bool { false }
}
fn taken(m: &impl Shared, n: u32) -> Result<Vec<u8>, Error> { let n = n as usize; if n <= ipc::DATA_BYTES { Ok(m.take(n)) } else { Err(Error::Range) } }

/// Does what `q` asks for, with what came behind it in the message, and says how it went.
pub fn serve<H: Host>(w: &mut Worker<H>, q: &Ask, more: &[u8], m: &mut impl Shared) -> Answer {
    let answer = |state, a, b| Answer { nr: q.nr, state, a, b };
    match done(w, q, more, m) {
        Ok((a, b)) => answer(ipc::DONE, a, b),
        Err(Error::Unknown | Error::Range | Error::Target | Error::Aliased) => answer(ipc::WRONG, 0, 0),
        Err(Error::Limit | Error::Pipeline(pipeline::Error::Limit | pipeline::Error::Allocation) | Error::Shader(shader::Error::Limit | shader::Error::Allocation)) => answer(ipc::LIMIT, 0, 0),
        Err(Error::Shader(shader::Error::Unsupported { word, .. } | shader::Error::Invalid { word, .. })) => answer(ipc::SHADER, u32::try_from(word).unwrap_or(u32::MAX), 0),
        Err(Error::Shader(_) | Error::Unsupported) => answer(ipc::SHADER, 0, 0),
        Err(Error::Pipeline(pipeline::Error::Input { location } | pipeline::Error::Output { location })) => answer(ipc::PARTS, location, 0),
        Err(Error::Pipeline(_)) => answer(ipc::PARTS, ipc::NOWHERE, 0),
        Err(Error::Binding { set, binding }) => answer(ipc::BINDING, set, binding),
        Err(Error::Endless) => answer(ipc::ENDLESS, 0, 0),
        Err(Error::Lost) => answer(ipc::LOST, 0, 0),
    }
}

fn done<H: Host>(w: &mut Worker<H>, q: &Ask, more: &[u8], m: &mut impl Shared) -> Result<(u32, u32), Error> {
    let id = |id| (id, 0);
    match q.op {
        ipc::ABOUT if q.a == ipc::OF_ABILITIES => {
            let words = w.abilities().words();
            m.give(&words.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            Ok((words.len() as u32, 0))
        }
        ipc::ABOUT => Ok((if w.device().is_some() { ipc::ON_DEVICE } else { ipc::ON_PROCESSOR }, u32::try_from(if q.a == ipc::OF_IMAGES { w.limits().images } else { w.limits().bytes }).unwrap_or(u32::MAX))),
        ipc::BUFFER => w.buffer(q.a.into(), match q.b { ipc::UNIFORM => Use::Uniform, ipc::STORAGE => Use::Storage, ipc::VERTEX => Use::Vertex, ipc::INDEX => Use::Index, _ => return Err(Error::Unknown) }).map(id),
        ipc::DROP => if m.unlend(q.a) { Ok((0, 0)) } else { w.drop(q.a).map(|()| (0, 0)) },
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
            let with: Vec<_> = d.chunks_exact(12).filter_map(ipc::words::<3>).map(|w| (w[0], w[1], With::Buffer(w[2]))).collect();
            w.group(q.a, &with).map(id)
        }
        ipc::RUN => w.run(q.a, more, [q.b, q.c, q.d]).map(|()| (0, 0)),
        ipc::RUN_COUNTED => w.run_counted(q.a, more, (q.b, q.c)).map(|()| (0, 0)),
        ipc::IMAGE => {
            let holds = match q.c {
                ipc::RGBA => Holds::Color(Format::Rgba8), ipc::BGRA => Holds::Color(Format::Bgra8), ipc::HALVES => Holds::Color(Format::Rgba16F),
                ipc::DEPTH => Holds::Depth, ipc::DEPTH_MARKS => Holds::DepthStencil, _ => return Err(Error::Unknown),
            };
            match holds { Holds::Color(f) if q.d > 1 => w.texture(q.a, q.b, f, q.d), _ if q.d > 1 => Err(Error::Unknown), _ => w.image(q.a, q.b, holds) }.map(id)
        }
        ipc::UPLOAD => { let (part, n) = part(q, w.pixel(q.a)?, ipc::DATA_BYTES)?; let d = taken(m, n)?; w.upload_level(q.a, q.d, part, &d).map(|()| (0, 0)) }
        ipc::DOWNLOAD => { let (part, n) = part(q, w.pixel(q.a)?, ipc::DATA_BYTES)?; let mut d = alloc::vec![0; n as usize]; w.download_level(q.a, q.d, part, &mut d)?; m.give(&d); Ok((0, 0)) }
        ipc::LEND => {
            let bytes = Some(q.b as usize).filter(|n| (1..=ipc::LENT_BYTES).contains(n)).ok_or(Error::Range)?;
            let nr = w.number()?;
            if m.lend(nr, q.a, bytes) { Ok((nr, 0)) } else { Err(Error::Limit) }
        }
        ipc::SHOW => {
            let (part, n) = part(q, w.pixel(q.a)?, ipc::LENT_BYTES)?;
            let to = m.lent(q.d).ok_or(Error::Unknown)?.get_mut(..n as usize).ok_or(Error::Range)?;
            w.download_level(q.a, 0, part, to).map(|()| (0, 0))
        }
        ipc::RENDER => {
            let (vertex, both) = (q.a as usize, q.a.checked_add(q.b).ok_or(Error::Range)?);
            let d = taken(m, both.checked_add(q.c).ok_or(Error::Range)?)?;
            let (modules, how) = d.split_at(both as usize);
            let (v, f) = modules.split_at(vertex);
            let (of_v, of_f) = core::str::from_utf8(more).ok().and_then(|n| n.split_once('\0')).ok_or(Error::Range)?;
            w.render((v, of_v), (f, of_f), wire::read_drawing(how).ok_or(Error::Range)?).map(id)
        }
        ipc::GROUP_OF => {
            if q.b as usize > ipc::BINDINGS * wire::WITH { return Err(Error::Range); }
            let with = wire::read_group(&taken(m, q.b)?).ok_or(Error::Range)?;
            w.group(q.a, &with).map(id)
        }
        ipc::PASS => { let p = wire::read_pass(&taken(m, q.a)?).ok_or(Error::Range)?; w.pass(&p).map(|()| (0, 0)) }
        ipc::COPY => {
            let [level, x, y, width, height, to_level, to_x, to_y] = ipc::words::<8>(more).ok_or(Error::Range)?;
            let area = Area::new(x as usize, y as usize, width as usize, height as usize).map_err(|_| Error::Range)?;
            w.copy((q.a, level), area, (q.b, to_level), (to_x, to_y)).map(|()| (0, 0))
        }
        _ => Err(Error::Unknown),
    }
}
/// The part of an image a request is about, and its bytes, `pixel` for each: no more than `most`.
fn part(q: &Ask, pixel: usize, most: usize) -> Result<(Area, u32), Error> {
    let (x, y, w, h) = (q.b & 0xFFFF, q.b >> 16, q.c & 0xFFFF, q.c >> 16);
    let n = (w * h).checked_mul(pixel as u32).filter(|n| *n as usize <= most).ok_or(Error::Range)?;
    Ok((Area::new(x as usize, y as usize, w as usize, h as usize).map_err(|_| Error::Range)?, n))
}
