//! Real-time thread setup. Call from the audio thread before it starts its loop.

use crate::RtConfig;

/// Applies SCHED_FIFO and CPU pinning (Linux), then sets flush-to-zero.
/// Returns a list of warnings (for example missing rtprio rights). Never panics.
pub fn setup_audio_thread(rt: &RtConfig) -> Vec<String> {
    dsp::denormal::flush_to_zero();
    let mut warnings = Vec::new();
    #[cfg(target_os = "linux")]
    unsafe {
        if let Some(core) = rt.core {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            libc::CPU_SET(core, &mut set);
            if libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) != 0 {
                warnings.push(format!(
                    "pin to core {core}: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
        if rt.priority > 0 {
            let param = libc::sched_param {
                sched_priority: rt.priority,
            };
            if libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &param) != 0 {
                warnings.push(format!(
                    "SCHED_FIFO {}: {} (check rtprio limits)",
                    rt.priority,
                    std::io::Error::last_os_error()
                ));
            }
        }
        // Keep audio memory resident.
        if rt.priority > 0 && libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) != 0 {
            warnings.push(format!("mlockall: {}", std::io::Error::last_os_error()));
        }
    }
    #[cfg(not(target_os = "linux"))]
    if rt.priority > 0 || rt.core.is_some() {
        warnings.push("real-time scheduling is only supported on Linux".into());
    }
    warnings
}
