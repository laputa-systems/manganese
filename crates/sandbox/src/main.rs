#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use sandbox::{Decision, Grant, Request, Role};

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    if header != *b"MGB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    output.write_all(&header)?;
    output.flush()?;
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        if u32::from_be_bytes(header) != 53 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut record = [0; 53];
        input.read_exact(&mut record)?;
        let action = evaluate(&record)?;
        output.write_all(&4u32.to_be_bytes())?;
        output.write_all(&action.to_le_bytes())?;
        output.flush()?;
    }
    Ok(())
}

fn evaluate(record: &[u8; 53]) -> io::Result<u32> {
        let number = u32::from_le_bytes(record[1..5].try_into().expect("four bytes"));
        if record[0] >= 4 {
            let request = match record[0] {
                4 => Request::Access(number as i32),
                5 => Request::Open(number as i32),
                6 => Request::Stat,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            let end = record[5..].iter().position(|&byte| byte == 0).unwrap_or(48);
            let path = Path::new(std::ffi::OsStr::from_bytes(&record[5..5 + end]));
            let grants = [Grant::ReadOnly(Path::new("/etc/hosts")),
                          Grant::ReadWriteCreateRecursive(Path::new("/profile"))];
            return Ok(if grants.iter().any(|grant| grant.permits(path, request)) {
                0
            } else {
                libc::EACCES as u32
            });
        }
        let role = [Role::Renderer, Role::Network, Role::Gpu, Role::Utility]
            .get(usize::from(record[0])).ok_or(io::ErrorKind::InvalidData)?;
        let mut args = [0; 6];
        for (arg, word) in args.iter_mut().zip(record[5..].chunks_exact(8)) {
            *arg = u64::from_le_bytes(word.try_into().expect("eight bytes"));
        }
        let action = match role.decide(std::process::id(), number, args) {
            Decision::Kill => libc::SECCOMP_RET_KILL_THREAD,
            Decision::Allow => libc::SECCOMP_RET_ALLOW,
            Decision::Error(errno) => libc::SECCOMP_RET_ERRNO | u32::from(errno),
            Decision::Trap => libc::SECCOMP_RET_TRAP,
            Decision::Broker => libc::SECCOMP_RET_TRAP | 1,
        };
        Ok(action)
}
