//! Flush-to-zero for the calling thread. Call once at the start of each audio thread.

/// Sets FTZ (and DAZ on x86) for the calling thread.
#[inline]
pub fn flush_to_zero() {
    #[cfg(target_arch = "x86_64")]
    #[allow(deprecated)]
    unsafe {
        use std::arch::x86_64::{_mm_getcsr, _mm_setcsr};
        // FTZ = bit 15, DAZ = bit 6.
        _mm_setcsr(_mm_getcsr() | (1 << 15) | (1 << 6));
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let mut fpcr: u64;
        std::arch::asm!("mrs {}, fpcr", out(reg) fpcr);
        // FZ = bit 24.
        std::arch::asm!("msr fpcr, {}", in(reg) fpcr | (1 << 24));
    }
}

/// True if flush-to-zero is on for the calling thread.
pub fn is_flush_to_zero() -> bool {
    #[cfg(target_arch = "x86_64")]
    #[allow(deprecated)]
    unsafe {
        return std::arch::x86_64::_mm_getcsr() & (1 << 15) != 0;
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let fpcr: u64;
        std::arch::asm!("mrs {}, fpcr", out(reg) fpcr);
        return fpcr & (1 << 24) != 0;
    }
    #[allow(unreachable_code)]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftz_flushes_denormals() {
        std::thread::spawn(|| {
            flush_to_zero();
            assert!(is_flush_to_zero());
            let tiny = std::hint::black_box(f32::MIN_POSITIVE);
            let r = std::hint::black_box(tiny * 0.5);
            assert_eq!(r, 0.0);
        })
        .join()
        .unwrap();
    }
}
