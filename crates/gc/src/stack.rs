//! Conservative access to the native stack and registers.

/// Calls `visit` with every aligned word between the current frame and `top`,
/// and with the callee-saved registers.
#[inline(never)]
pub(crate) fn scan(top: usize, visit: &mut dyn FnMut(usize)) {
    let registers = std::hint::black_box(saved_registers());
    for word in registers {
        visit(word);
    }
    let mut at = registers.as_ptr() as usize & !7;
    while at < top {
        visit(unsafe { (at as *const usize).read_volatile() });
        at += 8;
    }
}

/// Reads the registers a caller may keep pointers in across calls.
#[cfg(all(target_arch = "x86_64", windows))]
#[inline(always)]
fn saved_registers() -> [usize; 28] {
    let mut out = [0usize; 28];
    unsafe {
        std::arch::asm!(
            "mov [{0}], rbx",
            "mov [{0} + 8], rbp",
            "mov [{0} + 16], rdi",
            "mov [{0} + 24], rsi",
            "mov [{0} + 32], r12",
            "mov [{0} + 40], r13",
            "mov [{0} + 48], r14",
            "mov [{0} + 56], r15",
            "movups [{0} + 64], xmm6",
            "movups [{0} + 80], xmm7",
            "movups [{0} + 96], xmm8",
            "movups [{0} + 112], xmm9",
            "movups [{0} + 128], xmm10",
            "movups [{0} + 144], xmm11",
            "movups [{0} + 160], xmm12",
            "movups [{0} + 176], xmm13",
            "movups [{0} + 192], xmm14",
            "movups [{0} + 208], xmm15",
            in(reg) out.as_mut_ptr(),
            options(nostack, preserves_flags),
        );
    }
    out
}

/// Reads the registers a caller may keep pointers in across calls.
#[cfg(all(target_arch = "x86_64", not(windows)))]
#[inline(always)]
fn saved_registers() -> [usize; 6] {
    let mut out = [0usize; 6];
    unsafe {
        std::arch::asm!(
            "mov [{0}], rbx",
            "mov [{0} + 8], rbp",
            "mov [{0} + 16], r12",
            "mov [{0} + 24], r13",
            "mov [{0} + 32], r14",
            "mov [{0} + 40], r15",
            in(reg) out.as_mut_ptr(),
            options(nostack, preserves_flags),
        );
    }
    out
}

/// Reads the registers a caller may keep pointers in across calls.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn saved_registers() -> [usize; 20] {
    let mut out = [0usize; 20];
    unsafe {
        std::arch::asm!(
            "stp x19, x20, [{0}]",
            "stp x21, x22, [{0}, #16]",
            "stp x23, x24, [{0}, #32]",
            "stp x25, x26, [{0}, #48]",
            "stp x27, x28, [{0}, #64]",
            "stp x29, x30, [{0}, #80]",
            "stp d8, d9, [{0}, #96]",
            "stp d10, d11, [{0}, #112]",
            "stp d12, d13, [{0}, #128]",
            "stp d14, d15, [{0}, #144]",
            in(reg) out.as_mut_ptr(),
            options(nostack, preserves_flags),
        );
    }
    out
}
