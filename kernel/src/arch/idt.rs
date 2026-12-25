use core::sync::atomic::{AtomicU64, Ordering};
use spin::Once;
use x86_64::structures::idt::{InterruptDescriptorTable, InterruptStackFrame, PageFaultErrorCode};

pub static TICKS: AtomicU64 = AtomicU64::new(0);
pub static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);
static IDT: Once<InterruptDescriptorTable> = Once::new();

pub fn init() {
    IDT.call_once(|| {
        let mut idt = InterruptDescriptorTable::new();
        idt.breakpoint.set_handler_fn(breakpoint);
        idt.non_maskable_interrupt.set_handler_fn(non_maskable);
        // SAFETY: the task segment has a stack at this index (`gdt`).
        unsafe { idt.double_fault.set_handler_fn(double_fault).set_stack_index(super::gdt::DOUBLE_FAULT_IST); }
        // Faults go through stubs that keep a user program's general registers for its crash report first.
        // SAFETY: each stub has the entry layout its vector needs (`snap!` below: with an error code or without).
        unsafe {
            idt.page_fault.set_handler_addr(x86_64::VirtAddr::new(snap_page_fault as *const () as u64));
            idt.general_protection_fault.set_handler_addr(x86_64::VirtAddr::new(snap_gp_fault as *const () as u64));
            idt.invalid_opcode.set_handler_addr(x86_64::VirtAddr::new(snap_invalid_opcode as *const () as u64));
            idt.divide_error.set_handler_addr(x86_64::VirtAddr::new(snap_divide_error as *const () as u64));
        }
        // Timer and syscall gate use assembly stubs that can switch tasks.
        // SAFETY: the stubs save the whole register frame and leave through `iretq` (`proc::scheduler`); only the
        // system-call gate may be raised from ring 3.
        unsafe {
            idt[super::pic::OFFSET].set_handler_addr(x86_64::VirtAddr::new(crate::proc::timer_entry()));
            idt[0x80].set_handler_addr(x86_64::VirtAddr::new(crate::proc::syscall_entry()))
                .set_privilege_level(x86_64::PrivilegeLevel::Ring3);
            // Ring 0 only (a program that raises it gets a protection fault): the page-fault handler's sleep.
            idt[0x81].set_handler_addr(x86_64::VirtAddr::new(crate::proc::page_wait_entry()));
        }
        idt[super::pic::OFFSET + 1].set_handler_fn(keyboard);
        for v in (super::pic::OFFSET + 2)..(super::pic::OFFSET + 16) { idt[v].set_handler_fn(spurious); }
        install_lines(&mut idt);
        crate::uirq::install(&mut idt);
        idt[super::pic::OFFSET + 12].set_handler_fn(mouse);
        // Local APIC: per-CPU scheduler timer on the APs, and the spurious vector.
        // SAFETY: as the timer's stub above.
        unsafe { idt[crate::smp::TIMER_VECTOR].set_handler_addr(x86_64::VirtAddr::new(crate::proc::apic_timer_entry())); }
        idt[crate::smp::SPURIOUS_VECTOR].set_handler_fn(apic_spurious);
        idt[crate::smp::FLUSH_VECTOR].set_handler_fn(flush_ipi);
        // SAFETY: as the timer's stub above.
        unsafe { idt[crate::smp::RESCHED_VECTOR].set_handler_addr(x86_64::VirtAddr::new(crate::proc::resched_entry())); }
        idt
    }).load();
}

/// Loads the (shared) IDT on another CPU.
pub fn load() { IDT.get().expect("idt").load(); }

// A fault from ring 3 first copies the 15 general registers to this CPU's slot (`proc::fault_snapshot`), puts
// them back, and goes on to the handler with the stack exactly as the CPU left it; a kernel fault goes straight
// on. With an error code the CPU pushed six words (48 bytes, so 15 pushes leave the stack 8 off 16-byte alignment);
// without one, five (40 bytes, aligned after the pushes).
macro_rules! snap_stub {
    ($stub:ident, $handler:ident, $cs:literal, $pad:literal) => {
        extern "C" { fn $stub(); }
        core::arch::global_asm!(
            concat!(".global ", stringify!($stub)),
            concat!(stringify!($stub), ":"),
            concat!("test qword ptr [rsp + ", $cs, "], 3"),
            "jz 2f",
            "push r15", "push r14", "push r13", "push r12", "push r11", "push r10", "push r9", "push r8",
            "push rbp", "push rdi", "push rsi", "push rdx", "push rcx", "push rbx", "push rax",
            "mov rdi, rsp",
            concat!("sub rsp, ", $pad),
            "cld",
            "call {snap}",
            concat!("add rsp, ", $pad),
            "pop rax", "pop rbx", "pop rcx", "pop rdx", "pop rsi", "pop rdi", "pop rbp",
            "pop r8", "pop r9", "pop r10", "pop r11", "pop r12", "pop r13", "pop r14", "pop r15",
            "2:",
            "jmp {handler}",
            snap = sym crate::proc::fault_snapshot,
            handler = sym $handler,
        );
    };
}
snap_stub!(snap_page_fault, page_fault, "16", "8");
snap_stub!(snap_gp_fault, gp_fault, "16", "8");
snap_stub!(snap_invalid_opcode, invalid_opcode, "8", "0");
snap_stub!(snap_divide_error, divide_error, "8", "0");

extern "x86-interrupt" fn apic_spurious(_f: InterruptStackFrame) {}
extern "x86-interrupt" fn flush_ipi(_f: InterruptStackFrame) { crate::smp::flush_ipi(); }

/// Another processor's panic (`smp::stop_others`), or the hardware's report of a fault it cannot name.
extern "x86-interrupt" fn non_maskable(f: InterruptStackFrame) {
    if crate::smp::STOPPED.load(Ordering::SeqCst) { loop { x86_64::instructions::interrupts::disable(); x86_64::instructions::hlt(); } }
    panic!("non-maskable interrupt at {:#x}: the hardware reports a fault", f.instruction_pointer.as_u64());
}

extern "x86-interrupt" fn breakpoint(_f: InterruptStackFrame) { BREAKPOINTS.fetch_add(1, Ordering::SeqCst); }

extern "x86-interrupt" fn double_fault(f: InterruptStackFrame, _e: u64) -> ! {
    panic!("double fault at {:#x}", f.instruction_pointer.as_u64());
}
extern "x86-interrupt" fn page_fault(mut f: InterruptStackFrame, e: PageFaultErrorCode) {
    let addr = x86_64::registers::control::Cr2::read_raw();
    match crate::proc::demand_fault(&f, addr, e) {
        crate::proc::Resolved::Handled => return,
        crate::proc::Resolved::Wait => { crate::proc::page_wait(); return; }
        crate::proc::Resolved::Oom => { if crate::proc::user_fault_code(&mut f, 14, addr, -23) { return; } }
        crate::proc::Resolved::NotMine => {}
    }
    if crate::proc::user_fault(&mut f, 14, addr) { return; }
    panic!("page fault at {:#x} addr {:#x} {:?}", f.instruction_pointer.as_u64(), addr, e);
}
extern "x86-interrupt" fn gp_fault(mut f: InterruptStackFrame, e: u64) {
    if crate::proc::user_fault(&mut f, 13, e) { return; }
    panic!("general protection fault at {:#x} code {:#x}", f.instruction_pointer.as_u64(), e);
}
extern "x86-interrupt" fn divide_error(mut f: InterruptStackFrame) {
    if crate::proc::user_fault(&mut f, crate::proc::FAULT_DIVIDE, 0) { return; }
    panic!("divide error at {:#x}", f.instruction_pointer.as_u64());
}
extern "x86-interrupt" fn invalid_opcode(mut f: InterruptStackFrame) {
    if crate::proc::user_fault(&mut f, 6, 0) { return; }
    let rip = f.instruction_pointer.as_u64();
    // A failed KCFI check in the kernel: `je +2; ud2` right before an indirect call.
    // SAFETY: the bytes around an instruction the CPU has just fetched in ring 0: mapped kernel code.
    let at = |a: u64| unsafe { core::ptr::read_volatile(a as *const u8) };
    if at(rip - 2) == 0x74 && at(rip - 1) == 0x02 && at(rip) == 0x0F && at(rip + 1) == 0x0B {
        panic!("kernel control-flow integrity violation at {:#x}: an indirect call to a function of the wrong type", rip);
    }
    panic!("invalid opcode at {:#x}", rip);
}
extern "x86-interrupt" fn keyboard(_f: InterruptStackFrame) {
    crate::telemetry::wake();
    crate::entropy::add(1);
    crate::uirq::count(1);
    crate::udrv::ps2_irq();
    super::pic::eoi(1);
}
extern "x86-interrupt" fn mouse(_f: InterruptStackFrame) {
    crate::telemetry::wake();
    crate::entropy::add(12);
    crate::uirq::count(12);
    crate::udrv::ps2_irq();
    super::pic::eoi(12);
}
extern "x86-interrupt" fn spurious(_f: InterruptStackFrame) {
    crate::telemetry::wake();
    super::pic::eoi(7);
}

/// PIC lines a ring-3 driver may own (see `uirq`): one handler each, falling back to the spurious path.
macro_rules! lines {
    ($($l:literal => $name:ident),*) => {
        $(extern "x86-interrupt" fn $name(_f: InterruptStackFrame) {
            if !crate::uirq::line($l) { crate::telemetry::wake(); super::pic::eoi(7); }
        })*
        fn install_lines(idt: &mut InterruptDescriptorTable) { $(idt[super::pic::OFFSET + $l].set_handler_fn($name);)* }
    };
}
lines!(3 => line3, 4 => line4, 5 => line5, 6 => line6, 9 => line9, 10 => line10, 11 => line11, 13 => line13, 14 => line14, 15 => line15);
