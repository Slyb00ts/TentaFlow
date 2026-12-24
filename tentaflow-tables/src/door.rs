// =============================================================================
// File: door.rs - the way into the network of the containers.
//
//       That network has no way out and no port on the host. `door.py` runs
//       inside it and hands over sockets it opened there: listening ones
//       behind which TentaFlow serves the store and the small address of
//       `gate.rs`, and connections to Trino and the catalog. It is asked over
//       a unix socket in a directory only TentaFlow's user can enter.
// =============================================================================

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::{TcpListener, TcpStream, UnixStream};

/// The helper itself gives a connection five seconds.
const ANSWER: Duration = Duration::from_secs(8);

#[derive(Clone)]
pub struct Door {
    socket: PathBuf,
    /// Where a test dials instead.
    #[cfg(any(test, feature = "fake"))]
    straight: Option<std::net::SocketAddr>,
}

/// A listening socket in the network of the containers.
pub struct Listening {
    pub listener: TcpListener,
    pub alive: Alive,
}

/// Ends with the helper, and the network of its sockets with it: nobody
/// reaches them any more.
pub struct Alive(UnixStream);

impl Alive {
    pub async fn ended(&mut self) {
        let mut one = [0u8; 1];
        let _ = self.0.read(&mut one).await;
    }
}

impl Door {
    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            #[cfg(any(test, feature = "fake"))]
            straight: None,
        }
    }

    /// Every call goes to one address, without the helper.
    #[cfg(any(test, feature = "fake"))]
    pub fn straight(to: std::net::SocketAddr) -> Self {
        Self {
            socket: PathBuf::new(),
            straight: Some(to),
        }
    }

    pub async fn listen(&self, port: u16) -> io::Result<Listening> {
        let (talk, fd) = self.ask(&format!("listen {port}")).await?;
        let std = std::net::TcpListener::from(fd);
        std.set_nonblocking(true)?;
        Ok(Listening {
            listener: TcpListener::from_std(std)?,
            alive: Alive(talk),
        })
    }

    pub async fn dial(&self, name: &str, port: u16) -> io::Result<TcpStream> {
        #[cfg(any(test, feature = "fake"))]
        if let Some(to) = self.straight {
            return TcpStream::connect(to).await;
        }
        let (_, fd) = self.ask(&format!("dial {name} {port}")).await?;
        let std = std::net::TcpStream::from(fd);
        std.set_nonblocking(true)?;
        let _ = std.set_nodelay(true);
        TcpStream::from_std(std)
    }

    async fn ask(&self, request: &str) -> io::Result<(UnixStream, OwnedFd)> {
        let asked = async {
            let mut talk = UnixStream::connect(&self.socket).await?;
            talk.write_all(request.as_bytes()).await?;
            loop {
                talk.readable().await?;
                let raw = talk.as_raw_fd();
                match talk.try_io(Interest::READABLE, || receive(raw)) {
                    Ok(fd) => return Ok((talk, fd)),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
            }
        };
        tokio::time::timeout(ANSWER, asked)
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }
}

/// One answer of the helper: `+` with the socket, or `-` with a reason.
fn receive(talk: RawFd) -> io::Result<OwnedFd> {
    let mut bytes = [0u8; 512];
    // Aligned like `cmsghdr`, with room for more descriptors than are sent.
    let mut control = [0usize; 8];
    let mut iov = libc::iovec {
        iov_base: bytes.as_mut_ptr().cast(),
        iov_len: bytes.len(),
    };
    // SAFETY: all zeroes is a valid empty `msghdr`.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = std::mem::size_of_val(&control) as _;
    // SAFETY: the buffers above outlive the call and carry their own lengths.
    let count = unsafe { libc::recvmsg(talk, &mut message, 0) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut given: Vec<OwnedFd> = Vec::new();
    // SAFETY: the headers were written by the kernel within `control`; every
    // descriptor in them is new and ours alone.
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let length = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let data = libc::CMSG_DATA(header).cast::<RawFd>();
                for i in 0..length / std::mem::size_of::<RawFd>() {
                    let fd = std::ptr::read_unaligned(data.add(i));
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    given.push(OwnedFd::from_raw_fd(fd));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    match (bytes[..count as usize].split_first(), given.pop()) {
        (Some((b'+', _)), Some(fd)) if given.is_empty() => Ok(fd),
        (Some((b'-', why)), _) => Err(io::Error::other(String::from_utf8_lossy(why).into_owned())),
        (None, _) => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}
