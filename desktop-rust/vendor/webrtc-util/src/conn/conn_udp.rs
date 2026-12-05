use tokio::net::UdpSocket;

use super::*;

/// Disable Windows `SIO_UDP_CONNRESET` (10054 / `WSAECONNRESET`) on UDP sockets
/// so ICMP Port Unreachable from unreachable LAN/NAT peers never kills the ICE recv loop.
#[cfg(windows)]
pub(crate) fn configure_udp_socket(sock: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;

    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAIoctl(
            s: usize,
            dwIoControlCode: u32,
            lpvInBuffer: *const u32,
            cbInBuffer: u32,
            lpvOutBuffer: *mut std::ffi::c_void,
            cbOutBuffer: u32,
            lpcbBytesReturned: *mut u32,
            lpOverlapped: *mut std::ffi::c_void,
            lpCompletionRoutine: *mut std::ffi::c_void,
        ) -> i32;
    }

    let raw = sock.as_raw_socket() as usize;
    let new_behavior: u32 = 0;
    let mut bytes_returned: u32 = 0;
    unsafe {
        let _ = WSAIoctl(
            raw,
            SIO_UDP_CONNRESET,
            &new_behavior,
            std::mem::size_of::<u32>() as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn configure_udp_socket(_sock: &UdpSocket) {}

fn is_transient_udp_recv_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::Interrupted
    ) || matches!(err.raw_os_error(), Some(10054) | Some(10052))
}

#[async_trait]
impl Conn for UdpSocket {
    async fn connect(&self, addr: SocketAddr) -> Result<()> {
        Ok(self.connect(addr).await?)
    }

    async fn recv(&self, buf: &mut [u8]) -> Result<usize> {
        loop {
            match self.recv(buf).await {
                Ok(n) => return Ok(n),
                Err(e) if is_transient_udp_recv_error(&e) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> Result<(usize, SocketAddr)> {
        loop {
            match self.recv_from(buf).await {
                Ok(res) => return Ok(res),
                Err(e) if is_transient_udp_recv_error(&e) => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn send(&self, buf: &[u8]) -> Result<usize> {
        Ok(self.send(buf).await?)
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> Result<usize> {
        Ok(self.send_to(buf, target).await?)
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.local_addr()?)
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        None
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}
