use std::{
    io::{ErrorKind, Write},
    net::TcpListener,
    os::{fd::AsRawFd, unix::net::UnixStream},
    time::Duration,
};

fn main() {
    for _ in 0..100 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let destination = listener.local_addr().unwrap();
        let prepared = probe_socket::PreparedProbe::bind_for(destination).unwrap();
        let local = prepared.local();
        drop(listener);
        let (connected, held) = prepared.connect(destination, Duration::from_millis(250));
        assert!(!connected);
        assert_eq!(
            TcpListener::bind(local).unwrap_err().kind(),
            ErrorKind::AddrInUse
        );
        let (mut parent, child) = UnixStream::pair().unwrap();
        let (send, recv) = (parent.as_raw_fd(), child.as_raw_fd());
        // 量測程式是單執行緒。fork 後只在子行程呼叫 close、read 和 _exit。
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            let mut byte = 0u8;
            // 兩個描述符都來自上方仍存活的連線。只讀取一個位元組。
            unsafe {
                libc::close(send);
                let size = libc::read(recv, (&mut byte as *mut u8).cast(), 1);
                libc::_exit(if size == 1 && byte == 1 { 0 } else { 1 });
            }
        }
        drop(child);
        drop(held);
        let inherited = TcpListener::bind(local);
        parent.write_all(&[1]).unwrap();
        drop(parent);
        let mut status = 0;
        // 只回收這次建立的子行程，status 是可寫的 c_int。
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert_eq!(status, 0);
        assert_eq!(inherited.unwrap_err().kind(), ErrorKind::AddrInUse);
        drop(TcpListener::bind(local).unwrap());
    }
    println!("100");
}
