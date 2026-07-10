use crate::error::{from_ret, Result};

#[cfg(not(target_arch = "x86_64"))]
use crate::error::{neg_errno, ENOSYS};

#[inline]
pub fn checked0(nr: usize) -> Result<usize> {
    from_ret(unsafe { raw0(nr) })
}

#[inline]
pub fn checked1(nr: usize, a0: usize) -> Result<usize> {
    from_ret(unsafe { raw1(nr, a0) })
}

#[inline]
pub fn checked2(nr: usize, a0: usize, a1: usize) -> Result<usize> {
    from_ret(unsafe { raw2(nr, a0, a1) })
}

#[inline]
pub fn checked3(nr: usize, a0: usize, a1: usize, a2: usize) -> Result<usize> {
    from_ret(unsafe { raw3(nr, a0, a1, a2) })
}

#[inline]
pub fn checked4(nr: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> Result<usize> {
    from_ret(unsafe { raw4(nr, a0, a1, a2, a3) })
}

#[inline]
pub fn checked5(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> Result<usize> {
    from_ret(unsafe { raw5(nr, a0, a1, a2, a3, a4) })
}

#[inline]
pub fn checked6(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> Result<usize> {
    from_ret(unsafe { raw6(nr, a0, a1, a2, a3, a4, a5) })
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw0(nr: usize) -> usize {
    let ret: usize;
    // SAFETY: caller chooses the syscall number and accepts kernel ABI effects.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw1(nr: usize, a0: usize) -> usize {
    let ret: usize;
    // SAFETY: registers follow the Ziqa/Linux x86_64 syscall ABI.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw2(nr: usize, a0: usize, a1: usize) -> usize {
    let ret: usize;
    // SAFETY: registers follow the Ziqa/Linux x86_64 syscall ABI.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw3(nr: usize, a0: usize, a1: usize, a2: usize) -> usize {
    let ret: usize;
    // SAFETY: registers follow the Ziqa/Linux x86_64 syscall ABI.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw4(nr: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> usize {
    let ret: usize;
    // SAFETY: registers follow the Ziqa/Linux x86_64 syscall ABI; arg3 uses r10.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw5(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> usize {
    let ret: usize;
    // SAFETY: registers follow the Ziqa/Linux x86_64 syscall ABI; args 3/4 use r10/r8.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            in("r8") a4,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub unsafe fn raw6(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> usize {
    let ret: usize;
    // SAFETY: registers follow the Ziqa/Linux x86_64 syscall ABI; args 3/4/5 use r10/r8/r9.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") nr => ret,
            in("rdi") a0,
            in("rsi") a1,
            in("rdx") a2,
            in("r10") a3,
            in("r8") a4,
            in("r9") a5,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw0(_nr: usize) -> usize {
    neg_errno(ENOSYS)
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw1(_nr: usize, _a0: usize) -> usize {
    neg_errno(ENOSYS)
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw2(_nr: usize, _a0: usize, _a1: usize) -> usize {
    neg_errno(ENOSYS)
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw3(_nr: usize, _a0: usize, _a1: usize, _a2: usize) -> usize {
    neg_errno(ENOSYS)
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw4(_nr: usize, _a0: usize, _a1: usize, _a2: usize, _a3: usize) -> usize {
    neg_errno(ENOSYS)
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw5(
    _nr: usize,
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
    _a4: usize,
) -> usize {
    neg_errno(ENOSYS)
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub unsafe fn raw6(
    _nr: usize,
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
    _a4: usize,
    _a5: usize,
) -> usize {
    neg_errno(ENOSYS)
}
