//! Per-CPU GDT with kernel and user segments, and a TSS per CPU whose ring-0
//! stack (rsp0) the scheduler retargets at every switch into a user task.
//! Every CPU's GDT has the same layout, so selectors are global.
use alloc::boxed::Box;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Once;
use x86_64::instructions::segmentation::{Segment, CS, DS, ES, SS};
use x86_64::instructions::tables::load_tss;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable, SegmentSelector};
use x86_64::structures::tss::TaskStateSegment;
use x86_64::VirtAddr;

pub const DOUBLE_FAULT_IST: u16 = 0;
pub const MAXCPU: usize = 8;
const STACK_SIZE: usize = 5 * 4096;

pub struct Selectors { pub kcode: SegmentSelector, pub kdata: SegmentSelector, pub udata: SegmentSelector, pub ucode: SegmentSelector, pub tss: SegmentSelector }
static SEL: Once<Selectors> = Once::new();
/// Address of each CPU's TSS (0 = not set up yet).
static TSS: [AtomicU64; MAXCPU] = [const { AtomicU64::new(0) }; MAXCPU];

/// Builds and loads the GDT + TSS for CPU `cpu`. Called once per CPU on that CPU.
pub fn init_cpu(cpu: usize) {
    let stack = Box::leak(alloc::vec![0u8; STACK_SIZE].into_boxed_slice());
    let mut tss = TaskStateSegment::new();
    tss.interrupt_stack_table[DOUBLE_FAULT_IST as usize] = VirtAddr::from_ptr(stack.as_ptr()) + STACK_SIZE as u64;
    let tss: &'static TaskStateSegment = Box::leak(Box::new(tss));
    TSS[cpu].store(tss as *const _ as u64, Ordering::SeqCst);
    let g: &'static mut GlobalDescriptorTable = Box::leak(Box::new(GlobalDescriptorTable::new()));
    let kcode = g.append(Descriptor::kernel_code_segment());
    let kdata = g.append(Descriptor::kernel_data_segment());
    let tss_sel = g.append(Descriptor::tss_segment(tss));
    let udata = g.append(Descriptor::user_data_segment());
    let ucode = g.append(Descriptor::user_code_segment());
    let sel = SEL.call_once(|| Selectors { kcode, kdata, udata, ucode, tss: tss_sel });
    g.load();
    // SAFETY: the table just loaded holds these selectors, and it and the task segment live for ever (leaked boxes).
    unsafe {
        CS::set_reg(sel.kcode);
        SS::set_reg(sel.kdata);
        DS::set_reg(sel.kdata);
        ES::set_reg(sel.kdata);
        load_tss(sel.tss);
    }
}

pub fn init() { init_cpu(0); }

pub fn selectors() -> &'static Selectors { SEL.get().expect("gdt") }

/// Ring-0 stack used when an interrupt arrives from ring 3 on `cpu`.
pub fn set_rsp0(cpu: usize, top: u64) {
    let t = TSS[cpu].load(Ordering::Relaxed) as *mut TaskStateSegment;
    if t.is_null() { return; }
    // SAFETY: `t` is this CPU's task segment (a leaked box); the CPU reads the field only on a switch from ring 3,
    // and only the CPU itself changes it, with interrupts off.
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!((*t).privilege_stack_table[0]), VirtAddr::new(top)) };
}
