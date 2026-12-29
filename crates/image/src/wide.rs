//! Work on many numbers at once.

/// Runs a function with the wide instructions of the processor, if it has them.
///
/// The function and all it calls must be marked `#[inline(always)]` to gain
/// from that.
#[cfg(target_arch = "x86_64")]
#[inline]
pub fn wide<R>(body: impl FnOnce() -> R) -> R {
    /// Runs a function that is compiled for them.
    #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
    fn run<R>(body: impl FnOnce() -> R) -> R {
        body()
    }
    let has_all = is_x86_feature_detected!("avx2")
        && is_x86_feature_detected!("bmi1")
        && is_x86_feature_detected!("bmi2")
        && is_x86_feature_detected!("lzcnt");
    if has_all {
        return unsafe { run(body) };
    }
    body()
}

/// Runs a function. Other processors have no instructions that must be asked
/// for.
#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
pub fn wide<R>(body: impl FnOnce() -> R) -> R {
    body()
}
