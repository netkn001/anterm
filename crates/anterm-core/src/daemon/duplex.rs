use std::io;
use std::ops::Deref;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::Mutex;

use crate::daemon::control::LinkShutdown;

/// Shuts down both directions of a TCP socket and, on Windows, cancels any
/// pending blocking I/O parked on the same socket handle in another thread.
///
/// On Windows, `shutdown(SD_BOTH)` sends a TCP `FIN` to the peer, but does not
/// wake a thread already blocked inside synchronous `recv()` on that socket
/// until the remote peer closes back. Issuing `CancelIoEx` after `shutdown`
/// unblocks the reader immediately while `shutdown` guarantees that any read
/// racing in afterwards fails immediately instead of parking.
pub fn shutdown_tcp_both(sock: &std::net::TcpStream) -> io::Result<()> {
    let res = sock.shutdown(std::net::Shutdown::Both);
    #[cfg(windows)]
    cancel_tcp_io(sock);
    res
}

/// Shuts down the read half of a TCP socket and, on Windows, cancels any
/// pending blocking I/O parked on the same socket handle in another thread.
///
/// On Windows, `shutdown(SD_RECEIVE)` does not wake a thread already blocked in
/// synchronous `recv()`. Calling `CancelIoEx` afterwards unblocks the parked
/// reader immediately without prematurely tearing down unread peer writes.
pub fn shutdown_tcp_read(sock: &std::net::TcpStream) -> io::Result<()> {
    let res = sock.shutdown(std::net::Shutdown::Read);
    #[cfg(windows)]
    cancel_tcp_io(sock);
    res
}

#[cfg(windows)]
fn cancel_tcp_io(sock: &std::net::TcpStream) {
    use std::os::windows::io::AsRawSocket as _;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::IO::CancelIoEx;

    // SAFETY: `sock` owns a valid Windows socket handle for the duration of
    // this call; passing NULL cancels all pending I/O on that handle.
    unsafe {
        let _ = CancelIoEx(sock.as_raw_socket() as HANDLE, std::ptr::null());
    }
}

/// Clonable shared owner of a single OS `TcpStream` handle (`Arc<TcpStream>`).
///
/// Unlike [`std::net::TcpStream::try_clone`], cloning this wrapper shares the
/// exact same socket handle instead of calling `WSADuplicateSocket` on Windows.
/// After an asynchronous `TcpStream::connect_timeout`, an untouched duplicated
/// Winsock handle can retain stale user-space `mswsock` state and reject
/// `shutdown(Shutdown::Both)` with `WSAENOTCONN` (10057) while leaving the
/// underlying connection `ESTABLISHED`. Sharing one handle eliminates that
/// failure mode and lets `CancelIoEx` wake a blocked reader on the same handle.
#[derive(Clone, Debug)]
pub struct SharedTcpStream(Arc<std::net::TcpStream>);

impl SharedTcpStream {
    pub fn new(stream: std::net::TcpStream) -> Self {
        Self(Arc::new(stream))
    }

    pub fn shutdown_both(&self) -> io::Result<()> {
        shutdown_tcp_both(&self.0)
    }

    pub fn shutdown_read(&self) -> io::Result<()> {
        shutdown_tcp_read(&self.0)
    }
}

impl From<std::net::TcpStream> for SharedTcpStream {
    fn from(stream: std::net::TcpStream) -> Self {
        Self::new(stream)
    }
}

impl Deref for SharedTcpStream {
    type Target = std::net::TcpStream;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl io::Read for SharedTcpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}

impl io::Write for SharedTcpStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self.0).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

impl LinkShutdown for SharedTcpStream {
    fn shutdown_link(&self) -> io::Result<()> {
        self.shutdown_both()
    }
}

#[cfg(unix)]
#[derive(Clone, Debug)]
pub struct SharedUnixStream(Arc<std::os::unix::net::UnixStream>);

#[cfg(unix)]
impl SharedUnixStream {
    pub fn new(stream: std::os::unix::net::UnixStream) -> Self {
        Self(Arc::new(stream))
    }

    pub fn shutdown_both(&self) -> io::Result<()> {
        self.0.shutdown(std::net::Shutdown::Both)
    }

    pub fn shutdown_read(&self) -> io::Result<()> {
        self.0.shutdown(std::net::Shutdown::Read)
    }
}

#[cfg(unix)]
impl From<std::os::unix::net::UnixStream> for SharedUnixStream {
    fn from(stream: std::os::unix::net::UnixStream) -> Self {
        Self::new(stream)
    }
}

#[cfg(unix)]
impl Deref for SharedUnixStream {
    type Target = std::os::unix::net::UnixStream;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(unix)]
impl io::Read for SharedUnixStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}

#[cfg(unix)]
impl io::Write for SharedUnixStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self.0).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

#[cfg(unix)]
impl LinkShutdown for SharedUnixStream {
    fn shutdown_link(&self) -> io::Result<()> {
        self.shutdown_both()
    }
}

#[cfg(windows)]
pub type SharedStream = SharedTcpStream;

#[cfg(unix)]
pub type SharedStream = SharedUnixStream;

pub struct Halves<R, W> {
    pub read: R,
    pub write: W,
    pub shutdown: Arc<dyn LinkShutdown>,
}

pub trait Duplex: Send + 'static {
    type Read: io::Read + Send + 'static;
    type Write: io::Write + Send + 'static;

    fn split(self) -> io::Result<Halves<Self::Read, Self::Write>>;

    fn kind_label(&self) -> &'static str;
}

#[cfg(unix)]
impl Duplex for std::os::unix::net::UnixStream {
    type Read = SharedUnixStream;
    type Write = SharedUnixStream;

    fn split(self) -> io::Result<Halves<Self::Read, Self::Write>> {
        let shared = SharedUnixStream::new(self);
        let read = shared.clone();
        let shutdown: Arc<dyn LinkShutdown> = Arc::new(shared.clone());
        Ok(Halves {
            read,
            write: shared,
            shutdown,
        })
    }

    fn kind_label(&self) -> &'static str {
        "unix"
    }
}

impl Duplex for std::net::TcpStream {
    type Read = SharedTcpStream;
    type Write = SharedTcpStream;

    fn split(self) -> io::Result<Halves<Self::Read, Self::Write>> {
        let shared = SharedTcpStream::new(self);
        let read = shared.clone();
        let shutdown: Arc<dyn LinkShutdown> = Arc::new(shared.clone());
        Ok(Halves {
            read,
            write: shared,
            shutdown,
        })
    }

    fn kind_label(&self) -> &'static str {
        "tcp"
    }
}

#[cfg(unix)]
pub struct StdioDuplex {
    read: std::fs::File,
    write: StdioWriter,
}

#[cfg(unix)]
impl StdioDuplex {
    pub fn take() -> io::Result<StdioDuplex> {
        use std::os::fd::FromRawFd as _;

        let stdin_fd = dup_fd(libc::STDIN_FILENO)?;
        let stdout_fd = dup_fd(libc::STDOUT_FILENO)?;
        redirect_to_null(libc::STDIN_FILENO)?;
        redirect_to_null(libc::STDOUT_FILENO)?;

        let read = unsafe { std::fs::File::from_raw_fd(stdin_fd) };
        let write = unsafe { std::fs::File::from_raw_fd(stdout_fd) };
        Ok(StdioDuplex {
            read,
            write: StdioWriter {
                inner: Arc::new(Mutex::new(Some(write))),
            },
        })
    }
}

#[cfg(unix)]
impl Duplex for StdioDuplex {
    type Read = std::fs::File;
    type Write = StdioWriter;

    fn split(self) -> io::Result<Halves<Self::Read, Self::Write>> {
        let shutdown: Arc<dyn LinkShutdown> = Arc::new(self.write.clone());
        Ok(Halves {
            read: self.read,
            write: self.write,
            shutdown,
        })
    }

    fn kind_label(&self) -> &'static str {
        "stdio"
    }
}

#[cfg(unix)]
#[derive(Clone)]
pub struct StdioWriter {
    inner: Arc<Mutex<Option<std::fs::File>>>,
}

#[cfg(unix)]
impl io::Write for StdioWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut slot = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_mut() {
            Some(f) => f.write(buf),
            None => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "stdio link was shut down",
            )),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut slot = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_mut() {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }
}

#[cfg(unix)]
impl LinkShutdown for StdioWriter {
    fn shutdown_link(&self) -> io::Result<()> {
        let taken = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some();
        if !taken {
            return Ok(());
        }
        Ok(())
    }
}

#[cfg(unix)]
fn dup_fd(fd: libc::c_int) -> io::Result<libc::c_int> {
    let new = unsafe { libc::dup(fd) };
    if new < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(new)
}

#[cfg(unix)]
fn redirect_to_null(fd: libc::c_int) -> io::Result<()> {
    let null = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    use std::os::fd::AsRawFd as _;
    let rc = unsafe { libc::dup2(null.as_raw_fd(), fd) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tcp_tests {
    use super::*;
    use std::io::Read as _;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn shared_tcp_stream_shutdown_unblocks_blocked_reader_and_signals_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (peer_eof_tx, peer_eof_rx) = mpsc::channel();

        let peer = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut b = [0u8; 1];
            let got_eof = matches!(sock.read(&mut b), Ok(0));
            let _ = peer_eof_tx.send(got_eof);
            // Hold the peer socket open briefly so the client's reader can only
            // unblock via local shutdown/CancelIoEx rather than the peer's FIN.
            std::thread::sleep(Duration::from_millis(200));
        });

        let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).unwrap();
        let shared = SharedTcpStream::new(stream);
        let mut read_half = shared.clone();

        let (reader_done_tx, reader_done_rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut buf = [0u8; 16];
            let _ = read_half.read(&mut buf);
            let _ = reader_done_tx.send(());
        });

        std::thread::sleep(Duration::from_millis(20));
        let started = Instant::now();
        shared.shutdown_both().unwrap();

        reader_done_rx
            .recv_timeout(Duration::from_millis(500))
            .expect("blocked reader must wake up immediately on shutdown_both");
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "reader took too long to wake: {:?}",
            started.elapsed()
        );
        assert!(
            peer_eof_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("peer should see EOF"),
            "peer must receive TCP FIN"
        );
        let _ = reader.join();
        let _ = peer.join();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    #[test]
    fn a_unix_stream_splits_into_working_halves() {
        use std::os::unix::net::UnixStream;
        let (a, b) = UnixStream::pair().unwrap();
        let Halves {
            mut read,
            mut write,
            shutdown,
        } = a.split().unwrap();

        let mut peer = b;
        write.write_all(b"ping").unwrap();
        write.flush().unwrap();
        let mut got = [0u8; 4];
        peer.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping");

        peer.write_all(b"pong").unwrap();
        let mut got = [0u8; 4];
        read.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"pong");

        let reader = std::thread::spawn(move || {
            let mut sink = Vec::new();
            read.read_to_end(&mut sink).map(|_| ())
        });
        shutdown.shutdown_link().unwrap();
        let _ = reader.join().unwrap();
    }

    #[test]
    fn a_shut_stdio_writer_refuses_further_writes() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        let file = std::fs::File::create(tmp.path()).unwrap();
        let mut w = StdioWriter {
            inner: Arc::new(Mutex::new(Some(file))),
        };
        w.write_all(b"before").unwrap();
        w.shutdown_link().unwrap();
        assert_eq!(
            w.write(b"after").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        w.shutdown_link().unwrap();
        assert_eq!(std::fs::read(tmp.path()).unwrap(), b"before");
    }
}
