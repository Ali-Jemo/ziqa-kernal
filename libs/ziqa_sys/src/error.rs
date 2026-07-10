#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error {
    errno: i32,
}

pub type Result<T, E = Error> = core::result::Result<T, E>;

impl Error {
    pub const fn new(errno: i32) -> Self {
        Self { errno }
    }

    pub const fn errno(self) -> i32 {
        self.errno
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "errno={}", self.errno)
    }
}

pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const EINTR: i32 = 4;
pub const EIO: i32 = 5;
pub const EBADF: i32 = 9;
pub const EAGAIN: i32 = 11;
pub const ENOMEM: i32 = 12;
pub const EFAULT: i32 = 14;
pub const EBUSY: i32 = 16;
pub const EEXIST: i32 = 17;
pub const ENODEV: i32 = 19;
pub const EINVAL: i32 = 22;
pub const EMFILE: i32 = 24;
pub const ENOSYS: i32 = 38;
pub const ENAMETOOLONG: i32 = 36;

#[inline]
pub(crate) fn from_ret(ret: usize) -> Result<usize> {
    let signed = ret as isize;
    if (-4095..0).contains(&signed) {
        Err(Error::new((-signed) as i32))
    } else {
        Ok(ret)
    }
}

#[cfg(not(target_arch = "x86_64"))]
#[inline]
pub(crate) const fn neg_errno(errno: i32) -> usize {
    (-(errno as isize)) as usize
}
